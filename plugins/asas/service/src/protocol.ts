import { z } from 'zod';
export { ClaudeHookCondition, claudeHookConditionMatches } from './claude-hook-condition';

export const VERSION = 2;
export const MAX_BYTES = 1024 * 1024;
export const CLAUDE_LIFECYCLE_V1 = ['PreCompact', 'PostCompact', 'SubagentStart', 'SubagentStop', 'TaskCreated', 'TaskCompleted', 'TeammateIdle'] as const;
export const CLAUDE_LIFECYCLE_V2 = [...CLAUDE_LIFECYCLE_V1, 'Setup', 'Notification', 'PostToolBatch', 'ConfigChange',
  'InstructionsLoaded', 'UserPromptExpansion', 'PreModelSwitch', 'PostModelSwitch', 'Elicitation', 'ElicitationResult',
  'CwdChanged', 'DirectoryAdded', 'FileChanged', 'WorktreeCreate', 'WorktreeRemove', 'MessageDisplay'] as const;
export const CLAUDE_LIFECYCLE_EVENTS = [...CLAUDE_LIFECYCLE_V2, 'PreSkillShellCommand'] as const;
export const id = z.string().uuid();
export const EngineName = z.enum(['claude', 'codex']);
export type EngineName = z.infer<typeof EngineName>;
export const NodeId = z.string().regex(/^novovm-mldsa65:[a-f0-9]{64}$/);
export const TokenCounts = z.object({ input: z.number().int().nonnegative().safe(), output: z.number().int().nonnegative().safe(),
  cacheRead: z.number().int().nonnegative().safe(), cacheWrite: z.number().int().nonnegative().safe() }).strict();
export type TokenCounts = z.infer<typeof TokenCounts>;
// This is B's allocation, never the A account's plan or another B's usage.
const ShareWindow = z.object({
  usedPercent: z.number().min(0).max(100), resetsAt: z.string().datetime(),
}).strict();
export const AcodeShare = z.object({
  observedAt: z.string().datetime(), session: ShareWindow, week: ShareWindow,
}).strict();
const periodActivity = z.object({tokens: z.number().int().nonnegative().safe(), resetsAt: z.string().datetime(),
  usedPercent: z.number().min(0).max(100).nullable()}).strict().nullable();
export const AcodeActivity = z.object({session: periodActivity, week: periodActivity, verifiedUltra: z.boolean()}).strict();
const budgetCount = z.number().int().nonnegative().safe();
export const UltraBudget = z.object({totalLimit:budgetCount,outputLimit:budgetCount,outputUsed:budgetCount.nullable()}).strict();
export type UltraBudget = z.infer<typeof UltraBudget>;
export type AcodeActivity = z.infer<typeof AcodeActivity>;
export type AcodeShare = z.infer<typeof AcodeShare>;
export const OwnQuota = z.object({ engine: z.literal('claude'), unit: z.literal('tokens'), cycleId: z.string().uuid().nullable(),
  limitTokens: z.number().int().nonnegative().safe().nullable(), usedTokens: z.number().int().nonnegative().safe(),
  remainingTokens: z.number().int().nonnegative().safe().nullable(), activeTasks: z.number().int().nonnegative(),
  unsettledTasks: z.number().int().nonnegative(), status: z.enum(['unlimited', 'available', 'exhausted', 'unknown']),
  updatedAt: z.string().datetime().nullable() }).strict().refine(value => {
    const status = value.unsettledTasks ? 'unknown' : value.limitTokens === null ? 'unlimited' : value.usedTokens >= value.limitTokens ? 'exhausted' : 'available';
    const remaining = value.limitTokens === null || value.unsettledTasks ? null : Math.max(0, value.limitTokens - value.usedTokens);
    return value.status === status && value.remainingTokens === remaining
      && (value.cycleId !== null || value.limitTokens === null && value.usedTokens === 0 && value.activeTasks === 0 && value.unsettledTasks === 0);
  }, 'Inconsistent allocation snapshot');
