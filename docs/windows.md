# Reefora Drop on Windows 11

The complete plan for Windows: what works, what has to be tested, what has to be added, and how. It is written so that
a developer, or Claude Code on a Windows 11 PC, can work from this file alone. Written for version 0.17.0.

- [1. State today](#1-state-today)
- [2. Rules for this work](#2-rules-for-this-work)
- [3. Set up the Windows PC](#3-set-up-the-windows-pc)
- [4. Test what is there](#4-test-what-is-there)
- [5. Add what is missing](#5-add-what-is-missing)
- [6. Release](#6-release)
- [7. Results](#7-results)
- [8. Prompt for Claude Code on Windows](#8-prompt-for-claude-code-on-windows)

## 1. State today

**Tested on every release.** GitHub's Windows machine (`windows-latest`, not a Windows 11 PC) runs
`apps/desktop/scripts/check-win.ps1`: install, both firewall rules, `reefora-drop` on PATH, the app starts on the Rust
engine, pairing in both directions, a folder received unchanged, uninstall.

**There, but never used by hand on Windows 11.** Everything in [section 4](#4-test-what-is-there).

**Added after 0.17.0, released in 0.18.0.** Built and tested as far as one PC without a phone allows; see
[section 7](#7-results) for what was tested and what still needs a phone: A1 to A5, B2, B3, C1 and the metered part of D2. The
native parts are one Rust program, `apps/desktop/native/win-helper`, started through `src/main/win-helper.ts`.
Also B1 (Android Desk), C2 to C4 and D1 to D3. Two more native parts belong to them: `native/second-screen` (now also for
Windows) and `native/win-camera`, the file that Windows' camera service loads.

**Needs something from the user on Windows:**

| Feature | Needs | Task |
|---|---|---|
| Phone apps, Phone screen mirroring | scrcpy on the PC, until the owner decides about putting it into the installer | [B1](#b1-phone-apps-and-phone-screen-mirroring) |
| Phone as microphone | a virtual sound cable, for example VB-CABLE | [C3](#c3-phone-as-microphone) |
| Second screen as an extra monitor (mirroring needs nothing) | a virtual display driver, for example Parsec's | [C4](#c4-second-screen) |

**Missing on Windows.**

| Feature | Linux uses | Task |
|---|---|---|
| Never using a joined hotspot's mobile data | NetworkManager routes; Windows asks for an administrator | [D2](#d2-hotspot-and-metered-networks) |
| Phone sign-in on the lock screen | PAM and GDM | [E1](#e1-phone-sign-in) |
| Add-ons (Xiaomi ShareMe) | separate Debian packages | [E2](#e2-add-ons) |

## 2. Rules for this work

**Safety**

- Do not commit, push, tag, publish or install a driver without the owner's yes in that chat.
- Never print, commit or upload keys, passwords or tokens. `apps/desktop/src/main/gdrive-defaults.local.ts` (the Google
  keys) is ignored by git and must stay out of it. Never put a GitHub token into the app.
- Commit with the owner's GitHub noreply address, never a private one. Look through the staged changes for secrets first.
- Notifications, calls and messages on a phone are private: do not print their contents in logs or in the chat.
- Never weaken Windows security to make something work: no test signing mode, no disabled Defender or Secure Boot.

**What must not change**

- The Android app keeps its app ID `io.github.hafijbge.meshdrop`, its file name `MeshDrop-<version>.apk` and its folder.
- On the PC the user sees only "Reefora Drop". These internal names stay: `meshdrop://` links, `MESHDROP_*` variables,
  `@meshdrop/*` packages, `meshdrop_core.node`, `window.meshdrop`, and the text inside keys and signatures.
- The installer keeps its `guid` in `electron-builder.yml`. Without it, an update would not replace MeshDrop.
- Ubuntu must keep working. Put Windows code into `src/main/windows.ts`, or a file of its own, behind the `Platform`
  interface in `src/main/controller.ts`. An absent method means "not on this system" and the page says so.

**How**

- One task at a time: write it, test it on Windows 11, note the result in section 7, then start the next.
- Prefer Rust for new native parts, and Windows' own functions over new programs to install.
- Check every argument that reaches a program. Start programs with an argument list, never through a shell.
- When a feature starts working, remove its Windows switch in the renderer. They are `WINDOWS` in `DeviceDeck.tsx`,
  `Sound.tsx`, `Webcam.tsx` and `Home.tsx`, and the `Windows NT` tests in `App.tsx`.
- New texts need a translation in all nine files of `src/renderer/locales`. `node scripts/i18n-keys.mjs --missing de`
  lists what is missing. Older gaps are known.
- Every release adds its changes to `CHANGELOG.md`, `docs/release/v<version>.md` and `ReleaseNotes.tsx` first. The app
  shows them under What's new.
- Keep one processor core free, and run heavy builds with low priority.

## 3. Set up the Windows PC

1. **Two systems on one PC:** shut Linux down fully before you start Windows, and shut Windows down fully before you go
   back (hold Shift and click Shut down). With fast startup the shared drive stays half open and files can be lost.
2. **Install:** Git, Node 24, Rust with the Visual Studio C++ build tools, and adb.

   ```powershell
   winget install Git.Git OpenJS.NodeJS.LTS Rustlang.Rustup Google.PlatformTools
   winget install Microsoft.VisualStudio.2022.BuildTools --override "--passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   npm install --global corepack@latest
   corepack enable
   ```

   Open a new terminal, then check that `node --version` starts with v24 (or newer) and that `adb version` answers.
   With Node 26 (what `OpenJS.NodeJS.LTS` installs today) `pnpm install` leaves Electron 42.1 without its program: the
   download is checked, but unpacking stops without a message. If `node_modules\electron\dist\electron.exe` is missing,
   unpack the zip from `%LOCALAPPDATA%\electron\Cache` into `node_modules\electron\dist` with `tar -xf` and write
   `electron.exe` (no line end) into `node_modules\electron\path.txt`. Node 24 is the version the project is made for.
3. **Use a copy of its own.** Do not build in the folder that Linux uses: `node_modules` and `target` from Linux do not
   work on Windows, and a build there would break them for Linux.

   ```powershell
   git clone https://github.com/Hafij-DEU/Reefora-Drop.git C:\dev\Reefora-Drop
   cd C:\dev\Reefora-Drop
   git switch -c windows origin/nightly
   pnpm install
   ```

4. **Google Drive in your own builds:** the owner copies `gdrive-defaults.local.ts` from the Linux folder into
   `apps\desktop\src\main\`. Without it everything except the built-in Google sign-in works.
5. **Build and run:**

   ```powershell
   pnpm --filter @meshdrop/desktop dist:win      # apps\desktop\dist-win\ReeforaDrop-Setup-<version>.exe
   pnpm desktop:dev                              # or: run from the source, without installing
   ```

   `dist:win` also builds the Rust engine. `pnpm desktop:dev` uses the same settings and ports as the installed app, so
   quit that one from the tray first.

**Without Windows:** `scripts/build-core-win.sh` builds the engine on Linux with `gcc-mingw-w64-x86-64` and the Rust
target `x86_64-pc-windows-gnu`. `scripts/build-win.sh` makes the installer on Linux, but only where Wine is installed
already. The owner's Linux PC does not have Wine and will not get it. The Release workflow builds the installer anyway.

## 4. Test what is there

Test with the published `ReeforaDrop-Setup-0.17.0.exe` first, so that failures are those that users have. You need a
Windows 11 PC, an Android phone with Reefora Drop 0.17.0 and, for some tests, a second PC. Note each result in section 7.

### 4.1 Automatic tests

```powershell
cd C:\dev\Reefora-Drop
cargo test --release --manifest-path packages\core-rs\Cargo.toml
pnpm --filter @meshdrop/core test
pnpm --filter @meshdrop/desktop test
pnpm --filter @meshdrop/desktop e2e
```

- [x] The Rust tests pass. GitHub runs them on Windows for every release.
- [x] The others run on Windows too. Those that need Linux (shell scripts as a fake `adb` or `nmcli`, `openssl`, Unix
      signals) are skipped there, each with its reason. `cargo test` in `apps\desktop\native\win-helper` is new.
- [ ] Give them a quiet PC: beside another heavy build even an empty Electron app needed 30 s to start and quit, and
      end-to-end tests ran out of time without any failed check. Run those one after the other (`--workers=1`).
- [ ] Known before this work, on Linux too: 18 desktop tests fail (`cliphelper`, `i18n`, `controller` M14,
      `gdrive-large-queue`, `netman`, `phonesetup`) and `pnpm typecheck` reports old errors in `adpcm.ts`,
      `controller.ts`, `main.ts` and `ReleaseNotes.tsx`. Do not add new ones.

`check-win.ps1` installs and **uninstalls** the app. Do not run it on a PC whose installed Reefora Drop is in use.

### 4.2 Install, update, start

- [ ] Fresh install: SmartScreen warns (the installer is not signed), then it installs and starts. Icon and name are right.
- [ ] Over MeshDrop 0.16.0: only Reefora Drop is left in Settings › Apps. Device name, pairings, history, Google
      accounts and received files are still there. The settings moved to `%LOCALAPPDATA%\ReeforaDrop`.
- [ ] Desktop and Start menu shortcuts, and Explorer › right-click › Show more options › Send to › Reefora Drop.
- [ ] Start with Windows, start hidden in the tray, keep running when the window is closed, Quit in the tray menu.
- [ ] The Rust engine runs. This prints `[ 'call', 'callAsync', 'onEvent' ]`:

      ```powershell
      $env:ELECTRON_RUN_AS_NODE = 1
      & "$env:ProgramFiles\ReeforaDrop\ReeforaDrop.exe" -e "const m=require(process.env.ProgramFiles+'/ReeforaDrop/resources/core/meshdrop_core.node'); console.log(Object.keys(m))"
      Remove-Item Env:ELECTRON_RUN_AS_NODE
      ```

- [ ] Setup screen at the first start; What's new after an update; light, dark and the Windows accent colour; display
      scaling of 100, 150 and 200 percent; window buttons and snapping.
- [ ] Update pop-up: only possible when a version after 0.17.0 is published. Update downloads with progress, waits while
      files are being transferred, closes the app, installs, and the new version opens.
- [ ] Uninstall removes the program, the firewall rules, the PATH entry and Send to. Settings and received files stay.

### 4.3 Devices and files

- [ ] Pair a phone by QR code and by address. Unpair and pair again. Test on a "Public" and on a "Private" network.
- [ ] Send a file, a folder, text and a file above 4 GB in both directions. Stop the Wi-Fi in the middle: it goes on.
- [ ] Names with umlauts, emoji, a trailing dot, more than 260 characters, and `CON.txt` from the phone.
- [ ] Received files open and show in Explorer. Sorting into folders, automatic clean-up, burn after reading.
- [ ] Device files: browse the phone from the PC and the PC from the phone (all drives), copy both ways.
- [ ] Folder sync: change, rename and delete on each side, also in a subfolder. Photo backup from the phone.
- [ ] Clipboard: text both ways, a picture, one copied file, and the keyboard shortcut (it works while the app runs).
- [ ] Print a file from the phone. Print a PDF without a PDF program installed: there must be a clear message.
- [ ] Transfer history, scheduled sends, resume after a restart.

### 4.4 Phone and PC together

- [ ] Remote control from the phone: pointer, scrolling, typing with umlauts and emoji, media keys, laser pointer. Input
      does not reach programs that run as administrator; Windows blocks that. The app should say so.
- [ ] Lock, sleep, restart and shut down from the phone. Open a Start menu app. Ring the PC. Battery level is right.
- [ ] Phone notifications and calls show on the PC. A click on a chat app's notification opens its web page.
- [ ] Devices › Get Reefora Drop on your phone: the QR code downloads the APK. By USB: the phone is found, Install works,
      and without adb the message names `winget install Google.PlatformTools`.
- [ ] Devices › Set up a phone (USB) grants the settings.

### 4.5 Internet and the rest

- [ ] Google Drive: sign in, Free and Full access, upload a folder, pause and resume, Live Sync, download, restart in the
      middle, two accounts, own Google keys.
- [ ] Guest link and QR code in a browser. Internet link, Tailscale and Cloudflare tunnel, with and without them installed.
- [ ] Watch party with two devices. Continue on another device with the browser extension in Chrome, Edge and Firefox.
- [ ] Mesh: make a hub on this PC, invite, join, revoke. A second hub or relay.
- [ ] In a new terminal: `reefora-drop id`, `peers`, `send`, and `listen` ended with Ctrl+C. The old command `meshdrop` too.
- [ ] After sleep, after changing the network, and with a VPN on: devices are found again. Processor and memory use are
      low when nothing happens.

If something fails, compare with the TypeScript engine: `$env:MESHDROP_ENGINE = 'ts'`, then start `ReeforaDrop.exe`.

## 5. Add what is missing

In this order. Group A needs no driver and gives the most for the least work.

### Group A: small, no driver

#### A1. adb phones and wireless debugging

**State:** Built. Not yet tried with a phone.

- **Problem:** `controller.ts` creates the keyboard-sharing part only when there is a Linux capture script. That same part
  also lists the adb phones and pairs them, so on Windows `state.kvm` is missing and with it both.
- **Do:** create it on Windows too, without the capture. Hide the keyboard parts of `Kvm.tsx` when there is no capture;
  `WirelessDebuggingCard` stays. Pairing by code uses `adb pair` and works anywhere. Pairing by QR code needs to find the
  phone on the network (`_adb-tls-pairing._tcp`); use the mDNS code in `native/helper/src/adb_discovery.rs`, built for
  Windows, or `adb mdns services`.
- **Find adb:** PATH, then winget's folder, then `%LOCALAPPDATA%\Android\Sdk\platform-tools`.
- **Done when:** a phone pairs by QR code and by code, shows under Get Reefora Drop on your phone, and the APK installs.

#### A2. Reconnect paired phones

**State:** Built: uses `adb mdns services`, which works on Windows without a helper. Not yet tried with a phone.

- **Do:** `main.ts` starts `startWirelessAdbReconnect` only on Linux. `wifi-adb.ts` falls back to `/usr/bin/python3`: on
  Windows use the Rust helper from A1.
- **Done when:** a paired phone comes back by itself after a restart of the PC and after the phone's port changed.

#### A3. Phone messages, calls and quick settings

**State:** Built. Not yet tried with a phone.

- **Do:** these run through adb in `engines.ts`, which has a TypeScript way without the Linux helper. Remove the Windows
  switches in `App.tsx` and `DeviceDeck.tsx`, then test each command on a real phone. Needs A1 for the list of phones.
- **Done when:** recent calls and messages show, a number can be dialled, a message can be sent, quick settings switch.

#### A4. Open the PC app of a phone notification

**State:** Built. Not yet tried with a real notification.

- **Do:** `main.ts` passes an empty list for Windows to `pcAppFor` and `phoneAppsView`. Give them the installed apps:
  `listStartMenuApps` in `windows.ts`, plus Store apps (`Get-StartApps`). Start them with `shell.openPath`, or
  `explorer.exe shell:AppsFolder\<id>` for Store apps.
- **Done when:** a WhatsApp notification opens WhatsApp when it is installed, else its web page.

#### A5. Several files from the clipboard

**State:** Built (`packages/core-rs/src/winclip.rs`). Not yet tried from Explorer.

- **Do:** `readClipboardFiles` reads `FileNameW`, which names only the first file. Read the whole `CF_HDROP` list in Rust
  (`DragQueryFileW`). Test the other direction with several files too (`writeClipboardFilesWin`).

### Group B: medium, no driver

#### B1. Phone apps and phone screen mirroring

**State:** Built, with a scrcpy that is on the PC already. Not in the installer: the owner decides. Not yet tried with a phone.

- **Do:** bundle the official Windows build of scrcpy under `resources\engines\android-desk` with its licence and a
  pinned SHA-256. `findBundled` in `engines.ts` returns nothing on Windows: let it find `scrcpy.exe`. Start with the plain
  window; the toolbar (`meshdrop-scrcpy`, `native/android-desk-toolbar`) can follow. `desk.rs` and `android_desk.rs`
  belong to the helper: build it for Windows with the Linux modules left out, or use the TypeScript way.
- **Ask first:** scrcpy is a new program inside the installer. The owner decides.
- **Done when:** mirroring, one app in a window, groups, rotation, clipboard and "screen off" work by USB and Wi-Fi.

#### B2. Phone music in Windows' media controls

**State:** Built and tried with a made-up song. Not yet tried with a phone.

- **Do:** a small Rust helper with `SystemMediaTransportControls` in place of MPRIS (`phone_media.rs`). `syncPhoneMusic`
  in `main.ts` talks to it in JSON lines, as on Linux.
- **Done when:** title, artist and picture show in the Windows media panel, and the media keys control the phone.

#### B3. Shared mouse and keyboard

**State:** Built and tried with made-up input on one screen. Not yet tried with a phone, two screens, or the lock screen.

- **Do:** a capture helper with the same JSON lines as `kvm_capture.rs`, using low-level hooks (`WH_MOUSE_LL`,
  `WH_KEYBOARD_LL`) and Raw Input for movement. While a phone has the mouse, swallow the input on the PC.
- **Must:** always give the mouse back, also when the helper ends, the phone goes away or Windows locks. Ctrl+Alt+Del
  always works; Windows guarantees it. Antivirus programs may complain about keyboard hooks.
- **Done when:** the pointer goes over the screen edge to a phone and back, on two screens with different scaling.

### Group C: sound, camera, screen

The Platform methods are `captureAudio`, `speakerSink`, `cameraSink` and `micSink`. `mediaPlatform` gives them on Linux.
Look at each one's comment for the exact sound and picture format.

#### C1. Sound between devices

**State:** Built and tried with a tone for some seconds. Not yet tried with a phone, for 30 minutes, or while headphones are plugged in.

- **Do:** a Rust helper with WASAPI. PC to phone: loopback capture. Phone to PC: normal playback. Both 48 kHz, 16 bit,
  stereo, converted when the sound card runs at another rate. No driver is needed.
- **Done when:** both directions run for 30 minutes over TCP, UDP and Ultra without gaps or growing delay, also when the
  headphones are plugged in and the default device changes.

#### C2. Phone as webcam

**State:** Built (`native/win-camera`, `camera.rs`) and tried with made-up pictures up to Windows' own reader. The installer
registers it. Registered, a browser (Electron) shows its pictures at 30 a second. Not yet tried in a call app or with a phone. Check: `scripts/check-camera-win.cjs`.

- **Do:** the Windows 11 virtual camera (`MFCreateVirtualCamera`, build 22000 and newer). The media source is a COM DLL
  that Windows' camera service loads, so the installer registers it for all users and puts it into Program Files.
  Windows 10 does not have this: say so there.
- **Done when:** the camera shows in the Camera app, Teams, Zoom and a browser, rotates, and goes away after stopping.

#### C3. Phone as microphone

**State:** Built for a virtual cable that is installed. Not yet tried with one: this PC has none.

- **Problem:** a virtual microphone needs a signed audio driver. Windows has no function for it without one.
- **Do:** support a virtual audio cable that the user has installed (send the phone's sound to its input). Explain it in
  the app. An own driver costs a certificate and Microsoft's signature: only if the owner wants it.

#### C4. Second screen

**State:** Built. Mirroring and an extra monitor (Parsec's driver) tried with a simulated tablet. Not yet with a real one.

- **Do:** `native/second-screen/src/backend/mod.rs` already names Windows parts (`parsec`, `vdd`), but their files are not
  there. Write `backend/windows.rs`: capture with Desktop Duplication or Windows Graphics Capture, input with
  `InjectSyntheticPointerInput` (touch, pen) and `SendInput`. Start with showing an existing monitor: no driver.
  `second-screen.ts` refuses everything but Linux; change that too, and move the Linux-only crates (`pipewire`, `zbus`)
  under a Linux target in `Cargo.toml`.
- **Extra monitor:** needs a signed virtual display driver of somebody else. The user installs it; the app only links to
  its official page. The owner decides which one.
- **Done when:** mirroring runs with touch and pen, and extending works with the driver, also after sleep.

### Group D: network and Explorer

#### D1. Bluetooth links

**State:** Built with Winsock (`bluetooth.rs`). It listens and lists paired phones here. Nothing sent with a phone yet.

- **Do:** RFCOMM through `Windows.Devices.Bluetooth.Rfcomm` or Winsock (`AF_BTH`), with the same service ID and JSON lines
  as `bluetooth.rs`. Check first that the phone side can connect to Windows with it.
- **Done when:** a file and the clipboard go both ways with Wi-Fi off on both devices.

#### D2. Hotspot and metered networks

- **Do:** hotspot with `NetworkOperatorTetheringManager`, joining with the WLAN API. Never print a Wi-Fi password.
  "Only on Wi-Fi" in Google Drive: `isOnMeteredOrCellular` in `gdrive.ts` always says no on Windows; read
  `ConnectionCost` instead. This last part is small and useful: do it first.
- **State:** built (`netman.rs`). Reading the network is tried; starting, joining and stopping are not, because they change this
  PC's Wi-Fi. "Never use the phone's mobile data" is hidden on Windows: changing routes needs an administrator.

#### D3. Devices and Google Drive in Explorer

**State:** Built with the Cloud Files API (`files.rs`, `src/main/explorer.ts`), because Windows' WebDAV client stops at 50 MB.
Tried with a simulated phone (1 GB both ways) and a simulated Google Drive. Not yet with a real phone or Drive.
Checks: `node scripts/check-explorer-win.ts`, and `explorer-win.test.ts` with `REEFORA_EXPLORER_TEST=1`.
A folder's list is read again when it is opened, at most every 5 seconds. A file is deleted here only when the other side has it.

- **Do:** the app already serves both as WebDAV on 127.0.0.1. Find out whether Windows' WebClient service can open them as
  a network drive. It refuses files above 50 MB by default and is slow; do not change that limit for the user. If it is
  not good enough, use the Cloud Files API. rclone with WinFsp is possible for Google Drive when the user installs both.
- **Done when:** open, copy, rename and delete work in Explorer, also for a file of 1 GB, without a hanging window.

### Group E: only after the owner decides

#### E1. Phone sign-in

- **Needs:** a Credential Provider, a DLL in the Windows sign-in screen. A bug there can make signing in fail for the
  whole PC, and the Windows password would have to be stored.
- **Recommendation:** do not build it. Windows Hello has fingerprint, face and PIN. If the owner wants it anyway: test
  only in a virtual machine, and never remove the password sign-in.

#### E2. Add-ons

- **Do:** `addons.ts` loads folders; the Xiaomi add-on is a Debian package. Decide where add-ons live on Windows (Program
  Files, never a folder that every user can write) and how they are installed, then test ShareMe with a Xiaomi phone.

### Also worth doing

- [ ] A signed installer, so that SmartScreen stops warning. Costs money each year or an application for a free
      open-source certificate. The owner decides.
- [ ] Windows on ARM: the installer is x64 only.
- [ ] A Windows job in `ci.yml` with the tests of 4.1 that can run there, so that Windows does not break unnoticed.
- [ ] More steps in `check-win.ps1` for each finished task that needs no phone, sound card or camera.

## 6. Release

1. All tests of the finished tasks are noted in section 7. The Linux tests still give the same results as before.
2. Version, changelog, notes and What's new as in `docs/release/README.md`. List exactly what will be published and wait
   for the owner's yes.
3. The tag starts the Release workflow. It builds all packages, runs `check-win.ps1` and makes a **draft**. The APK is
   built and signed by the owner's Linux PC, so a release from Windows alone is not complete.
4. Reefora Hub for Windows finds the app by its name in Settings › Apps and needs no change while the name stays.

## 7. Results

Add a line for every test and every finished task.

| Date | Version | Test or task | Windows build | Result | Notes |
|---|---|---|---|---|---|
| 2026-12-27 | 0.17.0 | `check-win.ps1`, Rust tests | GitHub `windows-latest` | passed | installed over nothing, no phone |
| 2026-12-28 | branch `windows` | D3, devices | 26300 | passed | simulated phone; 1 GB down 36 s, up 51 s, unchanged; rename, delete, recycle bin |
| 2026-12-28 | branch `windows` | D3, Google Drive | 26300 | passed | simulated Drive, both engines |
| 2026-12-28 | branch `windows` | C2, pictures | 26300 | passed | helper to camera file to Windows' reader; not registered |
| 2026-12-28 | branch `windows` | installer over the published 0.17.0; C2 registered | 26300 | passed | keys unchanged, app and helpers run, camera 1280x720 with 90 pictures in 3 s, gone after stopping |
| 2026-12-28 | branch `windows` | C4, simulated tablet | 26300 | passed | mirror and extra monitor |
| 2026-12-28 | branch `windows` | D1, start and listing | 26300 | passed | nothing sent |
| 2026-12-28 | branch `windows` | Rust helper 16, engine 63, e2e 16 of 19 (3 for Linux only) | 26300 | passed | desktop tests: the i18n tests (texts missing before) and the 61,493-file queue still fail |

Older: the Windows engine ran in Wine before 0.17.0: the engine tests except six (three need `openssl`, three use Unix
signals), pairing with a Linux PC, receiving a folder and the uninstaller. Wine does not replace Windows 11.

## 8. Prompt for Claude Code on Windows

Start Claude Code in `C:\dev\Reefora-Drop` and paste this:

```text
Make Reefora Drop complete on Windows 11. Read docs/windows.md first and follow it: the rules in section 2 always apply.

1. Check the setup in section 3. Tell me what is missing before you install anything.
2. Do section 4. Run the automatic tests yourself. For tests that need my phone or my eyes, give me one short step at a
   time and wait for my answer. Fix the bugs you find and test each fix again.
3. Then do section 5 in its order: A1 to A5, B1 to B3, C1, C2, C4 without the extra monitor, D2 (metered networks
   first), D1, D3. Finish and test one task before you start the next.
4. Ask me before: a new program inside the installer (B1), any driver (C3, C4), E1, E2, and a signed installer.
5. Note every result in section 7 and keep the rest of the file true.
6. Work on the branch "windows". Do not commit, push or publish until I say yes. Then list exactly what will go out.
7. Do not break Ubuntu or Android: keep shared code working for both, and tell me what I must test again on Ubuntu.
```

## Shared hubs and the app's name (2026-12-28)

- Ubuntu and Windows on one computer can both be the hub, by priority: docs/protocol.md "Shared hubs". Tests:
  `packages/core/test/shared-hubs.test.ts` with `MESHDROP_ENGINE=rust` (they simulate the phone), `e2e/mesh.spec.ts`.
  Not yet tried with the real phone, tablet and Ubuntu.
- Order for a dual-boot PC: update Ubuntu first, export the recovery file there, then Windows › Mesh › Use this PC as a
  hub too. An older version on Ubuntu would revoke Windows when it returns.
- To test again on Ubuntu: the hub starts, phones link, invite, revoke, hub address, recovery file, relay hubs.
- A development run uses its own Windows app id. With the installed app's id, Start showed the app as "Electron".
