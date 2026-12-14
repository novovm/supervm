import { readFile } from 'node:fs/promises';
import { createHash, randomUUID } from 'node:crypto';
import path from 'node:path';
import { z } from 'zod';
import { saveJson } from './storage';
import { NodeId, OwnQuota, TokenCounts, id } from './protocol';

const count = z.number().int().nonnegative().safe();
const entitlement = z.object({ planTokens: count.positive(), resetAnchor: z.string().datetime().optional() }).strict();
const tier = z.enum(['pro', 'max', 'ultra', 'Pro', 'Max', 'Ultra']);
const label = { pro: 'Pro', max: 'Max', ultra: 'Ultra', Pro: 'Pro', Max: 'Max', Ultra: 'Ultra' } as const;
const device = z.object({
  plan: tier.optional(), verifiedUltra: z.literal(true).optional(),
  peerId: z.string().min(1).max(200), nodeId: NodeId,
}).strict();
const windows = z.object({ session: entitlement.optional(), week: entitlement }).strict().optional();
const ultraWeekly = { total: Math.floor(1_900_000_000 / 3), output: Math.floor(11_000_000 / 3) };
export const AcodeAllowance = z.union([
  device.extend({ windows }),
  z.object({ plan: tier.optional(), verifiedUltra: z.literal(true).optional(), devices: z.array(device).min(1).max(3).refine(rows =>
    new Set(rows.map(row => row.nodeId)).size === rows.length, 'Duplicate Acode device'), windows }).strict(),
]).refine(policy => [policy, ...('devices' in policy ? policy.devices : [])].every(item =>
  !item.verifiedUltra || !item.plan || label[item.plan] === 'Ultra'), 'Only Ultra may be verifiedUltra');
export type AcodeAllowance = z.infer<typeof AcodeAllowance>;
export const allowanceDevices = (policy: AcodeAllowance) => 'devices' in policy ? policy.devices : [policy];
const periods = { session: 5 * 3600000, week: 7 * 24 * 3600000 };
const Identity = z.object({ peerId: z.string().min(1).max(200), nodeId: NodeId.nullable() }).strict();
type Identity = z.infer<typeof Identity>;
const Cycle = Identity.extend({ id, acodePlan: tier.optional(), limit: count.nullable(), createdAt: z.string().datetime(), updatedAt: z.string().datetime(), lastSeenAt: z.string().datetime().nullable().default(null) }).strict();
const Entry = Identity.extend({ taskId: id, cycleId: id,
  charges: z.array(z.object({ at: count, tokens: count, output: count.optional() })).optional(), counts: TokenCounts, final: z.boolean(), active: z.boolean(), updatedAt: z.string().datetime() }).strict();
const Window = z.object({ name: z.string().min(1).max(200), usedPercent: z.number().min(0).max(100).nullable(), resetsAt: z.string().nullable() }).strict();
export const PlanSnapshot = z.object({ source: z.literal('claude-sdk/get_usage'), observedAt: z.string().datetime(),
  available: z.boolean(), windows: z.array(Window).max(32) }).strict();
export type PlanSnapshot = z.infer<typeof PlanSnapshot>;
const resetObservation = z.object({ observedAt: count, resetsAt: count }).strict();
const State = z.object({ version: z.literal(1), cycles: z.array(Cycle), entries: z.array(Entry), plan: PlanSnapshot.nullable(),
  workerNodes: z.array(NodeId).max(3).optional(),
  resets: z.object({session: resetObservation.optional(), week: resetObservation.optional()}).optional() }).strict();
export const QuotaCommand = z.discriminatedUnion('operation', [
  z.object({ operation: z.literal('report') }).strict(),
  Identity.extend({ operation: z.literal('plan'), nodeId: NodeId, plan: tier.nullable() }).strict(),
  Identity.extend({ operation: z.literal('set'), limitTokens: count.nullable() }).strict(),
  Identity.extend({ operation: z.literal('reset'), expectedCycleId: id }).strict(),
]);
const zero = (): TokenCounts => ({ input: 0, output: 0, cacheRead: 0, cacheWrite: 0 });
export const tokenTotal = (counts: TokenCounts) => {
  const value = counts.input + counts.output + counts.cacheRead + counts.cacheWrite;
  if (!Number.isSafeInteger(value)) throw Error('Token count overflow'); return value;
};
const same = (a: Identity, b: Identity) => a.peerId === b.peerId && a.nodeId === b.nodeId;