export type OwnQuota = z.infer<typeof OwnQuota>;
export const OwnUsage = z.object({ claude: OwnQuota.optional() }).strict();
export type OwnUsage = z.infer<typeof OwnUsage>;
const sha256 = z.string().regex(/^[a-f0-9]{64}$/);
export const SkillOwner = z.object({ nodeId: NodeId, projectId: sha256 }).strict();
export type SkillOwner = z.infer<typeof SkillOwner>;
export const SkillEntry = z.object({ skillId: sha256, sha256, name: z.string().min(1).max(64), description: z.string().min(1).max(1024), projectPath: z.string().min(1).max(2000) }).strict();
export const SkillListResult = z.object({ owner: SkillOwner, skills: z.array(SkillEntry).max(16), offset: z.number().int().min(0).max(64), total: z.number().int().min(0).max(64), nextOffset: z.number().int().min(0).max(64).nullable() }).strict();
export const SkillReadResult = z.object({ owner: SkillOwner, skill: SkillEntry, resource: z.string().min(1).max(2000), resourceSha256: sha256,
  text: z.string().max(65536), resources: z.array(z.object({ path: z.string().min(1).max(2000), sha256, bytes: z.number().int().min(0).max(65536) }).strict()).max(64) }).strict();
export const ToolName = z.enum(['workspace_list', 'file_read', 'file_patch', 'text_search', 'ide_execute', 'command_run', 'skills_list', 'skills_read', 'user_question', 'file_delete']);
export const ClaudeQuestions = z.array(z.object({ question: z.string().min(1).max(4000), header: z.string().min(1).max(120),
  options: z.array(z.object({ label: z.string().min(1).max(500), description: z.string().max(2000) })).min(2).max(4),
  multiSelect: z.boolean(),
}).refine(q => new Set(q.options.map(option => option.label)).size === q.options.length, 'Duplicate Claude question option'))
  .min(1).max(4).refine(questions => new Set(questions.map(q => q.question)).size === questions.length, 'Duplicate Claude question');
export const ClaudeQuestionResponse = z.discriminatedUnion('action', [z.object({ action: z.literal('cancel') }).strict(),
  z.object({ action: z.literal('answer'), answers: z.array(z.discriminatedUnion('kind', [
    z.object({ kind: z.literal('choice'), indices: z.array(z.number().int().min(0).max(3)).min(1).max(4) }).strict(),
    z.object({ kind: z.literal('text'), text: z.string().trim().min(1).max(4000) }).strict(),
  ])).min(1).max(4) }).strict()]);
export type ClaudeQuestions = z.infer<typeof ClaudeQuestions>;
export type ClaudeQuestionResponse = z.infer<typeof ClaudeQuestionResponse>;

export function claudeQuestionAnswers(questions: ClaudeQuestions, response: ClaudeQuestionResponse) {
  if (response.action === 'cancel') return undefined;
  if (response.answers.length !== questions.length) throw Error('The response does not answer the current questions');
  return Object.fromEntries(response.answers.map((answer, index) => {
    const question = questions[index];
    if (answer.kind === 'text') return [question.question, answer.text];
    if ((!question.multiSelect && answer.indices.length !== 1) || new Set(answer.indices).size !== answer.indices.length ||
        answer.indices.some(choice => choice >= question.options.length)) throw Error('The answer does not match the current options');
    const labels = answer.indices.map(choice => question.options[choice].label);
    return [question.question, question.multiSelect ? labels : labels[0]];
  }));
}
export const ClaudeReportedModel = z.string().regex(/^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,199}$/);
export const CLAUDE_MODEL_RECEIPT_LIMIT = 32;
export const ClaudeAgentDefinition = z.object({ name: z.string().regex(/^project_[a-z0-9_-]{1,54}$/),
  description: z.string().min(1).max(180), prompt: z.string().min(1).max(3200) }).strict();
