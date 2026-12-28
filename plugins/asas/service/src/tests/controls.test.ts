import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { setTimeout as delay } from 'node:timers/promises';
import { claudeDisplayCache, modelSettingsForCatalog, cachedControls, readClaudeControls, readCodexControls, isolatedClaudeOptions } from '../controls';
import { claudeTaskControls, claudeEngine } from '../claude';
import { Application } from '../application';
import { TaskInput, EngineControls, CLAUDE_ATTACHMENT_BYTES } from '../protocol';
import { nativeLifecyclePrefix, projectLifecycleHooks } from '../claude-native-hooks';
import { SubagentEvents } from '../claude-subagents';
import { modelHookPrefix, nativeModelHooks, readModelHooks, takeSkillModelHookUpdate } from '../claude-model-hooks';

test('Claude catalog never requests account metadata or assigns a device plan', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-plan-'));
  const peer = { id:'B', projects:['a'.repeat(64)], tokenSha256:'b'.repeat(64) };
  let accountCalls = 0;
  const stream = {
    accountInfo: async () => { accountCalls++; return { subscriptionType: 'pro' }; },
    supportedModels: async () => [], setModel: async () => {}, setPermissionMode: async () => undefined,
  };
  const controls = async () => ({ ...await readClaudeControls(stream, []), claudePlan: 'Ultra' as const });
  const app = await Application.open(root,[peer],{claude:{models:['fixture'],controls,run:async()=>{throw Error('no inference')}}});
  try {
    const response = await app.dispatch('B','capabilities',{claudePlan:'Max'}) as any;
    assert.equal(accountCalls, 0);
    assert.equal(response.engines.claude.acodePlanSource, 'asas');
    assert.ok(!('claudePlan' in response.engines.claude));
    assert.ok(!('claudePlan' in response.engines.claude.controls));
    const device = await app.dispatch('B','capabilities',{claudePlan:'Max'},'novovm-mldsa65:'+'a'.repeat(64)) as any;
    assert.equal(device.engines.claude.claudePlan,'Ultra');
    assert.equal(device.engines.claude.acodePlanSource,'asas');
    assert.equal(device.acodeActivity.verifiedUltra,false);
    assert.equal(accountCalls,0);
  } finally { await app.close(); await rm(root,{recursive:true,force:true}); }
});

test('Claude settings probes share only the same catalog and options, retrying failures', async () => {
  const snapshot = () => EngineControls.parse({version:1, models:{one:{efforts:['high'],permissionModes:[]}}});
  let controls = snapshot(), calls = 0;
  const read = modelSettingsForCatalog(async () => controls, async (_dir, _exe, model, effort, ultra) => {
    calls++;
    if (ultra) throw Error('unavailable');
    return {model, resolvedModel:model, effort:effort ?? null};
  });
  const same = () => read('.', undefined, 'one');
  await Promise.all([same(), same()]);
  await same();
  assert.equal(calls, 1);
  await read('.', undefined, 'one', 'high');
  for (let i=0; i<2; i++) await assert.rejects(read('.', undefined, 'one', undefined, true), /unavailable/);
  assert.equal(calls, 4);
  controls = snapshot();
  await same();
  assert.equal(calls, 5);
  await assert.rejects(read('.', undefined, 'missing'), /no longer offered/);
});

const input = (): TaskInput => ({ id: randomUUID(), sessionId: randomUUID(), projectId: 'a'.repeat(64),
  engine: 'claude', model: 'fixture', mode: 'develop', prompt: 'Protocol fixture, no model inference' });
