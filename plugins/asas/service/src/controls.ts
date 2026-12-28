import { createHash } from 'node:crypto';
import { saveJson } from './storage';
import { spawn } from 'node:child_process';
import { readFile, mkdir } from 'node:fs/promises';
import path from 'node:path';
import type { Query, Options } from '@anthropic-ai/claude-agent-sdk' with { 'resolution-mode': 'import' };
import { EngineControls, ReasoningEffort, type ModelControls } from './protocol';

export type ControlProvider = (() => Promise<EngineControls>) & { onChange?: () => void; snapshot?: () => EngineControls | undefined };

// The disk snapshot is advisory only. Never restore a provider plan, quota,
// active selection, or the live epoch used by admission and setting probes.
export function claudeDisplayCache(directory: string, models?: string[], executable?: string) {
  const file = path.join(directory, 'claude-catalog.json');
  const scope = createHash('sha256').update(JSON.stringify([models, executable])).digest('hex');
  const project = ({ version, models, catalog }: EngineControls) => ({ version, models, catalog });
  return {
    async read() {
      const saved = JSON.parse(await readFile(file, 'utf8'));
      if (saved.scope !== scope) return;
      const view = project(EngineControls.parse(saved.view));
      if (models && (Object.keys(view.models).some(m => !models.includes(m)) ||
          view.catalog?.some(row => !models.includes(row.id)))) return;
      return view;
    },
    write(value: EngineControls) { return saveJson(file, { scope, view: project(value) }); },
  };
}

export function cachedControls(load: () => Promise<EngineControls>, display?: ReturnType<typeof claudeDisplayCache>): ControlProvider {
  let restored: EngineControls | undefined, refreshFailed = false;
  if (display) void display.read().then(value => {
    if (!cached || (refreshFailed && !restored)) restored = value;
  }).catch(() => { /* Missing or invalid advisory data must not affect live discovery. */ });
  let cached: EngineControls | undefined, expires = 0, pending: Promise<EngineControls> | undefined;
  const get: ControlProvider = () => {
    if (cached && Date.now() < expires) return Promise.resolve(cached);
    return pending ??= new Promise<void>(resolve => setImmediate(resolve)).then(load).then(value => {
      const next = EngineControls.parse(value);
      const changed = refreshFailed || JSON.stringify(cached) !== JSON.stringify(next);
      refreshFailed = false;
      restored = undefined;
      if (changed && display) void display.write(next).catch(() => { /* The live epoch is authoritative. */ });
      cached = next; expires = Date.now() + 60000;
      if (changed) get.onChange?.();
      return cached;
    }).catch(() => {
      const previous = cached ?? restored;
      // A failed refresh is not an authoritative empty catalog. Retain only
      // display metadata. Selection and submission still read the empty live set.
      if (display && cached && !refreshFailed) {
        const { version, models, catalog } = cached;
        restored = { version, models, catalog };
      }
      refreshFailed = true;
      cached = { version: 1, models: {} }; expires = Date.now() + 15000;
      if (previous && JSON.stringify(previous) !== JSON.stringify(cached)) get.onChange?.();
      return cached;
    }).finally(() => { pending = undefined; });
  };
  return Object.assign(get, { snapshot: () => {
    if (refreshFailed && restored) {
      if (Date.now() >= expires) void get();
      return restored;
    }
    if (cached && Date.now() < expires) return cached;
    void get();
    // Model controls remain advisory until submit verifies them. Rate limits
    // are time-sensitive, so withhold the old account snapshot during refresh.
    return cached ? { version: cached.version, models: cached.models, catalog: cached.catalog } : restored;
  } });
}

export const isolatedClaudeOptions = (cwd: string, executable?: string): Options => ({ cwd,
  ...(executable ? { pathToClaudeCodeExecutable: executable } : {}),
  tools: [], settingSources: [], strictMcpConfig: true, settings: { disableAllHooks: true },
  // Skill expansion happens before the ordinary project tool approval path.
  managedSettings: { disableSkillShellExecution: true },
});

