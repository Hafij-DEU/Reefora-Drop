import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { canInstallDeb, cleanUpdates, SelfUpdate } from '../src/main/selfupdate.ts';
import { checkUpdate, dailyCheck, debFor, newer, readRelease, setDailyCheck, setupFor, skipVersion, SOURCES, transferRunning } from '../src/shared/update.ts';

const FILES = 'https://github.com/Hafij-DEU/Reefora-Drop/releases/download/v1.10.0/';
const DATA = 'the package';
const SHA = 'sha256:' + createHash('sha256').update(DATA).digest('hex');
const asset = (name: string, digest: string | null = SHA, from = FILES) => ({ browser_download_url: from + name, digest });
const release = (over = {}) => ({
  tag_name: 'v1.10.0', draft: false, prerelease: false,
  body: '# Drop\n\n## Sound\n- New: **One** `thing`\ntext\n* Fixed: two\n\n**All changes:** x\n\n## Which file\n- **Android:** the apk',
  assets: [asset('reefora-drop_1.10.0_amd64.deb'), asset('reefora-drop_1.10.0_ubuntu26.04_amd64.deb'), asset('MeshDrop-1.10.0.apk'), asset('ReeforaDrop-Setup-1.10.0.exe')],
  ...over,
});
const store = () => {
  const m = new Map<string, string>();
  return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) };
};
const UBUNTU = (v: string) => `NAME="Ubuntu"\nVERSION_ID="${v}"\nID=ubuntu\nID_LIKE=debian\n`;