test('Claude runs a model hook only for the admitted tool input matching its condition', async () => {
  const definitions = readModelHooks(modelHookPrefix + JSON.stringify([{ event: 'PreToolUse', type: 'prompt', prompt: 'Review this change',
    matcher: 'Bash', if: 'Bash(node --test*)', timeout: 2, onFailure: 'continue' }]));
  const signal = new AbortController().signal;
  let queries = 0;
  const hook = nativeModelHooks(definitions, { query: () => { queries++; throw Error('Fixture excludes inference'); },
    cwd: 'unused', session: 'model-hook', model: 'fixture', readTools: new Set(), signal,
    allowProjectRead: () => false, mcp: () => ({}), report: async () => {}, usage: async () => {} },
    event => event.hook_event_name === 'PreToolUse' && event.tool_name === 'mcp__project__command_run')!.PreToolUse![0].hooks[0];
  const check = (tool_name: string, args: string[]) => hook({ hook_event_name: 'PreToolUse', tool_name,
    tool_input: { command: 'node', args }, tool_use_id: 'call', session_id: 'model-hook', cwd: '', transcript_path: '' }, 'call', { signal });
  await check('mcp__project__command_run', ['--version']);
  await check('mcp__unauthorized__command_run', ['--test']);
  assert.equal(queries, 0);
  await check('mcp__project__command_run', ['--test', 'project.test.js']);
  assert.equal(queries, 1);
});
test('An admitted skill can install a model hook this turn and consume it only after success', async () => {
  const definitions = readModelHooks();
  const key = 'b'.repeat(64);
  const controller = new AbortController(), completed = new Set<string>();
  const events = new Set(['PostToolUse'] as const);
  let evaluations = 0;
  let release: () => void = () => {};
  let running: () => void = () => {};
  const started = new Promise<void>(resolve => { running = resolve; });
  const wait = new Promise<void>(resolve => { release = resolve; });
  const query = (() => {
    if (++evaluations === 1) throw Error('first evaluation failed');
    return Object.assign((async function* () {
      running();
      await wait;
      yield { type: 'result', subtype: 'success', is_error: false, structured_output: { ok: true },
        usage: { input_tokens: 0, output_tokens: 0 }, modelUsage: {} };
    })(), { close() {} });
  }) as unknown as Parameters<typeof nativeModelHooks>[1]['query'];
  const hooks = nativeModelHooks(definitions, { query, cwd: 'unused', session: 'skill', model: 'fixture', readTools: new Set(),
    signal: controller.signal, allowProjectRead: () => false, mcp: () => ({}), report: async () => {}, usage: async () => {},
    once: { has: id => completed.has(id), complete: async id => { completed.add(id); } } }, () => true, events)!;
  const run = () => hooks.PostToolUse![0].hooks[0]({ hook_event_name: 'PostToolUse', tool_name: 'mcp__project__file_read',
    tool_input: { path: 'fixture.txt' }, tool_response: 'fixture', tool_use_id: 'call', session_id: 'skill', cwd: '', transcript_path: '' },
    'call', { signal: controller.signal });
  await run();
  assert.equal(evaluations, 0);
  const definition = { event: 'PostToolUse', type: 'prompt', prompt: 'Review the project read', matcher: 'Read', timeout: 5, onFailure: 'continue', once: key };
  const makeResult = (skillModelHooks: unknown) => ({ ok: true, output: JSON.stringify({ contents: 'skill contents', skillModelHooks }) });
  assert.throws(() => takeSkillModelHookUpdate(makeResult([{ ...definition, event: 'Stop' }]), definitions, events), /outside the admitted/);
  const result = takeSkillModelHookUpdate(makeResult([definition]), definitions, events);
  assert.deepEqual(JSON.parse(result.output), { contents: 'skill contents' });
  await run();
  assert.equal(completed.size, 0);
  const second = run();
  await started;
  try { await run(); assert.equal(evaluations, 2); }
  finally { release(); }
  await second;
  await run();
  assert.deepEqual([...completed], [key]);
  assert.equal(evaluations, 2);
});
test('Claude subagent events bind progress and final output to the actual Agent call', async () => {
  const projected: unknown[] = [];
  const tracker = new SubagentEvents(async value => { projected.push(value); });
  const feed = (fixture: unknown) => tracker.receive(fixture as Parameters<SubagentEvents['receive']>[0]);
  await feed({ type: 'assistant', parent_tool_use_id: null, message: { content: [
    { type: 'tool_use', id: 'agent-call', name: 'Agent', input: { subagent_type: 'research', description: 'Review project' } },
    { type: 'tool_use', id: 'ordinary-tool', name: 'Read', input: {} },
  ] } });
  await feed({ type: 'system', subtype: 'task_started', task_id: 'native-task', tool_use_id: 'agent-call' });
  await feed({ type: 'system', subtype: 'task_progress', task_id: 'native-task', last_tool_name: 'Read', summary: 'Reading fixtures',
    usage: { total_tokens: 12, tool_uses: 1, duration_ms: 25 } });
  await feed({ type: 'system', subtype: 'task_notification', task_id: 'other-task', status: 'completed', summary: 'Unrelated' });
  await feed({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'agent-call' }] },
    tool_use_result: { status: 'completed', agentId: 'native-task', content: [{ type: 'text', text: 'Actual agent result' }],
      totalToolUseCount: 1, totalDurationMs: 29, totalTokens: 18 } });
  await feed({ type: 'system', subtype: 'task_notification', task_id: 'native-task', status: 'completed', summary: 'Finished project review',
    output_file: 'C:/engine/private/transcript', usage: { total_tokens: 1, tool_uses: 0, duration_ms: 1 } });
  assert.deepEqual(projected, [
    { id: 'agent-call', status: 'running', name: 'research', description: 'Review project' },
    { id: 'agent-call', status: 'running', tokens: 12, toolUses: 1, durationMs: 25, lastTool: 'Read', progressSummary: 'Reading fixtures' },
    { id: 'agent-call', status: 'completed', result: 'Actual agent result', toolUses: 1, durationMs: 29, tokens: 18 },
    { id: 'agent-call', status: 'completed', result: 'Actual agent result', completionSummary: 'Finished project review' },
  ]);
  projected.length = 0;
  await feed({ type: 'assistant', parent_tool_use_id: null, message: { content: [
    { type: 'tool_use', id: 'search-agent', name: 'Agent', input: {} },
    { type: 'tool_use', id: 'review-agent', name: 'Agent', input: {} },
  ] } });
  const batch = { type: 'user', message: { content: [
    { type: 'tool_result', tool_use_id: 'search-agent', content: [{ type: 'text', text: 'Search report' }] },
    { type: 'tool_result', tool_use_id: 'review-agent', content: 'Review report' },
    { type: 'tool_result', tool_use_id: 'ordinary-tool', content: 'Ordinary file output' },
  ] } };
  await feed(batch);
  await feed(batch);
  await feed({ type: 'system', subtype: 'task_notification', task_id: 'search-task', tool_use_id: 'search-agent',
    status: 'completed', summary: 'Short summary', usage: { total_tokens: 30, tool_uses: 2, duration_ms: 60 } });
  assert.deepEqual(projected.slice(2), [
    { id: 'search-agent', status: 'completed', result: 'Search report' },
    { id: 'review-agent', status: 'completed', result: 'Review report' },
    { id: 'search-agent', status: 'completed', result: 'Search report', completionSummary: 'Short summary', toolUses: 2, durationMs: 60, tokens: 30 },
  ]);
  projected.length = 0;
  await feed({ type: 'assistant', parent_tool_use_id: null, message: { content: [
    { type: 'tool_use', id: 'pending-agent', name: 'Agent', input: {} },
  ] } });
  await feed({ type: 'system', subtype: 'task_started', task_id: 'pending-task', tool_use_id: 'pending-agent', is_backgrounded: true });
  await feed({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'pending-agent', content: 'Agent started' }] },
    tool_use_result: { status: 'async_launched' } });
  await feed({ type: 'system', subtype: 'task_notification', task_id: 'pending-task', tool_use_id: 'review-agent',
    status: 'completed', summary: 'Wrong child' });
  assert.equal(projected.length, 1);
  await feed({ type: 'system', subtype: 'task_notification', task_id: 'pending-task', status: 'completed', summary: 'Actual completion' });
  assert.deepEqual(projected.at(-1), { id: 'pending-agent', status: 'completed', result: 'Actual completion', completionSummary: 'Actual completion' });
});
test('Claude lifecycle bridge can block project config reload and preserves managed policy', async () => {
  const token = 'a'.repeat(64);
  const task = { ...input(), toolContract: { version: 1 as const, tools: ['ide_execute' as const] },
    context: nativeLifecyclePrefix + JSON.stringify({ token, events: ['ConfigChange', 'PostToolBatch'] }) };
  const captured: unknown[] = [];
  const hooks = projectLifecycleHooks(task, async (_tool, args) => {
    captured.push(args);
    return { callId: randomUUID(), ok: true, output: JSON.stringify({ blocked: true, reason: 'fixture decision' }) };
  }, async () => {});
  const base = { session_id: task.sessionId, cwd: 'C:/engine/private', transcript_path: 'C:/engine/private/transcript' };
  const signal = new AbortController().signal;
  const config = hooks.ConfigChange![0].hooks[0];
  const reload = (source: 'project_settings' | 'policy_settings') => config({
    ...base, hook_event_name: 'ConfigChange', source, file_path: 'C:/engine/private/settings.json',
  }, undefined, { signal });
  assert.deepEqual(await reload('project_settings'), { decision: 'block', reason: 'fixture decision' });
  assert.deepEqual(await reload('policy_settings'), {});
  assert.deepEqual(captured[0], { request: { tool: 'project_native_lifecycle_v1', token, event: 'ConfigChange',
    selector: 'project_settings', data: { source: 'project_settings' } } });
});
test('Claude lifecycle preserves elicitation refusal and scopes skill and display hook output', async () => {
  const task = { ...input(), toolContract: { version: 1 as const, tools: ['ide_execute' as const] },
    context: nativeLifecyclePrefix + JSON.stringify({ token: 'a'.repeat(64), events: ['PreSkillShellCommand', 'MessageDisplay', 'ElicitationResult'] }) };
  const base = { session_id: task.sessionId, cwd: 'C:/engine/private', transcript_path: 'C:/engine/private/transcript' };
  const call = { signal: new AbortController().signal };
  const received: Array<Record<string, unknown>> = [];
  const hooks = projectLifecycleHooks(task, async (_name, args) => {
    const request = (args as { request: Record<string, unknown> }).request;
    received.push(request);
    const output = request.event === 'PreSkillShellCommand' ? { blocked: true, reason: 'Skill hook decision' }
      : request.event === 'MessageDisplay' ? { displayContent: '' } : { elicitation: { action: 'accept', content: { value: 'replacement' } } };
    return { callId: randomUUID(), ok: true, output: JSON.stringify(output) };
  }, async () => {});
  assert.deepEqual(await hooks.PreSkillShellCommand![0].hooks[0]({
    ...base, hook_event_name: 'PreSkillShellCommand', tool_name: 'PowerShell', tool_input: { command: 'Get-Date' },
    tool_use_id: 'read-clock', command_name: 'clock', invoked_by: 'user',
  }, undefined, call), { hookSpecificOutput: { hookEventName: 'PreSkillShellCommand', permissionDecision: 'deny', permissionDecisionReason: 'Skill hook decision' } });
  assert.equal(received[0].selector, 'PowerShell');
  assert.deepEqual(received[0].data, { tool_name: 'PowerShell', command: 'Get-Date', tool_use_id: 'read-clock', command_name: 'clock', invoked_by: 'user' });
  const display = hooks.MessageDisplay![0].hooks[0];
  const message = { ...base, hook_event_name: 'MessageDisplay' as const, delta: 'Original', index: 0, final: true, message_id: 'msg', turn_id: 'turn' };
  assert.deepEqual(await display(message, undefined, call), { hookSpecificOutput: { hookEventName: 'MessageDisplay', displayContent: '' } });
  assert.deepEqual(await display({ ...message, agent_id: 'child' }, undefined, call), {});
  const elicitation = hooks.ElicitationResult![0].hooks[0];
  const answer = { ...base, hook_event_name: 'ElicitationResult' as const, mcp_server_name: 'fixture' };
  assert.deepEqual(await elicitation({ ...answer, action: 'decline' }, undefined, call), {});
  assert.deepEqual(await elicitation({ ...answer, action: 'accept', content: { value: 'original' } }, undefined, call),
    { hookSpecificOutput: { hookEventName: 'ElicitationResult', action: 'accept', content: { value: 'replacement' } } });
});
test('Claude uses the target model selector and returns native expansion context', async () => {
  const task = { ...input(), toolContract: { version: 1 as const, tools: ['ide_execute' as const] },
    context: nativeLifecyclePrefix + JSON.stringify({ token: 'a'.repeat(64), events: ['PreModelSwitch', 'PostModelSwitch', 'UserPromptExpansion'] }) };
  const captured: Array<Record<string, unknown>> = [];
  const hooks = projectLifecycleHooks(task, async (_tool, args) => {
    captured.push((args as { request: Record<string, unknown> }).request);
    return { callId: randomUUID(), ok: true, output: JSON.stringify(captured.at(-1)?.event === 'PreModelSwitch'
      ? { blocked: true, reason: 'Keep the current model' } : { context: 'Use the project review checklist' }) };
  }, async () => {});
  const base = { session_id: task.sessionId, cwd: 'C:/engine/private', transcript_path: 'C:/engine/private/transcript' };
  const call = { signal: new AbortController().signal };
  const change = { ...base, from_model: 'claude-sonnet-5', to_model: 'claude-opus-5', requested_model: 'opus',
    context_tokens: 0, prompt_cache_warm: false, cache_ttl: '5m' as const, estimated_cache_write_usd: 0, pricing: 'default' as const };
  assert.deepEqual(await hooks.PreModelSwitch![0].hooks[0]({ ...change, hook_event_name: 'PreModelSwitch', source: 'sdk' }, undefined, call),
    { decision: 'block', reason: 'Keep the current model' });
  assert.deepEqual(await hooks.PostModelSwitch![0].hooks[0]({ ...change, hook_event_name: 'PostModelSwitch', source: 'resume' }, undefined, call),
    { hookSpecificOutput: { hookEventName: 'PostModelSwitch', additionalContext: 'Use the project review checklist' } });
  assert.deepEqual(await hooks.UserPromptExpansion![0].hooks[0]({ ...base, hook_event_name: 'UserPromptExpansion', expansion_type: 'mcp_prompt',
    command_name: 'project:review', command_args: 'layout', prompt: 'Review the layout' }, undefined, call),
    { hookSpecificOutput: { hookEventName: 'UserPromptExpansion', additionalContext: 'Use the project review checklist' } });
  assert.deepEqual(captured.map(event => event.selector), ['claude-opus-5', 'claude-opus-5', 'project:review']);
  assert.deepEqual(captured[0].data, { from_model: 'claude-sonnet-5', to_model: 'claude-opus-5', requested_model: 'opus', source: 'sdk' });
});
test('unavailable project authorization denies native injected skill commands', async () => {
  const task = { ...input(), toolContract: { version: 1 as const, tools: ['ide_execute' as const] },
    context: nativeLifecyclePrefix + JSON.stringify({ token: 'a'.repeat(64), events: ['PreSkillShellCommand', 'SubagentStart'] }) };
  const base = { session_id: task.sessionId, cwd: 'C:/engine/private', transcript_path: 'C:/engine/private/transcript' };
  const command = { ...base, hook_event_name: 'PreSkillShellCommand' as const, tool_name: 'PowerShell' as const,
    tool_input: { command: 'Get-Date' }, tool_use_id: 'read-clock', command_name: 'clock', invoked_by: 'user' as const };
  const call = { signal: new AbortController().signal };
  for (const source of [async () => { throw Error('Worker disconnected'); },
    async () => ({ callId: randomUUID(), ok: false, output: '' }),
    async () => ({ callId: randomUUID(), ok: true, output: 'not a hook result' })]) {
    const notices: string[] = [];
    const hooks = projectLifecycleHooks(task, source, async text => { notices.push(text); });
    const [skill] = hooks.PreSkillShellCommand!;
    assert.equal(skill.onFailure, 'block');
    assert.deepEqual(await skill.hooks[0](command, undefined, call), { hookSpecificOutput: {
      hookEventName: 'PreSkillShellCommand', permissionDecision: 'deny',
      permissionDecisionReason: 'The project could not verify this skill command',
    } });
    assert.deepEqual(await hooks.SubagentStart![0].hooks[0]({ ...base, hook_event_name: 'SubagentStart',
      agent_id: 'child', agent_type: 'project' }, undefined, call), {});
    assert.match(notices.join(''), /SubagentStart/);
  }
});
test('native model controls preserve allowlists and expose only confirmed Accept edits and supported Auto', async () => {
  const requests: string[] = [];
  let selected: string | undefined;
  const controls = await readClaudeControls({ supportedModels: async () => [
    { value: 'alias', resolvedModel: 'fixture', displayName: 'Fixture', description: 'Official model name', supportsEffort: true,
      supportedEffortLevels: ['low', 'xhigh'], supportsAutoMode: true },
    { value: 'blocked', displayName: '', description: '', supportsAutoMode: true },
    { value: 'downgraded', displayName: '', description: '', supportsAutoMode: true },
    { value: 'not-granted', displayName: '', description: '', supportsEffort: true, supportedEffortLevels: ['max'] },
  ], setModel: async model => { selected = model; requests.push(model!); }, setPermissionMode: async mode => {
    if (mode !== 'default' && selected === 'blocked') throw Error('Native account restriction');
    if (mode !== 'default' && selected === 'downgraded') return { mode: 'default' };
    requests.push(mode);
    return { mode };
  } }, ['fixture', 'blocked', 'downgraded', 'unknown']);
  assert.deepEqual(controls.models.fixture, { efforts: ['low', 'xhigh'], permissionModes: ['default', 'acceptEdits', 'auto'] });
  assert.deepEqual(controls.models.blocked, { efforts: [], permissionModes: ['default'] });
  assert.deepEqual(controls.models.downgraded, { efforts: [], permissionModes: ['default'] });
  assert.equal(controls.models.unknown, undefined); assert.equal(controls.models['not-granted'], undefined);
  assert.deepEqual(controls.catalog, [
    { id: 'fixture', label: 'Fixture', description: 'Official model name' },
    { id: 'blocked', label: 'blocked', description: '' },
    { id: 'downgraded', label: 'downgraded', description: '' },
  ]);
  assert.deepEqual(requests.filter(item => ['fixture','blocked','downgraded'].includes(item)), ['fixture','blocked','downgraded']);
  assert.equal(requests.at(-1), 'default');
});
test('controls coalesce concurrent native initialization and reject malformed metadata', async () => {
  let calls = 0; const get = cachedControls(async () => { calls++; return { version: 1, models: {} }; });
  assert.equal(get.snapshot!(), undefined);
  assert.equal(get.snapshot!(), undefined);
  assert.equal(calls, 0);
  await Promise.all([get(), get(), get()]); await get(); assert.equal(calls, 1);
  assert.deepEqual(get.snapshot!(), { version: 1, models: {} });
  assert.throws(() => EngineControls.parse({ version: 1, models: { fixture: { efforts: ['low'], defaultEffort: 'high', permissionModes: ['default'] } } }));
  assert.equal(TaskInput.safeParse({ ...input(), enginePermissionMode: 'bypassPermissions' }).success, false);
});
test('authenticated directory returns the allowlist while native engine controls are pending', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-control-directory-'));
  const peer = { id: 'B', tokenSha256: 'b'.repeat(64), projects: ['a'.repeat(64)] };
  const verified: EngineControls = { version: 1, models: { fixture: { efforts: ['high'], permissionModes: ['default'] } } };
  let finish!: (value: EngineControls) => void;
  const held = new Promise<EngineControls>(resolve => { finish = resolve; });
  const controls = cachedControls(() => held);
  const app = await Application.open(root, [peer], { codex: { models: ['fixture'], controls, run: async () => {} } });
  try {
    const cold = app.dispatch('B', 'capabilities', {}) as Promise<{ engines: Record<string, { models: string[]; controls?: EngineControls }> }>;
    const ready = await Promise.race([cold, delay(500, undefined, { ref: false })]);
    assert.deepEqual(ready?.engines.codex, { models: ['fixture'], inferenceVerified: false });
    finish(verified);
    await controls();
    const warm = await app.dispatch('B', 'capabilities', {}) as { engines: Record<string, { controls?: EngineControls }> };
    assert.deepEqual(warm.engines.codex.controls, verified);
  } finally { finish(verified); await app.close(); await rm(root, { recursive: true, force: true }); }
});
test('Codex high stays available when app-server metadata refresh fails', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-codex-admission-'));
  const catalog = path.join(root, 'catalog.json');
  await writeFile(catalog, JSON.stringify({ models: [{ slug: 'fixture',
    supported_reasoning_levels: [{ effort: 'high' }], default_reasoning_level: 'high' }] }));
  const peer = { id: 'B', tokenSha256: 'b'.repeat(64), projects: ['a'.repeat(64)] };
  const request = { ...input(), engine: 'codex' as const, reasoningEffort: 'high' as const };
  const controls = cachedControls(async () => { throw Error('app-server metadata temporarily unavailable'); });
  await controls();
  const admissionControls = () => readCodexControls(catalog, ['fixture']);
  const withoutCatalogAdmission = await Application.open(root, [peer], { codex: { models: ['fixture'], controls, run: async () => {} } });
  try {
    await assert.rejects(withoutCatalogAdmission.broker.submit(peer, request), /requested engine control is unavailable/);
  } finally { await withoutCatalogAdmission.close(); }
  const app = await Application.open(root, [peer], { codex: { models: ['fixture'], controls, admissionControls, run: async () => {} } });
  try {
    const reply = await app.dispatch('B', 'capabilities', {}) as { engines: Record<string, { controls?: EngineControls }> };
    assert.deepEqual(reply.engines.codex.controls?.models.fixture.efforts, ['high']);
    await assert.rejects(app.broker.submit(peer, { ...request, reasoningEffort: 'ultra' }), /unavailable/);
    await assert.rejects(app.broker.submit(peer, { ...request, enginePermissionMode: 'auto' }), /unavailable/);
    await assert.rejects(app.broker.submit(peer, { ...request, enginePermissionMode: 'acceptEdits' }), /unavailable/);
    const accepted = await app.broker.submit(peer, request);
    assert.equal(accepted.reasoningEffort, 'high');
    let cursor = 0;
    for (;;) {
      const batch = await app.broker.events(peer, accepted.id, cursor);
      cursor += batch.events.length;
      if (batch.status !== 'running') { assert.equal(batch.status, 'completed'); break; }
    }
  } finally { await app.close(); await rm(root, { recursive: true, force: true }); }
});
test('Ultracode enables Workflow for Claude only and keeps project tool approval', async () => {
  const task = TaskInput.parse({ ...input(), ultracode: true });
  assert.equal(TaskInput.safeParse({ ...task, engine: 'codex' }).success, false);
  assert.equal(TaskInput.safeParse({ ...task, ultracode: 'yes' }).success, false);
  const on = claudeTaskControls(task);
  assert.ok(Array.isArray(on.tools) && on.tools.includes('Workflow'));
  const off = claudeTaskControls(input());
  assert.ok(Array.isArray(off.tools) && !off.tools.includes('Workflow'));
  assert.equal((await on.canUseTool!('Bash', {}, { signal: new AbortController().signal, toolUseID:'x', requestId:'x' }))?.behavior, 'deny');
  assert.deepEqual(claudeTaskControls({ ...task, enginePermissionMode:'auto' }).allowedTools, []);
});
test('Claude Auto does not preapprove MCP or override a classifier denial; local tools and hooks stay disabled', async () => {
  const task = { ...input(), reasoningEffort: 'xhigh' as const, enginePermissionMode: 'auto' as const };
  const options = claudeTaskControls(task);
  assert.equal(options.effort, 'xhigh'); assert.deepEqual(options.allowedTools, []);
  assert.equal((await options.canUseTool!('mcp__project__command_run', {}, { signal: new AbortController().signal, toolUseID: 'fixture', requestId: 'fixture' }))?.behavior, 'deny');
  assert.deepEqual(isolatedClaudeOptions('/private/isolated'), { cwd: '/private/isolated', tools: [], settingSources: [],
    strictMcpConfig: true, settings: { disableAllHooks: true }, managedSettings: { disableSkillShellExecution: true } });
  assert.equal(claudeTaskControls({ ...input(), mode: 'plan' }).permissionMode, 'plan');
  assert.throws(() => claudeTaskControls({ ...task, mode: 'plan' }));
});
test('Claude approves only negotiated project MCP tools available in the active mode', async () => {
  const task: TaskInput = { ...input(), mode: 'plan', toolContract: { version: 1, tools: ['file_read', 'file_patch', 'command_run'] } };
  const options = claudeTaskControls(task);
  const call = { signal: new AbortController().signal, toolUseID: 'fixture', requestId: 'fixture' };
  assert.deepEqual(options.allowedTools, ['mcp__project__file_read']);
  assert.equal((await options.canUseTool!('mcp__project__file_read', {}, call))?.behavior, 'allow');
  for (const name of ['mcp__project__file_patch', 'mcp__project__command_run', 'mcp__project__text_search', 'mcp__host__file_read', 'mcp__acode__file_read']) {
    assert.equal((await options.canUseTool!(name, {}, call))?.behavior, 'deny');
  }
  assert.deepEqual(claudeTaskControls({ ...task, mode: 'develop' }).allowedTools,
    ['mcp__project__file_read', 'mcp__project__file_patch', 'mcp__project__command_run']);
  const hook = options.hooks!.PreToolUse![0]!;
  assert.equal(hook.onFailure, 'block');
  const check = (tool_name: string) => hook.hooks[0]!({
    hook_event_name: 'PreToolUse', tool_name, tool_input: {}, tool_use_id: 'fixture',
    session_id: task.sessionId, transcript_path: '', cwd: '',
  }, 'fixture', { signal: call.signal });
  assert.deepEqual(await check('mcp__project__file_read'), {});
  assert.deepEqual(await check('mcp__project__command_run'), { hookSpecificOutput: {
    hookEventName: 'PreToolUse', permissionDecision: 'deny',
    permissionDecisionReason: 'Only negotiated project tools are available',
  } });
  const delegate = { description: 'Read project', prompt: 'Check the current project', subagent_type: 'project', run_in_background: false };
  assert.equal((await options.canUseTool!('Agent', delegate, call))?.behavior, 'allow');
  for (const extra of [{ run_in_background: true }, { model: 'opus' }, { mode: 'bypassPermissions' }, { subagent_type: 'general-purpose' }])
    assert.equal((await options.canUseTool!('Agent', { ...delegate, ...extra }, call))?.behavior, 'deny');
  assert.deepEqual(options.agents!['project']!.tools, ['mcp__project__file_read']);
  const nested = (tool_name: string, agent_type: string) => hook.hooks[0]!({
    hook_event_name: 'PreToolUse', tool_name, tool_input: delegate, tool_use_id: 'fixture',
    session_id: task.sessionId, transcript_path: '', cwd: '', agent_id: 'child-1', agent_type,
  }, 'fixture', { signal: call.signal });
  assert.deepEqual(await nested('mcp__project__file_read', 'project'), {});
  for (const [tool, agent] of [['Agent','project'], ['Bash','project'], ['mcp__project__file_read','another']])
    assert.deepEqual(await nested(tool!, agent!), await check('mcp__project__command_run'));
});
test('native Claude questions use the original project response in plan, development and Auto', async () => {
  const questions = [
    { question: 'What format?', header: 'Format', options: [{ label: 'Report', description: '' }, { label: 'List', description: '' }], multiSelect: false },
    { question: 'Include which?', header: 'Sections', options: [{ label: 'A, B', description: '' }, { label: 'C', description: '' }], multiSelect: true },
  ];
  const task: TaskInput = { ...input(), toolContract: { version: 1, tools: ['file_read', 'user_question'] } };
  const metadata = { signal: new AbortController().signal, toolUseID: 'question', requestId: 'question' };
  const router = async (name: string, args: unknown) => {
    assert.equal(name, 'user_question');
    assert.deepEqual(args, { questions });
    return { callId: randomUUID(), ok: true, output: JSON.stringify({ action: 'answer', answers: [
      { kind: 'text', text: 'Brief note' }, { kind: 'choice', indices: [0, 1] },
    ] }) };
  };
  for (const configuration of [task, { ...task, mode: 'plan' as const }, { ...task, enginePermissionMode: 'auto' as const }]) {
    const controls = claudeTaskControls(configuration, undefined, false, router);
    assert.ok(Array.isArray(controls.tools) && controls.tools.includes('AskUserQuestion'));
    assert.ok(!controls.allowedTools?.includes('AskUserQuestion'));
    assert.deepEqual(await controls.canUseTool!('AskUserQuestion', { questions }, metadata),
      { behavior: 'allow', updatedInput: { questions, answers: { 'What format?': 'Brief note', 'Include which?': ['A, B', 'C'] } } });
    assert.equal((await controls.canUseTool!('AskUserQuestion', { questions }, { ...metadata, agentID: 'child' }))?.behavior, 'deny');
  }
  assert.equal((await claudeTaskControls(input(), undefined, false, router).canUseTool!('AskUserQuestion', { questions }, metadata))?.behavior, 'deny');
  const cancelled = claudeTaskControls(task, undefined, false, async () => ({ callId: randomUUID(), ok: true, output: '{"action":"cancel"}' }));
  assert.equal((await cancelled.canUseTool!('AskUserQuestion', { questions }, metadata))?.behavior, 'deny');
});

