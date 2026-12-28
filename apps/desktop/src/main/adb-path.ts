// Windows: where adb is. Everything here starts plain `adb`, so its folder goes on this process's PATH (which the
// Rust core and every helper inherit). A new PATH from winget only reaches programs started later; this finds it at once.
import { existsSync, readdirSync } from 'node:fs';
import { delimiter, join } from 'node:path';

const EXE = 'adb.exe';

/** The folder of adb.exe: PATH, then winget's folders, then the Android SDK. */
export function findAdbDir(env: NodeJS.ProcessEnv = process.env): string | undefined {
  const has = (dir: string | undefined): dir is string => !!dir && existsSync(join(dir, EXE));
  const onPath = (env.PATH ?? env.Path ?? '').split(delimiter).map((d) => d.replace(/^"|"$/g, '')).find(has);
  if (onPath) return onPath;
  const local = env.LOCALAPPDATA;
  const winget: string[] = [];
  if (local) {
    const packages = join(local, 'Microsoft', 'WinGet', 'Packages');
    try {
      for (const n of readdirSync(packages)) if (n.startsWith('Google.PlatformTools')) winget.push(join(packages, n, 'platform-tools'));
    } catch {
      // nothing installed with winget
    }
    winget.push(join(local, 'Microsoft', 'WinGet', 'Links'));
  }
  const sdks = [env.ANDROID_HOME, env.ANDROID_SDK_ROOT, local && join(local, 'Android', 'Sdk')].filter((d): d is string => !!d);
  return [...winget, ...sdks.map((d) => join(d, 'platform-tools'))].find(has);
}

let found = false;

/** Puts adb's folder on this process's PATH; again at each call until there is one, so an adb installed later is found. */
export function useAdb(): boolean {
  if (found || process.platform !== 'win32') return true;
  const dir = findAdbDir();
  if (!dir) return false;
  const path = process.env.PATH ?? '';
  if (!path.split(delimiter).includes(dir)) process.env.PATH = path ? `${path}${delimiter}${dir}` : dir;
  return (found = true);
}
