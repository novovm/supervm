import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { Application } from '../application';
import { saveJson } from '../storage';
import type { Engine, Engines } from '../broker';
import type { TaskInput } from '../protocol';

const projectId = 'a'.repeat(64), peer = { id: 'B', tokenSha256: 'b'.repeat(64), projects: [projectId] };
const task = (engine: TaskInput['engine']): TaskInput => ({ id: randomUUID(), sessionId: randomUUID(), projectId,
  engine, prompt: 'Explicit protocol fixture; no model inference', model: 'fixture', mode: 'develop' });

test('Claude live input binds owner and task, persists receipts and never resubmits', { timeout: 10000 }, async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-receipt-'));
  const node = 'novovm-mldsa65:' + '1'.repeat(64);
  const peers = [peer, { ...peer, id: 'other' }];
  const input = { ...task('claude'), workerNodeId: node, claudeLiveInput: 1 as const };
  const request = { taskId: input.id, inputId: randomUUID(), text: 'Only once' };
  const { text, ...lookup } = request;
  function barrier() {
    let resolve!: () => void;
    const promise = new Promise<void>(done => { resolve = done; });
    return { promise, resolve };
  }
  const ready = barrier(), received = barrier(), delivery = barrier(), finish = barrier();
  const sent: string[] = [];
  const run: Engine = async context => {
    const unbind = context.bindClaudeInput!(async (id, body) => {
      sent.push(body);
      if (id !== request.inputId) throw Error('missing replay');
      received.resolve();
      await delivery.promise;
    });
    ready.resolve();
    await finish.promise;
    unbind();
  };
  const engines = { claude: { liveInput: true, models: ['fixture'], run } };
  let app = await Application.open(root, peers, engines);
  t.after(async () => { delivery.resolve(); finish.resolve(); await app.close(); await rm(root, { recursive: true, force: true }); });
  const send = (data: unknown) => app.dispatch('B', 'claude_input', data, node);
  await app.dispatch('B', 'submit', input, node);
  await ready.promise;
  await assert.rejects(app.dispatch('other', 'claude_input', request, node), /404/);
  await assert.rejects(app.dispatch('B', 'claude_input', request, node.replace(/1$/, '2')), /404/);
  await assert.rejects(send({ ...request, workerNodeId: node }));
  await assert.rejects(send({ ...request, inputId: input.id }), /403/);
  assert.deepEqual(await send(lookup), { ...lookup, status: 'missing' });
  assert.deepEqual(await send(request), { ...lookup, status: 'pending' });
  await received.promise;
  assert.deepEqual(await send(request), { ...lookup, status: 'pending' });
  await assert.rejects(send({ ...request, text: 'Changed' }), /409/);
  await assert.rejects(send({ ...request, inputId: randomUUID() }), /409/);
  delivery.resolve();
  const wait = async (inputId: string, status: string) => {
    let after = 0;
    for (;;) {
      const page = await app.broker.events({ ...peer, nodeId: node }, input.id, after, 250);
      if (page.events.some(e => e.type === 'claude_input' && e.arguments?.inputId === inputId && e.arguments.status === status)) return;
      assert.equal(page.status, 'running');
      after += page.events.length;
    }
  };
  await wait(request.inputId, 'received');
  assert.deepEqual(await send(lookup), { ...lookup, status: 'received' });
  const late = { ...request, text: 'No replay', inputId: randomUUID() };
  await send(late);
  await wait(late.inputId, 'unconfirmed');
  finish.resolve();
  await app.close();
  app = await Application.open(root, peers, engines);
  assert.deepEqual(await send(request), { ...lookup, status: 'received' });
  assert.deepEqual(await send(late), { ...lookup, inputId: late.inputId, status: 'unconfirmed' });
  await assert.rejects(send({ ...request, inputId: randomUUID() }), /409/);
  assert.deepEqual(sent, [text, late.text]);
});

