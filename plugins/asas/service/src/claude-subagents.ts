import { z } from 'zod';
import type { SDKMessage } from '@anthropic-ai/claude-agent-sdk' with { 'resolution-mode': 'import' };
import type { SubagentUpdate } from './protocol';

const request = z.object({ description: z.string().optional(), subagent_type: z.string().optional() });
const result = z.object({ status: z.literal('completed'), agentId: z.string(),
  content: z.array(z.object({ type: z.literal('text'), text: z.string() })),
  totalToolUseCount: z.number().int().nonnegative().safe(), totalDurationMs: z.number().int().nonnegative().safe(),
  totalTokens: z.number().int().nonnegative().safe(),
});

export class SubagentEvents {
  private readonly tracked = new Map<string, { terminal: boolean; progress: number }>();
  private readonly tasks = new Map<string, string>();
  constructor(private readonly emit: (update: SubagentUpdate) => Promise<void>) {}

  async receive(message: SDKMessage) {
    if (message.type === 'assistant' && !message.parent_tool_use_id) {
      for (const block of message.message.content) {
        if (block.type !== 'tool_use' || !['Agent', 'Task'].includes(block.name) || this.tracked.has(block.id) ||
            !block.id || block.id.length > 200 || this.tracked.size >= 32) continue;
        const { data } = request.safeParse(block.input);
        this.tracked.set(block.id, { terminal: false, progress: 0 });
        await this.emit({ id: block.id, status: 'running', name: data?.subagent_type?.slice(0, 180), description: data?.description?.slice(0, 1000) });
      }
      return;
    }
    if (message.type === 'system' && ['task_started', 'task_progress', 'task_notification'].some(event => message.subtype === event)) {
      if (message.subtype !== 'task_started' && message.subtype !== 'task_progress' && message.subtype !== 'task_notification') return;
      const id = message.tool_use_id ?? this.tasks.get(message.task_id);
      const active = id && this.tracked.get(id);
      if (!id || !active) return;
      if (message.subtype === 'task_started') { this.tasks.set(message.task_id, id); return; }
      if (active.terminal) return;
      const usage = message.usage && { tokens: message.usage.total_tokens, toolUses: message.usage.tool_uses, durationMs: message.usage.duration_ms };
      if (message.subtype === 'task_progress') {
        if (active.progress++ < 8) await this.emit({ id, status: 'running', ...usage, lastTool: message.last_tool_name?.slice(0, 180) });
      } else {
        active.terminal = true;
        await this.emit({ id, status: message.status, ...usage, result: message.summary.slice(0, 12000) });
      }
      return;
    }
    if (message.type !== 'user' || !Array.isArray(message.message.content)) return;
    const results = message.message.content.filter(block => block.type === 'tool_result');
    for (const block of results) {
      if (block.type !== 'tool_result') continue;
      const id = block.tool_use_id, active = this.tracked.get(id);
      if (!active) continue;
      const output = result.safeParse(results.length === 1 ? message.tool_use_result : undefined);
      if (output.success) {
        const value = output.data;
        active.terminal = true;
        await this.emit({ id, status: 'completed', result: value.content.map(part => part.text).join('\n').slice(0, 12000),
          toolUses: value.totalToolUseCount, durationMs: value.totalDurationMs, tokens: value.totalTokens });
      } else if (!active.terminal && block.is_error) {
        active.terminal = true;
        await this.emit({ id, status: 'failed' });
      }
    }
  }
}
