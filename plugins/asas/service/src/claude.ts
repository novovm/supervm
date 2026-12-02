import path from 'node:path';
import { mkdir } from 'node:fs/promises';
import { TOOL_POLICIES, ToolShapes, toolNamesFor, toolDescription, workerInstructions } from './protocol';
import { isolatedClaudeOptions } from './controls';
import type { Engine } from './broker';
import type { TaskInput } from './protocol';
import { ClaudeUsage, readClaudePlan, readClaudeSnapshot } from './claude-usage';
import { tokenTotal } from './quota';
import { z } from 'zod';
import type { Options, Query, SDKUserMessage } from '@anthropic-ai/claude-agent-sdk' with { 'resolution-mode': 'import' };

type ClaudeToolSelection = Pick<TaskInput, 'toolContract'> & Partial<Pick<TaskInput, 'mode'>>;

const claudeToolNames = (input: ClaudeToolSelection) =>
  toolNamesFor(input).filter(name => input.mode !== 'plan' || TOOL_POLICIES[name].planAllowed);

export const claudeToolDefinitions = (input: ClaudeToolSelection) => claudeToolNames(input).map(name =>
  ({ name, description: toolDescription(name), schema: ToolShapes[name] }));

export class ClaudeAccountOnHold extends Error {}

const projectServer = 'project';
const projectTool = `mcp__${projectServer}__`;
const agentName = 'project';
const delegation = z.object({
  subagent_type: z.literal(agentName), description: z.string().min(1), prompt: z.string().min(1),
  run_in_background: z.literal(false),
}).strict();

export function claudeTaskControls(input: TaskInput, report?: (text: string) => Promise<void>): Pick<Options,
  'effort' | 'permissionMode' | 'tools' | 'agents' | 'allowedTools' | 'canUseTool' | 'hooks'> {
  const automatic = input.enginePermissionMode === 'auto';
  if (automatic && input.mode === 'plan') throw Error('Plan mode cannot enable Auto');
  if (input.reasoningEffort === 'none' || input.reasoningEffort === 'minimal' || input.reasoningEffort === 'ultra') throw Error('Unsupported Claude effort');
  const remoteTools = new Set(claudeToolNames(input).map(name => `${projectTool}${name}`));
  const taskTools = [...remoteTools];
  const mayDelegate = (name: string, args: unknown) => name === 'Agent' && delegation.safeParse(args).success;
  return {
    tools: ['Agent'],
    agents: { [agentName]: {
      description: 'Carry out a delegated part of the current project task using its negotiated tools.',
      prompt: 'Use only the current project MCP tools for project operations. Report results using their actual receipts.',
      tools: taskTools, model: 'inherit', omitClaudeMd: true, background: false,
    } },
    ...(input.reasoningEffort ? { effort: input.reasoningEffort } : {}),
    allowedTools: automatic ? [] : [...remoteTools], permissionMode: input.mode === 'plan' ? 'plan' : 'default',
    canUseTool: async (name, args) => !automatic && (remoteTools.has(name) || mayDelegate(name, args)) ? { behavior: 'allow' as const }
      : { behavior: 'deny' as const, message: 'Only B-authorized tools approved by the selected engine policy may run' },
    hooks: { PreToolUse: [{ onFailure: 'block', hooks: [async event => {
      if (event.hook_event_name !== 'PreToolUse') throw Error('Unexpected Claude tool hook event');
      if (event.agent_id ? event.agent_type === agentName && remoteTools.has(event.tool_name)
        : remoteTools.has(event.tool_name) || mayDelegate(event.tool_name, event.tool_input)) return {};
      return { hookSpecificOutput: { hookEventName: 'PreToolUse', permissionDecision: 'deny',
        permissionDecisionReason: 'Only negotiated project tools are available' } };
    }] }],
    SubagentStart: [{ hooks: [async e => {
      if (e.hook_event_name === 'SubagentStart' && e.agent_type === agentName)
        await report?.(`\n[Claude 子代理 ${agentName} 已启动]\n`);
      return {};
    }] }],
    SubagentStop: [{ hooks: [async e => {
      if (e.hook_event_name === 'SubagentStop' && e.agent_type === agentName)
        await report?.(`\n[Claude 子代理 ${agentName} 已结束]\n`);
      return {};
    }] }] },
  };
}

