//! `kvm-capture`: the shared mouse and keyboard on Windows. The same lines as native/helper's kvm_capture.rs:
//!   out: r, z W H X Y;.., a SIDE X Y, x, m DX DY, b CODE 0|1, d DX DY, k CODE 0|1, e MESSAGE, h, w 0|1, c K+K
//!   in:  barriers SIDES, edges always|armed, hotkey superz|ctrlshift|shifts|ctrl2|combo:K+K[+K],
//!        record, release [X Y], go SIDE, q
//!
//! Low-level hooks see the mouse and the keyboard before any program does. While a phone has the pointer they
//! swallow everything, and Raw Input gives the mouse's movement. The PC always gets its input back: Windows
//! drops the hooks with this process, which ends with the app (stdin closes); Ctrl+Alt+Esc, a locked screen,
//! Ctrl+Alt+Del and a program that runs as administrator (whose input no hook of ours sees) end sharing too.
//! Input that programs make (the phone's remote control, too) is never taken.

use crate::keys::{self, ESC, LALT, LCTRL, RALT, RCTRL};
use std::cell::RefCell;
use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Instant;
use windows::core::{w, BOOL};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetLastInputInfo, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, LASTINPUTINFO, VIRTUAL_KEY,
};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, MOUSE_VIRTUAL_DESKTOP, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK,
    RIDEV_REMOVE, RID_INPUT, RIM_TYPEMOUSE,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const SIDES: [(&str, u8); 4] = [("left", 1), ("right", 2), ("top", 3), ("bottom", 4)];
/// This far past the edge, with pauses no longer than PUSH_IDLE_S, takes the pointer to the phone.
const PUSH_PX: f64 = 28.0;
const PUSH_IDLE_S: f64 = 0.5;
const CTRL_TAP_S: f64 = 0.35;
const CTRL_TWICE_S: f64 = 0.45;
const ARM_S: f64 = 15.0;
const ARM_PUSH_PX: f64 = 200.0;
/// No key: pressed so that letting go of the Windows key after the shortcut does not open Start.
const VK_NOTHING: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

type Zone = (i64, i64, i64, i64); // w h x y

fn side_code(side: &str) -> Option<u8> {
    SIDES.iter().find(|(s, _)| *s == side).map(|(_, c)| *c)
}

struct Capture {
    start: Instant,
    lines: Sender<String>,
    window: HWND,
    motion: [f64; 2],
    zones: Vec<Zone>,
    desk: [i64; 4],
    pos: [f64; 2],
    sides: HashSet<String>,
    push: Option<(String, f64, f64)>,
    grabbed: bool,
    /// Raw Input's last absolute position (a remote desktop's or a virtual machine's mouse)
    absolute: Option<[f64; 2]>,
    /// keys and buttons that are down, and those of them that this PC's programs know of
    held: HashSet<u16>,
    here: HashSet<u16>,
    always: bool,
    armed_until: f64,
    arm_d: [f64; 2],
    hotkey_ctrl2: bool,
    ctrl_down: f64,
    ctrl_clean: bool,
    ctrl_last: f64,
    chords: Option<Vec<HashSet<u16>>>,
    chord_ok: bool,
    chord_at: f64,
    record: Option<(HashSet<u16>, HashSet<u16>)>,
    /// when a hook last ran (GetTickCount)
    seen: u32,
    /// tests: made-up input counts as the user's
    take_injected: bool,
}

impl Capture {
    fn new(lines: Sender<String>, window: HWND) -> Self {
        Capture {
            start: Instant::now(),
            lines,
            window,
            motion: [0.0; 2],
            zones: vec![(1920, 1080, 0, 0)],
            desk: [0, 0, 1920, 1080],
            pos: [0.0; 2],
            sides: HashSet::new(),
            push: None,
            grabbed: false,
            absolute: None,
            held: HashSet::new(),
            here: HashSet::new(),
            always: false,
            armed_until: 0.0,
            arm_d: [0.0; 2],
            hotkey_ctrl2: false,
            ctrl_down: 0.0,
            ctrl_clean: false,
            ctrl_last: f64::NEG_INFINITY,
            chords: keys::parse_combo(&keys::preset("superz").expect("a preset")),
            chord_ok: false,
            chord_at: 0.0,
            record: None,
            seen: 0,
            take_injected: false,
        }
    }

    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    fn out(&mut self, line: String) {
        self.flush_motion();
        let _ = self.lines.send(line);
    }

