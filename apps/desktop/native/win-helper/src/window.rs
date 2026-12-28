//! `window PROGRAM ARGS...`: runs a phone window (scrcpy) for the app. It has a console of its own nobody
//! sees, its output goes to the app, and it closes with the app. Lines on stdin: `front` shows it, the end
//! of stdin closes it like its X button, so that scrcpy can put the phone's screen back.

use std::io::BufRead;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use windows::core::BOOL;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW, SetForegroundWindow, ShowWindow, SW_RESTORE, WM_CLOSE,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// How long scrcpy may take to put the phone's settings back.
const GRACE: Duration = Duration::from_secs(4);

/// The visible windows of a process.
fn windows_of(pid: u32) -> Vec<HWND> {
    struct Search(u32, Vec<HWND>);
    unsafe extern "system" fn each(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `search` is the value below, alive during EnumWindows.
        let search = unsafe { &mut *(search.0 as *mut Search) };
        let mut owner = 0;
        // SAFETY: plain questions about a window.
        unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
        if owner == search.0 && unsafe { IsWindowVisible(window) }.as_bool() {
            search.1.push(window);
        }
        true.into()
    }
    let mut search = Search(pid, Vec::new());
    // SAFETY: the callback only uses `search`.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut search as *mut Search as isize)) };
    search.1
}

/// Ends what is in it when this process ends, however it ends.
fn job(child: HANDLE) -> Result<()> {
    // SAFETY: the job's handle stays open on purpose until this process is gone.
    unsafe {
        let job = CreateJobObjectW(None, None)?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&limits) as u32,
        )?;
        AssignProcessToJobObject(job, child)?;
    }
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    let (program, args) = args.split_first().context("no program")?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .with_context(|| format!("cannot start {program}"))?;
    let _ = job(HANDLE(child.as_raw_handle()));
    let pid = child.id();
    thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if line.trim() == "front" {
                for window in windows_of(pid) {
                    // SAFETY: plain calls; a window that is gone by now is ignored.
                    unsafe {
                        if IsIconic(window).as_bool() {
                            let _ = ShowWindow(window, SW_RESTORE);
                        }
                        let _ = SetForegroundWindow(window);
                    }
                }
            }
        }
        for window in windows_of(pid) {
            // SAFETY: as above.
            let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        thread::sleep(GRACE);
        std::process::exit(0); // the job ends what is left
    });
    let status = child.wait()?;
    std::process::exit(status.code().unwrap_or(1));
}
