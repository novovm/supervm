import { mkdir, open, rename, rm } from 'node:fs/promises';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { setTimeout as delay } from 'node:timers/promises';

async function replace(temporary: string, file: string): Promise<void> {
  // Windows readers can briefly deny delete-sharing on the destination.
  // Retry the same synced bytes and keep the original atomic replacement.
  const backoff = [10, 25, 50, 100, 200];
  for (const wait of backoff) {
    try { await rename(temporary, file); return; }
    catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (process.platform !== 'win32' || !['EPERM', 'EACCES', 'EBUSY'].includes(code ?? '')) throw error;
      await delay(wait);
    }
  }
  await rename(temporary, file);
}

export async function saveJson(file: string, value: unknown): Promise<void> {
  await mkdir(path.dirname(file), { recursive: true, mode: 0o700 });
  const temporary = file + '.' + randomUUID();
  try {
    const handle = await open(temporary, 'wx', 0o600);
    try { await handle.writeFile(JSON.stringify(value)); await handle.sync(); } finally { await handle.close(); }
    await replace(temporary, file);
  } finally { await rm(temporary, { force: true }); }
  const directory = await open(path.dirname(file), 'r');
  try { await directory.sync(); } catch (error) { if (!['EINVAL', 'EPERM', 'EISDIR'].includes((error as NodeJS.ErrnoException).code || '')) throw error; }
  finally { await directory.close(); }
}