    fn flush_motion(&mut self) {
        if self.motion != [0.0; 2] {
            let _ = self.lines.send(format!("m {:.2} {:.2}", self.motion[0], self.motion[1]));
            self.motion = [0.0; 2];
        }
    }

    fn set_zones(&mut self, zones: Vec<Zone>) {
        if zones.is_empty() || zones == self.zones {
            return;
        }
        self.desk = [
            zones.iter().map(|a| a.2).min().unwrap_or(0),
            zones.iter().map(|a| a.3).min().unwrap_or(0),
            zones.iter().map(|a| a.2 + a.0).max().unwrap_or(1),
            zones.iter().map(|a| a.3 + a.1).max().unwrap_or(1),
        ];
        self.zones = zones;
        self.say_zones();
    }

    fn say_zones(&mut self) {
        let list: Vec<String> = self.zones.iter().map(|a| format!("{} {} {} {}", a.0, a.1, a.2, a.3)).collect();
        self.out(format!("z {}", list.join(";")));
    }

    fn zone_at(&self, x: f64, y: f64) -> Option<Zone> {
        self.zones.iter().copied().find(|z| z.2 as f64 <= x && x < (z.2 + z.0) as f64 && z.3 as f64 <= y && y < (z.3 + z.1) as f64)
    }

    fn set_armed(&mut self, on: bool, now: f64) {
        let was = self.armed_until > 0.0;
        self.armed_until = if on { now + ARM_S } else { 0.0 };
        self.arm_d = [0.0; 2];
        if on != was {
            self.out(format!("w {}", u8::from(on)));
        }
    }

    fn button_down(&self) -> bool {
        self.held.iter().any(|c| *c >= 0x110)
    }

    /// The pointer goes to the phone at `side`.
    fn activate(&mut self, side: &str) {
        self.set_armed(false, 0.0);
        self.push = None;
        if foreground_is_admin() {
            self.out("e The window in front runs as administrator: Windows keeps the mouse and keyboard there. Click another window first.".into());
            return;
        }
        self.grabbed = true;
        self.absolute = None;
        self.motion = [0.0; 2];
        raw_mouse(Some(self.window));
        self.out(format!("a {} {:.1} {:.1}", side_code(side).unwrap_or(0), self.pos[0], self.pos[1]));
    }

    fn release(&mut self, at: Option<(f64, f64)>) {
        if !self.grabbed {
            return;
        }
        self.motion = [0.0; 2];
        self.grabbed = false;
        raw_mouse(None);
        let (x, y) = at.unwrap_or((self.pos[0], self.pos[1]));
        let z = self.zone_at(x, y).unwrap_or(self.zones[0]);
        let cx = x.clamp(z.2 as f64, (z.2 + z.0 - 1) as f64);
        let cy = y.clamp(z.3 as f64, (z.3 + z.1 - 1) as f64);
        self.pos = [cx, cy];
        unsafe {
            let _ = SetCursorPos(cx as i32, cy as i32);
        }
        self.out("x".into());
    }

    fn shortcut(&mut self, now: f64) {
        if self.grabbed {
            self.out("h".into());
        } else {
            self.set_armed(self.armed_until <= now, now);
            self.push = None;
        }
    }

    /// After the shortcut the way the pointer moves picks the phone, wherever it is.
    fn armed_motion(&mut self, dx: f64, dy: f64, now: f64) -> bool {
        if now >= self.armed_until || self.button_down() {
            return false;
        }
        self.arm_d[0] += dx;
        self.arm_d[1] += dy;
        let (ax, ay) = (self.arm_d[0].abs(), self.arm_d[1].abs());
        if ax.max(ay) < ARM_PUSH_PX {
            return false;
        }
        let side = if ax >= ay * 2.0 {
            Some(if self.arm_d[0] > 0.0 { "right" } else { "left" })
        } else if ay >= ax * 2.0 {
            Some(if self.arm_d[1] > 0.0 { "bottom" } else { "top" })
        } else {
            None
        };
        match side.filter(|s| self.sides.contains(*s)) {
            Some(side) => {
                self.activate(side);
                self.grabbed
            }
            None => {
                self.arm_d = [0.0; 2];
                false
            }
        }
    }

