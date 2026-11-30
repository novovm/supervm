import test from 'node:test';
import assert from 'node:assert/strict';
import { PassThrough } from 'node:stream';
import { AppServerClient } from '../codex/rpc';
import { dynamicTools, remoteOnlyConfig } from '../codex/engine';
import { Configuration, enginesFor } from '../config';
import { configureCodex } from '../codex/setup';
import { CodexProcess } from '../codex/process';
import { codexEngine } from '../codex/engine';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { tmpdir } from 'node:os';
import { randomUUID } from 'node:crypto';

test('A bootstrap accepts opaque B project IDs, not local B project directories', async () => {
  await assert.rejects(configureCodex({ directory: '/not-created', executable: '/official/codex', loginHome: '/private/login',
    model: 'model', projectIds: ['/B/workspace'] }), /64-hex B project IDs/);
});

test('Codex tool declarations are ACODE-only; server-native tool families are disabled', () => {
  const tools = dynamicTools(); assert.equal(tools.length, 8);
  assert.ok(tools.every(tool => tool.name.startsWith('acode_') && tool.inputSchema.type === 'object'));
  const config = remoteOnlyConfig('/private/catalog.json');
  assert.equal(config.features.shell_tool, false); assert.equal(config.features.apps, false);
  assert.equal(config.features.multi_agent, false); assert.deepEqual(config.mcp_servers, {});
  assert.equal(config.web_search, 'disabled');
});

test('explicit Codex configuration does not silently register a Claude fallback', () => {
  const config = Configuration.parse({ directory: '/private/asas', peers: [{ id: 'B', tokenSha256: 'a'.repeat(64), projects: ['b'.repeat(64)] }],
    codex: { executable: '/runtime/codex', executableSha256: 'c'.repeat(64), home: '/private/codex', catalog: '/private/catalog.json', models: ['selected-native-model'] } });
  assert.deepEqual(Object.keys(enginesFor(config)), ['codex']);
  assert.throws(() => Configuration.parse({ ...config, unknownCredential: 'not-accepted' }));
});

test('reused Codex transport preserves split UTF-8 and fails pending RPC on disconnect', async () => {
  const input = new PassThrough(), output = new PassThrough(), client = new AppServerClient(input, output, { timeoutMs: 1000 });
  output.on('data', chunk => {
    const value = JSON.parse(chunk.toString());
    if (value.method === 'initialize') {
      const response = Buffer.from(JSON.stringify({ id: value.id, result: { codexHome: '/private/中文' } }) + '\n');
      const index = response.indexOf(Buffer.from('中文')) + 1; input.write(response.subarray(0, index)); input.write(response.subarray(index));
    }
  });
  try {
    assert.equal((await client.initialize()).codexHome, '/private/中文');
    const pending = client.request('account/read', { refreshToken: false });
    input.end(); await assert.rejects(pending, /disconnect|closed/);
  } finally { client.close(); input.destroy(); output.destroy(); }
});

test('resumed A Codex adapter retains current B context and plan mode instead of dropping it', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-codex-context-')), input = new PassThrough(), output = new PassThrough();
  const client = new AppServerClient(input, output), requests: any[] = [];
  output.on('data', bytes => {
    const frame = JSON.parse(bytes.toString()); requests.push(frame);
    if (!Number.isSafeInteger(frame.id)) return;
    const result = frame.method === 'account/read' ? { account: { type: 'fixture' } } : frame.method === 'thread/resume'
      ? { thread: { id: 'native-existing', model: 'fixture', modelProvider: 'openai' } } : { turn: { id: 'native-turn' } };
    input.write(JSON.stringify({ id: frame.id, result }) + '\n');
    if (frame.method === 'turn/start') setImmediate(() => input.write(JSON.stringify({ method: 'turn/completed', params: { threadId: 'native-existing', turn: { id: 'native-turn', status: 'completed' } } }) + '\n'));
  });
  t.mock.method(CodexProcess, 'start', async () => ({ client, stop: async () => client.close() }) as CodexProcess);
  const id = randomUUID();
  try {
    await client.initialize();
    const catalog = path.join(root, 'catalog.json');
    await writeFile(catalog, JSON.stringify({ models: [{ slug: 'fixture', supported_reasoning_levels: [{ effort: 'high' }], default_reasoning_level: 'high' }] }));
    const run = codexEngine(root, { executable: '/not-started', executableSha256: 'a'.repeat(64), home: '/not-loaded', catalog, models: ['fixture'], effort: 'medium' });
    await run({ input: { id, sessionId: id, projectId: 'b'.repeat(64), engine: 'codex', model: 'fixture', mode: 'plan', prompt: 'current question', context: 'fresh B schema metadata' },
      session: { id, peerId: 'B', projectId: 'b'.repeat(64), engine: 'codex', model: 'fixture', nativeSessionId: 'native-existing' }, signal: new AbortController().signal,
      checkpoint: async () => {}, text: async () => {}, call: async () => { throw Error('No tool in this fixture'); } });
    assert.match(requests.find(frame => frame.method === 'thread/resume').params.developerInstructions, /plan mode/);
    assert.match(requests.find(frame => frame.method === 'turn/start').params.input[0].text, /fresh B schema metadata/);
    assert.equal(requests.find(frame => frame.method === 'turn/start').params.effort, 'high');
    assert.equal(requests.some(frame => frame.method === 'thread/start'), false);
  } finally { client.close(); input.end(); output.end(); await rm(root, { recursive: true, force: true }); }
});

