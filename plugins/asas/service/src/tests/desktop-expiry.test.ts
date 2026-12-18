import test from 'node:test';
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { Application } from '../application';
import { TOOL_CAPABILITY, TOOL_POLICIES, type TaskInput } from '../protocol';

for (const cancel of [false, true]) for (const tool of ['desktop_windows', 'desktop_observe', 'desktop_action']) {
  test((cancel ? 'cancellation' : 'expiry') + ' preserves effect safety for ' + tool, async t => {
    const directory = await mkdtemp(path.join(tmpdir(), 'asas-expiry-'));
    const projectId = 'a'.repeat(64);
    const peer = { id: 'B', tokenSha256: 'b'.repeat(64), projects: [projectId], nodeId: 'novovm-mldsa65:' + 'c'.repeat(64) };
    const original = TOOL_POLICIES.ide_execute.responseTimeoutMs;
    Object.assign(TOOL_POLICIES.ide_execute, { responseTimeoutMs: cancel ? 3000 : 50 });
    t.after(() => { Object.assign(TOOL_POLICIES.ide_execute, { responseTimeoutMs: original }); });
    let runs = 0;
    const engine = { models: ['fixture'], run: async (ctx: Parameters<import('../broker').Engine>[0]) => {
      if (++runs !== 1) return;
      const result = await ctx.call('ide_execute', { request: { tool } });
      assert.equal(result.ok, false);
      assert.match(result.output, /expired/);
    }};
    const start = () => Application.open(directory, [peer], { claude: engine });
    let app = await start();
    t.after(async () => { await app.close(); await rm(directory, { recursive: true, force: true }); });
    const input: TaskInput = { id: randomUUID(), sessionId: randomUUID(), projectId, engine: 'claude', prompt: 'fixture',
      model: 'fixture', mode: 'develop', workerNodeId: peer.nodeId, toolContract: TOOL_CAPABILITY };
    await app.broker.submit(peer, input);
    let after = 0;
    for (;;) {
      const page = await app.broker.events(peer, input.id, after);
      after += page.events.length;
      if (page.status === 'running') {
        if (cancel && page.activeCallIds.length) await app.broker.cancel(peer, input.id);
        continue;
      }
      assert.deepEqual(page.activeCallIds, []);
      assert.equal(page.status, tool === 'desktop_action' ? 'needs_recovery' : cancel ? 'cancelled' : 'completed');
      break;
    }
    await app.close();
    app = await start();
    const next = app.broker.submit(peer, { ...input, id: randomUUID() });
    if (tool === 'desktop_action') await assert.rejects(next, /recovery/);
    else {
      const task = await next;
      let cursor = 0;
      for (;;) {
        const page = await app.broker.events(peer, task.id, cursor);
        cursor += page.events.length;
        if (page.status === 'running') continue;
        assert.equal(page.status, 'completed');
        break;
      }
    }
    assert.equal(runs, tool === 'desktop_action' ? 1 : 2);
  });
}
