import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { z } from 'zod';
import { Application } from '../application';
import { AOEM_TOOL_CONTRACT, TOOL_CAPABILITY, ToolCapability, parseTool, type TaskInput } from '../protocol';
import { dynamicTools } from '../codex/engine';
import { claudeToolDefinitions } from '../claude';

test('official Codex and Claude declarations use identical versioned inputs and semantics', () => {
  assert.equal(AOEM_TOOL_CONTRACT.executionNode, 'project-owner');
  const codex = dynamicTools(), claude = claudeToolDefinitions({ toolContract: TOOL_CAPABILITY });
  assert.equal(codex.length, claude.length);
  for (const tool of claude) {
    const other = codex.find(value => value.name === 'acode_' + tool.name)!;
    assert.equal(other.description, tool.description);
    assert.deepEqual(other.inputSchema, z.toJSONSchema(z.object(tool.schema).strict(), { target: 'draft-7' }));
  }
  assert.equal(claudeToolDefinitions({}).some(tool => tool.name === 'command_run'), false);
  assert.throws(() => ToolCapability.parse({ version: 1, tools: ['file_read', 'file_read'] }));
  for (const args of [{ command: 'cargo', timeoutMs: 120001 }, { command: 'cargo', env: { TOKEN: 'not-allowed' } }, { command: 'bad\0' }])
    assert.throws(() => parseTool('command_run', args));
  assert.deepEqual(parseTool('command_run', { command: 'cargo', args: ['test'] }), { command: 'cargo', args: ['test'], path: '.', timeoutMs: 30000, maxBytes: 32768 });
});

test('A policy denies unadvertised commands and plan execution for both engines before routing', async t => {
  const directory = await mkdtemp(path.join(tmpdir(), 'asas-contract-')), projectId = 'a'.repeat(64);
  const peer = { id: 'B', tokenSha256: 'b'.repeat(64), projects: [projectId], nodeId: 'novovm-mldsa65:' + 'c'.repeat(64) }, results: string[] = [];
  const run = async (context: Parameters<import('../broker').Engine>[0]) => {
    const result = await context.call('command_run', { command: 'must-not-spawn' });
    assert.equal(result.ok, false); results.push(result.output);
  };
  const app = await Application.open(directory, [peer], { codex: { models: ['fixture'], run }, claude: { models: ['fixture'], run } });
  t.after(async () => { await app.close(); await rm(directory, { recursive: true, force: true }); });
  for (const engine of ['codex', 'claude'] as const) for (const advertised of [false, true]) {
    const input: TaskInput = { id: randomUUID(), sessionId: randomUUID(), projectId, engine, prompt: 'fixture', model: 'fixture', mode: advertised ? 'plan' : 'develop', workerNodeId: peer.nodeId,
      ...(advertised ? { toolContract: TOOL_CAPABILITY } : {}) };
    await app.broker.submit(peer, input);
    let after = 0, status = 'running';
    while (status === 'running') {
      const page = await app.broker.events(peer, input.id, after); after += page.events.length; status = page.status;
      assert.ok(page.events.every(event => event.type !== 'tool'));
    }
    assert.equal(status, 'completed');
  }
  assert.equal(results.filter(value => value.includes('advertise')).length, 2);
  assert.equal(results.filter(value => value.includes('Plan mode')).length, 2);
  assert.deepEqual(app.health().toolContract, TOOL_CAPABILITY);
});