test('Claude limits each custom agent to its negotiated tools and enforces the limits at dispatch', async () => {
  const name = 'project_reader', auditor = 'project_auditor';
  const task: TaskInput = { ...input(), engine: 'claude', mode: 'develop',
    toolContract: { version: 1, tools: ['file_read', 'file_patch', 'file_delete', 'text_search', 'command_run'] },
    claudeAgents: [
      { name, description: 'Review changes', prompt: 'Read the current file.', tools: ['file_read', 'text_search', 'ide_execute'], disallowedTools: ['text_search'] },
      { name: auditor, description: 'Audit changes', prompt: 'Look for regressions.', disallowedTools: ['file_patch', 'file_delete', 'command_run'] },
    ] };
  assert.deepEqual(TaskInput.parse(task).claudeAgents, task.claudeAgents);
  assert.equal(TaskInput.safeParse({ ...task, engine: 'codex' }).success, false);
  assert.equal(TaskInput.safeParse({ ...task, claudeAgents: [{ ...task.claudeAgents![0], tools: ['Bash'] }] }).success, false);
  const options = claudeTaskControls(task);
  assert.deepEqual(options.agents![name]!.tools, ['mcp__project__file_read']);
  assert.deepEqual(options.agents![auditor]!.tools, ['mcp__project__file_read', 'mcp__project__text_search']);
  const signal = new AbortController().signal;
  const common = { session_id: task.sessionId, transcript_path: '', cwd: '' };
  const call = { signal, toolUseID: 'fixture', requestId: 'fixture' };
  const beforeTool = (tool_name: string, agent_type?: string) => options.hooks!.PreToolUse![0]!.hooks[0]!({
    ...common, hook_event_name: 'PreToolUse', tool_use_id: 'fixture', tool_name, tool_input: {},
    ...(agent_type ? { agent_id: 'child', agent_type } : {}),
  }, 'fixture', { signal });
  assert.deepEqual(await beforeTool('mcp__project__file_patch'), {});
  assert.deepEqual(await beforeTool('mcp__project__file_read', name), {});
  for (const restricted of ['file_patch', 'file_delete', 'text_search', 'command_run', 'ide_execute']) {
    assert.deepEqual(await beforeTool('mcp__project__' + restricted, name), { hookSpecificOutput: {
      hookEventName: 'PreToolUse', permissionDecision: 'deny', permissionDecisionReason: 'Only negotiated project tools are available',
    } });
  }
  assert.equal((await options.canUseTool!('mcp__project__file_read', {}, { ...call, agentID: 'child' }))?.behavior, 'deny');
  await options.hooks!.SubagentStart![0]!.hooks[0]!({ ...common, hook_event_name: 'SubagentStart', agent_id: 'child', agent_type: name }, undefined, { signal });
  assert.equal((await options.canUseTool!('mcp__project__file_read', {}, { ...call, agentID: 'child' }))?.behavior, 'allow');
  assert.equal((await options.canUseTool!('mcp__project__file_patch', {}, { ...call, agentID: 'child' }))?.behavior, 'deny');
  assert.equal((await options.canUseTool!('mcp__project__file_patch', {}, call))?.behavior, 'allow');
  assert.throws(() => claudeTaskControls({ ...task, toolContract: { version: 1, tools: ['command_run'] } }), /has no tools available/);
});
test('Codex controls read only the pinned native catalog, not another model or provider preset', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-controls-')); const file = path.join(root, 'catalog.json');
  try {
    await writeFile(file, JSON.stringify({ models: [{ slug: 'fixture', supported_reasoning_levels: [{ effort: 'low' }, { effort: 'high' }, { effort: 'invented' }], default_reasoning_level: 'high' }] }));
    assert.deepEqual(await readCodexControls(file, ['fixture', 'unknown']), { version: 1, models: {
      fixture: { efforts: ['low', 'high'], defaultEffort: 'high', permissionModes: ['default'] } } });
    assert.equal((await readCodexControls(file, ['fixture'], 'low')).models.fixture.defaultEffort, 'low');
  } finally { await rm(root, { recursive: true, force: true }); }
});
test('Claude confirms Auto or Accept edits before releasing the prompt and rejects a downgraded mode', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-claude-gate-'));
  try {
    for (const [available, promptText, resumeDefault, mode] of [[true, 'Review the project', false, 'auto'], [true, '  /practice-status', false, 'auto'],
      [false, 'Review the project', false, 'auto'], [true, 'Review the project', true, 'auto'],
      [true, 'Edit the project', true, 'acceptEdits'], [false, 'Edit the project', true, 'acceptEdits']] as const) {
      const order: string[] = []; let closed = false;
      const interactive = mode === 'acceptEdits';
      const task = { ...input(), prompt: promptText, model: resumeDefault ? 'default' : 'fixture',
        ...(interactive ? { toolContract: { version: 1 as const, tools: ['file_read' as const, 'user_question' as const] } } : {}),
        reasoningEffort: 'high' as const, enginePermissionMode: mode };
      const nativeSessionId = resumeDefault ? 'original-native-session' : undefined;
      const run = claudeEngine(root, undefined, ({ prompt, options }) => {
        assert.equal(options.effort, 'high');
        assert.deepEqual(options.tools, interactive ? ['Agent', 'AskUserQuestion'] : ['Agent']);
        assert.equal(JSON.stringify(options.systemPrompt).includes('use AskUserQuestion before starting project operations'), interactive);
        assert.deepEqual(Object.keys(options.mcpServers ?? {}), ['project']);
        assert.doesNotMatch(JSON.stringify([options.systemPrompt, options.agents]), /acode/i);
        assert.match(JSON.stringify(options.systemPrompt), /mcp__project__/);
        assert.equal(options.resume, nativeSessionId);
        assert.equal(options.model, task.model);
        const stream = (async function* () {
          for await (const message of prompt) {
            assert.equal(message.message.content, promptText.startsWith('  /') ? 'Current user instruction:\n' + promptText : promptText);
            order.push('prompt');
          }
          yield { type: 'result', subtype: 'success', is_error: false, usage: { input_tokens: 0, output_tokens: 0 }, modelUsage: {} };
        })();
        return Object.assign(stream, {
          initializationResult: async () => { order.push('initialize'); return {}; },
          mcpServerStatus: async () => [{ name: 'project', status: 'connected' }],
          supportedModels: async () => [{ value: task.model, supportsEffort: true, supportedEffortLevels: ['high'] }],
          setPermissionMode: async (requested: string) => {
            assert.equal(requested, mode); order.push(mode);
            return { mode: available ? requested : 'default' };
          },
          close: () => { closed = true; },
        }) as any;
      });
      const work = run({ input: task, session: { id: task.sessionId, peerId: 'B', projectId: task.projectId, engine: 'claude', model: 'fixture', nativeSessionId },
        signal: new AbortController().signal, text: async () => {}, checkpoint: async () => {}, call: async () => { throw Error('No tool in SDK fixture'); } });
      if (available) { await work; assert.deepEqual(order, ['initialize', mode, 'prompt']); }
      else { await assert.rejects(work, /did not confirm/); assert.deepEqual(order, ['initialize', mode]); }
      assert.equal(closed, true);
    }
  } finally { await rm(root, { recursive: true, force: true }); }
});
test('Claude admits an explicit subagent model through the engine allowlist and verifies SDK registration before releasing the prompt', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-claude-agent-model-'));
  const agent = { name: 'project_reviewer', description: 'Review files', prompt: 'Review changes.', model: 'haiku' };
  const task: TaskInput = { ...input(), claudeAgents: [agent], claudeSubagents: 1 };
  const peer = { id: 'B', tokenSha256: 'b'.repeat(64), projects: [task.projectId] };
  const app = await Application.open(path.join(root, 'app'), [peer], { claude: { models: [task.model, 'haiku'],
    run: async context => {
      assert.equal(context.input.claudeAgents?.[0]?.model, 'haiku');
      await context.subagent?.({ id: 'review-call', status: 'running', models: ['claude-haiku-4-5'], progressSummary: 'Reading files',
        message: { id: 'sdk-message', text: 'I found the checklist.' } });
    } } });
  try {
    assert.equal(app.health().claudeAgentModelSelection, 1);
    await assert.rejects(app.broker.submit(peer, { ...task, claudeAgents: [{ ...agent, model: 'opus' }] }), /subagent model not authorized/);
    assert.throws(() => app.broker.get(peer, task.id), /404/);
    await app.broker.submit(peer, task);
    let after = 0, observed;
    for (;;) {
      const page = await app.broker.events(peer, task.id, after);
      observed ??= page.events.find(event => event.type === 'subagent');
      after += page.events.length;
      if (page.status !== 'running') break;
    }
    assert.deepEqual(observed?.subagent, { id: 'review-call', status: 'running' });
    assert.deepEqual(observed?.arguments, { claudeSubagentModels: ['claude-haiku-4-5'], claudeSubagentProgressSummary: 'Reading files',
      claudeSubagentMessage: { id: 'sdk-message', text: 'I found the checklist.' } });
    for (const sdkModel of ['haiku', 'inherit', undefined]) {
      let released = false;
      const run = claudeEngine(root, undefined, ({ prompt, options }) => {
        assert.equal(options.agents?.[agent.name]?.model, 'haiku');
        assert.equal(options.model, task.model);
        assert.equal(options.forwardSubagentText, true);
        const stream = (async function* () {
          for await (const _ of prompt) released = true;
          yield { type: 'result', subtype: 'success', is_error: false, usage: { input_tokens: 0, output_tokens: 0 }, modelUsage: {} };
        })();
        return Object.assign(stream, {
          initializationResult: async () => ({ agents: [{ name: agent.name, model: sdkModel }] }),
          supportedModels: async () => [{ value: 'haiku', resolvedModel: 'claude-haiku-4-5' }],
          mcpServerStatus: async () => [{ name: 'project', status: 'connected' }],
          close: () => {},
        }) as any;
      });
      const work = run({ input: task, session: { id: task.sessionId, peerId: peer.id, projectId: task.projectId,
        engine: 'claude', model: task.model }, signal: new AbortController().signal, text: async () => {},
        checkpoint: async () => {}, subagent: async () => {}, call: async () => assert.fail('No tool in the SDK fixture') });
      if (sdkModel === 'haiku') await work;
      else await assert.rejects(work, /not registered by the native engine/);
      assert.equal(released, sdkModel === 'haiku');
    }
  } finally { await app.close(); await rm(root, { recursive: true, force: true }); }
});

