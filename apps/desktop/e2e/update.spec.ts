import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { _electron as electron, expect, test, type ElectronApplication, type Locator } from '@playwright/test';
import { appEnv, MAIN } from './util.ts';

/** A click that does not wait for a frame: the test window is hidden and paints none. */
const press = (button: Locator) => button.dispatchEvent('click');

/** The main process gets this answer instead of the network. */
const answer = (app: ElectronApplication, version: string | null) =>
  app.evaluate((_e, v) => {
    globalThis.fetch = async (url) => {
      if (v === null) throw new Error('offline');
      if (String(url).endsWith('.deb')) return new Response('not the package');
      return Response.json({
        tag_name: 'v' + v,
        body: '## Sound\n- New: <b>Louder</b> music\n- Fixed: a crash\n\n## Which file\n- the .deb',
        assets: [{ browser_download_url: `https://github.com/Hafij-DEU/Reefora-Drop/releases/download/v${v}/reefora-drop_${v}_amd64.deb`, digest: 'sha256:' + 'a'.repeat(64) }],
      });
    };
  }, version);

test('a new version: the pop-up waits for What’s new; Check now; a bad download is not installed', async () => {
  const home = mkdtempSync(join(tmpdir(), 'md-e2e-'));
  const app = await electron.launch({ args: [MAIN], env: appEnv(home) });
  try {
    const win = await app.firstWindow();
    const offer = win.getByRole('dialog', { name: 'Reefora Drop 99.0.0 is available' });
    await answer(app, '99.0.0');

    // by itself, after What's new (the page without its test mark, as after an update)
    await win.evaluate(() => {
      localStorage.setItem('md.setupDone', '1');
      localStorage.setItem('md.keepAliveShown', '1');
      localStorage.setItem('md.seenRelease', '0.0.1');
    });
    await win.goto(win.url().replace('test=1', 'x=1'));
    const news = win.getByRole('dialog', { name: 'What’s new' });
    await expect(news).toBeVisible();
    await win.waitForTimeout(7000);
    await expect(offer).toHaveCount(0);
    await press(news.getByRole('button', { name: 'Done' }));
    await expect(offer).toBeVisible();
    await expect(offer.getByRole('listitem')).toHaveText(['New: <b>Louder</b> music', 'Fixed: a crash']);
    await expect(offer.getByRole('button')).toHaveText(['Skip this version', 'Later', 'Open download page']);
    await press(offer.getByRole('button', { name: 'Skip this version' }));
    await expect(offer).toHaveCount(0);

    // Check now, although it was skipped; this copy could install the .deb
    await app.evaluate(() => {
      process.execPath = '/opt/ReeforaDrop/reefora-drop-desktop';
    });
    await press(win.getByRole('button', { name: 'All settings' }));
    await win.getByRole('button', { name: 'Check now' }).evaluate((b) => b.scrollIntoView({ block: 'center' }));
    await press(win.getByRole('button', { name: 'Check now' }));
    await expect(offer).toBeVisible();
    const update = offer.getByRole('button', { name: 'Update', exact: true });
    if (await update.count()) {
      await press(update); // the checksum is wrong: nothing reaches the installer
      await expect(offer.getByRole('alert')).toHaveText('The download does not match its checksum, so it was not installed.');
    }
    await press(offer.getByRole('button', { name: 'Later' }));

    await answer(app, '0.0.1');
    await press(win.getByRole('button', { name: 'Check now' }));
    await expect(win.getByText('Reefora Drop is up to date.')).toBeVisible();
    await answer(app, null);
    await press(win.getByRole('button', { name: 'Check now' }));
    await expect(win.getByText('Could not check for a new version. Try again later.')).toBeVisible();
  } finally {
    await app.close();
    rmSync(home, { recursive: true, force: true });
  }
});