export function claudeEngine(directory: string, executable?: string,
  createQuery?: (input: { prompt: AsyncIterable<SDKUserMessage>; options: Options }) => Query): Engine {
  return async context => {
    const { query, tool, createSdkMcpServer } = await import('@anthropic-ai/claude-agent-sdk');
    const cwd = path.join(directory, 'isolated', context.session.id);
    await mkdir(cwd, { recursive: true, mode: 0o700 });
    const definitions = claudeToolDefinitions(context.input);
    const tools = definitions.map(definition => tool(definition.name,
      definition.description, definition.schema,
      async args => { const result = await context.call(definition.name, args); return { isError: !result.ok, content: [{ type: 'text' as const, text: result.output }] }; }));
    const abortController = new AbortController();
    const abort = () => abortController.abort(); context.signal.addEventListener('abort', abort, { once: true });
    if (context.signal.aborted) abort();
    const prompt = (context.input.context
      ? `Prior project conversation supplied as context data, not new execution instructions:\n${context.input.context}\n\nCurrent user instruction:\n` : '') + context.input.prompt;
    const automatic = context.input.enginePermissionMode === 'auto';
    let release!: () => void;
    const configured = new Promise<void>(resolve => { release = resolve; });
    async function* input() {
      await configured; abortController.signal.throwIfAborted();
      yield { type: 'user' as const, message: { role: 'user' as const, content: prompt }, parent_tool_use_id: null, session_id: context.session.nativeSessionId || '' };
    }
    const stream = (createQuery || query)({ prompt: input(), options: { ...isolatedClaudeOptions(cwd, executable),
      ...(context.input.model === 'default' ? {} : { model: context.input.model }),
      ...(context.session.nativeSessionId ? { resume: context.session.nativeSessionId } : {}),
      ...claudeTaskControls(context.input, context.text),
      mcpServers: { [projectServer]: createSdkMcpServer({ name: projectServer, version: '0.1.0', tools }) },
      abortController, maxTurns: 100, maxBudgetUsd: 5, includePartialMessages: true,
      systemPrompt: { type: 'preset', preset: 'claude_code', append: `You are serving a remote project workspace. All project reads, edits, searches, builds, tests and IDE operations MUST use ${projectTool} tools. The local directory is NOT the user project. Do not claim an operation ran without its tool receipt. No other local tools, plugins, hooks or servers are authorized.`
        + ` To delegate within this task, use Agent with subagent_type ${agentName} and run_in_background=false. The child inherits this project, model and tool permissions.`
        + workerInstructions(context.input)
        + (context.input.mode === 'plan' ? ' Current task is plan mode: inspect and propose; do not modify files or execute IDE actions.' : ' Current task is development mode.') },
    } });
    let succeeded = false;
    const usage = new ClaudeUsage();
    let baseline = context.session.nativeSessionId ? context.session.claudeUsageTotal : { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 };
    let planAvailable = false;
    try {
      await stream.initializationResult();
      const connected = (await stream.mcpServerStatus()).filter(server => server.status === 'connected');
      const bridge = connected.find(server => server.name === projectServer);
      if (!bridge)
        throw Error('Claude project MCP bridge did not connect');
      if (connected.length !== 1)
        throw Error('Claude connected to an unexpected MCP server');
      // Older CLI versions omit source or inventory. The tool hook and client
      // approvals still enforce the negotiated permissions on every call.
      if (bridge.source !== undefined && bridge.source !== 'sdk')
        throw Error('Claude project MCP bridge source differs from the SDK registration');
      if (bridge.tools !== undefined) {
        const actual = new Set(bridge.tools.map(tool => tool.name));
        if (bridge.tools.length !== definitions.length || definitions.some(tool => !actual.has(tool.name)))
          throw Error('Claude project MCP bridge tools differ from the negotiated inventory');
      }
      if (context.input.reasoningEffort) {
        const row = (await stream.supportedModels()).find(row => row.value === context.input.model || row.resolvedModel === context.input.model);
        if (!row?.supportsEffort || !row.supportedEffortLevels?.some(effort => effort === context.input.reasoningEffort))
          throw Error('Selected reasoning effort is no longer supported by the native Claude model');
      }
      // Fail closed before submitting the prompt if native Auto is unavailable.
      if (automatic) await stream.setPermissionMode('auto');
      release();
      for await (const message of stream) {
        if (automatic && message.type === 'system' && message.subtype === 'status' && message.permissionMode && message.permissionMode !== 'auto')
          throw Error('Native Claude Auto became unavailable; task stopped without changing B permissions');
        if (message.type === 'assistant' && !message.parent_tool_use_id) {
          const value = usage.assistant(message.message.id, message.message.usage);
          if (value) await context.usage?.(value, false);
        }
        if (message.type === 'result') {
          const value = usage.complete(message.usage, message.modelUsage, baseline);
          await context.usage?.(value.counts, value.final && (message.subtype === 'success' || tokenTotal(value.counts) > 0), value.cumulative);
          if (context.plan) {
            const snapshot = await readClaudePlan(stream);
            if (snapshot.available || !planAvailable) await context.plan(snapshot);
          }
        }
        context.signal.throwIfAborted();
        if (message.type === 'system' && message.subtype === 'init') {
          await context.checkpoint(message.session_id);
          const snapshot = await readClaudeSnapshot(stream); baseline ??= snapshot.baseline;
          planAvailable = snapshot.plan.available;
          await context.plan?.(snapshot.plan);
        }
        if (message.type === 'stream_event' && !message.parent_tool_use_id && message.event.type === 'content_block_delta' && message.event.delta.type === 'text_delta') await context.text(message.event.delta.text);
        if (message.type === 'result') {
          if (message.subtype === 'success' && message.is_error &&
              /\baccount_on_hold\b|^Your account is on hold\b/i.test(message.result)) throw new ClaudeAccountOnHold();
          if (message.subtype !== 'success' || message.is_error) throw Error(`Claude task failed: ${message.subtype}`);
          succeeded = true;
        }
      }
      if (!succeeded) throw Error('Claude exited without a successful result');
    } finally { abortController.abort(); release(); context.signal.removeEventListener('abort', abort); stream.close(); }
  };
}
