import type { Readable, Writable } from 'node:stream';
import { ClaudeInputRequest, ClaudeInputReceipt, UltraBudget, AcodeActivity, AcodeShare, Event, id, TaskInput, ToolResult, MAX_BYTES, VERSION, OwnUsage, EngineControls, type AgentEvent, type TaskStatus } from './protocol';
import { followTask } from './client';

const IPC_TIMEOUT_MS = 35_000;
// The first native network reply includes discovery, UCA login and capabilities.
const NETWORK_STARTUP_TIMEOUT_MS = 60_000;

export class NativeClient {
  ownUsage?: OwnUsage;
  ultraBudget?: UltraBudget;
  acodeActivity?: AcodeActivity;
  acodeShare?: AcodeShare;
  private revision = 0;
  private subscribed = false;
  private readonly changes = new Set<(bits: number) => void>();
  onChange(listener: (bits: number) => void) {
    this.changes.add(listener);
    return () => { this.changes.delete(listener); };
  }
  private waitForTaskChange(before: number, signal?: AbortSignal) {
    signal?.throwIfAborted();
    if (this.closed) throw Error('ASAS IPC closed; inspect original task');
    if (before !== this.revision) return;
    return new Promise<void>((resolve, reject) => {
      const abort = () => { off(); reject(signal?.reason); };
      const off = this.onChange(bits => {
        if (bits && !(bits & 1)) return;
        off(); signal?.removeEventListener('abort', abort);
        if (bits) resolve(); else reject(Error('ASAS IPC closed; inspect original task'));
      });
      signal?.addEventListener('abort', abort, {once:true});
    });
  }
  private nextId = 0;
  private buffer = Buffer.alloc(0);
  private closed = false;
  private pending = new Map<number, { resolve: (value: any) => void; reject: (error: Error) => void; timer: NodeJS.Timeout }>();
  constructor(private input: Readable, private output: Writable, private peerId: string, private network = false) {
    input.on('data', this.data); input.once('end', this.end); input.once('close', this.end);
    input.once('error', this.error); output.once('error', this.error); output.once('close', this.end);
  }
  private request(operation: string, value?: unknown, signal?: AbortSignal): Promise<any> {
    if (this.closed || this.pending.size >= 16) return Promise.reject(Error('ASAS IPC unavailable or busy'));
    signal?.throwIfAborted();
    const requestId = this.nextId++, frame = JSON.stringify({ id: requestId, operation: this.network && operation === 'health' ? 'capabilities' : operation,
      ...(this.network ? { input: value } : operation === 'health' ? {} : { peerId: this.peerId, input: value }) }) + '\n';
    if (Buffer.byteLength(frame) > MAX_BYTES) return Promise.reject(Error('ASAS IPC request exceeds limit'));
    const timeout = this.network && requestId === 0 && operation === 'health' ? NETWORK_STARTUP_TIMEOUT_MS : IPC_TIMEOUT_MS;
    return new Promise((resolve, reject) => {
      const abort = () => { clearTimeout(timer); this.pending.delete(requestId); reject(Error('ASAS IPC cancelled; task effects may persist')); };
      const timer = setTimeout(() => { signal?.removeEventListener('abort', abort); this.pending.delete(requestId); reject(Error('ASAS IPC timed out; do not replay')); }, timeout);
      this.pending.set(requestId, { timer, resolve: value => { signal?.removeEventListener('abort', abort); resolve(value); }, reject: error => { signal?.removeEventListener('abort', abort); reject(error); } });
      signal?.addEventListener('abort', abort, { once: true });
      this.output.write(frame, error => { if (error) this.close(); });
    });
  }
  private data = (chunk: Buffer) => {
    try {
      this.buffer = Buffer.concat([this.buffer, chunk]); let end: number;
      while ((end = this.buffer.indexOf(10)) >= 0) {
        if (end > MAX_BYTES) throw Error('ASAS IPC response exceeds limit');
        const value = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(this.buffer.subarray(0, end)));
        this.buffer = this.buffer.subarray(end + 1);
        if (this.network && Object.keys(value).length === 1 && [1,2,3].includes(value.changed)) {
          if (value.changed & 1) this.revision++;
          for (const listener of [...this.changes]) listener(value.changed);
          continue;
        }
        if (!Number.isSafeInteger(value.id) || ('result' in value) === ('error' in value)) throw Error('Invalid ASAS IPC envelope');
        const pending = this.pending.get(value.id); if (!pending) continue;
        clearTimeout(pending.timer); this.pending.delete(value.id);
        if ('error' in value) pending.reject(Error('ASAS application rejected request; no automatic replay')); else pending.resolve(value.result);
      }
      if (this.buffer.length > MAX_BYTES) throw Error('ASAS IPC partial frame exceeds limit');
    } catch { this.close(); }
  };
  private end = () => this.close();
  private error = () => this.close();
  close() {
    if (this.closed) return; this.closed = true;
    for (const stream of [this.input, this.output]) if (!stream.closed) {
      const ignoreLateError = () => {}; stream.on('error', ignoreLateError); stream.once('close', () => stream.off('error', ignoreLateError));
    }
    this.input.off('data', this.data); this.input.off('end', this.end); this.input.off('close', this.end);
    this.input.off('error', this.error); this.output.off('error', this.error); this.output.off('close', this.end);
    for (const pending of this.pending.values()) { clearTimeout(pending.timer); pending.reject(Error('ASAS IPC closed; inspect original task')); }
    this.pending.clear();
    for (const listener of [...this.changes]) listener(0);
    this.changes.clear();
  }
  async health(signal?: AbortSignal, selection?: { projectId: string; sessionId: string; model: string; effort?: string; ultracode?: boolean }) { const value = await this.request('health', {
    acceptEditsCapability: 1, ...(this.network && {subscribeChanges:1}), ...(selection ? { claudeSelection: selection } : {}),
  }, signal); if (value.version !== VERSION) throw Error('ASAS protocol version mismatch');
    this.subscribed = this.network && value.changeStream === 1;
    this.ultraBudget = value.ultraBudget === undefined ? undefined : UltraBudget.parse(value.ultraBudget);
    this.acodeActivity = value.acodeActivity === undefined ? undefined : AcodeActivity.parse(value.acodeActivity);
    this.acodeShare = value.acodeShare === undefined ? undefined : AcodeShare.parse(value.acodeShare);
    this.ownUsage = value.ownUsage === undefined ? undefined : OwnUsage.parse(value.ownUsage); return value; }
  async submit(input: TaskInput, signal?: AbortSignal) {
    if (this.network && !this.subscribed) throw Error('Update ASAS for change notifications before submitting');
    return this.request('submit', TaskInput.parse(input), signal);
  }
  async events(taskId: string, after: number, signal?: AbortSignal): Promise<{ status: TaskStatus; events: AgentEvent[]; activeCallIds: string[] }> {
    let value;
    for (;;) {
      const before = this.revision;
      value = await this.request('events', { taskId: id.parse(taskId), after, waitMs: this.network ? 0 : 1000 }, signal);
      if (this.network && !this.subscribed && value.status === 'running' && value.events?.length === 0)
        throw Error('ASAS change stream unavailable; preserve original cursor and update ASAS');
      if (!this.subscribed || value.status !== 'running' || !Array.isArray(value.events) || value.events.length) break;
      await this.waitForTaskChange(before, signal);
    }
    this.ultraBudget = value.ultraBudget === undefined ? undefined : UltraBudget.parse(value.ultraBudget);
    this.acodeActivity = value.acodeActivity === undefined ? undefined : AcodeActivity.parse(value.acodeActivity);
    this.acodeShare = value.acodeShare === undefined ? undefined : AcodeShare.parse(value.acodeShare);
    this.ownUsage = value.ownUsage === undefined ? undefined : OwnUsage.parse(value.ownUsage);
    if (!['running', 'completed', 'failed', 'cancelled', 'needs_recovery'].includes(value.status) || !Array.isArray(value.events)
      || !Array.isArray(value.activeCallIds) || !value.activeCallIds.every((callId: unknown) => id.safeParse(callId).success)) throw Error('Invalid ASAS task page');
    return { status: value.status, events: value.events.map((event: unknown) => Event.parse(event)), activeCallIds: value.activeCallIds };
  }
  async result(taskId: string, result: ToolResult, signal?: AbortSignal) { await this.request('result', { taskId: id.parse(taskId), result: ToolResult.parse(result) }, signal); }
  async claudeInput(taskId: string, inputId: string, text?: string, signal?: AbortSignal) {
    const request = ClaudeInputRequest.parse({ taskId, inputId, text });
    const result = ClaudeInputReceipt.parse(await this.request('claude_input', request, signal));
    if (result.taskId !== taskId || result.inputId !== request.inputId) throw Error('Mismatched Claude input receipt');
    return result;
  }
  async cancel(taskId: string) { await this.request('cancel', { taskId: id.parse(taskId) }); }
  follow(input: TaskInput, receiptFile: string, execute: (event: AgentEvent) => Promise<ToolResult>, receive: (event: AgentEvent) => unknown, signal: AbortSignal) {
    return followTask(this, input, receiptFile, execute, receive, signal);
  }
}

