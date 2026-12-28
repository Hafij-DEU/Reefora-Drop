//! Files copied in Explorer: every path of the clipboard's `CF_HDROP` list (Electron reads only the first name).

use anyhow::{bail, Result};
use std::ffi::c_void;
use std::time::Duration;

const CF_HDROP: u32 = 15;
/// More than anyone sends from the clipboard; a broken owner cannot make this grow without end.
const MAX_FILES: u32 = 10_000;

#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(owner: *mut c_void) -> i32;
    fn CloseClipboard() -> i32;
    fn GetClipboardData(format: u32) -> *mut c_void;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn DragQueryFileW(drop: *mut c_void, index: u32, name: *mut u16, size: u32) -> u32;
}

struct Opened;

impl Opened {
    /// Another program may hold the clipboard for a moment.
    fn new() -> Result<Opened> {
        for _ in 0..10 {
            // SAFETY: no owner window is needed to read.
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                return Ok(Opened);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        bail!("the clipboard is in use")
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        // SAFETY: this thread opened it.
        unsafe { CloseClipboard() };
    }
}

pub fn files() -> Result<Vec<String>> {
    // SAFETY: asks only whether the format is there; the list is read while the clipboard is open and stays Windows' own.
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP) == 0 {
            return Ok(Vec::new());
        }
        let _open = Opened::new()?;
        let drop = GetClipboardData(CF_HDROP);
        if drop.is_null() {
            return Ok(Vec::new());
        }
        let count = DragQueryFileW(drop, u32::MAX, std::ptr::null_mut(), 0).min(MAX_FILES);
        Ok((0..count)
            .filter_map(|i| {
                let len = DragQueryFileW(drop, i, std::ptr::null_mut(), 0);
                let mut name = vec![0u16; len as usize + 1];
                let got = DragQueryFileW(drop, i, name.as_mut_ptr(), len + 1);
                (got > 0).then(|| String::from_utf16_lossy(&name[..got as usize]))
            })
            .collect())
    }
}