test('Claude reports only models observed inside the matching subagent', async () => {
  const updates: unknown[] = [];
  const events = new SubagentEvents(async update => { updates.push(update); });
  const start = { type: 'assistant', parent_tool_use_id: null, message: { content: [
    { type: 'tool_use', id: 'agent-one', name: 'Agent', input: { description: 'Outline' } },
    { type: 'tool_use', id: 'agent-two', name: 'Agent', input: { description: 'Review' } },
  ] } };
  await events.receive(start as any);
  for (const [id, model, error] of [['agent-one', 'claude-haiku-4-5', undefined],
    ['agent-two', 'claude-sonnet-5', undefined], ['agent-one', 'claude-haiku-4-5', undefined],
    ['unknown', 'claude-opus-5', undefined], ['agent-one', 'claude-opus-5', 'model_not_found']] as const)
    await events.receive({ type: 'assistant', parent_tool_use_id: id, message: { model, content: [] }, error } as any);
  assert.deepEqual(updates.slice(2), [
    { id: 'agent-one', status: 'running', models: ['claude-haiku-4-5'] },
    { id: 'agent-two', status: 'running', models: ['claude-sonnet-5'] },
  ]);
});

test('Claude keeps visible SDK frames under the matching subagent and replaces only the superseded frame', async () => {
  const updates: unknown[] = [];
  const tracker = new SubagentEvents(async update => { updates.push(update); });
  const feed = (message: unknown) => tracker.receive(message as Parameters<SubagentEvents['receive']>[0]);
  await feed({ type: 'assistant', parent_tool_use_id: null, message: { content: [
    { type: 'tool_use', id: 'review-a', name: 'Agent', input: {} }, { type: 'tool_use', id: 'review-b', name: 'Agent', input: {} },
  ] } });
  for (const id of ['a', 'b']) await feed({ type: 'system', subtype: 'task_started', task_id: `native-${id}`, tool_use_id: `review-${id}` });
  const frame = (uuid: string, text: string, extra: Record<string, unknown> = {}) => ({
    type: 'assistant', uuid, agent_id: 'native-b', parent_tool_use_id: 'review-a',
    message: { id: 'same-api-message', model: 'claude-haiku-4-5',
      content: [{ type: 'thinking', thinking: 'Private reasoning' }, { type: 'text', text },
        { type: 'tool_use', id: 'local-tool', name: 'Read', input: { path: 'C:/engine/private' } }] }, ...extra,
  });
  await feed(frame('first', 'Initial draft')); await feed(frame('first', 'Initial draft'));
  await feed(frame('second', 'Checked both records.'));
  await feed(frame('replacement', 'Corrected draft', { supersedes: ['first', 'unknown'] }));
  await feed(frame('orphan', 'Wrong child', { agent_id: 'unregistered' }));
  assert.deepEqual(updates.slice(2), [
    { id: 'review-b', status: 'running', models: ['claude-haiku-4-5'], message: { id: 'first', text: 'Initial draft' } },
    { id: 'review-b', status: 'running', message: { id: 'second', text: 'Checked both records.' } },
    { id: 'review-b', status: 'running', message: { id: 'replacement', text: 'Corrected draft', supersedes: ['first'] } },
  ]);
});

