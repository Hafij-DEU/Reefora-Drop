// Updates of the app itself: the newest release and its .deb or Windows installer for the pop-up (UpdateOffer.tsx), and the
// restart afterwards. An update (the .deb, Reefora Hub) replaces app.asar under a running app. The old process keeps
// reading the new archive at the old offsets, so pages and lazy code come out as garbage: restart.
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { closeSync, existsSync, mkdtempSync, openSync, readdirSync, readFileSync, rmSync, unwatchFile, watchFile, writeSync, type Stats } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { debFor, newer, readRelease, setupFor, SOURCES, type Package, type Release } from '../shared/update.ts';

/** Call `fire` once when `file` is replaced (new inode or mtime) and has stayed put for `settle` ms. */
export function onReplaced(file: string, fire: () => void, { interval = 5000, settle = 5000 } = {}): () => void {
  let first: Stats | null = null;
  let timer: NodeJS.Timeout | undefined;
  const stop = () => {
    clearTimeout(timer);
    unwatchFile(file, check);
  };
  function check(cur: Stats, prev: Stats) {
    first ??= prev;
    clearTimeout(timer);
    if (cur.nlink === 0 && cur.ino === 0) return; // gone for now: dpkg is between unlink and rename
    if (cur.ino === first.ino && cur.mtimeMs === first.mtimeMs && cur.size === first.size) return;
    timer = setTimeout(() => {
      stop();
      fire();
    }, settle);
  }
  watchFile(file, { interval, persistent: false }, check);
  return stop;
}

const get = async (url: string, ms: number): Promise<Response> => {
  const r = await fetch(url, { headers: { accept: 'application/vnd.github+json', 'user-agent': 'reefora-update' }, signal: AbortSignal.timeout(ms) });
  if (!r.ok) throw new Error(`HTTP ${r.status}`);
  return r;
};

/** The newest release: from the own server, else from GitHub. `data` is GitHub's own answer. */
export async function newest(): Promise<{ data: unknown; release: Release }> {
  let error: unknown;
  for (const url of SOURCES) {
    try {
      const data: unknown = await (await get(url, 15_000)).json();
      const release = readRelease(data);
      if (!release) throw new Error('no release found');
      return { data, release };
    } catch (e) {
      error = e;
    }
  }
  throw error;
}

/** Saves a release's package as `file` and compares its checksum; `progress` gets percents. */
export async function download(found: Package, file: string, progress: (percent: number) => void): Promise<void> {
  const r = await get(found.url, 1_800_000);
  if (!r.body) throw new Error('The download is empty.');
  const total = Number(r.headers.get('content-length')) || 0;
  const hash = createHash('sha256');
  const out = openSync(file, 'wx', 0o600);
  let done = 0;
  let shown = -1;
  try {
    for await (const part of r.body) {
      hash.update(part);
      writeSync(out, part);
      done += part.length;
      const percent = total ? Math.min(100, Math.floor((done / total) * 100)) : 0;
      if (percent !== shown) progress((shown = percent));
    }
  } finally {
    closeSync(out);
  }
  if (hash.digest('hex') !== found.sha256) throw new Error('The download does not match its checksum, so it was not installed.');
}

/** Only an installed package can be updated here: not the AppImage, the .tar.gz, .rpm or Arch. */
export function canInstallDeb(exe = process.execPath, has: (path: string) => boolean = existsSync): boolean {
  return process.platform === 'linux' && process.arch === 'x64' && /^\/(opt|usr)\//.test(exe) && has('/usr/bin/apt-get') && has('/usr/bin/pkexec');
}

function osRelease(): string {
  try {
    return readFileSync('/etc/os-release', 'utf8');
  } catch {
    return '';
  }
}

const aptInstall = (deb: string): Promise<void> =>
  new Promise((ok, fail) => {
    execFile('/usr/bin/pkexec', ['/usr/bin/apt-get', 'install', '-y', deb], { maxBuffer: 16 << 20 }, (err, _out, stderr) => {
      if (!err) return ok();
      // 126 and 127: the password window was closed or refused
      fail(new Error(err.code === 126 || err.code === 127 ? 'The update was cancelled.' : stderr.trim().split('\n').pop() || err.message));
    });
  });