/** B-only process interface. No application principal is supplied by B. */
export class NetworkClient extends NativeClient {
  constructor(input: Readable, output: Writable) { super(input, output, '', true); }
  override async health(signal?: AbortSignal, selection?: { projectId: string; sessionId: string; model: string; effort?: string; ultracode?: boolean }) {
    const value = await super.health(signal, selection);
    if (value.remoteRouteReady !== true || !Array.isArray(value.projects) || !value.projects.every((id: unknown) => typeof id === 'string' && /^[a-f0-9]{64}$/.test(id))
      || value.projects.length > 256 || typeof value.peerId !== 'string' || !value.peerId || value.peerId.length > 200
      || typeof value.serverNodeId !== 'string' || !/^novovm-mldsa65:[a-f0-9]{64}$/.test(value.serverNodeId)
      || !value.engines || typeof value.engines !== 'object' || Array.isArray(value.engines)
      || !Object.entries(value.engines).length || Object.entries(value.engines).some(([name, engine]: [string, any]) =>
        !['codex', 'claude'].includes(name) || !Array.isArray(engine?.models) || !engine.models.length || engine.models.length > 512
        || engine.models.some((model: unknown) => typeof model !== 'string' || !model.trim() || model.length > 200))) throw Error('Invalid authenticated ASAS capabilities');
    for (const engine of Object.values(value.engines) as any[]) if (engine.controls !== undefined) {
      engine.controls = EngineControls.parse(engine.controls);
      if (Object.keys(engine.controls.models).some(model => !engine.models.includes(model))) throw Error('Controls outside authorized model list');
      if (engine.controls.catalog?.some((model: { id: string }) => !engine.models.includes(model.id))) throw Error('Catalog outside authorized model list');
    }
    return value;
  }
}