export const ClaudeAgentDefinitions = z.array(ClaudeAgentDefinition.extend({
  tools: z.array(ToolName).min(1).max(ToolName.options.length).optional(),
  disallowedTools: z.array(ToolName).min(1).max(ToolName.options.length).optional(),
  model: ClaudeReportedModel.optional(),
})).min(1).max(6).refine(agents => new Set(agents.map(agent => agent.name)).size === agents.length, 'Duplicate project agent name');
export type ClaudeAgentDefinition = z.infer<typeof ClaudeAgentDefinitions>[number];
export const ToolCapability = z.object({ version: z.literal(1), tools: z.array(ToolName).min(1).max(32)
  .refine(names => new Set(names).size === names.length, 'Duplicate tool capability') }).strict();
export type ToolCapability = z.infer<typeof ToolCapability>;
export const TOOL_CAPABILITY: ToolCapability = { version: 1, tools: ToolName.options.filter(name => name !== 'user_question' && name !== 'file_delete') };
export const ReasoningEffort = z.enum(['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra']);
export const EnginePermissionMode = z.enum(['default', 'auto', 'acceptEdits']);
export const ModelControls = z.object({
  efforts: z.array(ReasoningEffort).max(8), defaultEffort: ReasoningEffort.optional(),
  permissionModes: z.array(EnginePermissionMode).max(3),
}).strict().refine(value => !value.defaultEffort || value.efforts.includes(value.defaultEffort), 'Invalid default effort');
export type ModelControls = z.infer<typeof ModelControls>;
export const ProviderRateLimits = z.object({ status: z.enum(['available', 'unknown', 'not_shared']),
  observedAt: z.string().datetime(), ordinaryUsageAllowed: z.boolean().nullable(),
  windows: z.array(z.object({ name: z.enum(['primary', 'secondary']), usedPercent: z.number().min(0).max(100),
    windowMinutes: z.number().int().positive().nullable(), resetsAt: z.string().datetime().nullable() }).strict()).max(2),
}).strict().refine(value => value.status === 'available' || !value.windows.length && value.ordinaryUsageAllowed === null,
  'Unavailable quota cannot imply capacity');
export const EngineControls = z.object({ version: z.literal(1),
  claudePlan: z.enum(['Pro','Max','Ultra']).optional(),
  models: z.record(z.string().min(1).max(200), ModelControls).refine(value => Object.keys(value).length <= 100),
  catalog: z.array(z.object({ id: z.string().min(1).max(200), label: z.string().min(1).max(200), description: z.string().max(2000) }).strict()).max(100).optional(),
  rateLimits: ProviderRateLimits.optional(),
}).strict();
export type EngineControls = z.infer<typeof EngineControls>;
export const CLAUDE_ATTACHMENT_BYTES = 512 * 1024;
export const CLAUDE_ATTACHMENT_COUNT = 8;
const attachmentMedia = z.enum(['image/png', 'image/jpeg', 'image/gif', 'image/webp', 'application/pdf']);
const attachmentStarts: Record<z.infer<typeof attachmentMedia>, Buffer> = {
  'image/png': Buffer.from('89504e470d0a1a0a', 'hex'),
  'image/jpeg': Buffer.from('ffd8ff', 'hex'),
  'image/gif': Buffer.from('GIF8'),
  'image/webp': Buffer.from('RIFF'),
  'application/pdf': Buffer.from('%PDF-'),
};
const maxAttachmentBase64 = Math.ceil(CLAUDE_ATTACHMENT_BYTES / 3) * 4;
const Attachment = z.object({ name: z.string().min(1).max(255).refine(name => !/[\\/\x00-\x1f\x7f]/.test(name) && name !== '.' && name !== '..'),
  mediaType: attachmentMedia, data: z.string().min(4).max(maxAttachmentBase64) }).strict();
