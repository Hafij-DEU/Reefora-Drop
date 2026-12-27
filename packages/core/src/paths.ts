import { existsSync, lstatSync, renameSync, symlinkSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';

/**
 * `parent/now`, or `parent/before` when only that one is there: folders from the time the app was called
 * MeshDrop stay in use (received files, photo backups, synced folders).
 */
export function renamedDir(parent: string, now: string, before: string): string {
  const dir = join(parent, now);
  const old = join(parent, before);
  return !existsSync(dir) && existsSync(old) ? old : dir;
}

function configNames(): [parent: string, now: string, before: string] {
  const xdg = process.env.XDG_CONFIG_HOME;
  if (xdg) return [xdg, 'reefora-drop', 'meshdrop'];
  if (process.platform === 'win32') return [process.env.LOCALAPPDATA || join(homedir(), 'AppData', 'Local'), 'ReeforaDrop', 'MeshDrop'];
  return [join(homedir(), '.config'), 'reefora-drop', 'meshdrop'];
}

/**
 * $MESHDROP_HOME, else $XDG_CONFIG_HOME/reefora-drop, else ~/.config/reefora-drop; on Windows
 * %LOCALAPPDATA%\ReeforaDrop (local, not roaming: a device's keys never follow the user to another PC).
 * MeshDrop's folder, as long as adoptConfigDir() has not moved it.
 */
export function configDir(): string {
  return process.env.MESHDROP_HOME || renamedDir(...configNames());
}

/**
 * Moves MeshDrop's settings folder (keys, paired devices, queues) to the new name, once, and leaves a link
 * at the old place: saved paths and other apps keep finding it. When it cannot be moved, it stays in use.
 */
export function adoptConfigDir(): void {
  if (process.env.MESHDROP_HOME) return;
  const [parent, now, before] = configNames();
  const dir = join(parent, now);
  const old = join(parent, before);
  try {
    if (existsSync(dir) || !lstatSync(old).isDirectory()) return;
    renameSync(old, dir);
  } catch {
    return; // no such folder, or it is in use
  }
  try {
    symlinkSync(dir, old, process.platform === 'win32' ? 'junction' : 'dir');
  } catch {
    // only other apps and saved absolute paths would need it
  }
}