test('real Codex adapter wiring keeps an approved remote-call wait outside its 180-second execution budget', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-codex-human-wait-')), input = new PassThrough(), output = new PassThrough();
  const client = new AppServerClient(input, output);
  let handle!: (request: any) => Promise<unknown>, began!: () => void, called!: () => void, approve!: (value: any) => void, stopped = 0;
  const started = new Promise<void>(resolve => { began = resolve; }), waiting = new Promise<void>(resolve => { called = resolve; });
  const approved = new Promise<any>(resolve => { approve = resolve; });
  output.on('data', bytes => {
    const frame = JSON.parse(bytes.toString());
    if (!Number.isSafeInteger(frame.id)) return;
    const result = frame.method === 'account/read' ? { account: { type: 'fixture' } } : frame.method === 'thread/start'
      ? { thread: { id: 'native-fixture', model: 'fixture', modelProvider: 'openai' } } : { turn: { id: 'native-turn' } };
    input.write(JSON.stringify({ id: frame.id, result }) + '\n');
    if (frame.method === 'turn/start') setImmediate(began);
  });
  t.mock.method(CodexProcess, 'start', async (_profile: any, _cwd: any, handler: any) => {
    handle = handler;
    return { client, stop: async () => { stopped++; client.close(); } } as CodexProcess;
  });
  const id = randomUUID(); let running: Promise<void> | undefined;
  try {
    await client.initialize();
    const catalog = path.join(root, 'catalog.json');
    await writeFile(catalog, JSON.stringify({ models: [{ slug: 'fixture', supported_reasoning_levels: [], default_reasoning_level: null }] }));
    t.mock.timers.enable({ apis: ['setTimeout'] });
    running = codexEngine(root, { executable: '/not-started', executableSha256: 'a'.repeat(64), home: '/not-loaded', catalog, models: ['fixture'], effort: 'medium' })({
      input: { id, sessionId: id, projectId: 'b'.repeat(64), engine: 'codex', model: 'fixture', mode: 'develop', prompt: 'fixture only' },
      session: { id, peerId: 'B', projectId: 'b'.repeat(64), engine: 'codex', model: 'fixture' }, signal: new AbortController().signal,
      checkpoint: async () => {}, text: async () => {}, call: async () => { called(); return approved; },
    });
    await started;
    const inbound = handle({ id: 99, method: 'item/tool/call', params: { threadId: 'native-fixture', turnId: 'native-turn', tool: 'acode_ide_execute', arguments: { request: { tool: 'ide_context' } } } });
    await waiting; t.mock.timers.tick(200000); assert.equal(stopped, 0);
    approve({ callId: randomUUID(), ok: true, output: 'fixture approval result' });
    assert.deepEqual(await inbound, { success: true, contentItems: [{ type: 'inputText', text: 'fixture approval result' }] });
    input.write(JSON.stringify({ method: 'turn/completed', params: { threadId: 'native-fixture', turn: { id: 'native-turn', status: 'completed' } } }) + '\n');
    await running; assert.equal(stopped, 1);
  } finally { client.close(); input.end(); output.end(); await running?.catch(() => {}); await rm(root, { recursive: true, force: true }); }
});
