import { readFile, mkdir, rm } from 'node:fs/promises';
import { createHash, randomUUID } from 'node:crypto';
import path from 'node:path';
import { Configuration } from '../config';
import { saveJson } from '../storage';
import { CodexProcess } from './process';
import { readCodexMetadata } from './metadata';

export const remoteModel = <T extends Record<string, unknown>>(metadata: T) => ({ ...metadata,
  shell_type: 'disabled', apply_patch_tool_type: null, experimental_supported_tools: [],
  supports_search_tool: false, tool_mode: 'direct', include_skills_usage_instructions: false,
  include_plugin_usage_instructions: false, include_apps_usage_instructions: false,
});

// Operator-only: publish a verified account catalog, never credentials or inference.
export async function refreshCodexCatalog(configFile: string, sourceFile: string, start = CodexProcess.start) {
  if (![configFile, sourceFile].every(path.isAbsolute)) throw Error('Absolute configuration and catalog paths required');
  const original = await readFile(configFile), config = Configuration.parse(JSON.parse(original.toString('utf8')));
  if (!config.codex) throw Error('Codex is not configured');
  const source = await readFile(sourceFile);
  if (source.length > 8 * 1024 * 1024) throw Error('Native model catalog exceeds limit');
  const rows: unknown = JSON.parse(source.toString('utf8')).models;
  if (!Array.isArray(rows)) throw Error('Invalid native model catalog');
  const seen = new Set<string>();
  const models = rows.filter(row => {
    if (!row || typeof row.slug !== 'string' || !row.slug.length || row.slug.length > 200 || row.hidden === true || row.visibility === 'hide') return false;
    if (seen.has(row.slug)) throw Error('Duplicate model identity in native catalog');
    seen.add(row.slug); return true;
  }).map(remoteModel);
  if (!models.length || models.length > 100) throw Error('Native catalog size unsupported; no models were truncated');
  const catalog = path.join(config.codex.home, `asas-catalog-${randomUUID()}.json`);
  const ids = models.map(row => row.slug as string);
  let published = false;
  try {
    await saveJson(catalog, { models });
    const profile = { ...config.codex, catalog, models: ids };
    const cwd = path.join(config.directory, 'isolated', 'codex-capabilities'); await mkdir(cwd, { recursive: true, mode: 0o700 });
    const core = await start(profile, cwd);
    let controls;
    try {
      const account = await core.client.request<any>('account/read', { refreshToken: false });
      if (!account.account) throw Error('Existing official Codex login unavailable');
      controls = await readCodexMetadata(core.client, ids, profile.effort, false);
    } finally { await core.stop(); }
    const available = controls.catalog || [];
    if (!available.length) throw Error('Official runtime returned no available models');
    const allowed = new Set(available.map(row => row.id));
    await saveJson(catalog, { models: models.filter(row => allowed.has(row.slug as string)) });
    const next = { ...JSON.parse(original.toString('utf8')), codex: { ...profile, models: [...allowed] } };
    Configuration.parse(next);
    // The immutable catalog is ready first; one config replacement publishes it.
    if (!(await readFile(configFile)).equals(original)) throw Error('Service configuration changed during discovery; not replaced');
    await saveJson(configFile, next); published = true;
    return { engine: 'codex', models: available, controls: controls.models,
      catalogSha256: createHash('sha256').update(await readFile(catalog)).digest('hex'),
      sourceSha256: createHash('sha256').update(source).digest('hex'), requiresReload: true, inferenceVerified: false };
  } finally {
    // A post-rename directory-sync error must not delete an already published catalog.
    if (!published) {
      const current = JSON.parse(await readFile(configFile, 'utf8'));
      if (current.codex?.catalog !== catalog) await rm(catalog, { force: true });
    }
  }
}
