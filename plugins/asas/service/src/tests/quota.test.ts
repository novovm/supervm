import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, rm, readFile, stat } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { PassThrough } from 'node:stream';
import { createInterface } from 'node:readline';
import { serveStdio } from '../stdio';
import { AcodeAllowance, QuotaStore } from '../quota';
import { quotaAdminRequest } from '../quota-admin';
import { Application } from '../application';
import { ClaudeUsage, readClaudeContext, readClaudePlan, modelTokenCounts } from '../claude-usage';
import { OwnUsage, type TaskInput } from '../protocol';

const node = (letter: string) => 'novovm-mldsa65:' + letter.repeat(64);
const b = node('b'), c = node('c'), projectId = 'a'.repeat(64);
const counts = { input: 20, output: 5, cacheRead: 30, cacheWrite: 10 };
test('one service can allocate four distinct Acode devices independently', async t => {
  const devices = [b, c, node('d'), node('e')].map(nodeId => ({peerId: 'shared', nodeId}));
  const root = await mkdtemp(path.join(tmpdir(), 'asas-three-devices-'));
  t.after(() => rm(root, {recursive: true, force: true}));
  const window = {planTokens: 30};
  const policy = AcodeAllowance.parse({devices, windows: {session: window, week: window}});
  assert.equal(AcodeAllowance.safeParse({devices: [...devices, {peerId:'other', nodeId:node('e')}]}).success, false);
  assert.equal(AcodeAllowance.safeParse({devices: [devices[0], devices[0]]}).success, false);
  const meter = new QuotaStore(root, policy);
  await meter.load();
  assert.equal(meter.share('shared',b), undefined);
  const reset = new Date(Date.now()+3600000).toISOString();
  await meter.plan({source:'claude-sdk/get_usage', available:true, observedAt:new Date().toISOString(),
    windows:['five_hour','seven_day'].map(name => ({name,usedPercent:85,resetsAt:reset}))});
  assert.equal(meter.share('shared',b)?.session.resetsAt, reset);
  for (const [i, device] of devices.entries()) {
    const taskId = randomUUID();
    await meter.admit(device.peerId, device.nodeId, taskId);
    await meter.observe(taskId, {input: i+1, output:0, cacheRead:0, cacheWrite:0}, true);
    await meter.finish(taskId);
  }
  assert.deepEqual(devices.map(device => meter.share(device.peerId,device.nodeId)?.week.usedPercent), [10,20,30,40]);
});
const owner = { peerId: 'shared', nodeId: b };
test('Ultra divides both local weekly budgets into thirds and charges each authorized device independently', async t => {
  const root = await mkdtemp(path.join(tmpdir(),'asas-ultra-budget-'));
  t.after(() => rm(root,{recursive:true,force:true}));
  let now = Date.UTC(2026,11,7);
  const devices = [b,c,node('d')].map(nodeId => ({peerId:'shared',nodeId}));
  const meter = new QuotaStore(root,{devices,verifiedUltra:true},()=>now);
  await meter.load();
  assert.equal(meter.ultraBudget('shared',b)?.outputUsed,null);
  await meter.plan({source:'claude-sdk/get_usage',available:true,observedAt:new Date(now).toISOString(),
    windows:[{name:'seven_day',usedPercent:57,resetsAt:new Date(now+3600000).toISOString()}]});
  for(const [id,input,output] of [[b,0,3666666],[c,633333332,1]] as const){
    const task = randomUUID();
    await meter.admit('shared',id,task);
    await meter.observe(task,{input,output,cacheRead:0,cacheWrite:0},true);
    await meter.finish(task);
    assert.deepEqual(meter.ultraBudget('shared',id),{totalLimit:633333333,outputLimit:3666666,outputUsed:output});
    await assert.rejects(meter.admit('shared',id,randomUUID()),/exhausted/);
  }
  assert.equal(meter.activity('shared',node('d')).week?.usedPercent,0);
  assert.equal(meter.activity('shared',b).session,null);
  now += 3600000;
  await meter.admit('shared',b,randomUUID());
  assert.equal(meter.ultraBudget('shared',b)?.outputUsed,0);
});
test('device period receipts keep token counts without a denominator and verified Ultra has only a weekly cap', async t => {
  const root = await mkdtemp(path.join(tmpdir(),'asas-activity-'));
  t.after(() => rm(root,{recursive:true,force:true}));
  const hour = 3600000, start = Date.UTC(2026,11,7);
  let clock = start;
  const meter = new QuotaStore(root,{peerId:'shared',nodeId:b,plan:'Pro'},()=>clock);
  await meter.load();
  const stamp = (ms:number) => new Date(ms).toISOString();
  const sample = (name:string,end:number) => ({name,usedPercent:80,resetsAt:stamp(end)});
  await meter.plan({source:'claude-sdk/get_usage',available:true,observedAt:stamp(clock),
    windows:[sample('five_hour',clock+hour),sample('seven_day',clock+4*24*hour)]});
  const task = randomUUID();
  await meter.admit('shared',b,task);
  await meter.observe(task,{input:7,output:0,cacheRead:0,cacheWrite:0},false);
  clock += 2*hour;
  await meter.plan({source:'claude-sdk/get_usage',available:true,observedAt:stamp(clock),
    windows:[sample('five_hour',start+6*hour)]});
  await meter.observe(task,{input:10,output:0,cacheRead:0,cacheWrite:0},true);
  await meter.finish(task);
  const activity = meter.activity('shared',b);
  assert.equal(activity.session?.tokens,3);
  assert.equal(activity.week?.tokens,10);
  assert.equal(activity.week?.usedPercent,null);
  assert.equal(meter.activity('shared',c).week?.tokens,0);
  const ultra = new QuotaStore(root,{...owner,verifiedUltra:true,windows:{week:{planTokens:300}}},()=>clock);
  await ultra.load();
  assert.equal(ultra.activity('shared',b).session,null);
  assert.equal(ultra.activity('shared',b).week?.usedPercent,10);
});
const task = (): TaskInput => ({ id: randomUUID(), sessionId: randomUUID(), projectId, engine: 'claude', prompt: 'Usage protocol fixture, not inference', model: 'fixture', mode: 'develop', workerNodeId: b });