test('one host runs separate Codex/Claude fixture engines without cross-engine session reuse', { timeout: 10000 }, async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-engine-'));
  let claudeCalls = 0, codexCalls = 0, release!: () => void;
  const ready = new Promise<void>(resolve => { release = resolve; });
  const run: Engine = async context => { if (context.input.engine === 'claude') claudeCalls++; else codexCalls++;
    await ready; await context.text(context.input.engine + ' fixture'); };
  const engines: Engines = { claude: { models: ['fixture'], run }, codex: { models: ['fixture'], run } };
  const app = await Application.open(root, [peer], engines);
  t.after(async () => { release(); await app.close(); await rm(root, { recursive: true, force: true }); });
  const claude = task('claude'), codex = task('codex');
  await app.dispatch('B', 'submit', claude); await app.dispatch('B', 'submit', codex);
  await assert.rejects(app.dispatch('B', 'submit', { ...task('codex'), sessionId: claude.sessionId }), /403/);
  await assert.rejects(app.dispatch('unknown', 'submit', task('claude')), /403/);
  assert.deepEqual(Object.keys(app.health().engines).sort(), ['claude', 'codex']);
  const capabilities = await app.dispatch('B', 'capabilities', {}) as { peerId: string; projects: string[] };
  assert.equal(capabilities.peerId, 'B'); assert.deepEqual(capabilities.projects, [projectId]);
  await assert.rejects(app.dispatch('unknown', 'capabilities', {}), /403/);
  release();
  for (const input of [claude, codex]) {
    let after = 0, status = 'running';
    while (status === 'running') { const page = await app.broker.events(peer, input.id, after); status = page.status; after += page.events.length; }
    assert.equal(status, 'completed');
  }
  assert.equal(claudeCalls, 1); assert.equal(codexCalls, 1);
});

test('event recovery fills the byte budget without dropping consecutive events', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-event-page-'));
  const chunks = [...Array.from({ length: 24 }, (_, index) => `Chapter ${index + 1}\n`),
    ...Array.from({ length: 6 }, () => '练习'.repeat(29000))];
  const app = await Application.open(root, [peer], { claude: { models: ['fixture'], run: async context => {
    for (const text of chunks) await context.text(text);
  } } });
  t.after(async () => { await app.close(); await rm(root, { recursive: true, force: true }); });
  const input = task('claude');
  await app.dispatch('B', 'submit', input);
  let status = 'running';
  while (status === 'running') {
    const after = app.broker.get(peer, input.id).events.length;
    ({ status } = await app.broker.events(peer, input.id, after, 50));
  }
  const first = await app.broker.events(peer, input.id, 0);
  assert.ok(first.events.length > 25);
  assert.ok(Buffer.byteLength(JSON.stringify(first.events)) <= 900_000);
  assert.equal(first.status, 'running');
  const second = await app.broker.events(peer, input.id, first.events.length);
  assert.equal(second.status, 'completed');
  const received = [...first.events, ...second.events];
  assert.deepEqual(received.map(event => event.sequence), Array.from({ length: chunks.length + 2 }, (_, index) => index + 1));
  assert.deepEqual(received.filter(event => event.type === 'text').map(event => event.text), chunks);
});

test('exclusive data ownership and malformed durable records fail closed', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-data-'));
  const engines: Engines = { claude: { models: ['fixture'], run: async () => {} } };
  const app = await Application.open(root, [peer], engines);
  try { await assert.rejects(Application.open(root, [peer], engines), /locked/); }
  finally { await app.close(); }
  const input = task('claude');
  await saveJson(path.join(root, 'tasks', input.id + '.json'), { ...input, peerId: 'B', status: 'completed',
    events: [{ taskId: input.id, sequence: 2, type: 'completed' }] });
  try { await assert.rejects(Application.open(root, [peer], engines), /sequence/); }
  finally { await rm(root, { recursive: true, force: true }); }
});

test('concurrent duplicate tool receipts are durable and resolve the engine only once', { timeout: 10000 }, async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-receipt-'));
  let resumed = 0;
  const app = await Application.open(root, [peer], { claude: { models: ['fixture'], run: async context => {
    await context.call('file_read', { path: 'fixture.txt' }); resumed++;
  } } });
  t.after(async () => { await app.close(); await rm(root, { recursive: true, force: true }); });
  const input = task('claude'); await app.dispatch('B', 'submit', input);
  let after = 0, callId: string | undefined;
  while (!callId) { const page = await app.broker.events(peer, input.id, after); after += page.events.length;
    callId = page.events.find(event => event.type === 'tool')?.callId; }
  const result = { callId, ok: true, output: '工具结果 中文 😀' };
  await Promise.all([app.broker.result(peer, input.id, result), app.broker.result(peer, input.id, result)]);
  await assert.rejects(app.broker.result(peer, input.id, { ...result, output: 'conflict' }), /409/);
  assert.equal(app.broker.get(peer, input.id).events.filter(event => event.type === 'tool_result').length, 1);
  while (app.broker.get(peer, input.id).status === 'running') await app.broker.events(peer, input.id, app.broker.get(peer, input.id).events.length);
  assert.equal(resumed, 1);
});

