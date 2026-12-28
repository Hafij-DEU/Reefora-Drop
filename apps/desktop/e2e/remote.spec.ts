import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { _electron as electron, expect, test, type ElectronApplication, type Page } from '@playwright/test';
import type { AppState } from '../src/shared/api.ts';
import { appEnv, MAIN, openSend, openPage } from './util.ts';

async function launch(home: string): Promise<{ app: ElectronApplication; win: Page }> {
  const app = await electron.launch({ args: [MAIN], env: appEnv(home) });
  const win = await app.firstWindow();
  await openSend(win);
  return { app, win };
}
const stateOf = (win: Page) => win.evaluate(() => window.meshdrop.getState()) as Promise<AppState>;

test('a device allowed on the PC types and clicks there until the PC takes that back', async () => {
  const homes = [mkdtempSync(join(tmpdir(), 'md-e2e-a-')), mkdtempSync(join(tmpdir(), 'md-e2e-b-'))];
  const A = await launch(homes[0]!);
  const B = await launch(homes[1]!);
  try {
    const a = await stateOf(A.win);
    const b = await stateOf(B.win);
    await A.win.evaluate(async ([p, id]) => window.meshdrop.addByAddress('127.0.0.1', p!, 'bee', id), [b.self.port, b.self.deviceId] as const);
    await B.win.evaluate(async ([p, id]) => window.meshdrop.addByAddress('127.0.0.1', p!, 'ay', id), [a.self.port, a.self.deviceId] as const);

    // B lets A control it
    await openPage(B.win, 'Settings');
    await expect(B.win.getByRole('heading', { name: 'Devices that may control this PC' })).toBeVisible();
    await B.win.getByLabel('ay', { exact: true }).click();
    await expect.poll(async () => (await stateOf(B.win)).settings.remoteFrom).toEqual([a.self.deviceId]);

    // A types and clicks on B. The touchpad and keyboard are on the phone's Remote page only, so A sends what a phone sends.
    const send = (events: unknown[]) => A.win.evaluate(async ([id, ev]) => window.meshdrop.appSend(id as string, { kind: 'input', events: ev }), [b.self.deviceId, events] as const);
    const log = join(homes[1]!, 'input.log');
    const logged = () => (existsSync(log) ? readFileSync(log, 'utf8').trim().split('\n').filter(Boolean).map((l) => JSON.parse(l) as { t: string; keysym?: number; down?: boolean; button?: number; dx?: number }) : []);
    await send([{ t: 'text', s: 'hi' }]);
    await expect.poll(() => logged().filter((x) => x.t === 'key' && x.down).map((x) => x.keysym)).toEqual([0x68, 0x69]);
    await send([{ t: 'click', b: 'left' }]);
    await expect.poll(() => logged().some((x) => x.button === 272)).toBe(true);
    await send([{ t: 'move', dx: 50, dy: 0 }]);
    await expect.poll(() => logged().filter((x) => x.t === 'move').reduce((n, x) => n + (x.dx ?? 0), 0)).toBe(50);

    // once B takes the permission back, nothing more arrives
    await B.win.getByLabel('ay', { exact: true }).click();
    await expect.poll(async () => (await stateOf(B.win)).settings.remoteFrom).toEqual([]);
    const before = logged().length;
    await send([{ t: 'text', s: 'x' }]).catch(() => {});
    await B.win.waitForTimeout(500);
    expect(logged()).toHaveLength(before);
  } finally {
    await A.app.close();
    await B.app.close();
    for (const h of homes) rmSync(h, { recursive: true, force: true });
  }
});