    /// The pointer is about to go from `pos` to x y, which may be past the edge of the screens. True: it went to a phone.
    fn home_motion(&mut self, x: f64, y: f64, now: f64) -> bool {
        if self.armed_motion(x - self.pos[0], y - self.pos[1], now) {
            return true;
        }
        if self.zone_at(x, y).is_some() {
            self.pos = [x, y];
            self.push = None;
            return false;
        }
        let old = self.zone_at(self.pos[0], self.pos[1]).unwrap_or(self.zones[0]);
        let cx = x.clamp(old.2 as f64, (old.2 + old.0 - 1) as f64);
        let cy = y.clamp(old.3 as f64, (old.3 + old.1 - 1) as f64);
        let (ox, oy) = (x - cx, y - cy);
        self.pos = [cx, cy];
        let mut hit: Option<(&str, f64)> = None;
        if ox < 0.0 && old.2 == self.desk[0] {
            hit = Some(("left", -ox));
        } else if ox > 0.0 && old.2 + old.0 == self.desk[2] {
            hit = Some(("right", ox));
        }
        let over = hit.map_or(0.0, |h| h.1);
        if oy < 0.0 && old.3 == self.desk[1] && -oy > over {
            hit = Some(("top", -oy));
        } else if oy > 0.0 && old.3 + old.1 == self.desk[3] && oy > over {
            hit = Some(("bottom", oy));
        }
        let Some((side, over)) = hit.filter(|(s, _)| self.always && self.sides.contains(*s) && !self.button_down()) else {
            self.push = None;
            return false;
        };
        let before = match &self.push {
            Some((s, px, at)) if s == side && now - at <= PUSH_IDLE_S => *px,
            _ => 0.0,
        };
        if before + over >= PUSH_PX {
            self.activate(side);
            return self.grabbed;
        }
        self.push = Some((side.to_string(), before + over, now));
        false
    }

    /// Recording a new shortcut: true while it takes the keys.
    fn watch_record(&mut self, code: u16, down: bool) -> bool {
        let Some((all, now_down)) = &mut self.record else { return false };
        if down {
            all.insert(code);
            now_down.insert(code);
        } else if now_down.remove(&code) && now_down.is_empty() {
            let name = keys::combo_name(all);
            self.record = None;
            self.out(format!("c {}", if keys::parse_combo(&name).is_some() { name.as_str() } else { "-" }));
        }
        true
    }

    /// The keys of the shortcut down together, nothing else, then all let go: the shortcut. True: this key
    /// completes it, so this PC's programs must not get it (Windows+Z is Windows' own).
    fn watch_chord(&mut self, code: u16, down: bool, now: f64) -> bool {
        let Some(chords) = &self.chords else { return false };
        let mut after = self.held.clone();
        if down {
            after.insert(code);
        } else {
            after.remove(&code);
        }
        let all: HashSet<u16> = chords.iter().flatten().copied().collect();
        if down {
            if all.contains(&code) && chords.iter().all(|g| !after.is_disjoint(g)) && after.is_subset(&all) {
                self.chord_ok = true;
                self.chord_at = now;
                return !keys::is_modifier(code);
            }
            if !all.contains(&code) {
                self.chord_ok = false;
            }
        } else if self.chord_ok && after.is_disjoint(&all) {
            self.chord_ok = false;
            if now - self.chord_at < 0.8 {
                self.shortcut(now);
            }
        }
        false
    }

    /// Ctrl pressed twice quickly, alone (the ctrl2 shortcut).
    fn watch_ctrl(&mut self, code: u16, down: bool, now: f64) {
        if code != LCTRL && code != RCTRL {
            if down {
                self.ctrl_clean = false;
                self.ctrl_last = f64::NEG_INFINITY;
            }
            return;
        }
        if down {
            self.ctrl_down = now;
            self.ctrl_clean = self.held.iter().all(|k| *k == LCTRL || *k == RCTRL);
        } else if self.ctrl_clean && now - self.ctrl_down < CTRL_TAP_S {
            self.ctrl_clean = false;
            if now - self.ctrl_last < CTRL_TWICE_S {
                self.ctrl_last = f64::NEG_INFINITY;
                if self.hotkey_ctrl2 {
                    self.shortcut(now);
                }
            } else {
                self.ctrl_last = now;
            }
        }
    }

