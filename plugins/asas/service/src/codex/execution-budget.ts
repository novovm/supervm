/** Inference/setup time only. Remote tool waits have their own Broker deadlines. */
export class ExecutionBudget {
  private controller = new AbortController();
  private remaining: number;
  private started = 0;
  private waits = 0;
  private disposed = false;
  private timer?: NodeJS.Timeout;
  readonly signal = this.controller.signal;
  constructor(milliseconds: number, private now: () => number = () => performance.now()) {
    if (!Number.isFinite(milliseconds) || milliseconds <= 0) throw Error('Invalid Codex execution budget');
    this.remaining = milliseconds; this.arm();
  }
  private expire() { this.controller.abort(Error('Codex active execution timed out; do not replay')); }
  private arm() {
    if (this.disposed || this.signal.aborted) return;
    if (this.remaining <= 0) { this.expire(); return; }
    this.started = this.now();
    this.timer = setTimeout(() => this.expire(), this.remaining); this.timer.unref();
  }
  pause(): () => void {
    if (!this.waits++) {
      clearTimeout(this.timer);
      this.remaining -= Math.max(0, this.now() - this.started);
      if (this.remaining <= 0) this.expire();
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      if (!--this.waits) this.arm();
    };
  }
  dispose() { this.disposed = true; clearTimeout(this.timer); }
}