test('three allocations are independent; reset retains history and uses a cycle precondition', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-quota-')), meter = new QuotaStore(root);
  t.after(() => rm(root, { recursive: true, force: true })); await meter.load();
  for (const nodeId of [b, c, node('d')]) await meter.command({ operation: 'set', peerId: 'shared', nodeId, limitTokens: 100 });
  const id = randomUUID(); await meter.admit('shared', b, id);
  await assert.rejects(meter.admit('shared', b, randomUUID()), /429/);
  await meter.observe(id, counts, true); await meter.observe(id, counts, true);
  assert.equal(meter.view('shared', b).usedTokens, 65); assert.equal(meter.view('shared', b).remainingTokens, 35);
  assert.equal(meter.view('shared', c).usedTokens, 0);
  const old = meter.view('shared', b).cycleId!;
  await assert.rejects(meter.command({ operation: 'reset', ...owner, expectedCycleId: old }), /active/);
  await meter.finish(id); await meter.command({ operation: 'reset', ...owner, expectedCycleId: old });
  assert.equal(meter.view('shared', b).remainingTokens, 100);
  await assert.rejects(meter.command({ operation: 'reset', ...owner, expectedCycleId: old }), /changed/);
  const report = await meter.command({ operation: 'report' }) as any;
  assert.equal(report.recentTasks[0].counts.output, 5); assert.equal(report.clients.length, 3); assert.equal(report.history.length, 4);
  const reopened = new QuotaStore(root); await reopened.load();
  assert.deepEqual(reopened.view('shared', b), meter.view('shared', b));
});

