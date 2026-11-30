import { mkdir } from 'node:fs/promises';
import path from 'node:path';
import { EngineControls, ReasoningEffort } from '../protocol';
import { CodexProcess, type CodexProfile } from './process';

type Rpc = { request<T = unknown>(method: string, params: Record<string, unknown>): Promise<T> };
export async function readCodexMetadata(rpc: Rpc, models: string[], effort: string, shareRateLimits: boolean): Promise<EngineControls> {
  const result: EngineControls = { version: 1, models: {}, catalog: [], rateLimits: {
    status: shareRateLimits ? 'unknown' : 'not_shared', observedAt: new Date().toISOString(), ordinaryUsageAllowed: null, windows: [],
  } };
  // Only the configured allowlist is exposed, even when the official catalog is broader.
  let cursor: string | null = null;
  const seen = new Set<string>();
  for (let page = 0; page < 5; page++) {
    const response: any = await rpc.request('model/list', { limit: 100, cursor, includeHidden: false });
    if (!Array.isArray(response.data) || response.data.length > 100) throw Error('Invalid official model catalog');
    for (const row of response.data) {
      const id = row.model;
      if (!models.includes(id) || seen.has(id) || row.hidden) continue;
      seen.add(id);
      const efforts = [...new Set<string>((Array.isArray(row.supportedReasoningEfforts) ? row.supportedReasoningEfforts : [])
        .map((item: any) => item.reasoningEffort).filter((value: unknown) => ReasoningEffort.safeParse(value).success))] as EngineControls['models'][string]['efforts'];
      const fallback = efforts.includes(effort as any) ? effort : row.defaultReasoningEffort;
      result.models[id] = { efforts, permissionModes: ['default'], ...(efforts.includes(fallback) ? { defaultEffort: fallback } : {}) };
      result.catalog!.push({ id, label: typeof row.displayName === 'string' ? row.displayName.slice(0, 200) || id : id,
        description: typeof row.description === 'string' ? row.description.slice(0, 2000) : '' });
    }
    if (!response.nextCursor) break;
    if (page === 4) throw Error('Official model catalog pagination exceeds limit; not truncated');
    if (typeof response.nextCursor !== 'string' || response.nextCursor === cursor) throw Error('Invalid model cursor');
    cursor = response.nextCursor;
  }
  if (shareRateLimits) try {
    const response = await rpc.request<any>('account/rateLimits/read', {});
    const snapshot = response.rateLimitsByLimitId?.codex ?? response.rateLimits;
    const windows = (['primary', 'secondary'] as const).flatMap(name => {
      const window = snapshot?.[name]; if (!window) return [];
      return [{ name, usedPercent: window.usedPercent, windowMinutes: window.windowDurationMins ?? null,
        resetsAt: window.resetsAt == null ? null : new Date(window.resetsAt * 1000).toISOString() }];
    });
    result.rateLimits = { status: windows.length ? 'available' : 'unknown', observedAt: new Date().toISOString(),
      ordinaryUsageAllowed: windows.length && typeof response.ordinaryUsageAllowed === 'boolean' ? response.ordinaryUsageAllowed : null, windows };
    EngineControls.parse(result);
  } catch { result.rateLimits = { status: 'unknown', observedAt: new Date().toISOString(), ordinaryUsageAllowed: null, windows: [] }; }
  // Never forward account IDs, email, plan, credits, upsell payload or provider raw errors.
  return EngineControls.parse(result);
}

export async function discoverCodexMetadata(directory: string, profile: CodexProfile): Promise<EngineControls> {
  const cwd = path.join(directory, 'isolated', 'codex-capabilities'); await mkdir(cwd, { recursive: true, mode: 0o700 });
  const core = await CodexProcess.start(profile, cwd, undefined, 4000);
  try { return await readCodexMetadata(core.client, profile.models, profile.effort, profile.shareRateLimits === true); }
  finally { await core.stop(); }
}