    /// Whether this PC's programs must not get this key or button: `take` when it goes down. One that they
    /// saw go down they also see come up, or it would stay pressed for them; the phone gets only its own.
    fn keep(&mut self, code: u16, down: bool, take: bool) -> bool {
        if down {
            self.held.insert(code);
            if !take {
                self.here.insert(code);
            }
            take
        } else {
            self.held.remove(&code);
            !self.here.remove(&code)
        }
    }

    /// A key changed. True: keep it from this PC's programs.
    fn on_key(&mut self, code: u16, down: bool, now: f64) -> bool {
        if down && self.held.contains(&code) {
            return !self.here.contains(&code); // autorepeat: the phone repeats on its own
        }
        let was_grabbed = self.grabbed;
        let recording = self.watch_record(code, down);
        let mut take = recording;
        if !recording {
            self.watch_ctrl(code, down, now);
            take = self.watch_chord(code, down, now);
            if take && !was_grabbed {
                press_nothing();
            }
        }
        let ctrl = self.held.contains(&LCTRL) || self.held.contains(&RCTRL);
        let alt = self.held.contains(&LALT) || self.held.contains(&RALT);
        let kept = self.keep(code, down, take || was_grabbed);
        if was_grabbed && kept {
            if down && code == ESC && ctrl && alt {
                self.release(None);
            } else if self.grabbed {
                self.out(format!("k {code} {}", u8::from(down)));
            }
        }
        kept
    }

    fn on_button(&mut self, code: u16, down: bool) -> bool {
        let kept = self.keep(code, down, self.grabbed);
        if self.grabbed && kept {
            self.out(format!("b {code} {}", u8::from(down)));
        }
        kept
    }

    fn on_command(&mut self, line: &str) -> bool {
        let a: Vec<&str> = line.split_whitespace().collect();
        let arg = a.get(1).copied().unwrap_or("");
        match a.first().copied() {
            Some("q") => return false,
            Some("go") if side_code(arg).is_some() && !self.grabbed => self.activate(arg),
            Some("edges") => self.always = arg == "always",
            Some("hotkey") if arg == "ctrl2" => {
                self.hotkey_ctrl2 = true;
                self.chords = None;
            }
            Some("hotkey") => {
                let spec = keys::preset(arg).unwrap_or_else(|| arg.strip_prefix("combo:").unwrap_or("").to_string());
                if let Some(chords) = keys::parse_combo(&spec) {
                    self.hotkey_ctrl2 = false;
                    self.chords = Some(chords);
                }
            }
            Some("record") if !self.grabbed => self.record = Some(Default::default()),
            Some("barriers") => self.sides = arg.split(',').filter(|s| side_code(s).is_some()).map(String::from).collect(),
            Some("release") => {
                let n = |i: usize| a.get(i).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
                self.release(n(1).zip(n(2)));
            }
            _ => {}
        }
        true
    }
}

thread_local! {
    static CAPTURE: RefCell<Option<Capture>> = const { RefCell::new(None) };
}

/// Runs `f` on the capture; None before it is there, and while it is in use (input that we make ourselves).
fn with<T>(f: impl FnOnce(&mut Capture) -> T) -> Option<T> {
    CAPTURE.with(|c| c.try_borrow_mut().ok()?.as_mut().map(f))
}