describe('the update rules', () => {
  it('compares versions as numbers; a nightly comes before its release', () => {
    expect(newer('1.10.0', '1.9.9')).toBe(true);
    expect(newer('1.10.0', '1.10.0')).toBe(false);
    expect(newer('1.9.0', '1.10.0')).toBe(false);
    expect(newer('1.2.0', '1.2.0-nightly.20261227.1')).toBe(true);
    expect(newer('1.2.0', '1.2.0~nightly.20261227.1')).toBe(true);
    expect(newer('1.2.0-nightly.20261227.1', '1.2.0')).toBe(false);
    expect(newer('1.2.0-nightly.20261227.10', '1.2.0-nightly.20261227.9')).toBe(true);
    expect(newer('1.1.9', '1.2.0-nightly.20261227.1')).toBe(false);
    expect(newer('', '1.0.0')).toBe(false);
  });

  it('takes only finished releases, their own packages with a checksum, and plain notes', () => {
    const r = readRelease(release())!;
    expect(r).toMatchObject({ version: '1.10.0', page: 'https://github.com/Hafij-DEU/Reefora-Drop/releases/tag/v1.10.0', notes: ['New: One thing', 'Fixed: two'] });
    expect(r.packages).toHaveLength(4);
    const packages = (a: unknown) => readRelease(release({ assets: [a] }))!.packages;
    expect(packages(asset('x_amd64.deb', SHA, 'https://example.org/'))).toEqual([]);
    expect(packages(asset('x_amd64.deb', SHA, 'https://github.com/Hafij-DEU/other/releases/download/v1/'))).toEqual([]);
    expect(packages(asset('../../../../other/x_amd64.deb'))).toEqual([]);
    expect(packages(asset('x_amd64.deb', null))).toEqual([]);
    expect(packages(asset('x_amd64.deb', 'sha256:12'))).toEqual([]);
    expect(packages(null)).toEqual([]);
    for (const bad of [null, {}, [], release({ draft: true }), release({ prerelease: true }), release({ tag_name: 'v1/../x' })]) expect(readRelease(bad)).toBeNull();
    expect(readRelease(release({ body: Array(20).fill('- a').join('\n') }))!.notes).toHaveLength(8);
  });

  it('picks the .deb for the system', () => {
    const name = (os: string) => debFor(readRelease(release())!, os)?.url.slice(FILES.length);
    expect(name(UBUNTU('26.04'))).toBe('reefora-drop_1.10.0_ubuntu26.04_amd64.deb');
    expect(name(UBUNTU('26.10'))).toBe('reefora-drop_1.10.0_ubuntu26.04_amd64.deb');
    expect(name(UBUNTU('24.04'))).toBe('reefora-drop_1.10.0_amd64.deb');
    expect(name('ID=debian\nVERSION_ID="13"\n')).toBe('reefora-drop_1.10.0_amd64.deb');
    expect(name('')).toBe('reefora-drop_1.10.0_amd64.deb');
    expect(debFor(readRelease(release({ assets: [] }))!, '')).toBeUndefined();
  });

  it('waits for running transfers', () => {
    const none = { transfers: [{ status: 'done' }, { status: 'waiting' }], backup: { running: false }, sync: { folders: [{ partners: [{ syncing: false }] }] } };
    expect(transferRunning(null)).toBeNull();
    expect(transferRunning(none, [{ status: 'paused' }])).toBeNull();
    for (const status of ['preparing', 'sending', 'receiving']) expect(transferRunning({ transfers: [{ status }] })).toMatch(/sent or received/);
    expect(transferRunning({ ...none, backup: { running: true } })).toMatch(/backup/);
    expect(transferRunning({ ...none, sync: { folders: [{ partners: [{ syncing: true }] }] } })).toMatch(/sync/);
    expect(transferRunning(none, [{ status: 'active' }])).toMatch(/Google Drive/);
  });

  it('asks once a day after an answer, and respects Skip and the switch', async () => {
    const s = store();
    let asked = 0;
    let online = false;
    const check = (now: number, press = false, current = '1.9.0') =>
      checkUpdate({ asked: press, current, store: s, now, latest: async () => {
        asked++;
        if (!online) throw new Error('offline');
        return { release: release(), installable: true };
      } });
    const T = 1e12;
    const H = 3_600_000;
    await expect(check(T)).rejects.toThrow('offline');
    online = true;
    expect(await check(T + H)).toMatchObject({ version: '1.10.0', install: true });
    expect(asked).toBe(2);
    expect(await check(T + 24 * H)).toBeNull(); // not a day yet
    expect(asked).toBe(2);
    expect(await check(T + 26 * H)).not.toBeNull(); // Later: the next day again
    skipVersion(s, '1.10.0');
    expect(await check(T + 52 * H)).toBeNull();
    expect(await check(T + 52 * H, true)).not.toBeNull(); // Check now
    skipVersion(s, '1.9.5');
    expect(await check(T + 80 * H)).not.toBeNull(); // another version was skipped
    expect(await check(T, false, '1.10.0')).toBeNull(); // a clock set back asks again; up to date
    setDailyCheck(s, false);
    expect(dailyCheck(s)).toBe(false);
    const before = asked;
    expect(await check(T + 200 * H)).toBeNull();
    expect(asked).toBe(before);
    setDailyCheck(s, true);
    expect(await check(T + 200 * H)).not.toBeNull();
  });
});