export async function readClaudeControls(stream: Pick<Query, 'supportedModels' | 'setModel' | 'setPermissionMode'>,
  models: string[] | undefined): Promise<EngineControls> {
  const native = await stream.supportedModels(), result: EngineControls = { version: 1, models: {} };
  const catalog: NonNullable<EngineControls['catalog']> = [];
  for (const model of models ?? [...new Set(native.map(item => item.value))]) {
    const row = native.find(row => row.value === model || row.resolvedModel === model);
    if (!row) continue;
    catalog.push({ id: model, label: row.displayName?.trim().slice(0, 200) || row.resolvedModel?.slice(0, 200) || model,
      description: row.description?.slice(0, 2000) || '' });
    const efforts = row.supportsEffort === true ? [...new Set(row.supportedEffortLevels || [])] : [];
    const controls: ModelControls = { efforts, permissionModes: ['default'] };
    // Both probes use the same isolated query; resetting permission mode
    // does not change the selected model.
    result.models[model] = controls;
    try { await stream.setModel(model); }
    catch { continue; }
    for (const mode of ['acceptEdits', 'auto'] as const) {
      if (mode === 'auto' && row.supportsAutoMode !== true) continue;
      try {
        const selected = await stream.setPermissionMode(mode);
        if (selected?.mode === mode || (mode === 'auto' && !selected?.mode)) controls.permissionModes.push(mode);
      } catch { /* Account/model restrictions take precedence over catalog hints. */ }
      finally { await stream.setPermissionMode('default'); }
    }
  }
  return EngineControls.parse({ ...result, catalog });
}

// Share only provider metadata within the existing controls snapshot.
// Every request still checks the peer/project and gets its own session acknowledgement.
export function modelSettingsForCatalog(controls: ControlProvider, probe: typeof confirmClaudeSelection) {
  const epochs = new WeakMap<EngineControls, Map<string, ReturnType<typeof probe>>>();
  return async (...args: Parameters<typeof probe>) => {
    const catalog = await controls();
    const [, , model, effort, ultra] = args;
    if (!Object.hasOwn(catalog.models, model)) throw Error('Claude model no longer offered');
    const key = JSON.stringify([model, effort, !!ultra]);
    let entries = epochs.get(catalog);
    if (!entries) epochs.set(catalog, entries = new Map());
    const hit = entries.get(key);
    if (hit) return hit;
    const pending = probe(...args);
    entries.set(key, pending);
    try { return await pending; }
    catch (error) { entries.delete(key); throw error; }
  };
}

export async function discoverClaudeControls(directory: string, models: string[] | undefined, executable?: string): Promise<EngineControls> {
  const { query } = await import('@anthropic-ai/claude-agent-sdk');
  const cwd = path.join(directory, 'isolated', 'capabilities'); await mkdir(cwd, { recursive: true, mode: 0o700 });
  const controller = new AbortController();
  // Initialize the official CLI without ever supplying a prompt or requesting inference.
  async function* emptyInput() {
    if (!controller.signal.aborted) await new Promise<void>(resolve => controller.signal.addEventListener('abort', () => resolve(), { once: true }));
  }
  const stream = query({ prompt: emptyInput(), options: { ...isolatedClaudeOptions(cwd, executable),
    persistSession: false, abortController: controller, permissionMode: 'default' } });
  let timer: NodeJS.Timeout | undefined;
  try {
    return await Promise.race([readClaudeControls(stream, models), new Promise<never>((_, reject) => {
      timer = setTimeout(() => { controller.abort(); stream.close(); reject(Error('Claude control discovery timed out')); }, 18000);
    })]);
  } finally { clearTimeout(timer); controller.abort(); stream.close(); }
}