unsafe extern "system" fn on_mouse(n: i32, kind: WPARAM, data: LPARAM) -> LRESULT {
    if n == HC_ACTION as i32 {
        let m = unsafe { &*(data.0 as *const MSLLHOOKSTRUCT) };
        let high = (m.mouseData >> 16) as u16;
        let kept = with(|c| {
            c.seen = unsafe { GetTickCount() };
            if m.flags & LLMHF_INJECTED != 0 && !c.take_injected {
                return false;
            }
            let now = c.now();
            let side = if high == XBUTTON1 { 0x113 } else { 0x114 };
            match kind.0 as u32 {
                WM_MOUSEMOVE if c.grabbed => true, // Raw Input brings the movement
                WM_MOUSEMOVE => {
                    let mut at = POINT::default();
                    if unsafe { GetCursorPos(&mut at) }.is_ok() {
                        c.pos = [at.x as f64, at.y as f64];
                    }
                    c.home_motion(m.pt.x as f64, m.pt.y as f64, now)
                }
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL if c.grabbed => {
                    let by = i32::from(high as i16);
                    c.out(if kind.0 as u32 == WM_MOUSEWHEEL { format!("d 0 {}", -by) } else { format!("d {by} 0") });
                    true
                }
                WM_LBUTTONDOWN => c.on_button(0x110, true),
                WM_LBUTTONUP => c.on_button(0x110, false),
                WM_RBUTTONDOWN => c.on_button(0x111, true),
                WM_RBUTTONUP => c.on_button(0x111, false),
                WM_MBUTTONDOWN => c.on_button(0x112, true),
                WM_MBUTTONUP => c.on_button(0x112, false),
                WM_XBUTTONDOWN => c.on_button(side, true),
                WM_XBUTTONUP => c.on_button(side, false),
                _ => false,
            }
        });
        if kept == Some(true) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, n, kind, data) }
}

unsafe extern "system" fn on_keyboard(n: i32, kind: WPARAM, data: LPARAM) -> LRESULT {
    if n == HC_ACTION as i32 {
        let k = unsafe { &*(data.0 as *const KBDLLHOOKSTRUCT) };
        let kept = with(|c| {
            c.seen = unsafe { GetTickCount() };
            if k.flags.contains(LLKHF_INJECTED) && !c.take_injected {
                return false;
            }
            let down = matches!(kind.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            match keys::code_of(k.vkCode, k.scanCode, k.flags.contains(LLKHF_EXTENDED)) {
                Some(code) => {
                    let now = c.now();
                    c.on_key(code, down, now)
                }
                None => c.grabbed && down,
            }
        });
        if kept == Some(true) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, n, kind, data) }
}

/// Another desktop (lock screen, Ctrl+Alt+Del, a password prompt of Windows) or another window came up.
unsafe extern "system" fn on_window_event(_: HWINEVENTHOOK, event: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    with(|c| {
        if event == EVENT_SYSTEM_DESKTOPSWITCH {
            c.release(None);
            c.set_armed(false, 0.0);
            c.push = None;
            // what is let go over there is not seen here
            c.held.clear();
            c.here.clear();
        } else if c.grabbed && foreground_is_admin() {
            c.release(None);
        }
    });
}

unsafe extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_INPUT => {
            with(|c| {
                if let Some([dx, dy]) = c.grabbed.then(|| raw_motion(c, HRAWINPUT(l.0 as _))).flatten() {
                    c.motion[0] += dx;
                    c.motion[1] += dy;
                }
            });
        }
        WM_DISPLAYCHANGE => {
            with(|c| c.set_zones(monitors()));
        }
        _ => {}
    }
    unsafe { DefWindowProcW(window, message, w, l) }
}

/// The movement of one Raw Input message, in the mouse's own steps.
fn raw_motion(c: &mut Capture, input: HRAWINPUT) -> Option<[f64; 2]> {
    let mut raw = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    let got = unsafe { GetRawInputData(input, RID_INPUT, Some((&raw mut raw).cast()), &mut size, size_of::<RAWINPUTHEADER>() as u32) };
    if got == u32::MAX || raw.header.dwType != RIM_TYPEMOUSE.0 || (raw.header.hDevice.is_invalid() && !c.take_injected) {
        return None;
    }
    let m = unsafe { raw.data.mouse };
    let (x, y) = (f64::from(m.lLastX), f64::from(m.lLastY));
    if m.usFlags.0 & MOUSE_MOVE_ABSOLUTE.0 == 0 {
        return Some([x, y]);
    }
    let (w, h) = if m.usFlags.0 & MOUSE_VIRTUAL_DESKTOP.0 != 0 {
        (c.desk[2] - c.desk[0], c.desk[3] - c.desk[1])
    } else {
        (c.zones[0].0, c.zones[0].1)
    };
    let at = [x / 65535.0 * w as f64, y / 65535.0 * h as f64];
    let last = c.absolute.replace(at)?;
    Some([at[0] - last[0], at[1] - last[1]])
}

