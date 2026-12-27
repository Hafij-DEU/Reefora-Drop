// Is a newer version out? The rules of the update pop-up, for the PC app and the phone app. The release
// list itself is fetched outside the page: selfupdate.ts on the PC, Updates.java on the phone.
export const REPO = 'Hafij-DEU/Reefora-Drop';
export const PAGE = `https://github.com/${REPO}/releases/`;
/** The developer's server first: it asks GitHub with its own key, so GitHub's 60 checks an hour do not apply. */
export const SOURCES = ['https://app-counter.hafijbd.workers.dev/v1/github', 'https://api.github.com'].map((s) => `${s}/repos/${REPO}/releases/latest`);
const DAY = 24 * 3600_000;

export interface Package { url: string; sha256: string }
export interface Release { version: string; notes: string[]; page: string; packages: Package[] }
/** What the pop-up shows. `install`: the app can install it here. */
export interface Offer { version: string; notes: string[]; page: string; install: boolean }

const VERSION = /^v?(\d+\.\d+\.\d+)$/;
const numbers = (v: string): number[] => v.split(/[.~+-]/).map(Number).filter(Number.isFinite);

/** Whether `latest` is newer than `current`; "1.2.0-nightly.20261227.1" comes before "1.2.0". */
export function newer(latest: string, current: string): boolean {
  const [a, b] = [numbers(latest), numbers(current)];
  if (a.length < 3) return false;
  for (let i = 0; i < 3; i++) if (a[i] !== (b[i] ?? 0)) return a[i]! > (b[i] ?? 0);
  const [preA, preB] = [/[~-]/.test(latest), /[~-]/.test(current)];
  if (preA !== preB) return preB;
  for (let i = 3; i < Math.max(a.length, b.length); i++) if ((a[i] ?? 0) !== (b[i] ?? 0)) return (a[i] ?? 0) > (b[i] ?? 0);
  return false;
}

/** The parts of GitHub's answer that are used; null when it is not a finished release. */
export function readRelease(data: unknown): Release | null {
  const d = (typeof data === 'object' && data !== null ? data : {}) as { tag_name?: unknown; draft?: unknown; prerelease?: unknown; body?: unknown; assets?: unknown };
  const tag = String(d.tag_name ?? '');
  const version = VERSION.exec(tag)?.[1];
  if (!version || d.draft === true || d.prerelease === true) return null;
  const packages = (Array.isArray(d.assets) ? d.assets : []).flatMap((a: { browser_download_url?: unknown; digest?: unknown } | null) => {
    const url = String(a?.browser_download_url ?? '');
    const sha256 = /^sha256:([0-9a-f]{64})$/i.exec(String(a?.digest ?? ''))?.[1]?.toLowerCase();
    return url.startsWith(`${PAGE}download/`) && !/[?#]|\.\./.test(url) && sha256 ? [{ url, sha256 }] : [];
  });
  const notes = String(d.body ?? '')
    .split(/^(?:## Which file|\*\*All changes)/m)[0]!
    .split('\n')
    .flatMap((l) => /^\s*[-*] (.+)/.exec(l)?.[1]?.replace(/\*\*|`/g, '').trim() || [])
    .slice(0, 8);
  return { version, notes, page: `${PAGE}tag/${tag}`, packages };
}

/** The .deb for this system (/etc/os-release): the newest Ubuntu build it can run, else the one for every Debian. */
export function debFor(release: Release, osRelease: string): Package | undefined {
  const field = (k: string) => new RegExp(`^${k}="?([^"\\n]*)`, 'm').exec(osRelease)?.[1] ?? '';
  const system = field('ID') === 'ubuntu' ? Number(field('VERSION_ID')) || 0 : 0;
  const made = (p: Package) => Number(/_ubuntu(\d+\.\d+)_amd64\.deb$/.exec(p.url)?.[1] ?? 0);
  return release.packages.filter((p) => p.url.endsWith('_amd64.deb') && made(p) <= system).sort((a, b) => made(b) - made(a))[0];
}

/** The Windows installer. */
export const setupFor = (release: Release): Package | undefined => release.packages.find((p) => /-Setup-[\d.]+\.exe$/.test(p.url));

/** The Android app. */
export const apkFor = (release: Release): Package | undefined => release.packages.find((p) => p.url.endsWith('.apk'));

/** Why an update has to wait: it would end a transfer that is running. null: nothing runs. (Updates.java does the same.) */
export function transferRunning(
  state: { transfers: { status: string }[]; sync?: { folders: { partners: { syncing: boolean }[] }[] }; backup?: { running: boolean } } | null,
  drive: readonly { status: string }[] = [],
): string | null {
  if (state?.transfers.some((t) => ['preparing', 'sending', 'receiving'].includes(t.status))) return 'Files are being sent or received. Update when that is finished.';
  if (state?.backup?.running || state?.sync?.folders.some((f) => f.partners.some((p) => p.syncing))) return 'A folder sync or photo backup is running. Update when that is finished.';
  return drive.some((t) => t.status === 'active') ? 'Google Drive is transferring files. Wait for it or pause it, then update.' : null;
}

type Store = Pick<Storage, 'getItem' | 'setItem'>;
const OFF = 'md.update.off';
const CHECKED = 'md.update.checked';
const SKIPPED = 'md.update.skipped';

export const dailyCheck = (store: Store): boolean => store.getItem(OFF) !== '1';
export const setDailyCheck = (store: Store, on: boolean): void => store.setItem(OFF, on ? '0' : '1');
export const skipVersion = (store: Store, version: string): void => store.setItem(SKIPPED, version);

/** The newer release, or null. `asked`: the user pressed Check now, so the day, the switch and Skip do not count. */
export async function checkUpdate(o: {
  asked: boolean;
  current: string;
  store: Store;
  latest: () => Promise<{ release: unknown; installable?: boolean }>;
  now?: number;
}): Promise<Offer | null> {
  const now = o.now ?? Date.now();
  const checked = Number(o.store.getItem(CHECKED) ?? 0);
  // a clock that was ahead once does not stop the checks
  if (!o.asked && (!dailyCheck(o.store) || (now >= checked && now - checked < DAY))) return null;
  const answer = await o.latest();
  const release = readRelease(answer.release);
  if (!release) throw new Error('no release found');
  o.store.setItem(CHECKED, String(now)); // only once an answer came: an offline start tries again
  if (!newer(release.version, o.current) || (!o.asked && o.store.getItem(SKIPPED) === release.version)) return null;
  return { version: release.version, notes: release.notes, page: release.page, install: answer.installable === true };
}