test('long Claude subagent transcripts flush their latest corrected text without replaying streamed messages', async () => {
  const updates: import('../protocol').SubagentUpdate[] = [];
  const tracker = new SubagentEvents(async update => { updates.push(update); });
  const feed = (message: unknown) => tracker.receive(message as Parameters<SubagentEvents['receive']>[0]);
  await feed({ type: 'assistant', parent_tool_use_id: null, message: { content: [
    { type: 'tool_use', id: 'review-a', name: 'Agent', input: {} }, { type: 'tool_use', id: 'review-b', name: 'Agent', input: {} },
  ] } });
  await feed({ type: 'system', subtype: 'task_started', task_id: 'native-b', tool_use_id: 'review-b' });
  const frame = (number: number, text: string, supersedes?: string[]) => ({
    type: 'assistant', uuid: `frame-${number}`, agent_id: 'native-b', parent_tool_use_id: null, supersedes,
    message: { model: 'claude-haiku-4-5', content: [{ type: 'thinking', thinking: 'Private reasoning' }, { type: 'text', text }] },
  });
  for (let number = 1; number <= 36; number++) await feed(frame(number, `Observed ${number}`));
  await feed({ type: 'system', subtype: 'task_notification', task_id: 'native-b', status: 'completed', summary: 'Finished review' });
  await feed(frame(37, 'Replacement', ['frame-30']));
  await feed(frame(38, '', ['frame-32']));
  await feed(frame(30, 'Superseded text replayed'));
  assert.equal(updates.filter(update => update.message).length, 24);
  await tracker.flushTranscripts();
  await tracker.flushTranscripts();
  assert.deepEqual(updates.filter(update => update.transcript), [{ id: 'review-b', status: 'completed', transcript:
    [25, 26, 27, 28, 29, 31, 33, 34, 35, 36, 37].map(number => ({ id: `frame-${number}`, text: number === 37 ? 'Replacement' : `Observed ${number}` })) }]);
});

