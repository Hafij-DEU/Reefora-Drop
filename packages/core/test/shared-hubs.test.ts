// Shared hubs (docs/protocol.md): two PCs hold the mesh key and take turns as the hub, by priority. "u" and
// "w" stand for Ubuntu and Windows on one computer: they are never on together in the first tests, and the
// phone is all that carries the list between them. Devices find each other over loopback multicast.
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createSocket } from 'node:dgram';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { Engine, type EngineEvent, type EngineOptions } from '../src/engine.ts';

const PASS = 'correct horse battery';
const live = process.env.MESHDROP_ENGINE === 'rust'; // only the Rust engine changes roles by itself
const tmps: string[] = [];
const engines = new Set<Engine>();
const tmp = () => {
  const d = mkdtempSync(join(tmpdir(), 'md-shared-'));
  tmps.push(d);
  return d;
};
afterEach(async () => {
  await Promise.all([...engines].map((e) => e.stop()));
  engines.clear();
  for (const d of tmps.splice(0)) rmSync(d, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
});
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
async function until(what: string, cond: () => boolean, ms = 20_000): Promise<void> {
  const end = Date.now() + ms;
  while (!cond()) {
    if (Date.now() > end) throw new Error(`not in time: ${what}`);
    await sleep(25);
  }
}
const freePort = () => new Promise<number>((ok) => {
  const s = createSocket('udp4');
  s.bind(0, () => { const p = s.address().port; s.close(() => ok(p)); });
});
let discoveryPort = 0;

interface Dev { e: Engine; events: EngineEvent[]; home: string; inbox: string; alias: string }
async function boot(alias: string, home = tmp(), extra: Partial<EngineOptions> = {}): Promise<Dev> {
  const inbox = tmp();
  const e = await Engine.create({
    home, inbox, alias, port: 0, deviceType: alias.startsWith('phone') ? 'mobile' : 'desktop',
    discovery: { port: discoveryPort, group: '239.255.77.77', intervalMs: 200, ttlMs: 1500 },
    hub: { ingressPort: 0 }, hubBackoffMs: [50, 200], hubCheckMs: 200, hubTakeoverMs: 1000, ...extra,
  } as EngineOptions);
  const events: EngineEvent[] = [];
  e.on('event', (x: EngineEvent) => events.push(x));
  engines.add(e);
  return { e, events, home, inbox, alias };
}
const off = async (d: Dev) => { await d.e.stop(); engines.delete(d.e); };
const id = (d: Dev) => d.e.identity.deviceId;
const st = (d: Dev) => d.e.hubStatus();
const onHub = (d: Dev, h: Dev) => st(d).online && st(d).hubId === id(h) && st(d).linkedTo === 'main';
const names = (d: Dev) => d.e.members().map((m) => m.alias).sort();
const left = (d: Dev) => d.events.filter((x) => x.source === 'mesh' && x.type === 'revoked').length;

/** u is the hub, `phone` its member; both on. */
async function mesh(): Promise<{ u: Dev; phone: Dev; file: string }> {
  discoveryPort = await freePort();
  const u = await boot('u');
  await u.e.hubInit([]);
  await u.e.start();
  const phone = await boot('phone');
  await phone.e.start();
  expect(await phone.e.join(u.e.createInvite().uri)).toBe('member');
  await until('phone on u', () => onHub(phone, u));
  return { u, phone, file: u.e.exportRecovery(PASS) };
}

describe('adding a second hub', () => {
  it('keeps the first hub as a member, first in the priority; the plain restore still replaces it', async () => {
    const { u, file } = await mesh();
    const w = await boot('w');
    const s = await w.e.importRecovery(file, PASS, true);
    expect(s.list.hub.deviceId).toBe(id(w));
    expect(s.list.revoked).toEqual([]);
    expect(s.list.members.map((m) => m.alias)).toEqual(['u', 'phone', 'w']);
    expect(st(w).hubs?.map((h) => [h.alias, h.active])).toEqual([['u', false], ['w', true]]);
    const r = await boot('r');
    const t = await r.e.importRecovery(file, PASS);
    expect(t.list.revoked.map((x) => x.deviceId)).toEqual([id(u)]);
    await expect((await boot('x')).e.importRecovery(file, 'wrong passphrase!', true)).rejects.toThrow();
  }, 60_000);
});

describe.runIf(live)('two hubs that are never on together (dual boot)', () => {
  it('the phone follows whichever is on, devices added on either stay, nobody is thrown out', async () => {
    const { u, phone, file } = await mesh();
    await off(u); // restart into Windows
    let w = await boot('w');
    await w.e.importRecovery(file, PASS, true);
    await w.e.start();
    await until('phone on w', () => onHub(phone, w), 90_000);
    const tab = await boot('phone-tab');
    await tab.e.start();
    expect(await tab.e.join(w.e.createInvite().uri)).toBe('member');
    await until('phone knows tab', () => names(phone).length === 4);
    // a file through the new hub
    const f = join(tmp(), 'a.txt');
    writeFileSync(f, 'hello');
    const [sent] = await phone.e.send([id(tab)], [{ kind: 'file', srcPath: f }]);
    expect(sent).toMatchObject({ status: 'done' });

    await off(w); // ... and back into Ubuntu, whose list is older
    const u2 = await boot('u', u.home);
    await u2.e.start();
    await until('phone on u again', () => onHub(phone, u2), 90_000);
    await until('u learned tab and w', () => names(u2).join() === 'phone,phone-tab,u,w');
    expect(u2.e.hubStatus().hubs?.map((h) => h.alias)).toEqual(['u', 'w']);
    await until('tab on u', () => onHub(tab, u2), 90_000);

    await off(u2); // Windows once more: it was a hub before and has the older list now
    w = await boot('w', w.home);
    await w.e.start();
    await until('both on w', () => onHub(phone, w) && onHub(tab, w), 90_000);
    expect([phone, tab, w].map(left)).toEqual([0, 0, 0]);
    expect(w.e.members().length).toBe(4);
  }, 400_000);
});

describe.runIf(live)('two hubs that can both be on', () => {
  it('the first in the priority leads, the other takes over while it is away and hands back', async () => {
    const { u, phone, file } = await mesh();
    const w = await boot('w');
    await w.e.importRecovery(file, PASS, true);
    await w.e.start();
    await until('w steps back', () => st(w).role === 'member' && onHub(w, u));
    await until('u knows w can lead', () => st(u).hubs?.length === 2);
    await until('phone stays on u', () => onHub(phone, u));
    await off(u);
    await until('w leads', () => st(w).role === 'hub' && st(w).online);
    await until('phone on w', () => onHub(phone, w), 90_000);
    const u2 = await boot('u', u.home);
    await u2.e.start();
    await until('u leads again', () => st(u2).role === 'hub' && st(w).role === 'member' && onHub(w, u2));
    await until('phone back on u', () => onHub(phone, u2), 90_000);
    const v = st(u2).version;
    await sleep(3000);
    expect(st(u2).version, 'they settle: no list war').toBe(v);

    // w first now
    await u2.e.setHubOrder([id(w), id(u2)]);
    await until('w leads by choice', () => st(w).role === 'hub' && st(u2).role === 'member' && onHub(u2, w));
    expect(st(w).hubs?.map((h) => h.alias)).toEqual(['w', 'u']);
    await until('phone on w by choice', () => onHub(phone, w), 90_000);
    await expect(w.e.setHubOrder([id(w)])).rejects.toThrow(/changed/);

    // removing the other hub takes the mesh key from it
    await w.e.revoke(id(u2));
    await until('u left', () => st(u2).role === 'none');
    expect(existsSync(join(u.home, 'hub', 'root-key.pem'))).toBe(false);
    expect([phone, w].map(left)).toEqual([0, 0]);
  }, 400_000);

  it('a hub removed while it was off leaves when it comes back', async () => {
    const { u, phone, file } = await mesh();
    await off(u);
    const w = await boot('w');
    await w.e.importRecovery(file, PASS, true);
    await w.e.start();
    await until('phone on w', () => onHub(phone, w), 90_000);
    await off(w);
    const u2 = await boot('u', u.home);
    await u2.e.start();
    await until('u learned w', () => names(u2).includes('w') && onHub(phone, u2), 90_000);
    await u2.e.revoke(id(w));
    await until('phone knows', () => !names(phone).includes('w'));
    const w2 = await boot('w', w.home);
    await w2.e.start();
    await until('w left', () => st(w2).role === 'none');
    await sleep(1500);
    expect(st(u2).role).toBe('hub');
    expect(names(u2)).toEqual(['phone', 'u']);
    expect(readFileSync(join(u.home, 'mesh', 'membership.json'), 'utf8')).toContain(id(w)); // stays revoked
  }, 300_000);
});