test('A successful skill model hook receipt belongs to one durable Claude conversation', { timeout: 10000 }, async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-model-hook-once-'));
  const activation = randomUUID(), key = 'c'.repeat(64), observed: number[] = [];
  const run: Engine = async context => {
    const saved = context.session.claudeModelHooks?.completed ?? [];
    observed.push(saved.length);
    await context.completeModelHook!(activation, key);
    await context.completeModelHook!(activation, key);
  };
  const engines: Engines = { claude: { models: ['fixture'], run } };
  let app = await Application.open(root, [peer], engines);
  t.after(async () => { await app.close(); await rm(root, { recursive: true, force: true }); });
  async function submit(input: TaskInput) {
    await app.dispatch(peer.id, 'submit', input);
    let after = 0, status = 'running';
    while (status === 'running') {
      const page = await app.broker.events(peer, input.id, after);
      after += page.events.length;
      status = page.status;
    }
    assert.equal(status, 'completed');
  }
  const first = task('claude');
  await submit(first);
  await app.close();
  app = await Application.open(root, [peer], engines);
  await submit({ ...first, id: randomUUID() });
  await submit(task('claude'));
  assert.deepEqual(observed, [0, 1, 0]);
});

test('one ASAS route keeps native sessions separate by authenticated device, conversation and model', { timeout: 10000 }, async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-session-isolation-'));
  const observations = new Map<string, { resumed?: string; native: string; model: string }>();
  const run: Engine = async context => {
    const resumed = context.session.nativeSessionId;
    const native = resumed ?? randomUUID();
    observations.set(context.input.id, { resumed, native, model: context.input.model });
    await context.checkpoint(native);
    await context.text(context.input.prompt);
  };
  const engines: Engines = { codex: { models: ['codex-one', 'codex-two'], run }, claude: { models: ['claude-one', 'claude-two'], run } };
  const [f, h, i] = ['c', 'd', 'e'].map(key => 'novovm-mldsa65:' + key.repeat(64));
  const request = (node: string, engine: TaskInput['engine'], model: string): TaskInput => ({
    ...task(engine), workerNodeId: node, model, prompt: randomUUID(),
  });
  const sessions = [
    request(f, 'codex', 'codex-one'), request(f, 'codex', 'codex-two'),
    request(h, 'codex', 'codex-one'), request(i, 'claude', 'claude-one'),
  ];
  let app = await Application.open(root, [peer], engines);
  t.after(async () => { await app.close(); await rm(root, { recursive: true, force: true }); });
  const submit = (input: TaskInput) => app.dispatch(peer.id, 'submit', input, input.workerNodeId);
  const verify = async (input: TaskInput) => {
    let after = 0, status = 'running';
    const text: string[] = [];
    while (status === 'running') {
      const page = await app.broker.events({ ...peer, nodeId: input.workerNodeId }, input.id, after);
      text.push(...page.events.filter(event => event.type === 'text').map(event => event.text!));
      status = page.status; after += page.events.length;
    }
    assert.equal(status, 'completed');
    assert.deepEqual(text, [input.prompt]);
  };
  await Promise.all(sessions.map(submit));
  await Promise.all(sessions.map(verify));
  assert.equal(new Set(sessions.map(input => observations.get(input.id)?.native)).size, sessions.length);
  const [first, second, , claude] = sessions;
  assert.equal(observations.get(first.id)?.resumed, undefined);
  assert.equal(app.health().claudeSessionModelSelection, 1);
  await assert.rejects(submit({ ...request(f, 'claude', 'claude-two'), sessionId: claude.sessionId }), /403 session binding mismatch/);
  await assert.rejects(submit({ ...request(i, 'claude', 'unauthorized'), sessionId: claude.sessionId }), /not authorized/);
  const switched = { ...request(i, 'claude', 'claude-two'), sessionId: claude.sessionId };
  await submit(switched);
  await verify(switched);
  const claudeNative = observations.get(claude.id)?.native;
  assert.deepEqual(observations.get(switched.id), { native: claudeNative, resumed: claudeNative, model: 'claude-two' });
  await assert.rejects(submit({ ...switched, model: 'claude-one' }), /task identity reused with different input/);
  await assert.rejects(submit({ ...request(h, first.engine, first.model), sessionId: first.sessionId }), /403 session binding mismatch/);
  await assert.rejects(submit({ ...request(f, second.engine, second.model), sessionId: first.sessionId }), /403 session binding mismatch/);
  for (const operation of ['events', 'result', 'cancel']) {
    await assert.rejects(app.dispatch(peer.id, operation, { taskId: first.id }, h), /404 task not found/);
  }
  await app.close();
  app = await Application.open(root, [peer], engines);
  await verify(claude);
  await verify(switched);
  const followups = sessions.map(input => ({ ...input, id: randomUUID(), prompt: randomUUID() }));
  await Promise.all(followups.map(submit));
  await Promise.all(followups.map(verify));
  for (const [index, input] of followups.entries()) {
    const original = observations.get(sessions[index].id)!;
    assert.deepEqual(observations.get(input.id), { ...original, resumed: original.native });
  }
});

