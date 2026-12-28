// Google Drive in Windows' Explorer, against a Drive server on this computer. It adds a folder to Explorer for some
// seconds, so only when asked: REEFORA_EXPLORER_TEST=1 (and the helper built, see scripts/build-win.ps1).
import { existsSync, mkdtempSync, promises as fs, realpathSync } from 'node:fs';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, expect, it, vi } from 'vitest';
import { engineKind } from '@meshdrop/core/src/engine-select.ts';
import { coreAsync } from '@meshdrop/core/src/rust-engine.ts';
import { GDriveManager } from '../src/main/gdrive.ts';
import { ExplorerFolder } from '../src/main/explorer.ts';
import { cleanUp } from './clean-up.ts';
import { fakeDrive } from './fake-drive.ts';

it.runIf(process.platform === 'win32' && process.env.REEFORA_EXPLORER_TEST === '1').each(engineKind() === 'rust' ? [true, false] : [false])('Drive files open, change and go in Explorer (Rust core: %s)', async (core) => {
  const server = await fakeDrive();
  if (core) await coreAsync('driveBase', { base: server.base });
  const real = globalThis.fetch;
  vi.stubGlobal('fetch', (u: string | URL, i?: RequestInit) => real(String(u).replace('https://www.googleapis.com', server.base), i));
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'md-gd-')));
  const drive = new GDriveManager(join(dir, 'home'), undefined, core ? '/no/helper' : undefined);
  const inner = drive as unknown as { state: { config: { webdavPort: number } }; startLocalHttpServer(): void };
    Object.assign(drive, { getAccessToken: async () => 'tok', isOnMeteredOrCellular: async () => false, isAuthenticated: () => true });
  inner.state.config.webdavPort = 47399;
  inner.startLocalHttpServer();
  const work = server.add('Work', 'root'); server.add('a.txt', work.id, Buffer.from('from Drive'));
  drive.explorer = new ExplorerFolder({ helper: join(import.meta.dirname, '../build/helper-win/reefora-drop-helper.exe'), root: join(dir, 'GD'), id: 'DriveTest', title: 'Drive test', icon: 'x', url: async () => 'http://127.0.0.1:47399/webdav/', ask: (w) => drive.explorerChange(w) });
  const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
  const there = (f: () => unknown) => vi.waitFor(() => expect(f()).toBeTruthy(), { timeout: 15_000, interval: 50 });
  try {
    expect((await drive.startMount()).mount.mounted).toBe(true);
    const W = join(dir, 'GD', 'Work');
    expect(await fs.readdir(W)).toEqual(['a.txt']);
    expect(await fs.readFile(join(W, 'a.txt'), 'utf8')).toBe('from Drive');
    await fs.writeFile(join(W, 'n.txt'), 'n');
    await fs.writeFile(join(W, 'a.txt'), 'edited here');
    await fs.mkdir(join(W, 'in'));
    await there(() => server.onDrive()['Work/n.txt'] === 'n' && server.onDrive()['Work/a.txt'] === 'edited here' && server.nodes.some((n) => n.name === 'in'));
    await wait(1500);
    await fs.rename(join(W, 'n.txt'), join(W, 'in', 'm.txt'));
    expect(server.onDrive()).toEqual({ 'Work/a.txt': 'edited here', 'Work/in/m.txt': 'n' });
    await fs.rm(join(W, 'a.txt'));
    expect(server.onDrive()).toEqual({ 'Work/in/m.txt': 'n' });
    await drive.stopMount();
    expect(existsSync(join(dir, 'GD'))).toBe(false);
    expect(server.onDrive()).toEqual({ 'Work/in/m.txt': 'n' });
  } finally {
    await drive.stopMount();
    drive.stop();
    server.close();
    cleanUp(dir);
  }
}, 90_000);
it.runIf(process.platform === 'win32' && process.env.REEFORA_EXPLORER_TEST === '1')('sends what was added to a file once, and keeps what could not be sent', async () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'md-keep-')));
  let old = 'abcd';
  let full = false;
  const puts: string[] = [];
  const entry = (href: string, size?: number) => `<D:response><D:href>${href}</D:href>${size === undefined ? '<D:resourcetype><D:collection/></D:resourcetype>' : `<D:getcontentlength>${size}</D:getcontentlength>`}</D:response>`;
  const server = createServer(async (req, res) => {
    let body = '';
    for await (const c of req) body += String(c);
    if (req.method === 'PROPFIND') {
      const kids = req.url === '/t/' ? entry('/t/P/') : req.url === '/t/P/' ? entry('/t/P/S/') : entry('/t/P/S/old.txt', old.length);
      return void res.writeHead(207).end(`<D:multistatus>${entry(req.url!)}${kids}</D:multistatus>`);
    }
    if (req.method === 'GET') return void res.writeHead(206).end(old);
    if (full) return void res.writeHead(507).end();
    puts.push(`${req.url} ${body}`);
    old = body;
    res.writeHead(204).end();
  });
  await new Promise<void>((r) => server.listen(0, '127.0.0.1', r));
  const root = join(dir, 'Folder');
  const folder = new ExplorerFolder({ helper: join(import.meta.dirname, '../build/helper-win/reefora-drop-helper.exe'), root, id: 'KeepTest', title: 'Keep test', icon: 'x', url: async () => `http://127.0.0.1:${(server.address() as AddressInfo).port}/t/` });
  const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
  try {
    await folder.start();
    const S = join(root, 'P', 'S');
    expect(await fs.readFile(join(S, 'old.txt'), 'utf8')).toBe('abcd');
    // Windows still calls the file "in sync" after this
    await fs.appendFile(join(S, 'old.txt'), ' and more');
    await wait(4000);
    expect(puts).toEqual(['/t/P/S/old.txt abcd and more']);
    full = true;
    await fs.appendFile(join(S, 'old.txt'), ', only here');
    await fs.writeFile(join(S, 'new.txt'), 'new');
    await wait(1500);
    await folder.remove();
    expect(existsSync(root)).toBe(false);
    const kept = join(dir, 'Folder (not sent)', 'P', 'S');
    expect(await fs.readFile(join(kept, 'old.txt'), 'utf8')).toBe('abcd and more, only here');
    expect(await fs.readFile(join(kept, 'new.txt'), 'utf8')).toBe('new');
  } finally {
    await folder.remove();
    server.close();
    cleanUp(dir);
  }
}, 60_000);
afterAll(() => void vi.unstubAllGlobals());