test('Claude does not put agent-ID-only child text and model in the parent response', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-child-stream-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const task = input(), models: string[] = [], chunks: string[] = [], suggestions: string[] = [];
  const event = (text: string, agent_id?: string) => ({ type: 'stream_event', parent_tool_use_id: null, agent_id,
    event: { type: 'content_block_delta', delta: { type: 'text_delta', text } } });
  const run = claudeEngine(root, undefined, () => {
    const stream = (async function* () {
      yield { type: 'assistant', parent_tool_use_id: null, agent_id: 'child', message: { model: 'child-model', content: [] } };
      yield event('Child text', 'child');
      yield event('Parent text');
      yield {type:'prompt_suggestion',session_id:'parent',suggestion:'Early'};
      yield { type: 'result', session_id:'parent', subtype: 'success', is_error: false, usage: { input_tokens: 0, output_tokens: 0 } };
      yield {type:'prompt_suggestion',session_id:'other',suggestion:'Wrong session'};
      yield {type:'prompt_suggestion',session_id:'parent',agent_id:'child',suggestion:'Child'};
      yield {type:'prompt_suggestion',session_id:'parent',suggestion:'Review changes'};
      yield {type:'prompt_suggestion',session_id:'parent',suggestion:'Duplicate'};
    })();
    return Object.assign(stream, { initializationResult: async () => ({}), mcpServerStatus: async () => [{ name: 'project', status: 'connected' }],
      close() {} }) as any;
  });
  await run({ input: task, session: { id: task.sessionId, peerId: 'B', projectId: task.projectId, engine: 'claude', model: task.model },
    signal: new AbortController().signal, text: async text => { chunks.push(text); }, checkpoint: async () => {},
    suggestion: text => suggestions.push(text), observeClaudeModel: model => { models.push(model); }, call: async () => { throw Error('Unexpected tool'); } });
  assert.deepEqual(chunks, ['Parent text']);
  assert.deepEqual(suggestions, ['Review changes']);
  assert.deepEqual(models, []);
});

test('Claude live input requires a matching native replay and closes without resending', { timeout: 5000 }, async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-live-input-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  for (const outcome of ['confirmed', 'ended', 'aborted']) {
    const task = input(), controller = new AbortController(), session_id = randomUUID(), uuid = randomUUID();
    let submit!: (id: string, text: string) => Promise<void>;
    let unbound = 0;
    const run = claudeEngine(root, undefined, ({ prompt, options }) => {
      assert.equal(options.extraArgs?.['replay-user-messages'], null);
      return Object.assign((async function* () {
        const iterator = prompt[Symbol.asyncIterator]();
        assert.equal((await iterator.next()).value.type, 'user');
        const next = iterator.next();
        yield { type: 'system', subtype: 'init', session_id };
        await assert.rejects(submit(uuid, '  '), /Invalid/);
        let confirmed = false;
        const receipt = submit(uuid, '/help @file').then(() => { confirmed = true; });
        const check = outcome === 'confirmed' ? receipt : assert.rejects(receipt, /without a receipt/);
        assert.deepEqual((await next).value, { type: 'user', uuid, priority: 'now', client_composed: true,
          message: { role: 'user', content: '/help @file' }, parent_tool_use_id: null, session_id });
        const tail = iterator.next();
        await assert.rejects(submit(randomUUID(), 'second'), /unavailable/);
        const replay = { type: 'user', isReplay: true, session_id, parent_tool_use_id: null, uuid };
        yield { ...replay, uuid: randomUUID() };
        yield { ...replay, session_id: randomUUID() };
        yield { ...replay, parent_tool_use_id: 'child' };
        yield { ...replay, agent_id: 'child' };
        assert.equal(confirmed, false);
        if (outcome === 'confirmed') {
          yield replay;
          await check;
          await assert.rejects(submit(uuid.toUpperCase(), 'again'), /Duplicate/);
          await assert.rejects(submit(task.id, 'original'), /Duplicate/);
        }
        if (outcome === 'aborted') controller.abort();
        else yield { type: 'result', subtype: 'success', is_error: false, session_id, usage: { input_tokens: 0, output_tokens: 0 } };
        await check;
        assert.equal((await tail).done, true);
      })(), { initializationResult: async () => ({}), mcpServerStatus: async () => [{ name: 'project', status: 'connected' }],
        close() {} }) as any;
    });
    const done = run({ input: task, session: { id: task.sessionId, peerId: 'B', projectId: task.projectId, engine: 'claude', model: task.model },
      signal: controller.signal, text: async () => {}, checkpoint: async () => {},
      bindClaudeInput: send => { submit = send; return () => { unbound++; }; },
      call: async () => { throw Error('Unexpected tool'); } });
    if (outcome === 'aborted') await assert.rejects(done, /without a successful result/);
    else await done;
    assert.equal(unbound, 1);
    await assert.rejects(submit(randomUUID(), 'late'), /unavailable/);
  }
});