test('native UCA device can open another folder without crossing session or task boundaries', { timeout:10000 }, async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-uca-folder-'));
  const node = 'novovm-mldsa65:' + '1'.repeat(64), other = 'novovm-mldsa65:' + '2'.repeat(64);
  const grant = { ...peer, projects: [] };
  const app = await Application.open(root, [grant], { claude: { models: ['fixture'], run: async () => {} } });
  t.after(async () => { await app.close(); await rm(root, { recursive: true, force: true }); });
  const first = { ...task('claude'), workerNodeId: node };
  const second = { ...task('claude'), workerNodeId: node, projectId: 'c'.repeat(64) };
  await assert.rejects(app.dispatch('B','submit', first), /403/);
  await assert.rejects(app.dispatch('unknown','submit', first, node, true), /403/);
  await assert.rejects(app.dispatch('B','submit', first, other, true), /403/);
  await assert.rejects(app.dispatch('B','submit', { ...first, ucaAuthenticated:true }, node), /403/);
  const finished = new Promise<void>(resolve => {
    const observe = () => {
      if (app.broker.get({ ...grant, nodeId:node, ucaAuthenticated:true },first.id).status !== 'completed') return;
      app.broker.off(first.id, observe);
      app.broker.once(first.id, () => resolve()); // meter and session released
    };
    app.broker.on(first.id, observe);
  });
  await app.dispatch('B','submit', first, node, true);
  await finished;
  await assert.rejects(app.dispatch('B','submit', { ...second, sessionId:first.sessionId }, node, true), /session binding/);
  await app.dispatch('B','submit', second, node, true);
  await assert.rejects(app.dispatch('B','events', { taskId:second.id, after:0 }, other, true), /404/);
  await assert.rejects(app.dispatch('B','submit', { ...second, projectId:first.projectId }, node, true), /identity reused/);
  for (const input of [first,second]) {
    let after=0, status='running';
    while (status==='running') {
      const page=await app.broker.events({ ...grant, nodeId:node, ucaAuthenticated:true },input.id,after,250);
      status=page.status; after+=page.events.length;
    }
    assert.equal(status,'completed');
  }
});

test('Connection-only grants require UCA and cannot start inference or access tasks', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-connection-'));
  const node = 'novovm-mldsa65:' + '1'.repeat(64);
  const app = await Application.open(root, [{ ...peer, connectionOnly: true }], {
    claude: { models: ['fixture'], run: async () => { throw Error('unexpected inference'); } }
  });
  t.after(async () => { await app.close(); await rm(root, { recursive: true, force: true }); });
  await app.dispatch(peer.id, 'capabilities', {}, node, true);
  await assert.rejects(app.dispatch(peer.id, 'capabilities', {}, node), /connection-only/);
  await assert.rejects(app.dispatch(peer.id, 'capabilities', { claudeSelection: {} }, node, true), /connection-only/);
  for (const operation of ['submit', 'events', 'result', 'cancel', 'claude_input'])
    await assert.rejects(app.dispatch(peer.id, operation, {}, node, true), /connection-only/);
});