// The SDK exposes getContextUsage but not get_settings. Read the official CLI
// control response so organization caps and model-specific defaults are honored.
export async function confirmClaudeSelection(directory: string, executable: string | undefined, model: string,
  effort?: NonNullable<Options['effort']>, ultracode = false) {
  const cwd = path.join(directory, 'isolated', 'capabilities'); await mkdir(cwd, { recursive: true, mode: 0o700 });
  const binary = process.platform === 'win32' ? 'claude.exe' : 'claude';
  const prefix = `@anthropic-ai/claude-agent-sdk-${process.platform}-${process.arch}`;
  const sdkPath = require.resolve('@anthropic-ai/claude-agent-sdk');
  const resolveBinary = () => {
    try { return require.resolve(prefix + '/' + binary, { paths: [path.dirname(sdkPath)] }); }
    catch (error) {
      if (process.platform !== 'linux') throw error;
      return require.resolve(prefix + '-musl/' + binary, { paths: [path.dirname(sdkPath)] });
    }
  };
  const child = spawn(executable || resolveBinary(), ['-p','--input-format','stream-json','--output-format','stream-json',
    '--verbose','--no-session-persistence','--strict-mcp-config','--tools','Workflow','--setting-sources','',
    '--settings',JSON.stringify({disableAllHooks:true,enableWorkflows:true,ultracode}), '--model',model, ...(effort ? ['--effort',effort] : [])],
    { cwd, windowsHide:true, stdio:['pipe','pipe','ignore'] });
  try {
    return await new Promise<{ model:string; resolvedModel:string; effort:string|null; ultracode?:boolean; ultracodeAvailable?:boolean }>((resolve,reject) => {
      const fail = () => reject(Error('Claude did not confirm effective session settings'));
      const send = (request_id:string, subtype:string) => child.stdin.write(JSON.stringify({type:'control_request',request_id,request:{subtype}})+'\n');
      child.on('error',fail); child.stdin.on('error',fail); child.on('close',fail);
      const timer = setTimeout(() => { fail(); child.kill(); },8000);
      child.once('close',() => clearTimeout(timer));
      let buffer = '', initialized = false;
      child.stdout.setEncoding('utf8').on('data',(chunk:string) => {
        buffer += chunk;
        if (buffer.length > 4*1024*1024) { fail(); return; }
        let end;
        while ((end = buffer.indexOf('\n')) >= 0) {
          const line = buffer.slice(0,end); buffer = buffer.slice(end+1);
          if (!line.trim()) continue;
          try {
            const frame = JSON.parse(line); if (frame.type !== 'control_response') continue;
            const r = frame.response;
            if (r.subtype !== 'success') { fail(); return; }
            if (!initialized && r.request_id === 'init') { initialized=true; send('settings','get_settings'); continue; }
            if (!initialized || r.request_id !== 'settings') continue;
            const applied = r.response?.applied;
            if (!applied || typeof applied.model !== 'string' || !applied.model.trim() || applied.model.length>200 ||
              (applied.effort !== null && !ReasoningEffort.safeParse(applied.effort).success) ||
              (effort && applied.effort !== effort)) { fail(); return; }
            if (ultracode && (applied.ultracode !== true || applied.ultracodeAvailable !== true)) {
              reject(Error('Claude did not enable Ultracode for this model')); return;
            }
            resolve({model,resolvedModel:applied.model,effort:applied.effort,
              ...(typeof applied.ultracodeAvailable === 'boolean' && {ultracodeAvailable:applied.ultracodeAvailable,ultracode:applied.ultracode === true})});
          } catch { fail(); return; }
        }
      });
      send('init','initialize');
    });
  } finally { child.stdin.end(); child.kill(); }
}

export async function readCodexControls(catalog: string, models: string[], configuredEffort?: ModelControls['defaultEffort']): Promise<EngineControls> {
  const bytes = await readFile(catalog); if (bytes.length > 8 * 1024 * 1024) throw Error('Model catalog exceeds limit');
  const rows = JSON.parse(bytes.toString('utf8')).models;
  if (!Array.isArray(rows)) throw Error('Invalid native model catalog');
  const result: EngineControls = { version: 1, models: {} };
  for (const model of models) {
    const row = rows.find(row => row.slug === model); if (!row) continue;
    const efforts = [...new Set((Array.isArray(row.supported_reasoning_levels) ? row.supported_reasoning_levels : [])
      .map((level: any) => ReasoningEffort.safeParse(level.effort)).filter((parsed: any) => parsed.success).map((parsed: any) => parsed.data))] as ModelControls['efforts'];
    const fallback = configuredEffort && efforts.includes(configuredEffort) ? configuredEffort : row.default_reasoning_level;
    result.models[model] = { efforts, permissionModes: ['default'],
      ...(efforts.includes(fallback) ? { defaultEffort: fallback } : {}) };
  }
  return EngineControls.parse(result);
}