test('Claude holds the prompt unless the connected MCP bridge matches its SDK registration', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-claude-mcp-'));
  try {
    for (const servers of [
      [{ name: 'project', status: 'failed' }],
      [{ name: 'project', status: 'connected' }, { name: 'host', status: 'connected' }],
      [{ name: 'project', status: 'connected' }, { name: 'project', status: 'connected' }],
      [{ name: 'project', status: 'connected', source: 'project' }],
      [{ name: 'project', status: 'connected', source: 'sdk', tools: [{ name: 'workspace_list' }] }],
    ]) {
      const task = input();
      let released = false;
      const run = claudeEngine(root, undefined, ({ prompt }) => {
        const stream = (async function* () {
          for await (const _ of prompt) released = true;
        })();
        return Object.assign(stream, { initializationResult: async () => ({}),
          mcpServerStatus: async () => servers, close: () => {} }) as any;
      });
      await assert.rejects(run({ input: task, session: { id: task.sessionId, peerId: 'B', projectId: task.projectId,
        engine: 'claude', model: task.model }, signal: new AbortController().signal,
        text: async () => {}, checkpoint: async () => {}, call: async () => { throw Error('Unexpected tool'); } }),
      /MCP bridge did not connect|unexpected MCP server|MCP bridge source differs|MCP bridge tools differ/);
      assert.equal(released, false);
    }
  } finally { await rm(root, { recursive: true, force: true }); }
});
for (const attachmentOnly of [false,true]) test(`ASAS sends image and PDF blocks ${attachmentOnly?'alone':'with text'} through the Claude SDK without storing raw attachments or replaying a task`, { timeout: 10000 }, async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-claude-attachments-'));
  const peer = { id: 'B', tokenSha256: 'b'.repeat(64), projects: ['a'.repeat(64)] };
  const image = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jD1sAAAAASUVORK5CYII=';
  const pdf = Buffer.from('%PDF-1.7\n% ASAS attachment fixture\n%%EOF\n').toString('base64');
  assert.equal(TaskInput.safeParse({ ...input(),prompt:'' }).success,false);
  const request = TaskInput.parse({ ...input(), ...(attachmentOnly?{prompt:''}:{autoCompactWindow:400000}), attachments: [
    { name: 'pixel.png', mediaType: 'image/png', data: image },
    { name: 'sample.pdf', mediaType: 'application/pdf', data: pdf },
  ] });
  assert.equal(TaskInput.safeParse({ ...request, engine: 'codex' }).success, false);
  assert.equal(TaskInput.safeParse({ ...request, attachments: [{ ...request.attachments![0], data: pdf }] }).success, false);
  assert.equal(TaskInput.safeParse({ ...request, attachments: [{ ...request.attachments![1], name: '../sample.pdf' }] }).success, false);
  const large = Buffer.concat([Buffer.from('%PDF-'), Buffer.alloc(CLAUDE_ATTACHMENT_BYTES - 5)]).toString('base64');
  assert.equal(TaskInput.safeParse({ ...request, attachments: [request.attachments![0], { ...request.attachments![1], data: large }] }).success, false);
  let turns = 0;
  assert.equal(TaskInput.safeParse({...input(),autoCompactWindow:123456}).success,false);
  assert.equal(TaskInput.safeParse({...input(),engine:'codex',autoCompactWindow:400000}).success,false);
  const run = claudeEngine(root, undefined, ({ prompt, options }) => Object.assign((async function* () {
    assert.ok(typeof options.settings === 'object');
    assert.equal(options.settings?.autoCompactWindow, attachmentOnly ? undefined : 400000);
    assert.equal(options.settings?.disableAllHooks,true);
    for await (const message of prompt) {
      turns++;
      assert.deepEqual(message.message.content, [
        ...(attachmentOnly?[]:[{ type: 'text', text: request.prompt }]),
        { type: 'image', source: { type: 'base64', media_type: 'image/png', data: image } },
        { type: 'document', title: 'sample.pdf', source: { type: 'base64', media_type: 'application/pdf', data: pdf } },
      ]);
    }
    for (const [model, parent, error] of [
      ['claude-response-fixture', null, undefined],
      ['claude-child-fixture', 'child-tool', undefined],
      ['claude-error-fixture', null, 'overloaded'],
      ['claude-response-fixture', null, undefined],
      ['claude-fallback-fixture', null, undefined],
    ] as const) {
      yield { type: 'assistant', parent_tool_use_id: parent, error,
        message: { id: randomUUID(), model, content: [], usage: { input_tokens: 0, output_tokens: 0 } } };
    }
    yield { type: 'result', session_id:'parent', subtype: 'success', is_error: false, duration_api_ms: 15300,
      usage: { input_tokens: 2, output_tokens: 3 }, modelUsage: {
        fixture: { inputTokens: 2, outputTokens: 3, cacheReadInputTokens: 12, cacheCreationInputTokens: 1 }
      } };
    yield {type:'prompt_suggestion',session_id:'parent',suggestion:'Review changes'};
  })(), { getContextUsage: async ({ detail }: { detail: string }) => {
    assert.equal(detail, 'summary');
    return { totalTokens: 67800, maxTokens: 1000000, memoryFiles: ['private'], skills: {skillFrontmatter: [
      {name:'code-review',source:'bundled',tokens:404},
      {name:'secret',source:'userSettings',tokens:10},
      {name:'other',source:'bundled',tokens:12,path:'private'},
      {name:'external',source:'plugin',tokens:25},
      {name:'../private',source:'builtin',tokens:52},
    ]}, mcpTools: [
      {serverName:'project',name:'mcp__project__file_read',tokens:159,isLoaded:true},
      {serverName:'project',name:'text_search',tokens:210,isLoaded:false},
      {serverName:'other',name:'workspace_list',tokens:1},
      {serverName:'project',name:'private',tokens:17},
    ], categories: [
      {id:'messages',kind:'used',tokens:24100,name:'secret',color:'untrusted'},
      {id:'unknown',kind:'used',tokens:500},
      {id:'skills',kind:'used',tokens:-1},
    ] };
  }, initializationResult: async () => ({}), mcpServerStatus: async () => [{ name: 'project', status: 'connected' }],
    supportedModels: async () => [{ value: 'fixture' }], close: () => {} }) as any);
  const engines = { claude: { models: ['fixture'], run } };
  let app = await Application.open(root, [peer], engines);
  t.after(async () => { await app.close(); await rm(root, { recursive: true, force: true }); });
  assert.equal(app.health().claudeAttachments, 1);
  assert.equal(app.health().claudeAutoCompactWindow, 1);
  assert.equal(app.health().claudeAttachmentOnly, 1);
  await app.dispatch('B', 'submit', request);
  let after = 0;
  for (;;) {
    const page = await app.broker.events(peer, request.id, after);
    if (page.status !== 'running') { assert.equal(page.status, 'completed'); break; }
    after += page.events.length;
  }
  const durable = await readFile(path.join(root, 'tasks', request.id + '.json'), 'utf8');
  assert.match(JSON.parse(durable).attachmentSha256, /^[a-f0-9]{64}$/);
  assert.ok(!durable.includes(image) && !durable.includes(pdf));
  await app.close();
  app = await Application.open(root, [peer], engines);
  const recovered = await app.broker.events(peer, request.id, 0);
  assert.deepEqual(recovered.events.at(-1)?.arguments?.claudeTaskUsage,
    { input: 2, output: 3, cacheRead: 12, cacheWrite: 1, apiMs: 15300 });
  assert.equal(recovered.events.at(-1)?.arguments?.claudeSuggestion,'Review changes');
  assert.deepEqual(recovered.events.at(-1)?.arguments?.claudeContext, { used: 67800, capacity: 1000000,
    categories: [{id:'messages',kind:'used',tokens:24100}],
    tools: [{name:'file_read',tokens:159,loaded:true},{name:'text_search',tokens:210,loaded:false}],
    skills: [{name:'code-review',tokens:404}] });
  assert.deepEqual(recovered.events.at(-1)?.arguments?.claudeModels, ['claude-response-fixture', 'claude-fallback-fixture']);
  assert.deepEqual(await app.dispatch('B', 'submit', request), { id: request.id, status: 'completed' });
  await assert.rejects(app.dispatch('B', 'submit', { ...request, attachments: request.attachments!.slice(1) }), /409/);
  assert.equal(turns, 1);
});
test('the terminal Claude receipt retains the parent failure category and omits raw provider diagnostics', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-claude-failure-'));
  const peer = { id: 'B', tokenSha256: 'b'.repeat(64), projects: ['a'.repeat(64)] };
  const privateDetail = 'provider diagnostics held on the Worker';
  const run = claudeEngine(root, undefined, ({ prompt }) => Object.assign((async function* () {
    for await (const _ of prompt) break;
    for (const [parent, error] of [[null, 'overloaded'], ['child-call', 'authentication_failed']]) {
      yield { type: 'assistant', parent_tool_use_id: parent, error,
        message: { id: randomUUID(), model: 'fixture', content: [], usage: { input_tokens: 0, output_tokens: 0 } } };
    }
    yield { type: 'result', subtype: 'success', is_error: true, result: privateDetail,
      usage: { input_tokens: 0, output_tokens: 0 }, modelUsage: {} };
  })(), { initializationResult: async () => ({}), mcpServerStatus: async () => [{ name: 'project', status: 'connected' }],
    close: () => {} }) as any);
  const app = await Application.open(root, [peer], { claude: { models: ['fixture'], run } });
  t.after(async () => { await app.close(); await rm(root, { recursive: true, force: true }); });
  const request = input();
  await app.dispatch('B', 'submit', request);
  let after = 0;
  for (;;) {
    const page = await app.broker.events(peer, request.id, after);
    after += page.events.length;
    if (page.status !== 'running') { assert.equal(page.status, 'failed'); break; }
  }
  const original = await app.broker.events(peer, request.id, 0);
  assert.equal(original.events.at(-1)?.arguments?.claudeFailure, 'server_error');
  assert.doesNotMatch(JSON.stringify(original), /provider diagnostics held on the Worker/);
});

