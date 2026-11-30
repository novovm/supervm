import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, readFile, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { refreshCodexCatalog } from '../codex/catalog';
import { CodexProcess } from '../codex/process';
import { saveJson } from '../storage';

test('operator catalog refresh discovers all visible official models, preserving grants and remote-only tools', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'asas-catalog-'));
  const file = path.join(root, 'service.json'), source = path.join(root, 'models_cache.json');
  const config = { directory: path.join(root, 'tasks'), peers: [{ id: 'F', tokenSha256: 'a'.repeat(64), projects: ['b'.repeat(64)] }],
    codex: { executable: '/not-started', executableSha256: 'c'.repeat(64), home: root, catalog: path.join(root, 'old.json'), models: ['one'], effort: 'medium' },
    claude: { models: ['untouched'] } };
  const calls: string[] = []; let stopped = false;
  try {
    await saveJson(file, config);
    await saveJson(source, { models: ['one', 'two', 'not-in-runtime', 'hidden'].map(slug => ({ slug,
      hidden: slug === 'hidden', shell_type: 'local', supported_reasoning_levels: [{ effort: 'high' }] })) });
    const result = await refreshCodexCatalog(file, source, (async profile => {
      assert.deepEqual(profile.models, ['one', 'two', 'not-in-runtime']);
      return { client: { async request(method: string, params: any) {
        calls.push(method);
        if (method === 'account/read') return { account: { secret: 'never-return' } };
        assert.equal(params.includeHidden, false);
        return { data: [{ model: params.cursor ? 'two' : 'one', displayName: params.cursor ? 'Official Two' : 'Official One',
          supportedReasoningEfforts: [{ reasoningEffort: 'high' }], defaultReasoningEffort: 'high' }], nextCursor: params.cursor ? null : 'next' };
      } }, stop: async () => { stopped = true; } } as unknown as CodexProcess;
    }) as typeof CodexProcess.start);
    assert.deepEqual(result.models.map(row => row.id), ['one', 'two']);
    assert.equal(result.models[1].label, 'Official Two');
    assert.equal(result.controls.two.defaultEffort, 'high');
    assert.equal(result.inferenceVerified, false); assert.equal(stopped, true);
    assert.deepEqual(calls, ['account/read', 'model/list', 'model/list']);
    assert.ok(!JSON.stringify(result).includes('never-return'));
    const next = JSON.parse(await readFile(file, 'utf8'));
    assert.deepEqual(next.peers, config.peers); assert.deepEqual(next.claude, config.claude);
    assert.equal(next.codex.executableSha256, config.codex.executableSha256);
    assert.deepEqual(next.codex.models, ['one', 'two']);
    const catalog = JSON.parse(await readFile(next.codex.catalog, 'utf8'));
    assert.equal(catalog.models.length, 2);
    assert.ok(catalog.models.every((row: any) => row.shell_type === 'disabled' && row.apply_patch_tool_type === null && row.supports_search_tool === false));
    const before = await readFile(file);
    await assert.rejects(refreshCodexCatalog(file, source, (async () => { throw Error('runtime unavailable'); }) as typeof CodexProcess.start));
    assert.ok((await readFile(file)).equals(before));
    assert.equal((await readdir(root)).filter(name => name.startsWith('asas-catalog-')).length, 1);
  } finally { await rm(root, { recursive: true, force: true }); }
});