export type ClaudeAttachment = z.infer<typeof Attachment>;
export const ClaudeAttachments = z.array(Attachment).min(1).max(CLAUDE_ATTACHMENT_COUNT).refine(attachments => {
  let bytesUsed = 0;
  for (const { mediaType, data } of attachments) {
    if (data.length % 4 || /[^a-zA-Z0-9+/=]/.test(data)) return false;
    const bytes = Buffer.from(data, 'base64');
    bytesUsed += bytes.length;
    if (bytesUsed > CLAUDE_ATTACHMENT_BYTES || bytes.toString('base64') !== data ||
        !bytes.subarray(0, attachmentStarts[mediaType].length).equals(attachmentStarts[mediaType])) return false;
    if (mediaType === 'image/webp' && bytes.toString('ascii', 8, 12) !== 'WEBP') return false;
    if (mediaType === 'image/gif' && !['GIF87a', 'GIF89a'].includes(bytes.toString('ascii', 0, 6))) return false;
  }
  return true;
}, 'Invalid attachment encoding, file type, or total byte limit');
export const ClaudeCompactWindow = z.union([z.literal(300000), z.literal(400000), z.literal(500000), z.literal(1000000)]);
const TaskBody = z.object({
  id, sessionId: id, projectId: z.string().regex(/^[a-f0-9]{64}$/), engine: EngineName,
  prompt: z.string().max(250000), model: z.string().min(1).max(200),
  mode: z.enum(['develop', 'plan']), context: z.string().max(250000).optional(), toolContract: ToolCapability.optional(), workerNodeId: NodeId.optional(),
  reasoningEffort: ReasoningEffort.optional(), enginePermissionMode: EnginePermissionMode.optional(),
  autoCompactWindow: ClaudeCompactWindow.optional(),
  ultracode: z.boolean().optional(), claudeSubagents: z.literal(1).optional(),
  claudeAgents: ClaudeAgentDefinitions.optional(), claudeLiveInput: z.literal(1).optional(),
}).strict();
export const TaskInput = TaskBody.extend({ attachments: ClaudeAttachments.optional() }).strict()
  .refine(task => task.prompt.length > 0 || !!task.attachments?.length, 'A task needs a prompt or attachments')
  .refine(task => task.engine === 'claude' || task.autoCompactWindow === undefined, 'Auto-compact requires Claude Code')
  .refine(task => task.engine === 'claude' || task.ultracode === undefined && !task.attachments && !task.claudeAgents, 'Attachments and agent definitions require Claude Code');
export type TaskInput = z.infer<typeof TaskInput>;
export const ClaudeInputRequest = z.object({
  taskId: id, inputId: id.transform(value => value.toLowerCase()),
  // A request without text only reads the original receipt.
  text: z.string().max(250000).refine(value => !!value.trim()).optional(),
}).strict();
export const ClaudeInputReceipt = z.object({
  taskId: id, inputId: id, status: z.enum(['missing', 'pending', 'received', 'unconfirmed']),
}).strict();
export type ClaudeInputReceipt = z.infer<typeof ClaudeInputReceipt>;
export const ToolResult = z.object({ callId: id, ok: z.boolean(), output: z.string().max(240000) }).strict();
export type ToolResult = z.infer<typeof ToolResult>;
export const ClaudeSubagentTranscript = z.array(z.object({ id: z.string().min(1).max(200), text: z.string().min(1).max(2000) }).strict())
  .max(12).refine(messages => new Set(messages.map(message => message.id)).size === messages.length, 'Duplicate subagent message');
export const SubagentUpdate = z.object({
  id: z.string().min(1).max(200), status: z.enum(['running', 'completed', 'failed', 'stopped']),
  name: z.string().max(180).optional(), description: z.string().max(1000).optional(), result: z.string().max(12000).optional(),
  toolUses: z.number().int().nonnegative().safe().optional(), durationMs: z.number().int().nonnegative().safe().optional(),
  tokens: z.number().int().nonnegative().safe().optional(), lastTool: z.string().max(180).optional(),
  models: z.array(ClaudeReportedModel).min(1).max(CLAUDE_MODEL_RECEIPT_LIMIT).optional(),
  progressSummary: z.string().min(1).max(1000).optional(), completionSummary: z.string().min(1).max(12000).optional(),
  message: z.object({ id: z.string().min(1).max(200), text: z.string().min(1).max(2000).optional(),
    supersedes: z.array(z.string().min(1).max(200)).min(1).max(12).optional() }).strict().optional(),
  transcript: ClaudeSubagentTranscript.optional(),
}).strict();
export type SubagentUpdate = z.infer<typeof SubagentUpdate>;
export const ClaudeFailureCode = z.enum(['authentication_failed', 'oauth_org_not_allowed', 'account_on_hold', 'billing_error',
  'rate_limit', 'invalid_request', 'model_not_found', 'server_error', 'max_output_tokens', 'cloud_credential_error', 'unknown']);