test('admission persists per-turn settings without replacing sessions, rejects unavailable controls before inference and forbids changed retries', { timeout: 10000 }, async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-control-task-'));
  const peer = { id: 'B', tokenSha256: 'b'.repeat(64), projects: ['a'.repeat(64)] }, seen: TaskInput[] = [];
  const app = await Application.open(root, [peer], { claude: { models: ['fixture'], controls: async () => ({ version: 1,
    models: { fixture: { efforts: ['low', 'high'], permissionModes: ['default', 'auto', 'acceptEdits'] } } }), run: async c => { seen.push(c.input); } } });
  const completed = async (id: string) => {
    let cursor = 0;
    while (true) {
      // The public event status stays running until durable session cleanup finishes.
      const batch = await app.broker.events(peer, id, cursor);
      cursor += batch.events.length;
      if (batch.status !== 'running') { assert.equal(batch.status, 'completed'); return; }
    }
  };
  try {
    const caps: any = await app.dispatch('B', 'capabilities', {}); assert.equal(caps.engines.claude.controls.version, 1);
    assert.deepEqual(caps.engines.claude.controls.models.fixture.permissionModes, ['default', 'auto']);
    const current: any = await app.dispatch('B', 'capabilities', { acceptEditsCapability: 1 });
    assert.deepEqual(current.engines.claude.controls.models.fixture.permissionModes, ['default', 'auto', 'acceptEdits']);
    const first = { ...input(), reasoningEffort: 'high' as const, enginePermissionMode: 'auto' as const };
    await app.broker.submit(peer, first);
    await completed(first.id);
    await app.broker.submit(peer, first); assert.equal(seen.length, 1);
    await assert.rejects(app.broker.submit(peer, { ...first, reasoningEffort: 'low' }), /409/);
    await assert.rejects(app.broker.submit(peer, { ...input(), reasoningEffort: 'max' }), /unavailable/);
    await assert.rejects(app.broker.submit(peer, { ...input(), mode: 'plan', enginePermissionMode: 'auto' }), /unavailable/);
    await assert.rejects(app.broker.submit(peer, { ...input(), mode: 'plan', enginePermissionMode: 'acceptEdits' }), /unavailable/);
    const next = { ...input(), sessionId: first.sessionId, reasoningEffort: 'low' as const, enginePermissionMode: 'acceptEdits' as const };
    await app.broker.submit(peer, next);
    await completed(next.id);
    assert.equal(seen.length, 2); assert.equal(seen[0].sessionId, seen[1].sessionId);
    assert.equal(seen[1].enginePermissionMode, 'acceptEdits');
    const manual = { ...input(), sessionId: first.sessionId, enginePermissionMode: 'default' as const };
    await app.broker.submit(peer, manual); await completed(manual.id);
    assert.equal(seen[2].enginePermissionMode, 'default');
  } finally { await app.close(); await rm(root, { recursive: true, force: true }); }
});

test('Claude catalog discovery and selection respect provider models and project grants', async () => {
  const native = { supportedModels: async () => ['one','two'].map(value => ({value, displayName: value, description: '', supportsEffort: true, supportedEffortLevels: ['high'] as ['high']})),
    setModel: async () => {}, setPermissionMode: async () => undefined };
  const controls = await readClaudeControls(native, undefined);
  assert.deepEqual(controls.catalog?.map(row => row.id), ['one','two']);
  assert.deepEqual(Object.keys((await readClaudeControls(native, ['two','missing'])).models), ['two']);
  const dir = await mkdtemp(path.join(tmpdir(), 'asas-selection-'));
  let calls = 0;
  const projectId = 'a'.repeat(64), sessionId = randomUUID();
  const app = await Application.open(dir, [{id:'test', projects:[projectId], tokenSha256:'0'.repeat(64)}], {
    claude: {models: [], offered: async () => Object.keys(controls.models), controls: async () => controls, run: async () => {throw Error('unexpected inference')},
      confirm: async (model, effort) => {calls++; return {model, resolvedModel:model, effort:effort ?? null};} } });
  try {
    const select = (extra: object) => app.dispatch('test','capabilities',{claudeSelection:{projectId,sessionId,model:'one',effort:'high',...extra}});
    for (const bad of [{projectId:'b'.repeat(64)},{model:'absent'},{effort:'low'}]) await assert.rejects(select(bad));
    assert.equal(calls,0);
    const result = await select({}) as any;
    assert.deepEqual(result.claudeSelection,{projectId,sessionId,model:'one',resolvedModel:'one',effort:'high'});
    assert.equal(calls,1);
  } finally { await app.close(); await rm(dir,{recursive:true,force:true}); }
});

test('subscribed Claude reconnect uses last catalog during refresh, selection still waits for current controls', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-reconnect-'));
  const peer = { id: 'B', tokenSha256: 'b'.repeat(64), projects: ['a'.repeat(64)] };
  const initial: EngineControls = { version: 1, models: { old: { efforts: ['high'], permissionModes: ['default'] } } };
  let resolveFresh!: (value: EngineControls) => void;
  const fresh = new Promise<EngineControls>(resolve => { resolveFresh = resolve; });
  let calls = 0, updates = 0;
  const controls = cachedControls(async () => ++calls === 1 ? initial : fresh);
  const app = await Application.open(root, [peer], { claude: { models: [], controls,
    offered: async () => Object.keys((await controls()).models), confirm: async () => assert.fail('removed model'), run: async () => {} } });
  try {
    await controls();
    controls.onChange = () => { updates++; };
    const now = Date.now();
    t.mock.method(Date, 'now', () => now + 61000);
    const reply = await app.dispatch('B', 'capabilities', {subscribeChanges:1}) as any;
    assert.deepEqual(reply.engines.claude.models, ['old']);
    const selection = app.dispatch('B','capabilities',{subscribeChanges:1,claudeSelection:{
      model:'old',projectId:peer.projects[0],sessionId:randomUUID()}});
    resolveFresh({version:1,models:{new:initial.models.old}});
    await assert.rejects(selection,/unauthorized selection/);
    assert.equal(updates,1);
    assert.equal(calls,2);
  } finally { await app.close(); await rm(root,{recursive:true,force:true}); }
});

test('Claude service restart displays prior controls but never admits a stale selection', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-control-restart-'));
  const cache = claudeDisplayCache(root, undefined, 'provider');
  const old: EngineControls = { version: 1, claudePlan: 'Pro',
    models: { old: { permissionModes: ['default', 'auto'], efforts: ['low'] } },
    rateLimits: { status:'unknown', observedAt:new Date().toISOString(), ordinaryUsageAllowed:null, windows:[] } };
  const peer = { id: 'B', tokenSha256: 'b'.repeat(64), projects: ['a'.repeat(64)] };
  let resolve!: (v:EngineControls) => void;
  const held = new Promise<EngineControls>(done => { resolve = done; });
  try {
    await cache.write(old);
    assert.deepEqual(await cache.read(), { version:1, models:old.models, catalog:undefined });
    assert.equal(await claudeDisplayCache(root, ['other'], 'provider').read(), undefined);
    assert.equal(await claudeDisplayCache(root, undefined, 'different').read(), undefined);
    const controls = cachedControls(() => held, { read: cache.read, write: async () => {} });
    let pushes = 0;
    controls.onChange = () => { pushes++; };
    const app = await Application.open(root, [peer], { claude: { models: [], controls,
      offered: async () => Object.keys((await controls()).models), confirm: async () => assert.fail('stale selection'), run: async () => {} } });
    try {
      for (let i=0; i<100 && !controls.snapshot!(); i++) await delay(5);
      assert.deepEqual(controls.snapshot!()?.models, old.models);
      const reply = await app.dispatch('B','capabilities',{subscribeChanges:1}) as any;
      assert.deepEqual(reply.engines.claude.models,['old']);
      assert.equal(reply.engines.claude.controls.rateLimits, undefined);
      const selection = app.dispatch('B','capabilities',{subscribeChanges:1,claudeSelection:{
        model:'old',projectId:peer.projects[0],sessionId:randomUUID()}});
      resolve({ version:1, models:{ current:old.models.old } });
      await assert.rejects(selection,/unauthorized selection/);
      assert.equal(pushes,1);
      assert.deepEqual(Object.keys(controls.snapshot!()!.models),['current']);
    } finally { await app.close(); }
  } finally { resolve(old); await rm(root, { recursive:true, force:true }); }
});

test('Claude refresh failure keeps display only and a successful removal clears it', async t => {
  const old: EngineControls = { version: 1, claudePlan: 'Pro',
    models: { old: { efforts: ['high'], permissionModes: ['default'] } } };
  let now = Date.now(), calls = 0;
  t.mock.method(Date, 'now', () => now);
  const controls = cachedControls(async () => {
    if (++calls === 1) return old;
    if (calls < 4) throw Error('provider unavailable');
    return { version: 1, models: {} };
  }, { read: async () => undefined, write: async () => {} });
  await controls();
  now += 61000;
  for (let i = 0; i < 2; i++) {
    assert.deepEqual((await controls()).models, {});
    assert.deepEqual(controls.snapshot!()?.models, old.models);
    assert.equal(controls.snapshot!()?.claudePlan, undefined);
    now += 16000;
  }
  await controls();
  assert.deepEqual(controls.snapshot!()?.models, {});
});
