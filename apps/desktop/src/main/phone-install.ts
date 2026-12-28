// The Android app for a phone that does not have it: the QR code of its download, and its installation through
// adb on a phone that is connected by USB or wireless debugging.
import { execFile } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';
import QRCode from 'qrcode';
import { apkFor, PAGE } from '../shared/update.ts';
import { adbDevices } from './phonesetup.ts';
import { download, newest, TEMP } from './selfupdate.ts';

const run = promisify(execFile);
const PKG = 'io.github.hafijbge.meshdrop';

/** What the QR code opens: the APK itself, or the page with all downloads when the newest one is not known. */
export async function androidApp(): Promise<{ url: string; qrSvg: string; version?: string }> {
  const release = await newest().then((n) => n.release, () => undefined);
  const apk = release && apkFor(release);
  const url = apk?.url ?? PAGE + 'latest';
  return { url, qrSvg: await QRCode.toString(url, { type: 'svg', margin: 2, errorCorrectionLevel: 'M' }), ...(apk ? { version: release.version } : {}) };
}

export interface AndroidPhone {
  serial: string;
  model: string;
  /** 'device' is ready; 'unauthorized' waits for the question on its screen. */
  state: string;
  wifi: boolean;
  /** The version on it; absent: not installed. */
  version?: string;
}

/** The phones that adb sees, and which Reefora Drop they have. */
export async function androidPhones(adb = 'adb'): Promise<AndroidPhone[]> {
  return Promise.all(
    (await adbDevices(adb)).map(async ({ serial, model, state }) => {
      const phone: AndroidPhone = { serial, model, state, wifi: /:|_adb-tls-connect/.test(serial) };
      if (state !== 'device') return phone;
      const out = await run(adb, ['-s', serial, 'shell', 'dumpsys', 'package', PKG], { windowsHide: true, timeout: 15_000, maxBuffer: 16 << 20 }).then((r) => r.stdout, () => '');
      const version = /versionName=(\S+)/.exec(out)?.[1];
      return version ? { ...phone, version } : phone;
    }),
  );
}

/** Why Android refused, in words. */
export function refusal(output: string): string {
  const code = /INSTALL_(?:FAILED|PARSE_FAILED)_\w+/.exec(output)?.[0] ?? '';
  if (/USER_RESTRICTED|ABORTED/.test(code)) return 'The phone did not allow it. Tap Install on the phone when it asks. Xiaomi phones also need Developer options › Install via USB.';
  if (/INSUFFICIENT_STORAGE/.test(code)) return 'The phone has not enough free space.';
  if (/OLDER_SDK/.test(code)) return 'This phone is too old: Reefora Drop needs Android 10 or newer.';
  if (/VERSION_DOWNGRADE/.test(code)) return 'The phone already has a newer version.';
  if (/UPDATE_INCOMPATIBLE/.test(code)) return 'The phone has a Reefora Drop from another source. Uninstall it there first.';
  return code || output.trim().split('\n').pop() || 'Could not talk to the phone.';
}

let running = false;

/** Downloads the newest APK, compares its checksum, installs it on that phone and opens it. */
export async function androidInstall(serial: string, progress: (percent: number) => void, adb = 'adb'): Promise<void> {
  if (running) throw new Error('An installation is already running.');
  running = true;
  const dir = mkdtempSync(join(tmpdir(), TEMP));
  try {
    if (!(await adbDevices(adb)).some((d) => d.serial === serial && d.state === 'device')) throw new Error('The phone is not connected any more.');
    const apk = apkFor((await newest()).release);
    if (!apk) throw new Error('The newest version has no Android app yet. Try again later.');
    const file = join(dir, 'ReeforaDrop.apk');
    await download(apk, file, progress);
    // -r keeps the app's data when it is there already
    const out = await run(adb, ['-s', serial, 'install', '-r', file], { windowsHide: true, timeout: 300_000 }).then(
      (r) => r.stdout + r.stderr,
      (e: { stdout?: string; stderr?: string; message: string }) => `${e.stdout ?? ''}${e.stderr ?? ''}` || e.message,
    );
    if (!/^Success/m.test(out)) throw new Error(refusal(out));
    // opening it is a convenience: installed is installed
    await run(adb, ['-s', serial, 'shell', 'am', 'start', '-n', `${PKG}/.MainActivity`], { windowsHide: true, timeout: 15_000 }).catch(() => undefined);
  } finally {
    running = false;
    rmSync(dir, { recursive: true, force: true });
  }
}
