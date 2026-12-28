import { app } from 'electron';
import { existsSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { useAdb } from './adb-path.ts';
import type { ExtendoOpts, SecondScreenDecision, SecondScreenStatus } from '../shared/api.ts';

type NativeModule = { dispatch(request: string): string };
type Reply<T> = { ok: true; value: T } | { ok: false; error: string };

const requireNative = createRequire(__filename);
let native: NativeModule | undefined;
/** Windows has no virtual display driver, so the tablet shows this PC's own screen. */
let mirrorOnly = false;

function addon(): NativeModule {
  if (native) return native;
  const root = app.isPackaged ? process.resourcesPath : join(app.getAppPath(), 'build');
  const folder = !app.isPackaged && process.platform === 'win32' ? 'second-screen-win' : 'second-screen';
  const path = join(root, folder, 'meshdrop_second_screen.node');
  if (!existsSync(path)) {
    throw new Error('The built-in second-screen engine is unavailable in this build.');
  }
  native = requireNative(path) as NativeModule;
  return native;
}

function request<T>(args: { op: string; [key: string]: unknown }): T {
  const result = JSON.parse(addon().dispatch(JSON.stringify(args))) as Reply<T>;
  if (!result.ok) throw new Error(result.error);
  return result.value;
}

export function secondScreenStatus(): SecondScreenStatus {
  if (!native) return { running: false };
  const status = request<SecondScreenStatus>({ op: 'status' });
  return mirrorOnly && status.running ? { ...status, mirrorOnly } : status;
}

export function extendoMonitors(): string[] {
  try {
    return request({ op: 'monitors' });
  } catch {
    return [];
  }
}

export function extendoStart(home: string, options: ExtendoOpts): void {
  useAdb(); // the USB cable
  mirrorOnly = process.platform === 'win32' && !request<boolean>({ op: 'can-extend' });
  request({ op: 'start', home, options: mirrorOnly ? { ...options, mode: 'mirror' } : options });
}

export function extendoStop(): void {
  if (native) request({ op: 'stop' });
}

export function extendoAction(action: 'toggle-mode' | 'disconnect'): void {
  request({ op: action });
}

export function secondScreenPair(id: string, decision: SecondScreenDecision): void {
  request({ op: 'pair', id, decision });
}
