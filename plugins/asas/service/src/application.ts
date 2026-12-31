import { mkdir, open, rm } from 'node:fs/promises';
import path from 'node:path';
import { Broker, type Engines, type Peer } from './broker';
import { id, VERSION, TOOL_CAPABILITY, NodeId, EngineControls } from './protocol';
import { startQuotaAdmin } from './quota-admin';

export class Application {
  private constructor(readonly broker: Broker, readonly peers: Peer[], readonly engines: Engines,
    private release: () => Promise<void>) {}
  static async open(directory: string, peers: Peer[], engines: Engines): Promise<Application> {
    if (!path.isAbsolute(directory)) throw Error('Absolute private ASAS directory required');
    if (!peers.length || new Set(peers.map(peer => peer.id)).size !== peers.length || peers.some(peer =>
      !peer.id || peer.projects.some(project => !/^[a-f0-9]{64}$/.test(project)))) throw Error('Invalid peer grants');
    if (!Object.keys(engines).length || Object.entries(engines).some(([name, engine]) => !['codex', 'claude'].includes(name)
      || !engine || !engine.offered && !engine.models.length || engine.models.some(model => !model.trim() || model.length > 200))) throw Error('Explicit engine/model allowlists required');
    await mkdir(directory, { recursive: true, mode: 0o700 });
    const lockPath = path.join(directory, 'owner.lock');
    const lock = await open(lockPath, 'wx', 0o600).catch(() => { throw Error('ASAS directory locked; inspect the owning process before recovery'); });
    let released = false;
    const release = async () => { if (!released) { released = true; await lock.close(); await rm(lockPath, { force: true }); } };
    const broker = new Broker(directory, engines);
    try { await lock.writeFile(JSON.stringify({ pid: process.pid })); await lock.sync(); await broker.load(); }
    catch (error) { await release(); throw error; }
    try {
      const admin = await startQuotaAdmin(directory, broker.meter, peers.map(peer => peer.id));
      return new Application(broker, peers, engines, async () => { try { await admin.close(); } finally { await release(); } });
    } catch (error) { await broker.close(); await release(); throw error; }
  }
  health() { return { version: VERSION, toolContract: TOOL_CAPABILITY, engines: Object.fromEntries(Object.entries(this.engines).map(([name, value]) =>
    [name, { models: value!.models, inferenceVerified: false }])), remoteRouteReady: false,
    ...(this.engines.claude ? { claudeLifecycleHooks: 1, claudeLifecycleEvents: 3, claudeModelHookConditions: 1, claudeUserQuestions: 1,
      ...(this.engines.claude.liveInput ? { claudeLiveInput: 1 } : {}), claudeAutoCompactWindow: 1, claudeSkillModelHooks: 1, claudeAttachments: 1, claudeAttachmentOnly: 1, claudeSubagents: 1, claudeFileDelete: 1,
      claudeAgentToolPolicy: 1, claudeAgentModelSelection: 1, claudeSessionModelSelection: 1 } : {}) }; }
  // Only an authenticated transport owner may resolve this local principal.
  async dispatch(peerId: string, operation: string, input: any, nodeId?: string, ucaAuthenticated = false): Promise<unknown> {
    const grant = this.peers.find(peer => peer.id === peerId);
    if (!grant) throw Error('403 unknown application principal');
    const peer = { ...grant, ucaAuthenticated, nodeId: nodeId === undefined ? undefined : NodeId.parse(nodeId) };
    // An empty legacy project list never authorizes a bearer-only caller.
    if ((ucaAuthenticated && !peer.nodeId) || (!ucaAuthenticated && !peer.projects.length)) throw Error('403 authenticated worker required');
    if (grant.connectionOnly && (!ucaAuthenticated || operation !== 'capabilities' || input?.claudeSelection !== undefined))
      throw Error('403 connection-only grant');
    const ownUsage = () => this.engines.claude ? { claude: this.broker.meter.view(peer.id, peer.nodeId) } : {};
    if (operation === 'capabilities') {
      if (this.engines.claude) await this.broker.meter.touch(peer.id, peer.nodeId);
      const health = this.health();
      for (const [name, engine] of Object.entries(this.engines)) {
        if (!engine?.controls) continue;
        try {
          // A reconnect can display the previous catalog while the provider
          // refreshes. Explicit selection and task admission still await live controls.
          const display = name === 'claude' && engine.offered && input?.subscribeChanges === 1 &&
            input.claudeSelection === undefined ? engine.controls.snapshot?.() : undefined;
          if (engine.offered) health.engines[name]!.models = display ? Object.keys(display.models) : await engine.offered();
          const metadata = display ?? (!engine.offered && engine.controls.snapshot ? engine.controls.snapshot() : await engine.controls());
          // The provider catalog used for actual turns owns the control list.
          // Enrichment from app-server is optional and can refresh independently.
          const admission = await engine.admissionControls?.();
          const controls = admission ? { ...metadata, ...admission } : metadata;
          if (controls) {
            // Never inherit the provider subscription from catalog metadata.
            const { claudePlan: _ignored, ...verified } = EngineControls.parse(controls);
            // Earlier clients strictly validate the original two-value enum.
            if (input?.acceptEditsCapability !== 1) for (const model of Object.values(verified.models))
              model.permissionModes = model.permissionModes.filter(mode => mode !== 'acceptEdits');
            Object.assign(health.engines[name]!, { controls: verified });
          }
        }
        catch { /* Unknown controls must not prevent ordinary shared programming. */ }
      }
      const engine = this.engines.claude;
      let selection;
      if (input?.claudeSelection !== undefined) {
        const { projectId, sessionId, model, effort, ultracode } = input.claudeSelection;
        if (ultracode !== undefined && typeof ultracode !== 'boolean') throw Error('Invalid ultracode setting');
        if (!engine?.confirm || typeof projectId !== 'string' || !/^[a-f0-9]{64}$/.test(projectId) ||
            (!ucaAuthenticated && !peer.projects.includes(projectId)) || !id.safeParse(sessionId).success ||
            !health.engines.claude?.models.includes(model)) throw Error('403 unauthorized selection');
        const allowed = (await engine.controls?.())?.models[model]?.efforts;
        if (effort != null && !allowed?.includes(effort)) throw Error('403 unsupported effort');
        selection = { projectId, sessionId, ...await engine.confirm(model, effort ?? undefined, ultracode) };
      }
      // Resolve after any catalog waits. Plans belong to the authenticated device
      // and are available independently of provider discovery and inference.
      if (engine) {
        const claudePlan = this.broker.meter.acodePlan(peer.id, peer.nodeId);
        Object.assign(health.engines.claude!, { acodePlanSource: 'asas', ...(claudePlan ? { claudePlan } : {}) });
      }
      return { ...health, ...(engine?.confirm ? { claudeSelectionVersion: 1 } : {}), ...(selection ? { claudeSelection: selection } : {}), peerId: peer.id, projects: ucaAuthenticated ? [] : peer.projects, ownUsage: ownUsage(), ultraBudget: this.broker.meter.ultraBudget(peer.id, peer.nodeId), acodeActivity: this.broker.meter.activity(peer.id, peer.nodeId), acodeShare: this.broker.meter.share(peer.id, peer.nodeId), ...(peer.nodeId ? { workerNodeId: peer.nodeId } : {}) };
    }
    if (operation === 'claude_input') return this.broker.claudeInput(peer, input);
    if (operation === 'submit') { const task = await this.broker.submit(peer, input); return { id: task.id, status: task.status }; }
    const taskId = id.parse(input?.taskId);
    if (operation === 'events') return { ...await this.broker.events(peer, taskId, input.after, input.waitMs), ownUsage: ownUsage(), ultraBudget: this.broker.meter.ultraBudget(peer.id, peer.nodeId), acodeActivity: this.broker.meter.activity(peer.id, peer.nodeId), acodeShare: this.broker.meter.share(peer.id, peer.nodeId) };
    if (operation === 'result') { await this.broker.result(peer, taskId, input.result); return { accepted: true }; }
    if (operation === 'cancel') { await this.broker.cancel(peer, taskId); return { cancelRequested: true }; }
    throw Error('400 unknown application operation');
  }
  async close() { try { await this.broker.close(); } finally { await this.release(); } }
}