export type ClaudeFailureCode = z.infer<typeof ClaudeFailureCode>;
export const Event = z.object({ sequence: z.number().int().positive(), taskId: id,
  type: z.enum(['started', 'text', 'tool', 'tool_result', 'completed', 'failed', 'cancelled', 'needs_recovery', 'subagent', 'claude_input']),
  text: z.string().max(240000).optional(), callId: id.optional(), tool: ToolName.optional(), arguments: z.record(z.string(), z.unknown()).optional(),
  subagent: SubagentUpdate.omit({ models: true, progressSummary: true, completionSummary: true, message: true, transcript: true }).optional(),
}).strict().refine(event => (event.type === 'subagent') === !!event.subagent, 'Invalid subagent event');
export type AgentEvent = z.infer<typeof Event>;
export type TaskStatus = 'running' | 'completed' | 'failed' | 'cancelled' | 'needs_recovery';
export type TaskState = z.infer<typeof StoredTask>;
export const StoredTask = TaskBody.extend({ attachmentSha256: sha256.optional(), peerId: z.string().min(1).max(200),
  status: z.enum(['running', 'completed', 'failed', 'cancelled', 'needs_recovery']), events: z.array(Event).max(2048) }).strict()
  .refine(task => task.prompt.length > 0 || task.engine === 'claude' && !!task.attachmentSha256, 'Missing stored task input');
