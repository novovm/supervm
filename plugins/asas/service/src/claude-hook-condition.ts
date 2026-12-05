import { z } from 'zod';

const syntax = /^([\w-]+)(?:\(([^()]+)\))?$/;
export const ClaudeHookCondition = z.string().max(240).regex(syntax);

function globMatches(pattern: string, value: string) {
  const parts = pattern.split('*');
  if (parts.length === 1) return value === pattern;
  const first = parts.shift()!, last = parts.pop()!;
  if (!value.startsWith(first) || !value.endsWith(last)) return false;
  let cursor = first.length;
  const end = value.length - last.length;
  for (const part of parts) {
    const position = value.indexOf(part, cursor);
    if (position < 0 || position + part.length > end) return false;
    cursor = position + part.length;
  }
  return cursor <= end;
}

export function claudeHookConditionMatches(condition: string, tool: string, toolMatches: (name: string) => boolean, input: unknown) {
  const parsed = syntax.exec(condition);
  if (!parsed || !toolMatches(parsed[1])) return false;
  if (!parsed[2]) return true;
  if (!input || typeof input !== 'object') return false;
  const args = input as Record<string, unknown>;
  const value = ['command_run', 'Bash', 'PowerShell'].includes(tool) && typeof args.command === 'string'
    ? [args.command, ...(Array.isArray(args.args) ? args.args : [])].join(' ')
    : typeof args.path === 'string' ? args.path : typeof args.text === 'string' ? args.text : undefined;
  return value !== undefined && globMatches(parsed[2], value);
}
