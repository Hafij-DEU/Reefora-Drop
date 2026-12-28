import { rmSync } from 'node:fs';

/** Removes a test's folder. The Drive queue keeps its database open until the app ends, and Windows removes no open file. */
export function cleanUp(dir: string): void {
  try {
    rmSync(dir, { recursive: true, force: true });
  } catch (e) {
    if (process.platform !== 'win32' || !['EPERM', 'EBUSY', 'ENOTEMPTY'].includes((e as NodeJS.ErrnoException).code ?? '')) throw e;
  }
}
