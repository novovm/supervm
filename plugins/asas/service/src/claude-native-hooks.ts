import { z } from 'zod';
import type { HookCallback, HookInput, Options } from '@anthropic-ai/claude-agent-sdk' with { 'resolution-mode': 'import' };
import { CLAUDE_LIFECYCLE_EVENTS as events, TOOL_POLICIES, type TaskInput, type ToolResult } from './protocol';

export const nativeLifecycleTool = 'project_native_lifecycle_v1';
export const nativeLifecyclePrefix = 'Project native lifecycle v1: ';
type Event = typeof events[number];
const subscription = z.object({ token: z.string().regex(/^[a-f0-9]{64}$/), events: z.array(z.enum(events)).min(1).max(events.length) }).strict();
const reply = z.object({ ran: z.boolean().optional(), blocked: z.literal(true).optional(), reason: z.string().max(2000).optional(),
  context: z.string().max(24000).optional() }).strict();

const teamFields = ['team_name', 'teammate_name', 'task_id', 'task_subject', 'task_description', 'agent_id'];
const allowedFields: Record<Event, string[]> = {
  PreCompact: ['trigger', 'custom_instructions'],
  PostCompact: ['trigger', 'compact_summary'],
  SubagentStart: ['agent_id', 'agent_type'],
  SubagentStop: ['agent_id', 'agent_type', 'stop_hook_active', 'last_assistant_message'],
  TaskCreated: teamFields,
  TaskCompleted: teamFields,
  TeammateIdle: teamFields,
  Setup: ['trigger'],
  Notification: ['notification_type', 'title', 'message'],
  PostToolBatch: [],
  ConfigChange: ['source'],
  InstructionsLoaded: ['memory_type', 'load_reason'],
  UserPromptExpansion: ['expansion_type', 'command_name', 'command_source', 'command_args', 'prompt'],
  PreModelSwitch: ['from_model', 'to_model', 'source'],
  PostModelSwitch: ['from_model', 'to_model', 'source'],
  Elicitation: ['mcp_server_name', 'message', 'mode', 'elicitation_id'],
  ElicitationResult: ['mcp_server_name', 'mode', 'elicitation_id', 'action'],
  CwdChanged: [],
  DirectoryAdded: ['source'],
  FileChanged: ['event'],
  WorktreeCreate: ['name'],
  WorktreeRemove: [],
  MessageDisplay: ['turn_id', 'message_id', 'delta', 'final', 'index'],
};
const blockingEvents = new Set<Event>(['PreCompact', 'SubagentStop', 'TaskCreated', 'TaskCompleted', 'TeammateIdle',
  'ConfigChange', 'PreModelSwitch', 'PostToolBatch', 'UserPromptExpansion']);

export function nativeLifecycleCall(name: string, args: unknown) {
  if (name !== 'ide_execute' || !args || typeof args !== 'object') return false;
  const request = (args as Record<string, unknown>).request;
  return !!request && typeof request === 'object' && (request as Record<string, unknown>).tool === nativeLifecycleTool;
}

export function projectLifecycleHooks(input: TaskInput, call: (name: string, args: unknown) => Promise<ToolResult>,
  report: (text: string) => Promise<void>): NonNullable<Options['hooks']> {
  const metadata = input.context?.split('\n', 1)[0];
  if (!metadata?.startsWith(nativeLifecyclePrefix) || input.mode !== 'develop' || input.engine !== 'claude' || !input.toolContract?.tools.includes('ide_execute')) return {};
  const { token, events: selected } = subscription.parse(JSON.parse(metadata.slice(nativeLifecyclePrefix.length)));
  const hooks: NonNullable<Options['hooks']> = {};
  for (const event of new Set(selected)) {
    const handler: HookCallback = async (payload: HookInput, _callId, { signal }) => {
      if (payload.hook_event_name !== event) return {};
      signal.throwIfAborted();
      const data: Record<string, string | boolean | number | null> = {};
      for (const [key, value] of Object.entries(payload)) {
        if (!allowedFields[event].includes(key)) continue;
        if (typeof value === 'string') data[key] = value.slice(0, 12000);
        else if (typeof value === 'boolean' || value === null) data[key] = value;
        else if (typeof value === 'number' && Number.isSafeInteger(value)) data[key] = value;
      }
      if (payload.hook_event_name === 'PostToolBatch') {
        data.tool_calls = JSON.stringify(payload.tool_calls.slice(0, 64).map(tool => ({
          tool_name: tool.tool_name.slice(0, 200), tool_use_id: tool.tool_use_id.slice(0, 160),
        }))).slice(0, 12000);
      }
      const selector = String(data.trigger ?? data.agent_type ?? data.notification_type ?? data.source ??
        data.load_reason ?? data.mcp_server_name ?? data.command_name ?? '').slice(0, 200);
      let response;
      try {
        const result = await call('ide_execute', { request: { tool: nativeLifecycleTool, token, event, selector, data } });
        signal.throwIfAborted();
        if (!result.ok) throw Error('Project hook worker failed');
        response = reply.parse(JSON.parse(result.output));
      } catch (error) {
        signal.throwIfAborted();
        await report('\n[Project lifecycle hook unavailable · ' + event + ']\n');
        return {};
      }
      if (response.blocked && blockingEvents.has(event) && !(event === 'ConfigChange' && data.source === 'policy_settings')) {
        return { decision: 'block', reason: response.reason || 'The project hook rejected this operation' };
      }
      if (response.context && (event === 'SubagentStart' || event === 'PostToolBatch' || event === 'Notification' || event === 'Setup'))
        return { hookSpecificOutput: { hookEventName: event, additionalContext: response.context } };
      return {};
    };
    hooks[event] = [{ timeout: (TOOL_POLICIES.ide_execute.responseTimeoutMs - 2000) / 1000, hooks: [handler] }];
  }
  return hooks;
}