/** Local free-service budgets; not a wallet, vendor quota reset or billing ledger. */
export class QuotaStore {
  onChange?: () => void;
  private state: z.infer<typeof State> = { version: 1, cycles: [], entries: [], plan: null };
  private queue: Promise<unknown> = Promise.resolve();
  private failed = false;
  constructor(private directory: string, private allowance?: AcodeAllowance, private now = Date.now) {}
  private policy(peerId: string, nodeId?: string) {
    if (!nodeId) return;
    const device = this.allowance && allowanceDevices(this.allowance).find(row => row.peerId === peerId && row.nodeId === nodeId);
    const override = this.current({ peerId, nodeId })?.acodePlan;
    if (!device && !override) return;
    const raw = override ?? device?.plan ?? (device?.verifiedUltra ? 'Ultra' : this.allowance?.plan)
      ?? (device && this.allowance?.verifiedUltra ? 'Ultra' : undefined);
    const plan = raw && label[raw];
    return { plan, windows: device ? this.allowance?.windows : undefined,
      verifiedUltra: plan === 'Ultra' && !!device && !!(device.verifiedUltra || this.allowance?.verifiedUltra) };
  }
  acodePlan(peerId: string, nodeId?: string) {
    return this.policy(peerId, nodeId)?.plan;
  }
  private bindWorker(state: z.infer<typeof State>, nodeId?: string) {
    if (!nodeId) return;
    const configured = this.allowance ? allowanceDevices(this.allowance).map(device => device.nodeId) : [];
    const nodes = [...new Set([...configured, ...(state.workerNodes ?? [])])].slice(0, 3);
    if (!nodes.includes(nodeId)) {
      if (nodes.length >= 3) throw Error('403 ASAS already has three Acode devices');
      nodes.push(nodeId);
    }
    state.workerNodes = nodes;
  }
  private window(key: keyof typeof periods, now: number, entries: z.infer<typeof Entry>[], policy: ReturnType<QuotaStore['policy']>) {
    if (key === 'session' && policy?.verifiedUltra) return;
    const config = policy?.windows?.[key];
    const period = periods[key], anchor = this.state.resets?.[key]?.resetsAt ?? (config?.resetAnchor && Date.parse(config.resetAnchor));
    if (typeof anchor !== 'number') return;
    const start = anchor + Math.floor((now - anchor) / period) * period;
    const end = start + period;
    const preset = key === 'week' && policy?.plan === 'Ultra';
    const limit = config ? Math.floor(config.planTokens / 3) : preset ? ultraWeekly.total : undefined;
    let used = 0, output = 0, outputKnown = true, unsettled = false;
    for (const entry of entries) {
      // Older archives only identify the last observation. Charge that receipt once.
      const updated = Date.parse(entry.updatedAt);
      const charges = entry.charges ?? [{ at: updated, tokens: tokenTotal(entry.counts), output: entry.counts.output }];
      const inside = charges.filter(charge => charge.at >= start && charge.at < end);
      for (const charge of inside) used += charge.tokens;
      if (inside.length === charges.length) output += entry.counts.output;
      else for (const charge of inside) {
        if (charge.output === undefined && entry.counts.output) outputKnown = false;
        output += charge.output ?? 0;
      }
      if (!entry.active && !entry.final && updated >= start && updated < end) unsettled = true;
    }
    const usedPercent = limit === undefined ? null : limit === 0 ? 100 :
      Math.min(100, Math.max(100 * used / limit, preset ? 100 * output / ultraWeekly.output : 0));
    return { used, output, outputKnown, exhausted: usedPercent === 100, unsettled, receipt: {
      usedPercent: preset && !outputKnown && usedPercent !== 100 ? null : usedPercent, resetsAt: new Date(end).toISOString(),
    } };
  }
  private shareState(peerId: string, nodeId?: string) {
    const policy = this.policy(peerId, nodeId);
    if (!policy?.windows && policy?.plan !== 'Ultra') return;
    const entries = this.state.entries.filter(entry => entry.peerId === peerId && entry.nodeId === nodeId);
    const now = this.now(), session = this.window('session', now, entries, policy), week = this.window('week', now, entries, policy);
    return { session, week, active: entries.some(entry => entry.active), observedAt: new Date(now).toISOString() };
  }
  share(peerId: string, nodeId?: string) {
    const state = this.shareState(peerId, nodeId);
    if (!state?.session || !state.week || state.session.unsettled || state.week.unsettled ||
        state.session.receipt.usedPercent === null || state.week.receipt.usedPercent === null) return;
    return { session: state.session.receipt, week: state.week.receipt, observedAt: state.observedAt };
  }
  activity(peerId: string, nodeId?: string) {
    const entries = this.state.entries.filter(entry => entry.peerId === peerId && entry.nodeId === (nodeId ?? null));
    const now = this.now();
    const policy = this.policy(peerId, nodeId);
    const read = (key: keyof typeof periods) => {
      const value = this.window(key, now, entries, policy);
      if (!value) return null;
      return {tokens: value.used, resetsAt: value.receipt.resetsAt,
        usedPercent: policy && !value.unsettled ? value.receipt.usedPercent : null};
    };
    return {session: read('session'), week: read('week'), verifiedUltra: policy?.verifiedUltra === true};
  }
  ultraBudget(peerId: string, nodeId?: string) {
    const policy = this.policy(peerId, nodeId);
    if (policy?.plan !== 'Ultra') return;
    const week = this.shareState(peerId,nodeId)?.week;
    const override = policy.windows?.week;
    return {totalLimit: override ? Math.floor(override.planTokens / 3) : ultraWeekly.total,
      outputLimit: ultraWeekly.output, outputUsed: week?.outputKnown ? week.output : null};
  }
  assertShare(peerId: string, nodeId?: string, admitting = false) {
    const state = this.shareState(peerId, nodeId);
    if (state?.week?.exhausted || state?.session?.exhausted) throw Error('429 Acode plan allowance exhausted');
    if (admitting && state?.active) throw Error('429 Acode allocation has an active task');
  }
  private get file() { return path.join(this.directory, 'usage-v1.json'); }
  async load() {
    try { this.state = State.parse(JSON.parse(await readFile(this.file, 'utf8'))); }
    catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error; }
    if (new Set(this.state.cycles.map(cycle => cycle.id)).size !== this.state.cycles.length
      || new Set(this.state.entries.map(entry => entry.taskId)).size !== this.state.entries.length
      || this.state.entries.some(entry => !this.state.cycles.some(cycle => cycle.id === entry.cycleId && same(cycle, entry)))) throw Error('Invalid quota ownership records');
    // Lost producers are not assumed to have consumed zero tokens.
    for (const entry of this.state.entries) entry.active = false;
    await saveJson(this.file, this.state);
  }
  private mutate<T>(change: (state: z.infer<typeof State>) => T, notify = true): Promise<T> {
    const work = this.queue.then(async () => {
      if (this.failed) throw Error('503 usage storage requires operator recovery');
      const next = structuredClone(this.state), result = change(next);
      try { await saveJson(this.file, next); } catch (error) { this.failed = true; throw error; }
      this.state = next; if (notify) this.onChange?.(); return result;
    });
    this.queue = work.catch(() => undefined); return work;
  }
  private current(owner: Identity, state = this.state) {
    for (let index = state.cycles.length - 1; index >= 0; index--) if (same(state.cycles[index], owner)) return state.cycles[index];
    return undefined;
  }
  async touch(peerId: string, nodeId?: string) {
    await this.mutate(state => {
      this.bindWorker(state, nodeId);
      const owner = { peerId, nodeId: nodeId ?? null }, cycle = this.current(owner, state), now = new Date().toISOString();
      if (cycle) cycle.lastSeenAt = now;
      else state.cycles.push({ ...owner, id: randomUUID(), limit: null, createdAt: now, updatedAt: now, lastSeenAt: now });
    }, false);
  }
  view(peerId: string, nodeId?: string): OwnQuota {
    const owner = { peerId, nodeId: nodeId ?? null }, cycle = this.current(owner);
    const entries = this.state.entries.filter(entry => entry.cycleId === cycle?.id);
    const usedTokens = entries.reduce((sum, entry) => sum + tokenTotal(entry.counts), 0);
    if (!Number.isSafeInteger(usedTokens)) throw Error('Quota aggregate overflow');
    const activeTasks = entries.filter(entry => entry.active).length, unsettledTasks = entries.filter(entry => !entry.final && !entry.active).length;
    const limitTokens = cycle?.limit ?? null;
    return OwnQuota.parse({ engine: 'claude', unit: 'tokens', cycleId: cycle?.id ?? null, limitTokens, usedTokens,
      remainingTokens: limitTokens === null ? null : unsettledTasks ? null : Math.max(0, limitTokens - usedTokens),
      activeTasks, unsettledTasks, status: unsettledTasks ? 'unknown' : limitTokens === null ? 'unlimited' : usedTokens >= limitTokens ? 'exhausted' : 'available',
      updatedAt: [...entries.map(entry => entry.updatedAt), ...(cycle ? [cycle.updatedAt] : [])].sort().at(-1) ?? null });
  }
  async admit(peerId: string, nodeId: string | undefined, taskId: string) {
    await this.mutate(state => {
      this.bindWorker(state, nodeId);
      if (state.entries.some(entry => entry.taskId === taskId)) throw Error('409 usage task already admitted; no replay');
      this.assertShare(peerId, nodeId, true);
      const view = this.view(peerId, nodeId);
      if (view.limitTokens !== null && (view.status === 'unknown' || view.status === 'exhausted' || view.activeTasks))
        throw Error('429 Claude allocation exhausted, unsettled or busy');
      const owner = { peerId, nodeId: nodeId ?? null }, now = new Date(this.now()).toISOString();
      let cycle = this.current(owner, state);
      if (!cycle) { cycle = { ...owner, id: randomUUID(), limit: null, createdAt: now, updatedAt: now, lastSeenAt: null }; state.cycles.push(cycle); }
      state.entries.push({ ...owner, taskId, cycleId: cycle.id, charges: [], counts: zero(), final: false, active: true, updatedAt: now });
    });
  }
  async observe(taskId: string, counts: TokenCounts, final: boolean) {
    TokenCounts.parse(counts); tokenTotal(counts);
    return this.mutate(state => {
      const entry = state.entries.find(entry => entry.taskId === taskId);
      if (!entry || !entry.active) throw Error('409 usage producer not active');
      if (entry.final) {
        if (!final || JSON.stringify(entry.counts) !== JSON.stringify(counts)) throw Error('409 conflicting final usage');
        return;
      }
      if (Object.keys(counts).some(key => counts[key as keyof TokenCounts] < entry.counts[key as keyof TokenCounts])) throw Error('409 non-monotonic task usage');
      const previous = tokenTotal(entry.counts), delta = tokenTotal(counts) - previous;
      entry.charges ??= previous ? [{ at: Date.parse(entry.updatedAt), tokens: previous, output: entry.counts.output }] : [];
      const at = this.now();
      if (delta) entry.charges.push({ at, tokens: delta, output: counts.output - entry.counts.output });
      entry.counts = counts; entry.final = final; entry.updatedAt = new Date(at).toISOString();
    });
  }
  async finish(taskId: string) {
    await this.mutate(state => { const entry = state.entries.find(entry => entry.taskId === taskId); if (entry) { entry.active = false; entry.updatedAt = new Date(this.now()).toISOString(); } });
  }
  async plan(snapshot: PlanSnapshot) {
    await this.mutate(state => {
      state.plan = PlanSnapshot.parse(snapshot);
      if (!snapshot.available) return;
      const observedAt = Date.parse(snapshot.observedAt);
      for (const window of snapshot.windows) {
        const key = window.name === 'five_hour' ? 'session' : window.name === 'seven_day' ? 'week' : undefined;
        if (!key || !window.resetsAt) continue;
        const resetsAt = Date.parse(window.resetsAt);
        if (!Number.isFinite(resetsAt) || resetsAt <= observedAt || resetsAt - observedAt > periods[key]) continue;
        state.resets ??= {};
        if (observedAt >= (state.resets[key]?.observedAt ?? 0)) state.resets[key] = { observedAt, resetsAt };
      }
    });
  }
  async command(value: unknown) {
    const input = QuotaCommand.parse(value);
    if (input.operation === 'report') {
      await this.queue;
      const owners = new Map(this.state.cycles.map(cycle => [createHash('sha256').update(JSON.stringify([cycle.peerId, cycle.nodeId])).digest('hex'), cycle]));
      const plan = this.state.plan;
      const observedTokens = this.state.entries.reduce((sum, entry) => sum + tokenTotal(entry.counts), 0);
      if (!Number.isSafeInteger(observedTokens)) throw Error('Quota aggregate overflow');
      return { version: 1, charging: false, observedTokens, unsettledTasks: this.state.entries.filter(entry => !entry.final && !entry.active).length,
        plan: plan ? { ...plan, stale: Date.now() - Date.parse(plan.observedAt) > 300000,
        windows: plan.windows.map(window => ({ ...window, remainingPercent: window.usedPercent === null ? null : 100 - window.usedPercent,
          resetPending: window.resetsAt !== null && Date.parse(window.resetsAt) <= Date.now() })) } : null,
        clients: [...owners.values()].map(owner => ({ peerId: owner.peerId, nodeId: owner.nodeId, lastSeenAt: owner.lastSeenAt,
          acodePlan: this.acodePlan(owner.peerId, owner.nodeId ?? undefined) ?? null,
          lifetimeUsedTokens: this.state.entries.filter(entry => same(entry, owner)).reduce((sum, entry) => sum + tokenTotal(entry.counts), 0),
          ...this.view(owner.peerId, owner.nodeId ?? undefined) })),
        history: structuredClone(this.state.cycles.slice(-100)), recentTasks: structuredClone(this.state.entries.slice(-100)) };
    }
    await this.mutate(state => {
      const owner = { peerId: input.peerId, nodeId: input.nodeId }, cycle = this.current(owner, state), now = new Date().toISOString();
      if (input.operation === 'plan') {
        if (!cycle || !state.workerNodes?.includes(input.nodeId)) throw Error('409 unknown Acode device');
        if (input.plan === null) delete cycle.acodePlan;
        else cycle.acodePlan = label[input.plan];
        cycle.updatedAt = now;
      } else if (input.operation === 'set') {
        if (cycle) { cycle.limit = input.limitTokens; cycle.updatedAt = now; }
        else state.cycles.push({ ...owner, id: randomUUID(), limit: input.limitTokens, createdAt: now, updatedAt: now, lastSeenAt: null });
      } else {
        if (!cycle || cycle.id !== input.expectedCycleId) throw Error('409 quota cycle changed; reload before reset');
        if (state.entries.some(entry => entry.cycleId === cycle.id && entry.active)) throw Error('409 cannot reset an active allocation');
        state.cycles.push({ ...owner, id: randomUUID(), acodePlan: cycle.acodePlan, limit: cycle.limit, createdAt: now, updatedAt: now, lastSeenAt: cycle.lastSeenAt });
      }
    });
    if (input.operation === 'plan') return { acodePlan: this.acodePlan(input.peerId, input.nodeId) ?? null };
    return this.view(input.peerId, input.nodeId ?? undefined);
  }
  async close() { await this.queue; }
}
