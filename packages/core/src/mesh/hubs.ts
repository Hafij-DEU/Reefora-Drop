/**
 * Several hubs in one mesh, by priority: the TypeScript twin of core-rs/src/hubs.rs (docs/protocol.md
 * "Shared hubs"). Every PC that holds the root key can be the hub; their priority is their order in the
 * signed list's `members`. `<home>/hub/hubs.json`: `{"hubs": [ids known to hold the root key], "own": [this
 * PC's hub URLs]}`, only a note about who may lead: trust always comes from the root-signed list.
 *
 * This engine keeps the rules (it never revokes a hub it shares the mesh with, and is no hub while the list
 * names another), but only the Rust engine, the one the app ships, changes roles by itself.
 */
import { readFileSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import type { Member, MembershipList } from './membership.ts';
import { writeFileAtomic } from '../trust.ts';

interface HubsFile { hubs?: string[]; own?: string[] }
const file = (home: string) => join(home, 'hub', 'hubs.json');
const texts = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);

function read(home: string): HubsFile {
  try {
    const j: unknown = JSON.parse(readFileSync(file(home), 'utf8'));
    return typeof j === 'object' && j !== null && !Array.isArray(j) ? (j as HubsFile) : {};
  } catch {
    return {};
  }
}
const write = (home: string, v: HubsFile) => writeFileAtomic(file(home), JSON.stringify(v));

export const knownHubs = (home: string): string[] => texts(read(home).hubs);
export function rememberHub(home: string, id: string): void {
  const v = read(home);
  const hubs = texts(v.hubs);
  if (!hubs.includes(id)) write(home, { ...v, hubs: [...hubs, id] });
}
export function ownUrls(home: string): string[] | null {
  const own = read(home).own;
  return Array.isArray(own) ? texts(own) : null;
}
export const setOwnUrls = (home: string, own: string[]): void => write(home, { ...read(home), own });
export function urlsChanged(home: string, before: string[], after: string[]): void {
  const own = ownUrls(home);
  if (own) setOwnUrls(home, after.filter((u) => own.includes(u) || !before.includes(u)));
}
export const forgetHubs = (home: string): void => rmSync(file(home), { force: true });

/** The members that can be the hub, the first choice first. */
export const hubOrder = (l: MembershipList, me: string, known: string[]): string[] =>
  l.members.map((m) => m.deviceId).filter((id) => id === me || id === l.hub.deviceId || known.includes(id));

/** Members of either, revocations of either (a revocation wins), `hub` as the hub; the newer list's order. */
export function mergeLists(mine: MembershipList, theirs: MembershipList, hub: string, alsoRevoked: MembershipList['revoked'] = []): MembershipList | null {
  const [newer, older] = theirs.version >= mine.version ? [theirs, mine] : [mine, theirs];
  const revoked: MembershipList['revoked'] = [];
  for (const r of [...mine.revoked, ...theirs.revoked, ...alsoRevoked]) if (r.deviceId !== hub && !revoked.some((x) => x.deviceId === r.deviceId)) revoked.push(r);
  const members: Member[] = [];
  for (const { deviceId: id } of [...newer.members, ...older.members]) {
    if (members.some((m) => m.deviceId === id) || revoked.some((r) => r.deviceId === id)) continue;
    const m = mine.members.find((x) => x.deviceId === id) ?? theirs.members.find((x) => x.deviceId === id)!;
    members.push({ ...m, role: id === hub ? 'hub' : 'member' });
  }
  if (!members.some((m) => m.deviceId === hub)) return null;
  return { ...newer, hub: { ...newer.hub, deviceId: hub }, members, revoked };
}

/** This hub's own URLs first, then the other hubs', so a device away from home finds whichever is on. */
export const hubUrls = (own: string[], l: MembershipList): string[] => [...own, ...l.hub.urls.filter((u) => !own.includes(u))];

/** The hubs swap places among themselves, everyone else stays. */
export function reorderHubs(l: MembershipList, wanted: string[]): MembershipList {
  const next = wanted.flatMap((id) => l.members.filter((m) => m.deviceId === id));
  return { ...l, members: l.members.map((m) => (wanted.includes(m.deviceId) ? (next.shift() ?? m) : m)) };
}
