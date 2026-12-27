import { existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { adoptConfigDir, configDir, renamedDir } from '../src/paths.ts';

describe('folders from the time the app was called MeshDrop', () => {
  let dir: string;
  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), 'md-paths-'));
    vi.stubEnv('XDG_CONFIG_HOME', dir);
    vi.stubEnv('MESHDROP_HOME', '');
  });
  afterEach(() => {
    vi.unstubAllEnvs();
    rmSync(dir, { recursive: true, force: true });
  });
  const [now, old] = ['reefora-drop', 'meshdrop'];

  it('moves the settings once; the old path keeps working', () => {
    mkdirSync(join(dir, old, 'identity'), { recursive: true });
    writeFileSync(join(dir, old, 'identity', 'key'), 'secret');
    expect(configDir()).toBe(join(dir, old)); // until the app moves it
    adoptConfigDir();
    adoptConfigDir();
    expect(configDir()).toBe(join(dir, now));
    expect(readFileSync(join(dir, now, 'identity', 'key'), 'utf8')).toBe('secret');
    expect(lstatSync(join(dir, old)).isSymbolicLink()).toBe(true);
    expect(readFileSync(join(dir, old, 'identity', 'key'), 'utf8')).toBe('secret');
  });

  it('never replaces settings that are there, and makes nothing on a new computer', () => {
    adoptConfigDir();
    expect(existsSync(join(dir, now)) || existsSync(join(dir, old))).toBe(false);
    expect(configDir()).toBe(join(dir, now));
    for (const n of [now, old]) {
      mkdirSync(join(dir, n));
      writeFileSync(join(dir, n, 'name'), n);
    }
    adoptConfigDir();
    expect(readFileSync(join(dir, now, 'name'), 'utf8')).toBe(now);
    expect(readFileSync(join(dir, old, 'name'), 'utf8')).toBe(old);
  });

  it('leaves a chosen home alone', () => {
    mkdirSync(join(dir, old));
    vi.stubEnv('MESHDROP_HOME', join(dir, 'mine'));
    adoptConfigDir();
    expect(configDir()).toBe(join(dir, 'mine'));
    expect(lstatSync(join(dir, old)).isDirectory()).toBe(true);
  });

  it('keeps using a folder of received files under its old name', () => {
    expect(renamedDir(dir, 'Reefora Drop', 'MeshDrop')).toBe(join(dir, 'Reefora Drop'));
    mkdirSync(join(dir, 'MeshDrop'));
    expect(renamedDir(dir, 'Reefora Drop', 'MeshDrop')).toBe(join(dir, 'MeshDrop'));
    mkdirSync(join(dir, 'Reefora Drop'));
    expect(renamedDir(dir, 'Reefora Drop', 'MeshDrop')).toBe(join(dir, 'Reefora Drop'));
  });
});
