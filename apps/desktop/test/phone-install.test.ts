import { createHash } from 'node:crypto';
import { chmodSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { androidApp, androidInstall, androidPhones, refusal } from '../src/main/phone-install.ts';
import { TEMP } from '../src/main/selfupdate.ts';

const APK = 'https://github.com/Hafij-DEU/Reefora-Drop/releases/download/v1.2.0/MeshDrop-1.2.0.apk';
const answer = (sha: string) => ({ tag_name: 'v1.2.0', body: '- New: x', assets: [{ browser_download_url: APK, digest: 'sha256:' + sha }] });
const SHA = createHash('sha256').update('the apk').digest('hex');

describe('the Android app from the PC', () => {
  let dir: string;
  let adb: string;
  let says = 'Success';
  const log = () => readFileSync(join(dir, 'log'), 'utf8');
  const serve = (sha = SHA) => vi.stubGlobal('fetch', async (url: string) => (url === APK ? new Response('the apk') : Response.json(answer(sha))));
  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), 'md-apk-'));
    adb = join(dir, 'adb');
    says = 'Success';
    fake();
    serve();
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    rmSync(dir, { recursive: true, force: true });
  });
  // The fake adb is a shell script: the tests that start it are skipped on Windows.
  /** A plugged-in phone with the app, one that has not said yes, and one by Wi-Fi without the app. */
  function fake() {
    writeFileSync(adb, `#!/bin/sh
echo "$@" >> ${join(dir, 'log')}
case "$*" in
  devices*) printf 'List of devices attached\\nAAA device usb:1 model:Redmi_Pad\\nBBB unauthorized usb:2\\n192.168.1.5:41000 device model:Pixel_8\\n' ;;
  "-s AAA shell dumpsys"*) echo '    versionName=1.1.0' ;;
  *" install -r "*) cat "$5" > ${join(dir, 'got')}; echo '${says}' ;;
esac
`);
    chmodSync(adb, 0o755);
  }

  it('makes a QR code of the APK itself, or of the download page', async () => {
    expect(await androidApp()).toMatchObject({ url: APK, version: '1.2.0', qrSvg: expect.stringContaining('<svg') });
    vi.stubGlobal('fetch', async () => { throw new Error('offline'); });
    const page = await androidApp();
    expect(page.url).toBe('https://github.com/Hafij-DEU/Reefora-Drop/releases/latest');
    expect(page.version).toBeUndefined();
  });

  it.skipIf(process.platform === 'win32')('lists the phones and what is on them', async () => {
    expect(await androidPhones(adb)).toEqual([
      { serial: 'AAA', model: 'Redmi Pad', state: 'device', wifi: false, version: '1.1.0' },
      { serial: '192.168.1.5:41000', model: 'Pixel 8', state: 'device', wifi: true },
      { serial: 'BBB', model: 'BBB', state: 'unauthorized', wifi: false },
    ]);
  });

  it.skipIf(process.platform === 'win32')('installs the checked APK on the chosen phone only, and opens it', async () => {
    const percents: number[] = [];
    await androidInstall('192.168.1.5:41000', (p) => percents.push(p), adb);
    expect(readFileSync(join(dir, 'got'), 'utf8')).toBe('the apk');
    expect(log()).toMatch(/-s 192\.168\.1\.5:41000 install -r .*\n-s 192\.168\.1\.5:41000 shell am start/);
    expect(log()).not.toMatch(/AAA install/);
    const left = log().match(/install -r (\S+)\/ReeforaDrop\.apk/)![1]!;
    expect(readdirSync(tmpdir()).map((n) => join(tmpdir(), n))).not.toContain(left);
    expect(left).toContain(TEMP);
  });

  it.skipIf(process.platform === 'win32')('never installs a wrong download, or on a phone that is not ready', async () => {
    serve('a'.repeat(64));
    await expect(androidInstall('AAA', () => undefined, adb)).rejects.toThrow('checksum');
    await expect(androidInstall('BBB', () => undefined, adb)).rejects.toThrow('not connected');
    await expect(androidInstall('-x', () => undefined, adb)).rejects.toThrow('not connected');
    expect(log()).not.toMatch(/install/);
  });

  it.skipIf(process.platform === 'win32')('says why the phone refused', async () => {
    says = 'Failure [INSTALL_FAILED_USER_RESTRICTED: Install canceled by user]';
    fake();
    await expect(androidInstall('AAA', () => undefined, adb)).rejects.toThrow('Install via USB');
    expect(refusal('adb: failed: Failure [INSTALL_FAILED_INSUFFICIENT_STORAGE]')).toMatch(/free space/);
    expect(refusal('Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE: signatures]')).toMatch(/another source/);
    expect(refusal('Failure [INSTALL_FAILED_SOMETHING]')).toBe('INSTALL_FAILED_SOMETHING');
    expect(refusal("adb: device 'AAA' not found")).toBe("adb: device 'AAA' not found");
  });
});
