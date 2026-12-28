import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { findAdbDir } from '../src/main/adb-path.ts';
import { pcAppFor } from '../src/main/phone-app.ts';
import { gtkToAccelerator, listStartMenuApps, parseBattery, parseCost, parseFileNameW, parseWinApps, savedShortcut, saveShortcut } from '../src/main/windows.ts';

const tmps: string[] = [];
afterEach(() => {
  for (const d of tmps.splice(0)) rmSync(d, { recursive: true, force: true });
});
const tmp = (p: string) => {
  const d = mkdtempSync(join(tmpdir(), p));
  tmps.push(d);
  return d;
};

describe('Windows clipboard shortcut', () => {
  it('turns the GTK binding Settings offers into an Electron accelerator', () => {
    expect(gtkToAccelerator('<Primary><Alt>c')).toBe('CommandOrControl+Alt+C');
    expect(gtkToAccelerator('<Shift><Super>F9')).toBe('Shift+Super+F9');
    expect(gtkToAccelerator('<Control><Control>v')).toBe('Control+V');
  });

  it('refuses a binding without a key or with an unknown modifier', () => {
    expect(() => gtkToAccelerator('<Primary>')).toThrow();
    expect(() => gtkToAccelerator('<Hyper>c')).toThrow();
  });

  it('keeps the shortcut in the config folder', () => {
    const home = tmp('md-sc-');
    expect(savedShortcut(home)).toBeNull();
    saveShortcut(home, '<Primary><Alt>c');
    expect(savedShortcut(home)).toBe('<Primary><Alt>c');
    saveShortcut(home, null);
    expect(savedShortcut(home)).toBeNull();
  });
});

describe('Windows platform bits', () => {
  it('reads the battery from Win32_Battery', () => {
    expect(parseBattery('87 1\r\n')).toEqual({ level: 87, charging: false });
    expect(parseBattery('100 2')).toEqual({ level: 100, charging: true });
    expect(parseBattery('')).toBeUndefined();
  });

  it("reads Explorer's FileNameW clipboard format", () => {
    expect(parseFileNameW(Buffer.from('C:\\Users\\u\\a b.txt\0\0garbage', 'utf16le'))).toEqual(['C:\\Users\\u\\a b.txt']);
    expect(parseFileNameW(Buffer.alloc(0))).toEqual([]);
  });

  it('lists Start menu shortcuts without uninstallers, the first folder winning', () => {
    const all = tmp('md-sm-');
    const mine = tmp('md-sm-');
    mkdirSync(join(all, 'Tools'));
    writeFileSync(join(all, 'Tools', 'Paint.lnk'), '');
    writeFileSync(join(all, 'Uninstall Paint.lnk'), '');
    writeFileSync(join(all, 'notes.txt'), '');
    writeFileSync(join(mine, 'paint.lnk'), '');
    writeFileSync(join(mine, 'Calculator.url'), '');
    const apps = listStartMenuApps([all, mine]);
    expect(apps.map((a) => [a.id, a.name])).toEqual([
      ['1/Calculator.url', 'Calculator'],
      ['0/Tools/Paint.lnk', 'Paint'],
    ]);
    expect(apps[1]!.path).toBe(join(all, 'Tools', 'Paint.lnk'));
  });
});

describe('adb on Windows', () => {
  const adbIn = (...parts: string[]) => {
    const dir = join(...parts);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, 'adb.exe'), '');
    return dir;
  };
  it('is found on PATH, then where winget puts it, then in the Android SDK', () => {
    const local = tmp('md-adb-');
    const env = { PATH: join(local, 'nothing'), LOCALAPPDATA: local };
    expect(findAdbDir(env)).toBeUndefined();
    const sdk = adbIn(local, 'Android', 'Sdk', 'platform-tools');
    expect(findAdbDir(env)).toBe(sdk);
    const winget = adbIn(local, 'Microsoft', 'WinGet', 'Packages', 'Google.PlatformTools_Microsoft.Winget.Source_8wekyb3d8bbwe', 'platform-tools');
    expect(findAdbDir(env)).toBe(winget);
    const own = adbIn(local, 'own');
    expect(findAdbDir({ ...env, PATH: [env.PATH, own].join(delimiter) })).toBe(own);
  });
});

describe('a phone app on this PC (Windows)', () => {
  const EDGE = 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe';
  const apps = parseWinApps(JSON.stringify({
    apps: [
      { name: 'WhatsApp', id: '5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App' },
      { name: 'Messenger', id: 'Chrome._crx_abcdef' },
      { name: 'Bad"name', id: 'x' },
      { name: 'No id' },
    ],
    browsers: [
      { name: 'Internet Explorer', command: 'C:\\Program Files\\Internet Explorer\\iexplore.exe' },
      { name: 'Microsoft Edge', command: `"${EDGE}"` },
      { name: 'Google Chrome', command: '"C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"' },
      { name: 'Odd', command: 'cmd /c calc' },
    ],
  }));
  it('lists Store apps and browsers, and leaves out what it cannot start safely', () => {
    expect(apps.map((a) => a.name)).toEqual(['WhatsApp', 'Messenger', 'Microsoft Edge', 'Google Chrome']);
    expect(apps.find((a) => a.name === 'Microsoft Edge')).toMatchObject({ id: 'browser:msedge.exe', browser: true, path: EDGE });
    expect(parseWinApps('')).toEqual([]);
    expect(parseWinApps('{"apps":{"name":"One","id":"one"},"browsers":null}')).toHaveLength(1);
  });
  it('opens the installed app, the chosen browser, or that browser\'s own shortcut', () => {
    expect(pcAppFor('WhatsApp', apps)).toEqual({ id: '5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App' });
    expect(pcAppFor('WhatsApp', apps, { whatsapp: 'browser:msedge.exe' })).toEqual({ id: 'browser:msedge.exe', url: 'https://web.whatsapp.com/' });
    expect(pcAppFor('Messenger', apps, { messenger: 'browser:chrome.exe' })).toEqual({ id: 'Chrome._crx_abcdef' });
    expect(pcAppFor('Telegram', apps)).toEqual({ url: 'https://web.telegram.org/a/' });
  });
});

describe('metered networks on Windows', () => {
  it('reads the cost Windows gives the connection', () => {
    expect(parseCost('Unrestricted False False\r\n')).toBe(false);
    expect(parseCost('Unknown False False')).toBe(false);
    expect(parseCost('')).toBe(false);
    expect(parseCost('Fixed False False')).toBe(true);
    expect(parseCost('Variable False False')).toBe(true);
    expect(parseCost('Unrestricted True False')).toBe(true);
    expect(parseCost('Unrestricted False True')).toBe(true);
  });
});