test('unsettled usage never becomes zero or sufficient; limits block admission, not historical recovery', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-quota-')), meter = new QuotaStore(root);
  t.after(() => rm(root, { recursive: true, force: true })); await meter.load();
  await meter.command({ operation: 'set', ...owner, limitTokens: 80 });
  const id = randomUUID(); await meter.admit('shared', b, id); await meter.observe(id, { ...counts, output: 0 }, false);
  // An A process dies before its final result; the new owner cannot assume no further output.
  const reopened = new QuotaStore(root); await reopened.load();
  const view = reopened.view('shared', b);
  assert.equal(view.status, 'unknown'); assert.equal(view.usedTokens, 60); assert.equal(view.remainingTokens, null); assert.equal(view.activeTasks, 0);
  await assert.rejects(reopened.admit('shared', b, randomUUID()), /429/);
  await reopened.command({ operation: 'reset', ...owner, expectedCycleId: view.cycleId });
  const next = randomUUID(); await reopened.admit('shared', b, next); await reopened.observe(next, { ...counts, output: 25 }, true); await reopened.finish(next);
  assert.equal(reopened.view('shared', b).status, 'exhausted');
  await assert.rejects(reopened.admit('shared', b, randomUUID()), /429/);
  await reopened.command({ operation: 'set', ...owner, limitTokens: 200 });
  assert.equal(reopened.view('shared', b).usedTokens, 85); assert.equal(reopened.view('shared', b).remainingTokens, 115);
});

test('A local operator can allocate live; B cannot see account/other clients, reset, or spend another node allocation', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-quota-app-'));
  let calls = 0;
  const app = await Application.open(root, [{ id: 'shared', tokenSha256: 'b'.repeat(64), projects: [projectId] }], {
    claude: { models: ['fixture'], run: async context => { calls++; await context.usage!(counts, true); await context.text('fixture'); } },
  });
  t.after(async () => { await app.close(); await rm(root, { recursive: true, force: true }); });
  await quotaAdminRequest(root, { operation: 'set', ...owner, limitTokens: 65 });
  await quotaAdminRequest(root, { operation: 'set', peerId: 'shared', nodeId: c, limitTokens: 999999 });
  await app.broker.meter.plan({ source: 'claude-sdk/get_usage', observedAt: new Date().toISOString(), available: true,
    windows: [{ name: 'five_hour', usedPercent: 82, resetsAt: null }] });
  const input = task(); await app.dispatch('shared', 'submit', input, b);
  let after = 0, status = 'running';
  while (status === 'running') { const page = await app.dispatch('shared', 'events', { taskId: input.id, after }, b) as any; status = page.status; after += page.events.length; }
  const cap = await app.dispatch('shared', 'capabilities', {}, b) as any;
  assert.equal(cap.ownUsage.claude.usedTokens, 65); assert.equal(cap.ownUsage.claude.limitTokens, 65);
  assert.equal(cap.ownUsage.claude.remainingTokens, 0); OwnUsage.parse(cap.ownUsage);
  assert.ok(!JSON.stringify(cap).includes(c)); assert.ok(!JSON.stringify(cap).includes('999999')); assert.ok(!('plan' in cap));
  assert.ok(!('plan' in app.health()));
  const ownPage = await app.dispatch('shared', 'events', { taskId: input.id, after }, b) as any;
  assert.deepEqual(ownPage.ownUsage, cap.ownUsage);
  assert.equal((await app.dispatch('shared', 'capabilities', {}, c) as any).ownUsage.claude.usedTokens, 0);
  await app.dispatch('shared', 'submit', input, b); assert.equal(calls, 1);
  await assert.rejects(app.dispatch('shared', 'submit', task(), b), /429/);
  await assert.rejects(app.dispatch('shared', 'submit', task(), c), /403/);
  await assert.rejects(app.dispatch('shared', 'quota/reset', { taskId: input.id }, b), /unknown/);
  const report = await quotaAdminRequest(root, { operation: 'report' }) as any;
  assert.equal(report.plan.windows[0].remainingPercent, 18); assert.equal(report.clients.length, 2); assert.equal(report.charging, false);
  assert.equal(JSON.parse(await readFile(path.join(root, 'quota-admin.json'), 'utf8')).version, 1);
  if (process.platform !== 'win32') assert.equal((await stat(path.join(root, 'quota-admin.sock'))).mode & 0o777, 0o600);
});

