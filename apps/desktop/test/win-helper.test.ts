import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { expect, it, vi } from 'vitest';

vi.mock('electron', () => ({}));
const { CAMERA_CLASS, cableMic, isCable, mediaPlatformWin, winHelper } = await import('../src/main/win-helper.ts');

it('finds the Windows helper where the installer and the source tree put it; without it there is no sound', () => {
  const root = mkdtempSync(join(tmpdir(), 'md-helper-'));
  try {
    expect(winHelper(root, true)).toBeUndefined();
    expect(mediaPlatformWin(undefined)).toEqual({});
    for (const dir of ['helper', 'helper-win']) {
      mkdirSync(join(root, dir));
      writeFileSync(join(root, dir, 'reefora-drop-helper.exe'), '');
    }
    expect(winHelper(root, true)).toBe(join(root, 'helper', 'reefora-drop-helper.exe'));
    expect(winHelper(root, false)).toBe(join(root, 'helper-win', 'reefora-drop-helper.exe'));
    expect(Object.keys(mediaPlatformWin('x.exe')).sort()).toEqual(['cameraSink', 'captureAudio', 'mediaMissing', 'micName', 'micSink', 'speakerSink']);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

it('takes only a virtual sound cable for the microphone, and names the end that programs record from', () => {
  expect(isCable('CABLE Input (VB-Audio Virtual Cable)')).toBe(true);
  expect(isCable('Line 1 (Virtual Audio Cable)')).toBe(true);
  for (const speakers of ['Speakers (Realtek(R) Audio)', 'Line Input (USB)', 'CABLE Input (Other)']) expect(isCable(speakers)).toBe(false);
  expect(cableMic('CABLE Input (VB-Audio Virtual Cable)')).toBe('CABLE Output');
  expect(cableMic('Line 1 (Virtual Audio Cable)')).toBe('Line 1');
});

it('says why there is no microphone, and starts none then', async () => {
  const p = mediaPlatformWin('no-such-helper.exe');
  expect(await p.mediaMissing!('mic')).toMatch(/virtual sound cable/);
  expect(() => p.micSink!('Phone')).toThrow(/virtual sound cable/);
  expect(p.micName!()).toBeUndefined();
});

it('the installer, the app and the camera agree on its class', () => {
  const bare = CAMERA_CLASS.replace(/[{}-]/g, '').toLowerCase();
  expect(readFileSync(join(import.meta.dirname, '../native/win-camera/src/wire.rs'), 'utf8').replaceAll('_', '')).toContain(`0x${bare}`);
  expect(readFileSync(join(import.meta.dirname, '../build/installer.nsh'), 'utf8')).toContain(CAMERA_CLASS);
});