/** Only where the installer put the app: a copied or unpacked folder has no uninstaller beside it. */
export const canInstallSetup = (exe = process.execPath, has: (path: string) => boolean = existsSync): boolean =>
  process.platform === 'win32' && has(exe.replace(/([^\\/]+)$/, 'Uninstall $1'));

/**
 * Starts the installer, silently and in place; it opens the new version when it is done. Through PowerShell, as
 * the installer needs an administrator: Windows asks. Ends when the user has answered.
 */
const runSetup = (setup: string): Promise<void> =>
  new Promise((ok, fail) => {
    const powershell = join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe');
    // 1223: the person said no to Windows' question
    const command = "$i = New-Object System.Diagnostics.ProcessStartInfo $env:REEFORA_SETUP, '--updated /S --force-run'; $i.Verb = 'runas'; $i.UseShellExecute = $true; try { [void][System.Diagnostics.Process]::Start($i) } catch { $e = $_.Exception.GetBaseException(); if ($e.NativeErrorCode -eq 1223) { exit 126 }; [Console]::Error.Write($e.Message); exit 1 }";
    execFile(powershell, ['-NoProfile', '-NonInteractive', '-Command', command], { env: { ...process.env, REEFORA_SETUP: setup }, windowsHide: true }, (err, _out, stderr) => {
      if (!err) return ok();
      fail(new Error(err.code === 126 ? 'The update was cancelled.' : stderr.trim() || err.message));
    });
  });

export const TEMP = 'reefora-update-';

/** Removes what an earlier update left: the Windows installer runs on after the app has closed. */
export function cleanUpdates(dir = tmpdir()): void {
  for (const n of readdirSync(dir)) if (n.startsWith(TEMP)) rmSync(join(dir, n), { recursive: true, force: true });
}

export interface SelfUpdateOptions {
  canInstall?: () => boolean;
  /** Installs the checked file. */
  install?: (file: string) => Promise<void>;
  os?: () => string;
  windows?: boolean;
  /** Why the update has to wait (a transfer is running), or null. */
  busy?: () => string | null;
  /** The download, in percent. */
  progress?: (percent: number) => void;
}

/** The newest release and, on the user's press, its installation. */
export class SelfUpdate {
  #package: Package | undefined;
  #running = false;
  readonly #version: string;
  readonly #o: Required<SelfUpdateOptions>;

  constructor(version: string, o: SelfUpdateOptions = {}) {
    this.#version = version;
    const windows = o.windows ?? process.platform === 'win32';
    this.#o = { canInstall: windows ? canInstallSetup : canInstallDeb, install: windows ? runSetup : aptInstall, os: osRelease, busy: () => null, progress: () => undefined, ...o, windows };
  }

  /** GitHub's own answer, for the page to read (shared/update.ts); GitHub itself when the server has none. */
  async latest(): Promise<{ release: unknown; installable: boolean }> {
    const { data, release } = await newest();
    const usable = newer(release.version, this.#version) && this.#o.canInstall();
    this.#package = !usable ? undefined : this.#o.windows ? setupFor(release) : debFor(release, this.#o.os());
    return { release: data, installable: this.#package !== undefined };
  }

  /** Downloads the package that latest() found, compares its checksum and installs it (the system asks for permission). */
  async install(): Promise<void> {
    const found = this.#package;
    if (!found) throw new Error('There is no package to install.');
    if (this.#running) throw new Error('The update is already being installed.');
    const idle = () => {
      const why = this.#o.busy();
      if (why) throw new Error(why);
    };
    idle();
    this.#running = true;
    const dir = mkdtempSync(join(tmpdir(), TEMP));
    let keep = false;
    try {
      const file = join(dir, this.#o.windows ? 'ReeforaDrop-Setup.exe' : 'update.deb');
      await download(found, file, this.#o.progress);
      idle(); // one may have started meanwhile
      await this.#o.install(file);
      keep = this.#o.windows; // the installer is still running from it: cleanUpdates()
    } finally {
      this.#running = false;
      if (!keep) rmSync(dir, { recursive: true, force: true });
    }
  }
}