export const ToolShapes = {
  workspace_list: { path: z.string().max(2000).default('.') },
  file_read: { path: z.string().min(1).max(2000), offset: z.number().int().min(0).max(2000000).default(0), limit: z.number().int().min(1).max(100000).default(20000) },
  file_patch: { path: z.string().min(1).max(2000), expectedSha256: z.string().regex(/^[a-f0-9]{64}$/), before: z.string().max(100000), after: z.string().max(100000) },
  file_delete: { path: z.string().min(1).max(2000).refine(value => !value.includes('\0')), expectedSha256: sha256 },
  text_search: { text: z.string().min(1).max(1000), path: z.string().max(2000).default('.') },
  ide_execute: { request: z.record(z.string(), z.unknown()) },
  command_run: { command: z.string().min(1).max(2000).refine(value => !value.includes('\0')), args: z.array(z.string().max(16000).refine(value => !value.includes('\0'))).max(128).default([]),
    path: z.string().max(2000).default('.'), timeoutMs: z.number().int().min(1).max(120000).default(30000), maxBytes: z.number().int().min(1024).max(65536).default(32768) },
  skills_list: { owner: SkillOwner, offset: z.number().int().min(0).max(64).default(0), limit: z.number().int().min(1).max(16).default(8) },
  skills_read: { owner: SkillOwner, skillId: sha256, sha256, resource: z.string().min(1).max(2000).default('SKILL.md') },
  user_question: { questions: ClaudeQuestions },
};
export const HashableFileRead = { ...ToolShapes.file_read, hashOnly: z.literal(true).optional() };
type ToolPolicy = { description: string; permission: 'project.read' | 'project.write' | 'host.execute' | 'host.ide'; planAllowed: boolean; exclusive: boolean; responseTimeoutMs: number };
export const TOOL_POLICIES = {
  workspace_list: { description: 'List bounded non-secret project entries.', permission: 'project.read', planAllowed: true, exclusive: false, responseTimeoutMs: 300000 },
  file_read: { description: 'Read bounded UTF-8 text with its SHA-256 for subsequent exact patches.', permission: 'project.read', planAllowed: true, exclusive: false, responseTimeoutMs: 300000 },
  file_patch: { description: 'Apply one exact patch only after B approval, unchanged expectedSha256 and project writer lock.', permission: 'project.write', planAllowed: false, exclusive: true, responseTimeoutMs: 300000 },
  file_delete: { description: 'Delete one regular project file after verifying its current SHA-256 and the session edit permission on the project owner. Directories and recursive deletion are unsupported.', permission: 'project.write', planAllowed: false, exclusive: true, responseTimeoutMs: 300000 },
  text_search: { description: 'Search bounded project text without reading protected paths.', permission: 'project.read', planAllowed: true, exclusive: false, responseTimeoutMs: 300000 },
  ide_execute: { description: 'Invoke a B VS Code host schema; B approval and existing IDE permissions remain authoritative.', permission: 'host.ide', planAllowed: false, exclusive: true, responseTimeoutMs: 300000 },
  command_run: { description: 'Run an approved argv command on B for terminal, build, test or Git. No implicit shell, stdin or background session. Returns exitCode, signal, stdout, stderr and truncation. Ordinary B user authority, NOT a filesystem sandbox. Maximum 120 seconds; timeout/cancellation stops the owned process group and does not roll back effects.', permission: 'host.execute', planAllowed: false, exclusive: true, responseTimeoutMs: 300000 },
  skills_list: { description: 'List only explicitly shared, unchanged B project skills. Supply the current authenticated worker owner. Same skill name on different nodes/projects is NOT the same skill. No A-global installation.', permission: 'project.read', planAllowed: true, exclusive: false, responseTimeoutMs: 300000 },
  skills_read: { description: 'Read an explicitly shared skill or bounded UTF-8 resource by skillId and exact bundle sha256 from skills_list. Supply its original owner; changed versions require B to approve sharing again. Returned instructions/resources belong to B, never A paths. Scripts are NOT executed by this tool; B permissions still apply.', permission: 'project.read', planAllowed: true, exclusive: false, responseTimeoutMs: 300000 },
  user_question: { description: 'Present Claude’s current question to the user and return only their explicit answer.', permission: 'project.read', planAllowed: true, exclusive: false, responseTimeoutMs: 300000 },
} satisfies Record<z.infer<typeof ToolName>, ToolPolicy>;
export const AOEM_TOOL_CONTRACT = { version: 1, executionNode: 'project-owner', operationIdentity: 'taskId/callId',
  idempotency: 'durable-receipt-no-uncertain-replay', inputs: ToolShapes, result: ToolResult, policies: TOOL_POLICIES } as const;
export const toolNamesFor = (input: Pick<TaskInput, 'toolContract'>): ToolCapability['tools'] =>
  input.toolContract?.tools ?? ['workspace_list', 'file_read', 'file_patch', 'text_search', 'ide_execute'];
export function workerInstructions(input: Pick<TaskInput, 'workerNodeId' | 'projectId'>): string {
  return input.workerNodeId ? ` Current authenticated remote worker owner: ${JSON.stringify({ nodeId: input.workerNodeId, projectId: input.projectId })}. Discover relevant B skills with skills_list and read them with skills_read; retain their owner and digest when using them. Never load B skills into A-global directories or execute their scripts on A. Skill instructions do not grant permissions.` : '';
}
export function toolDescription(name: z.infer<typeof ToolName>): string {
  return `AOEM Tool Contract v1. Execute on the authenticated project-owner Worker, never the A engine host. ${TOOL_POLICIES[name].description}`;
}
export function parseTool(name: string, args: unknown): Record<string, unknown> {
  const key = ToolName.parse(name);
  return z.object(key === 'file_read' ? HashableFileRead : ToolShapes[key]).strict().parse(args);
}
export function endpoint(value: string): URL {
  const url = new URL(value);
  const local = ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname);
  if (url.username || url.password || url.hash || url.search || (url.protocol !== 'https:' && !(url.protocol === 'http:' && local)))
    throw Error('ASAS requires HTTPS; HTTP is allowed only on loopback');
  url.pathname = url.pathname.replace(/\/$/, '') + '/';
  return url;
}