describe('the update on the PC', () => {
  afterEach(() => void vi.unstubAllGlobals());
  const serve = (pages: (url: string) => unknown) => {
    const asked: string[] = [];
    vi.stubGlobal('fetch', async (url: string) => {
      asked.push(url);
      const body = pages(url);
      if (body === undefined) throw new Error('offline');
      return new Response(typeof body === 'string' ? body : JSON.stringify(body));
    });
    return asked;
  };

  it('asks the server first, then GitHub', async () => {
    let asked = serve(() => release());
    expect((await new SelfUpdate('1.9.0', { canInstall: () => false, windows: false }).latest()).installable).toBe(false);
    expect(asked).toEqual([SOURCES[0]]);
    for (const bad of [undefined, '<html>', { error: 'try GitHub' }]) {
      asked = serve((u) => (u.startsWith('https://api.github.com/') ? release() : bad));
      expect((await new SelfUpdate('1.9.0', { canInstall: () => true, windows: false }).latest()).installable).toBe(true);
      expect(asked).toEqual(SOURCES);
    }
    serve(() => undefined);
    await expect(new SelfUpdate('1.9.0').latest()).rejects.toThrow('offline');
  });

  it('installs only a newer package that matches its checksum, and cleans up', async () => {
    const installed: string[] = [];
    const install = async (deb: string) => {
      expect(readFileSync(deb, 'utf8')).toBe(DATA);
      installed.push(deb);
    };
    let file = DATA;
    const asked = serve((u) => (u.startsWith(FILES) ? file : release()));
    let busy: string | null = null;
    const percents: number[] = [];
    const u = new SelfUpdate('1.9.0', { canInstall: () => true, install, os: () => UBUNTU('26.04'), windows: false, busy: () => busy, progress: (p) => percents.push(p) });
    await expect(u.install()).rejects.toThrow('no package');
    await u.latest();
    file = 'something else';
    await expect(u.install()).rejects.toThrow('checksum');
    expect(installed).toEqual([]);
    file = DATA;
    busy = 'a transfer is running';
    const before = asked.length;
    await expect(u.install()).rejects.toThrow('a transfer is running');
    expect(asked).toHaveLength(before);
    busy = null;
    await u.install();
    expect(percents.length).toBeGreaterThan(0);
    expect(asked.at(-1)).toBe(FILES + 'reefora-drop_1.10.0_ubuntu26.04_amd64.deb');
    expect(installed).toHaveLength(1);
    expect(existsSync(installed[0]!)).toBe(false);

    const same = new SelfUpdate('1.10.0', { canInstall: () => true, install, os: () => '', windows: false });
    expect((await same.latest()).installable).toBe(false);
    await expect(same.install()).rejects.toThrow('no package');
  });

  it('starts the Windows installer from a file that stays until the next start', async () => {
    const started: string[] = [];
    serve((u) => (u.startsWith(FILES) ? DATA : release()));
    const u = new SelfUpdate('1.9.0', { canInstall: () => true, windows: true, install: async (f) => void started.push(f) });
    expect(setupFor(readRelease(release())!)?.url).toBe(FILES + 'ReeforaDrop-Setup-1.10.0.exe');
    expect((await u.latest()).installable).toBe(true);
    await u.install();
    expect(started[0]).toMatch(/ReeforaDrop-Setup\.exe$/);
    expect(readFileSync(started[0]!, 'utf8')).toBe(DATA);
    // cancelled: nothing stays
    const no = new SelfUpdate('1.9.0', { canInstall: () => true, windows: true, install: async (f) => { started.push(f); throw new Error('The update was cancelled.'); } });
    await no.latest();
    await expect(no.install()).rejects.toThrow('cancelled');
    expect(existsSync(started[1]!)).toBe(false);
    const dir = mkdtempSync(join(tmpdir(), 'md-clean-'));
    mkdirSync(join(dir, 'reefora-update-x'));
    mkdirSync(join(dir, 'other'));
    cleanUpdates(dir);
    expect(readdirSync(dir)).toEqual(['other']);
    rmSync(dir, { recursive: true });
    rmSync(dirname(started[0]!), { recursive: true });
  });

  it.runIf(process.platform === 'linux' && process.arch === 'x64')('installs only where the .deb is installed', () => {
    const all = () => true;
    expect(canInstallDeb('/opt/ReeforaDrop/reefora-drop-desktop', all)).toBe(true);
    expect(canInstallDeb('/tmp/.mount_MeshDr1/meshdrop-desktop', all)).toBe(false);
    expect(canInstallDeb('/home/u/meshdrop/meshdrop-desktop', all)).toBe(false);
    expect(canInstallDeb('/opt/ReeforaDrop/reefora-drop-desktop', (p) => !p.endsWith('apt-get'))).toBe(false); // .rpm, Arch
  });
});