/// Raw Input of the mouse to this window, also behind other programs; None: no more of it.
fn raw_mouse(to: Option<HWND>) {
    let device = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: if to.is_some() { RIDEV_INPUTSINK } else { RIDEV_REMOVE }, hwndTarget: to.unwrap_or_default() };
    unsafe {
        let _ = RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32);
    }
}

fn press_nothing() {
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_NOTHING, dwFlags: flags, ..Default::default() } } };
    unsafe {
        SendInput(&[key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)], size_of::<INPUT>() as i32);
    }
}

fn elevated(process: HANDLE) -> Option<bool> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let mut e = TOKEN_ELEVATION::default();
        let mut n = 0;
        let got = GetTokenInformation(token, TokenElevation, Some((&raw mut e).cast()), size_of::<TOKEN_ELEVATION>() as u32, &mut n);
        let _ = CloseHandle(token);
        got.ok().map(|()| e.TokenIsElevated != 0)
    }
}

/// The window in front belongs to a program with more rights than this one: Windows shows us none of its input.
fn foreground_is_admin() -> bool {
    unsafe {
        if elevated(GetCurrentProcess()) == Some(true) {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        if pid == 0 {
            return false;
        }
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return true };
        let answer = elevated(process);
        let _ = CloseHandle(process);
        answer.unwrap_or(true)
    }
}

/// Every screen in real pixels, the main one first.
fn monitors() -> Vec<Zone> {
    unsafe extern "system" fn add(_: HMONITOR, _: HDC, r: *mut RECT, list: LPARAM) -> BOOL {
        let (r, list) = unsafe { (&*r, &mut *(list.0 as *mut Vec<Zone>)) };
        list.push(((r.right - r.left).into(), (r.bottom - r.top).into(), r.left.into(), r.top.into()));
        true.into()
    }
    let mut list: Vec<Zone> = vec![];
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut list as isize));
    }
    list.sort_by_key(|z| (z.2, z.3) != (0, 0));
    list
}

fn hook() -> windows::core::Result<[HHOOK; 2]> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), Some(module.into()), 0)?;
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_keyboard), Some(module.into()), 0) {
            Ok(keyboard) => Ok([mouse, keyboard]),
            Err(e) => {
                let _ = UnhookWindowsHookEx(mouse);
                Err(e)
            }
        }
    }
}

/// Windows quietly takes away a hook that once answered too slowly: then there was input that no hook saw.
fn hooks_lost() -> bool {
    let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe { GetLastInputInfo(&mut last) }.as_bool() && with(|c| last.dwTime.wrapping_sub(c.seen) as i32 > 3000).unwrap_or(false)
}

/// Lines go out on a thread of their own: a hook must answer at once, whatever the app does.
fn writer(lines: Receiver<String>) {
    let mut out = std::io::stdout().lock();
    for line in lines {
        if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
            std::process::exit(0);
        }
    }
}

