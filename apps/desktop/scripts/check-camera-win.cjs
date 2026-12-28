// The camera's way through Windows, without registering it: pictures into the helper, out of native/win-camera.
//   node_modules/.bin/electron scripts/check-camera-win.cjs   (after building both crates)
const { app, nativeImage } = require('electron');
const { spawn, spawnSync } = require('node:child_process');
const { join } = require('node:path');

const native = join(__dirname, '..', 'native');
void app.whenReady().then(() => {
  const jpeg = nativeImage.createFromBitmap(Buffer.alloc(640 * 480 * 4, 255), { width: 640, height: 480 }).toJPEG(90);
  const helper = spawn(join(native, 'win-helper/target/release/reefora-drop-helper.exe'), ['camera-sink', '--pipe-only'], { stdio: ['pipe', 'inherit', 'inherit'] });
  helper.on('exit', (code) => console.log('helper ended', code));
  helper.stdin.on('error', () => {});
  helper.stdin.write(jpeg);
  setTimeout(() => {
    const test = spawnSync('cargo', ['test', '--release', '--manifest-path', join(native, 'win-camera/Cargo.toml'), '--target-dir', join(native, 'win-camera/target'), '--', '--ignored', '--nocapture'], { encoding: 'utf8' });
    console.log(test.stdout, test.status ? test.stderr : '');
    helper.stdin.end();
    helper.on('exit', () => app.exit(test.status ?? 1));
  }, 500);
});
