import { z } from 'zod';
import type { SDKMessage } from '@anthropic-ai/claude-agent-sdk' with { 'resolution-mode': 'import' };
import { CLAUDE_MODEL_RECEIPT_LIMIT, ClaudeReportedModel, type SubagentUpdate } from './protocol';

const request = z.object({ description: z.string().optional(), subagent_type: z.string().optional() });
const result = z.object({ status: z.literal('completed'), agentId: z.string(),
  content: z.array(z.object({ type: z.literal('text'), text: z.string() })),
  totalToolUseCount: z.number().int().nonnegative().safe(), totalDurationMs: z.number().int().nonnegative().safe(),
  totalTokens: z.number().int().nonnegative().safe(),
});
const toolResultStatus = z.object({ status: z.string() });
const recentMessages = 12;
const streamedMessages = 24;

export class SubagentEvents {
  private readonly tracked = new Map<string, { status: SubagentUpdate['status']; progress: number; result?: string;
    backgrounded?: true; notified?: true; structured?: true; models?: Set<string>; frames?: Set<string>;
    transcript?: Map<string, string>; streamed?: number; transcriptPending?: boolean }>();
  private readonly tasks = new Map<string, string>();
  constructor(private readonly emit: (update: SubagentUpdate) => Promise<void>) {}

  async flushTranscripts() {
    for (const [id, active] of this.tracked) {
      if (!active.transcriptPending) continue;
      const transcript = Array.from(active.transcript!, ([id, text]) => ({ id, text }));
      await this.emit({ id, status: active.status, transcript });
      active.transcriptPending = false;
    }
  }

  async receive(message: SDKMessage) {
    if (message.type === 'assistant') {
      if (message.agent_id || message.parent_tool_use_id) {
        if (message.error) return;
        const id = message.agent_id ? this.tasks.get(message.agent_id) : message.parent_tool_use_id;
        const active = id && this.tracked.get(id);
        if (!active || !id) return;
        const model = ClaudeReportedModel.safeParse(message.message.model);
        const seen = active.models ??= new Set();
        const newModel = model.success && !seen.has(model.data) && seen.size < CLAUDE_MODEL_RECEIPT_LIMIT;
        if (newModel) seen.add(model.data);
        const frameId = message.uuid;
        const frames = active.frames ??= new Set();
        const transcript = active.transcript ??= new Map();
        let update: SubagentUpdate['message'];
        if (frameId && frameId.length <= 200 && !frames.has(frameId)) {
          const supersedes = (message.supersedes ?? []).filter(previous => transcript.delete(previous));
          const text = message.message.content.flatMap(block => block.type === 'text' ? [block.text] : []).join('\n').trim().slice(0, 2000);
          if (text || supersedes.length) {
            frames.add(frameId);
            if (frames.size > streamedMessages * 2) frames.delete(frames.values().next().value!);
            if (text) transcript.set(frameId, text);
            if (transcript.size > recentMessages) transcript.delete(transcript.keys().next().value!);
            if ((active.streamed ?? 0) < streamedMessages) {
              active.streamed = (active.streamed ?? 0) + 1;
              update = { id: frameId, ...(text && { text }), ...(supersedes.length && { supersedes }) };
            } else active.transcriptPending = true;
          }
        }
        if (newModel || update) await this.emit({ id, status: active.status, ...(newModel && { models: [...seen] }), ...(update && { message: update }) });
        return;
      }
      for (const block of message.message.content) {
        if (block.type !== 'tool_use' || !['Agent', 'Task'].includes(block.name) || this.tracked.has(block.id) ||
            !block.id || block.id.length > 200 || this.tracked.size >= 32) continue;
        const { data } = request.safeParse(block.input);
        this.tracked.set(block.id, { status: 'running', progress: 0 });
        await this.emit({ id: block.id, status: 'running', name: data?.subagent_type?.slice(0, 180), description: data?.description?.slice(0, 1000) });
      }
      return;
    }
    if (message.type === 'system' && ['task_started', 'task_progress', 'task_notification'].some(event => message.subtype === event)) {
      if (message.subtype !== 'task_started' && message.subtype !== 'task_progress' && message.subtype !== 'task_notification') return;
      const registered = this.tasks.get(message.task_id);
      if (registered && message.tool_use_id && registered !== message.tool_use_id) return;
      const id = message.tool_use_id ?? registered;
      const active = id && this.tracked.get(id);
      if (!id || !active) return;
      if (message.subtype === 'task_started') {
        this.tasks.set(message.task_id, id);
        if (message.is_backgrounded) active.backgrounded = true;
        return;
      }
      const usage = message.usage && { tokens: message.usage.total_tokens, toolUses: message.usage.tool_uses, durationMs: message.usage.duration_ms };
      if (message.subtype === 'task_progress') {
        if (active.status === 'running' && active.progress++ < 8) {
          const progressSummary = message.summary?.trim().slice(0, 1000);
          await this.emit({ id, status: 'running', ...usage, lastTool: message.last_tool_name?.slice(0, 180),
            ...(progressSummary && { progressSummary }) });
        }
      } else {
        if (message.ambient || active.notified || (active.status !== 'running' && active.status !== message.status)) return;
        active.notified = true;
        active.status = message.status;
        const completionSummary = message.summary.trim().slice(0, 12000);
        // Older clients display result. Keep that fallback without treating it as actual Agent output here.
        await this.emit({ id, status: message.status, ...(!active.structured && usage),
          ...(completionSummary && { completionSummary }), result: active.result ?? (completionSummary || undefined) });
      }
      return;
    }
    if (message.type !== 'user' || !Array.isArray(message.message.content)) return;
    const results = message.message.content.filter(block => block.type === 'tool_result');
    for (const block of results) {
      if (block.type !== 'tool_result') continue;
      const id = block.tool_use_id, active = this.tracked.get(id);
      if (!active || active.structured) continue;
      const metadata = results.length === 1 ? message.tool_use_result : undefined;
      const output = result.safeParse(metadata);
      if (output.success) {
        const value = output.data;
        active.status = 'completed';
        active.structured = true;
        const text = value.content.map(part => part.text).join('\n').slice(0, 12000);
        if (text) active.result = text;
        await this.emit({ id, status: 'completed', ...(text ? { result: text } : {}),
          toolUses: value.totalToolUseCount, durationMs: value.totalDurationMs, tokens: value.totalTokens });
      } else if (block.is_error) {
        if (active.status === 'running') {
          active.status = 'failed';
          await this.emit({ id, status: 'failed' });
        }
      } else if (active.status === 'running' || active.status === 'completed') {
        const status = toolResultStatus.safeParse(metadata);
        if (active.backgrounded || (status.success && status.data.status !== 'completed')) continue;
        const content = block.content;
        const text = (typeof content === 'string' ? content : (content ?? []).flatMap(part =>
          part.type === 'text' ? [part.text] : []).join('\n')).slice(0, 12000);
        if (active.status === 'completed' && (!text || text === active.result)) continue;
        active.status = 'completed';
        if (text) active.result = text;
        await this.emit({ id, status: 'completed', ...(text ? { result: text } : {}) });
      }
    }
  }
}
