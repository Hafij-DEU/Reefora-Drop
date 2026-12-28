// Reefora Drop's Rust helper for Windows (native/win-helper): shared mouse and keyboard, sound, and what the
// phone plays in Windows' media controls. It speaks the same lines as the Linux helper.
import { execFile } from 'node:child_process';
import { existsSync } from 'node:fs';
import { release } from 'node:os';
import { join } from 'node:path';
import type { Platform } from './controller.ts';
import { mark } from './i18n.ts';
import { mediaPipe } from './remote.ts';

/** The helper's path, or undefined in a build without it. `root`: the app's resources, or build/ in the source tree. */
export function winHelper(root: string, packaged: boolean): string | undefined {
  const path = join(root, packaged ? 'helper' : 'helper-win', 'reefora-drop-helper.exe');
  return existsSync(path) ? path : undefined;
}

/** A helper that takes no sound for this long is stuck. */
const STALL_MS = 10_000;

const run = (cmd: string, args: string[]) =>
  new Promise<string>((ok, no) => execFile(cmd, args, { timeout: 10_000, windowsHide: true, encoding: 'utf8' }, (e, out) => (e ? no(e) : ok(out))));

/** The class of native/win-camera (src/wire.rs), which the installer registers (build/installer.nsh). */
export const CAMERA_CLASS = '{7C1F6E0A-52D4-4B39-9E58-3F0B6AD2C871}';

/**
 * The outputs that virtual sound cables add: what is played there comes out of a recording device, so programs
 * can pick it as their microphone. Windows has no way to add a microphone without such a driver.
 */
export const isCable = (output: string): boolean => /^(CABLE|Hi-Fi Cable|CABLE-[A-D]) Input\b.*VB-Audio|Virtual Audio Cable/i.test(output);
/** What call apps show for that cable: VB-CABLE's other end is called Output. */
export const cableMic = (output: string): string => output.replace(/\bInput\b/, 'Output').replace(/ \(.*$/, '');

const NEEDS_11 = mark('A phone as a webcam needs Windows 11.');
const NOT_INSTALLED = mark('The camera is not set up on this PC. Install Reefora Drop with its installer again.');
const NO_CABLE = mark('Windows needs a virtual sound cable for this, such as the free VB-CABLE. Install it, then press Start again.');

/** This PC's sound, and other devices' sound on its speakers (WASAPI; both s16le 48 kHz stereo). */
export function mediaPlatformWin(helper: string | undefined): Pick<Platform, 'captureAudio' | 'speakerSink' | 'cameraSink' | 'micSink' | 'mediaMissing' | 'micName'> {
  if (!helper) return {};
  let cable: string | undefined;
  const missing: { camera: string | null; mic: string | null } = { camera: null, mic: NO_CABLE };
  const look = {
    camera: async () => {
      if (Number(release().split('.')[2]) < 22_000) return NEEDS_11;
      const reg = join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'reg.exe');
      return run(reg, ['query', `HKLM\\SOFTWARE\\Classes\\CLSID\\${CAMERA_CLASS}\\InprocServer32`, '/ve']).then(() => null, () => NOT_INSTALLED);
    },
    mic: async () => {
      const outputs = await run(helper, ['sound-devices']).then((s) => JSON.parse(s) as string[], () => []);
      cable = outputs.find(isCable);
      return cable ? null : NO_CABLE;
    },
  };
  const mediaMissing = async (kind: 'camera' | 'mic') => (missing[kind] = await look[kind]());
  void mediaMissing('camera');
  void mediaMissing('mic');
  return {
    mediaMissing,
    micName: () => (cable ? cableMic(cable) : undefined),
    // back-to-back JPEG pictures -> the webcam "Reefora Drop camera"
    cameraSink: (_name, turn) => {
      if (missing.camera) throw new Error(missing.camera);
      return mediaPipe(helper, ['camera-sink', ...(turn?.mirror ? ['--mirror'] : []), ...(turn?.rotate ? ['--rotate', String(turn.rotate)] : [])], 'in');
    },
    // s16le 48 kHz mono -> the cable
    micSink: () => {
      if (!cable) {
        void mediaMissing('mic');
        throw new Error(NO_CABLE);
      }
      return mediaPipe(helper, ['sound-sink', '--name', 'Reefora Drop', '--to', cable, '--mono'], 'in', { stallMs: STALL_MS });
    },
    captureAudio: () => mediaPipe(helper, ['sound-capture'], 'out'),
    speakerSink: (name) => mediaPipe(helper, ['sound-sink', '--name', `Reefora Drop: ${name.replace(/\p{C}/gu, '').slice(0, 40) || 'Phone'}`], 'in', { stallMs: STALL_MS }),
  };
}