test('streamed parallel blocks count once, final result output replaces placeholders, resumed cumulative modelUsage is unused', () => {
  const meter = new ClaudeUsage();
  const usage = { input_tokens: 20, output_tokens: 1, cache_read_input_tokens: 30, cache_creation_input_tokens: 10 };
  assert.deepEqual(meter.assistant('message-1', usage), { ...counts, output: 0 });
  assert.equal(meter.assistant('message-1', usage), undefined);
  assert.deepEqual(meter.result({ ...usage, output_tokens: 5 }), { counts, final: true });
  assert.equal(meter.result({ input_tokens: 0, output_tokens: 0 }).final, false);
  const nextTurn = new ClaudeUsage();
  assert.deepEqual(nextTurn.result({ input_tokens: 3, output_tokens: 2 }).counts, { input: 3, output: 2, cacheRead: 0, cacheWrite: 0 });
});

test('Claude context is optional and never replaced with accounting totals', async () => {
  assert.equal(await readClaudeContext({}), undefined);
  assert.equal(await readClaudeContext({getContextUsage: async () => { throw Error('offline'); }}), undefined);
  assert.equal(await readClaudeContext({getContextUsage: () => new Promise(() => {})}, 5), undefined);
  for (const [totalTokens, maxTokens] of [[-1, 10], [1, 0], [NaN, 100], [1.2, 10]]) {
    assert.equal(await readClaudeContext({getContextUsage: async () => ({totalTokens, maxTokens})}), undefined);
  }
  assert.deepEqual(await readClaudeContext({getContextUsage: async () => ({totalTokens: 0, maxTokens: 100})}),
    {used: 0, capacity: 100});
});

test('official plan reads skip local transcript scans; missing, invalid and timed-out data remain unknown', async () => {
  const plan = await readClaudePlan({ usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET: async options => {
    assert.deepEqual(options, { skipBehaviors: true });
    return { rate_limits_available: true, rate_limits: { five_hour: { utilization: 82, resets_at: '2026-11-14T12:00:00Z' }, seven_day: { utilization: null, resets_at: null }, extra_usage: { used_credits: 123 } } };
  } });
  assert.equal(plan.windows[0].usedPercent, 82); assert.equal(plan.windows[1].usedPercent, null); assert.equal(plan.windows.length, 2);
  assert.equal((await readClaudePlan({})).available, false);
  assert.equal((await readClaudePlan({ usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET: async () => { throw Error('not supported'); } })).available, false);
  assert.equal((await readClaudePlan({ usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET: async () => new Promise(() => {}) }, 5)).available, false);
});

test('whole-pipeline totals include compaction, subtract prior session usage, and never count thinking/cache subfields twice', () => {
  const meter = new ClaudeUsage(), usage = { input_tokens: 20, output_tokens: 5, cache_read_input_tokens: 30, cache_creation_input_tokens: 10 };
  meter.assistant('current-message', usage);
  const previous = { input: 500, output: 100, cacheRead: 900, cacheWrite: 200 };
  const models = { main: { inputTokens: 520, outputTokens: 105, cacheReadInputTokens: 930, cacheCreationInputTokens: 210, thinkingTokens: 4, cacheCreationEphemeral5mInputTokens: 10 },
    compaction: { inputTokens: 8, outputTokens: 3, cacheReadInputTokens: 4, cacheCreationInputTokens: 2 } };
  const result = meter.complete(usage, models, previous);
  assert.deepEqual(result.counts, { input: 28, output: 8, cacheRead: 34, cacheWrite: 12 }); assert.equal(result.final, true);
  assert.equal(meter.complete(usage, models, undefined).final, false, 'legacy resume without a baseline is not silently charged the entire prior session');
  assert.equal(meter.complete(usage, {}, previous).final, false, 'a counter reset is not treated as negative spend or new credit');
  assert.equal(modelTokenCounts({ malformed: { inputTokens: -1 } }), undefined);
});