test('deletion is digest-bound and routed only for a negotiated Claude development turn', async t => {
  const directory = await mkdtemp(path.join(tmpdir(), 'asas-delete-')), projectId = 'a'.repeat(64);
  const peer = { id: 'B', tokenSha256: 'b'.repeat(64), projects: [projectId] };
  const args = { path: 'sample.txt', expectedSha256: 'a'.repeat(64) };
  const readOnly = claudeToolDefinitions({toolContract: { version: 1, tools: ['file_read'] }});
  assert.equal('hashOnly' in readOnly[0].schema, false);
  const negotiatesDelete = claudeToolDefinitions({mode: 'develop', toolContract: {version: 1, tools: ['file_read', 'file_delete']}});
  assert.equal('hashOnly' in negotiatesDelete[0].schema, true);
  assert.equal(parseTool('file_read', { path: args.path, hashOnly: true }).hashOnly, true);
  assert.throws(() => parseTool('file_delete', { path: args.path }));
  assert.throws(() => parseTool('file_delete', { ...args, expectedSha256: 'invalid' }));
  assert.throws(() => parseTool('file_delete', { ...args, recursive: true }));
  const run = async (context: Parameters<import('../broker').Engine>[0]) => {
    const reply = await context.call('file_delete', args);
    assert.equal(reply.ok, context.input.mode === 'develop' && context.input.engine === 'claude'
      && context.input.toolContract?.tools.includes('file_delete') === true);
  };
  const app = await Application.open(directory, [peer], { claude: { models: ['fixture'], run }, codex: { models: ['fixture'], run } });
  t.after(async () => { await app.close(); await rm(directory, { recursive: true, force: true }); });
  assert.equal(app.health().claudeFileDelete, 1);
  assert.ok(!app.health().toolContract.tools.includes('file_delete'));
  for (const [engine, mode, negotiated] of [['claude', 'develop', false], ['claude', 'plan', true],
    ['codex', 'develop', true], ['claude', 'develop', true]] as const) {
    const task: TaskInput = { id: randomUUID(), sessionId: randomUUID(), projectId, engine, mode, prompt: 'Offline contract', model: 'fixture',
      ...(negotiated ? { toolContract: { version: 1, tools: ['file_delete'] } } : {}) };
    await app.broker.submit(peer, task);
    let after = 0, status = 'running', calls = 0;
    while (status === 'running') {
      const page = await app.broker.events(peer, task.id, after); after += page.events.length; status = page.status;
      for (const event of page.events) if (event.type === 'tool') {
        calls++;
        assert.deepEqual(event.arguments, args);
        assert.equal(event.tool, 'file_delete');
        await app.broker.result(peer, task.id, { callId: event.callId, ok: true, output: 'offline contract receipt' });
      }
    }
    assert.equal(calls, Number(engine === 'claude' && mode === 'develop' && negotiated));
    assert.equal(status, 'completed');
  }
});

test('the broker binds a Claude question and valid response to the negotiated original plan', async t => {
  const directory = await mkdtemp(path.join(tmpdir(), 'asas-claude-question-'));
  const projectId = 'a'.repeat(64);
  const peer = { id: 'B', tokenSha256: 'b'.repeat(64), projects: [projectId], nodeId: 'novovm-mldsa65:' + 'c'.repeat(64) };
  const questions = [{ question: 'Which format?', header: 'Format', options: [{ label: 'List', description: '' },
    { label: 'Brief', description: '' }], multiSelect: false }];
  const run = async (context: Parameters<import('../broker').Engine>[0]) => {
    const result = await context.call('user_question', { questions });
    assert.equal(result.ok, context.input.engine === 'claude');
  };
  const app = await Application.open(directory, [peer], { claude: { models: ['fixture'], run }, codex: { models: ['fixture'], run } });
  t.after(async () => { await app.close(); await rm(directory, { recursive: true, force: true }); });
  assert.equal(app.health().claudeUserQuestions, 1);
  assert.ok(!app.health().toolContract.tools.includes('user_question'));
  for (const engine of ['claude', 'codex'] as const) {
    const task: TaskInput = { id: randomUUID(), sessionId: randomUUID(), projectId, engine, prompt: 'Choose a format', model: 'fixture',
      mode: 'plan', workerNodeId: peer.nodeId, toolContract: { version: 1, tools: ['user_question'] } };
    await app.broker.submit(peer, task);
    let after = 0, status = 'running', asked = 0;
    while (status === 'running') {
      const page = await app.broker.events(peer, task.id, after, 1000);
      after += page.events.length;
      status = page.status;
      for (const event of page.events) if (event.type === 'tool') {
        asked++;
        assert.equal(engine, 'claude');
        assert.equal(event.taskId, task.id);
        assert.equal(event.tool, 'user_question');
        assert.deepEqual(event.arguments, { questions });
        const receipt = (indices: number[]) => ({ callId: event.callId, ok: true, output: JSON.stringify({ action: 'answer', answers: [{ kind: 'choice', indices }] }) });
        await assert.rejects(app.broker.result(peer, task.id, receipt([3])), /current options/);
        await app.broker.result(peer, task.id, receipt([0]));
        await app.broker.result(peer, task.id, receipt([0]));
        await assert.rejects(app.broker.result(peer, task.id, receipt([1])), /conflicting tool result/);
      }
    }
    assert.equal(status, 'completed');
    assert.equal(asked, engine === 'claude' ? 1 : 0);
  }
});
