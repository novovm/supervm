import { z } from 'zod';
import { appendFile, rename, stat } from 'node:fs/promises';
import { id, MAX_BYTES, NodeId } from './protocol';
import type { Application } from './application';
import type { Readable, Writable } from 'node:stream';

const Request = z.object({ id: z.number().int().nonnegative().safe(), operation: z.enum(['health', 'capabilities', 'submit', 'events', 'result', 'cancel']),
  peerId: z.string().max(200).optional(), nodeId: NodeId.optional(), input: z.unknown().optional() }).strict();

const admissionReasons = new Map([
  ['503 storage requires operator recovery', 'storage_recovery'],
  ['403 authenticated worker identity required; body cannot select another B node', 'worker_binding'],
  ['403 project, engine or model not authorized', 'scope'],
  ['409 task identity reused with different input', 'task_binding'],
  ['400 requested engine control is unavailable', 'engine_control'],
  ['429 active task limit', 'task_limit'],
  ['403 session binding mismatch', 'session_binding'],
  ['409 session busy or needs operator recovery', 'session_busy'],
]);

async function recordAdmissionRejection(file: string, requestId: number, input: unknown, error: unknown): Promise<void> {
  const task = id.safeParse(input && typeof input === 'object' && 'id' in input ? input.id : undefined);
  const line = JSON.stringify({ utc: new Date().toISOString(), requestId, taskId: task.success ? task.data : undefined, reason: error instanceof z.ZodError ? 'invalid_schema'
    : error instanceof Error ? admissionReasons.get(error.message) ?? 'other' : 'other' }) + '\n';
  try {
    const size = (await stat(file).catch(() => undefined))?.size ?? 0;
    if (size >= 1024 * 1024) await rename(file, file + '.previous');
    await appendFile(file, line, { mode: 0o600 });
  } catch { /* Local diagnostics are never part of admission. */ }
}

// This is inherited local IPC, not a public authentication/transport protocol.
export async function serveStdio(app: Application, input: Readable, output: Writable, admissionDiagnostics?: string): Promise<void> {
  let buffer = Buffer.alloc(0), inflight = 0;
  const active = new Set<number>(), jobs = new Set<Promise<void>>();
  let writeFailure: Error | undefined;
  const reply = async (value: unknown) => {
    const frame = JSON.stringify(value) + '\n';
    if (Buffer.byteLength(frame) > MAX_BYTES) throw Error('IPC response exceeds limit');
    await new Promise<void>((resolve, reject) => output.write(frame, error => error ? reject(error) : resolve()));
  };
  const onOutputError = (error: Error) => { writeFailure = error; input.destroy(error); };
  output.on('error', onOutputError);
  try {
    for await (const chunk of input) {
      buffer = Buffer.concat([buffer, Buffer.from(chunk)]);
      let end: number;
      while ((end = buffer.indexOf(10)) >= 0) {
        if (end > MAX_BYTES || inflight >= 16) throw Error('IPC input budget exceeded');
        const frame = buffer.subarray(0, end); buffer = buffer.subarray(end + 1);
        const request = Request.parse(JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(frame)));
        if (active.has(request.id)) throw Error('Duplicate active IPC identity');
        active.add(request.id); inflight++;
        const job = (async () => {
          try { const result = request.operation === 'health' ? app.health()
            : await app.dispatch(request.peerId || '', request.operation, request.input, request.nodeId);
            await reply({ id: request.id, result });
          } catch (error) {
            if (admissionDiagnostics && request.operation === 'submit') void recordAdmissionRejection(admissionDiagnostics, request.id, request.input, error);
            await reply({ id: request.id, error: 'ASAS operation rejected; inspect local state; do not replay' });
          }
        })().catch(onOutputError).finally(() => { active.delete(request.id); inflight--; jobs.delete(job); });
        jobs.add(job);
      }
      if (buffer.length > MAX_BYTES) throw Error('IPC partial frame exceeds limit');
    }
    if (buffer.length) throw Error('IPC closed mid-frame');
    if (writeFailure) throw writeFailure;
  } finally { await app.close(); await Promise.allSettled(jobs); output.off('error', onOutputError); }
}
