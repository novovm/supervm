import test from 'node:test';
import assert from 'node:assert/strict';
import { readCodexMetadata } from '../codex/metadata';
import { EngineControls } from '../protocol';

const models = { data: ['allowed', 'private'].map(model => ({ model, displayName: model.toUpperCase(), description: 'Official metadata',
  supportedReasoningEfforts: [{ reasoningEffort: 'medium' }, { reasoningEffort: 'high' }], defaultReasoningEffort: 'medium' })), nextCursor: null };
test('official metadata is allowlisted; quota is private by default and no inference occurs', async () => {
  const calls: string[] = [];
  const rpc = { async request<T>(method: string): Promise<T> { calls.push(method); return models as T; } };
  const value = await readCodexMetadata(rpc, ['allowed'], 'high', false);
  assert.deepEqual(calls, ['model/list']); assert.deepEqual(Object.keys(value.models), ['allowed']);
  assert.deepEqual(value.catalog?.map(row => row.id), ['allowed']); assert.equal(value.models.allowed.defaultEffort, 'high');
  assert.equal(value.rateLimits?.status, 'not_shared');
});
test('explicitly shared provider windows are bounded and redact account/credits', async () => {
  const rpc = { async request<T>(method: string): Promise<T> { return (method === 'model/list' ? models : {
    accountId: 'never-forward', rateLimitUpsell: { secret: 'never-forward' }, ordinaryUsageAllowed: false,
    rateLimits: { primary: { usedPercent: 80, windowDurationMins: 300, resetsAt: 1800000000 }, credits: { balance: 'never-forward' } },
  }) as T; } };
  const value = await readCodexMetadata(rpc, ['allowed'], 'medium', true);
  assert.equal(value.rateLimits?.status, 'available'); assert.equal(value.rateLimits?.ordinaryUsageAllowed, false);
  assert.equal(value.rateLimits?.windows[0].usedPercent, 80); assert.ok(!JSON.stringify(value).includes('never-forward'));
});
test('missing/invalid quota never becomes 100 percent remaining', async () => {
  const rpc = { async request<T>(method: string): Promise<T> { return (method === 'model/list' ? models : { rateLimits: { primary: { usedPercent: -1 } } }) as T; } };
  const value = await readCodexMetadata(rpc, ['allowed'], 'medium', true);
  assert.equal(value.rateLimits?.status, 'unknown'); assert.deepEqual(value.rateLimits?.windows, []);
  assert.throws(() => EngineControls.parse({ version: 1, models: {}, rateLimits: { status: 'unknown', observedAt: new Date().toISOString(), ordinaryUsageAllowed: true, windows: [] } }));
});
