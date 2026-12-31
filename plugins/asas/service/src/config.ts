import { AcodeAllowance, allowanceDevices } from './quota';
import { z } from 'zod';
import path from 'node:path';
import { CodexProfile } from './codex/process';
import { claudeEngine } from './claude';
import { codexEngine } from './codex/engine';
import type { Engines } from './broker';
import { cachedControls, claudeDisplayCache, modelSettingsForCatalog, confirmClaudeSelection, discoverClaudeControls, readCodexControls } from './controls';
import { discoverCodexMetadata } from './codex/metadata';

const models = z.array(z.string().min(1).max(200)).min(1).max(100);
export const Configuration = z.object({ directory: z.string().refine(path.isAbsolute),
  acodeAllowance: AcodeAllowance.optional(),
  admissionDiagnostics: z.string().refine(path.isAbsolute).optional(),
  host: z.string().default('127.0.0.1'), port: z.number().int().min(0).max(65535).default(7843),
  models: models.optional(), executable: z.string().optional(),
  peers: z.array(z.object({ id: z.string().min(1).max(200), tokenSha256: z.string().regex(/^[a-f0-9]{64}$/),
    connectionOnly: z.boolean().optional(), projects: z.array(z.string().regex(/^[a-f0-9]{64}$/)).max(100).default([]) }).strict()).min(1).max(100),
  codex: CodexProfile.optional(), claude: z.object({ models: models.optional(), executable: z.string().optional() }).strict().optional(),
  tlsFiles: z.object({ cert: z.string(), key: z.string() }).strict().optional(),
}).strict();
export function enginesFor(config: z.infer<typeof Configuration>): Engines {
  const engines: Engines = {};
  if (config.codex) {
    const profile = config.codex;
    engines.codex = { models: profile.models, run: codexEngine(config.directory, profile),
      admissionControls: () => readCodexControls(profile.catalog, profile.models, profile.effort),
      controls: cachedControls(() => discoverCodexMetadata(config.directory, profile)) };
  }
  const claude = config.claude || (!config.codex ? { models: config.models, executable: config.executable } : undefined);
  if (config.acodeAllowance && allowanceDevices(config.acodeAllowance).some(device =>
    !config.peers.some(peer => peer.id === device.peerId))) throw Error('Acode allowance requires an existing authenticated peer');
  if (claude) {
    const controls = cachedControls(() => discoverClaudeControls(config.directory, claude.models, claude.executable),
      claudeDisplayCache(config.directory, claude.models, claude.executable));
    const resolveSettings = modelSettingsForCatalog(controls, confirmClaudeSelection);
    engines.claude = { liveInput: true, allowance: config.acodeAllowance, models: claude.models ?? [], run: claudeEngine(config.directory, claude.executable), controls,
      offered: async () => Object.keys((await controls()).models),
      confirm: (model, effort, ultracode) => resolveSettings(config.directory, claude.executable, model, effort, ultracode) };
  }
  return engines;
}