test('Acode debits only its signed peer and node, counts cumulative receipts once and resets each window independently', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-share-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const hour = 3600000, start = Date.UTC(2026, 0, 5);
  let clock = start;
  const allowance = { peerId: 'acode', nodeId: b, windows: {
    session: { planTokens: 31, resetAnchor: new Date(start + hour).toISOString() },
    week: { planTokens: 60, resetAnchor: new Date(start + 2 * hour).toISOString() },
  }};
  let meter = new QuotaStore(root, allowance, () => clock);
  await meter.load();
  const consume = async (peer: string, nodeId: string, amount: number) => {
    const taskId = randomUUID();
    await meter.admit(peer, nodeId, taskId);
    const usage = {input:amount, output:0, cacheRead:0, cacheWrite:0};
    await meter.observe(taskId, usage, false);
    await meter.observe(taskId, usage, true);
    await meter.finish(taskId);
  };
  await consume('acode', c, 900);
  await consume('other', b, 900);
  await meter.plan({source:'claude-sdk/get_usage',available:true,observedAt:new Date(clock).toISOString(),
    windows:[{name:'seven_day',usedPercent:99,resetsAt:new Date(start+2*hour).toISOString()}]});
  assert.equal(meter.share('acode', b)?.week.usedPercent, 0);
  assert.equal(meter.share('acode', c), undefined);
  await consume('acode', b, 10);
  assert.equal(meter.share('acode', b)?.session.usedPercent, 100);
  assert.equal(meter.share('acode', b)?.week.usedPercent, 50);
  await assert.rejects(meter.admit('acode',b,randomUUID()),/exhausted/);
  await meter.close();
  meter = new QuotaStore(root, allowance, () => clock);
  await meter.load();
  clock += hour;
  assert.equal(meter.share('acode',b)?.session.usedPercent, 0);
  assert.equal(meter.share('acode',b)?.week.usedPercent, 50);
  await consume('acode',b,10);
  clock += hour;
  assert.equal(meter.share('acode',b)?.week.usedPercent, 0);
  await assert.rejects(meter.admit('acode',b,randomUUID()),/exhausted/);
  clock += 4*hour;
  await consume('acode',b,9);
  clock += 5*hour;
  await consume('acode',b,8);
  clock += 5*hour;
  await consume('acode',b,3);
  assert.equal(meter.share('acode',b)?.week.usedPercent, 100);
  assert.equal(meter.share('acode',b)?.session.usedPercent, 30);
  await assert.rejects(meter.admit('acode',b,randomUUID()),/exhausted/);
  clock = start + 7*24*hour + 2*hour;
  await consume('acode',b,1);
  assert.equal(meter.share('acode',b)?.week.usedPercent, 5);
});

test('an existing three-worker ledger admits more authorized workers and keeps usage across restarts', async t => {
  const root = await mkdtemp(path.join(tmpdir(),'asas-share-missing-'));
  t.after(() => rm(root,{recursive:true,force:true}));
  const meter = new QuotaStore(root);
  await meter.load();
  assert.equal(meter.share('acode',b), undefined);
  await Promise.all([b,c,node('d')].map(id => meter.touch('acode',id)));
  for (const [index, id] of [b,c,node('d')].entries()) {
    const task = randomUUID();
    await meter.admit('acode',id,task);
    await meter.observe(task,{input:index+1,output:0,cacheRead:0,cacheWrite:0},true);
    await meter.finish(task);
  }
  await meter.close();
  const reopened = new QuotaStore(root,{peerId:'acode',nodeId:b});
  await reopened.load();
  assert.deepEqual([b,c,node('d')].map(id => reopened.view('acode',id).usedTokens),[1,2,3]);
  assert.equal(reopened.share('acode',b),undefined);
  await reopened.touch('acode',b);
  await reopened.admit('acode',b,randomUUID());
  const fourth = node('e'), task = randomUUID();
  await reopened.touch('acode',fourth);
  await reopened.admit('acode',fourth,task);
  await reopened.observe(task,{input:4,output:0,cacheRead:0,cacheWrite:0},true);
  await reopened.finish(task);
  await reopened.close();
  const again = new QuotaStore(root);
  await again.load();
  await Promise.all([fourth, node('f'), fourth].map(id => again.touch('acode',id)));
  const ids = [b,c,node('d'),fourth,node('f')];
  assert.deepEqual(ids.map(id => again.view('acode',id).usedTokens), [1,2,3,4,0]);
  assert.deepEqual(JSON.parse(await readFile(path.join(root,'usage-v1.json'),'utf8')).workerNodes, ids);
  await again.close();
});