pub fn run() -> anyhow::Result<()> {
    let (lines, to_write) = channel();
    std::thread::spawn(move || writer(to_write));
    let (commands, given) = channel::<String>();
    let mut hooks = unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)?;
        let module = GetModuleHandleW(None)?;
        let class = WNDCLASSW { lpfnWndProc: Some(on_message), hInstance: module.into(), lpszClassName: w!("ReeforaDropInput"), ..Default::default() };
        RegisterClassW(&class);
        // never shown; not a message-only window, which would not hear of changed screens
        let window = CreateWindowExW(WS_EX_TOOLWINDOW, class.lpszClassName, w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None)?;
        let mut c = Capture::new(lines, window);
        c.take_injected = std::env::var_os("REEFORA_DROP_TEST_INPUT").is_some();
        c.seen = GetTickCount();
        CAPTURE.with(|cell| *cell.borrow_mut() = Some(c));
        for event in [EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_FOREGROUND] {
            SetWinEventHook(event, event, None, Some(on_window_event), 0, 0, WINEVENT_OUTOFCONTEXT);
        }
        SetTimer(None, 0, 500, None);
        hook()?
    };
    let thread = unsafe { GetCurrentThreadId() };
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if commands.send(line).is_err() {
                return;
            }
            unsafe {
                let _ = PostThreadMessageW(thread, WM_APP, WPARAM(0), LPARAM(0));
            }
        }
        // the app is gone: so are the hooks
        std::process::exit(0);
    });
    with(|c| {
        c.set_zones(monitors());
        c.say_zones();
        c.out("r".into());
    });
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        loop {
            if message.hwnd.is_invalid() && message.message == WM_APP {
                for line in given.try_iter() {
                    if with(|c| c.on_command(&line)) == Some(false) {
                        return Ok(());
                    }
                }
            } else if message.hwnd.is_invalid() && message.message == WM_TIMER {
                with(|c| {
                    let now = c.now();
                    if 0.0 < c.armed_until && c.armed_until <= now {
                        c.set_armed(false, now);
                    }
                });
                if hooks_lost() {
                    for h in hooks {
                        unsafe {
                            let _ = UnhookWindowsHookEx(h);
                        }
                    }
                    hooks = hook()?;
                    with(|c| c.seen = unsafe { GetTickCount() });
                }
            } else {
                unsafe { DispatchMessageW(&message) };
            }
            if !unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                break;
            }
        }
        // a fast mouse sends several movements at once: one line for them
        with(|c| c.flush_motion());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture() -> (Capture, Receiver<String>) {
        let (tx, rx) = channel();
        let mut c = Capture::new(tx, HWND::default());
        // the main screen, and a smaller one to its right that starts lower
        c.set_zones(vec![(2560, 1440, 0, 0), (1920, 1080, 2560, 200)]);
        c.on_command("barriers right,left");
        c.on_command("edges always");
        rx.try_iter().for_each(drop);
        (c, rx)
    }

    #[test]
    fn a_push_past_the_edge_counts_only_at_the_outer_edge_and_without_pauses() {
        let (mut c, _rx) = capture();
        c.pos = [2559.0, 100.0];
        // right of the main screen's top there is no screen, but it is not the desk's edge either
        assert!(!c.home_motion(2600.0, 100.0, 1.0));
        assert!(c.push.is_none());
        c.pos = [4479.0, 500.0];
        assert!(!c.home_motion(4490.0, 500.0, 2.0));
        assert_eq!(c.push.as_ref().map(|p| p.1), Some(11.0));
        assert!(!c.home_motion(4495.0, 500.0, 3.0), "after a pause it starts again");
        assert_eq!(c.push.as_ref().map(|p| p.1), Some(16.0));
        c.held.insert(0x110);
        assert!(!c.home_motion(4600.0, 500.0, 3.1), "not while dragging");
    }

    #[test]
    fn a_key_the_pc_saw_go_down_comes_up_there_too() {
        let (mut c, rx) = capture();
        assert!(!c.on_key(30, true, 1.0));
        c.grabbed = true;
        assert!(!c.on_key(30, false, 1.1), "the PC gets this one");
        assert!(c.on_key(48, true, 1.2) && c.on_key(48, true, 1.3));
        c.grabbed = false;
        assert!(c.on_key(48, false, 1.4), "the PC never saw it go down");
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["k 48 1"]);
        assert!(c.held.is_empty() && c.here.is_empty());
    }

    #[test]
    fn ctrl_twice_arms_and_disarms() {
        let (mut c, rx) = capture();
        c.on_command("hotkey ctrl2");
        for t in [1.0, 1.2, 2.0, 2.2] {
            c.on_key(LCTRL, true, t);
            c.on_key(LCTRL, false, t + 0.05);
        }
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["w 1", "w 0"]);
    }

    #[test]
    fn records_a_shortcut() {
        let (mut c, rx) = capture();
        c.on_command("record");
        assert!(c.on_key(LCTRL, true, 1.0) && c.on_key(44, true, 1.1));
        assert!(c.on_key(44, false, 1.2) && c.on_key(LCTRL, false, 1.3));
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["c ctrl+44"]);
        assert!(!c.on_key(30, true, 2.0), "then keys work as before");
    }
}