test('ASAS assigns and pushes per-device plans without provider metadata, preserving quota history', {timeout:10000}, async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-tier-'));
  t.after(() => rm(root, {recursive:true,force:true}));
  const d = node('d');
  const policy = AcodeAllowance.parse({devices:[
    {peerId:'shared',nodeId:b,plan:'Pro'}, {peerId:'shared',nodeId:c,plan:'max'},
    {peerId:'shared',nodeId:d,verifiedUltra:true},
  ]});
  const app = await Application.open(root,[{id:'shared',projects:[projectId],tokenSha256:'b'.repeat(64)}],
    {claude:{models:['fixture'],allowance:policy,run:async()=>{throw Error('no inference')}}});
  const input = new PassThrough(), output = new PassThrough();
  const lines = createInterface({input:output});
  const frames = lines[Symbol.asyncIterator]();
  const next = async () => JSON.parse((await frames.next()).value);
  const running = serveStdio(app,input,output);
  let id = 0;
  const read = async (nodeId:string) => {
    input.write(JSON.stringify({id:++id,operation:'capabilities',nodeId,peerId:'shared',input:{subscribeChanges:1}})+'\n');
    const response = await next();
    assert.equal(response.id, id);
    assert.equal(response.result.engines.claude.acodePlanSource, 'asas');
    return response.result.engines.claude.claudePlan;
  };
  const assign = (plan:string|null) => quotaAdminRequest(root,{operation:'plan',peerId:'shared',nodeId:c,plan});
  try {
    assert.equal(await read(b),'Pro');
    assert.equal(await read(c),'Max');
    assert.equal(await read(d),'Ultra');
    assert.equal(app.broker.meter.activity('shared',b).verifiedUltra,false);
    assert.equal(app.broker.meter.activity('shared',d).verifiedUltra,true);
    assert.equal(app.broker.meter.ultraBudget('shared',c),undefined);
    assert.equal(app.broker.meter.acodePlan('other',c),undefined);
    assert.equal(app.broker.meter.acodePlan('shared'),undefined);
    await assert.rejects(assign('enterprise'));
    await assert.rejects(quotaAdminRequest(root,{operation:'plan',peerId:'shared',nodeId:node('e'),plan:'Max'}));
    for (const [value,expected] of [['Ultra','Ultra'],[null,'Max'],['Pro','Pro']] as const) {
      assert.deepEqual(await assign(value),{acodePlan:expected});
      assert.deepEqual(await next(),{nodeId:c,peerId:'shared',changed:2});
      assert.equal(await read(c),expected);
      assert.equal(!!app.broker.meter.ultraBudget('shared',c),expected==='Ultra');
    }
    const cycle = app.broker.meter.view('shared',c).cycleId;
    await quotaAdminRequest(root,{operation:'reset',peerId:'shared',nodeId:c,expectedCycleId:cycle});
    assert.equal(app.broker.meter.acodePlan('shared',c),'Pro');
  } finally { input.end(); await running; lines.close(); output.end(); }
  const reopened = new QuotaStore(root,policy);
  await reopened.load();
  const defaults = new QuotaStore(root);
  assert.equal(defaults.acodePlan('shared',b),'Ultra');
  assert.equal(defaults.activity('shared',b).verifiedUltra,false);
  assert.ok(defaults.ultraBudget('shared',b));
  assert.equal(reopened.acodePlan('shared',c),'Pro');
  assert.equal(reopened.acodePlan('shared',d),'Ultra');
  assert.equal(new QuotaStore(root,{...owner,windows:{week:{planTokens:500}}}).acodePlan('shared',b),'Ultra');
});
