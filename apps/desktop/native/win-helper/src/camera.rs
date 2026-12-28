//! `camera-sink [--mirror] [--rotate 90|180|270]`: back-to-back JPEG pictures on stdin become the webcam
//! "Reefora Drop camera". Windows' camera service loads native/win-camera, which asks here for each picture
//! over a named pipe. The camera is there as long as this runs.

use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::FromRawHandle;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use windows::core::{s, w, Interface, GUID, HRESULT, HSTRING, PCWSTR};
use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, HLOCAL, LocalFree};
use windows::Win32::Media::MediaFoundation::{
    IMFVirtualCamera, MFStartup, MFVirtualCameraAccess, MFVirtualCameraAccess_CurrentUser, MFVirtualCameraLifetime, MFVirtualCameraLifetime_Session,
    MFVirtualCameraType, MFVirtualCameraType_SoftwareCameraSource, MFSTARTUP_LITE, MF_VERSION,
};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

use crate::camera_frame::{decode, render, Look, Splitter};

#[path = "../../win-camera/src/wire.rs"]
mod wire;
use wire::{CLSID, FRAME, HEIGHT, PIPE, WIDTH};

type Latest = Arc<Mutex<Arc<Vec<u8>>>>;

fn parse(args: &[String]) -> Result<Look> {
    let mut look = Look::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mirror" => look.mirror = true,
            "--rotate" => {
                look.rotate = args.next().and_then(|v| v.parse().ok()).filter(|r| [0, 90, 180, 270].contains(r)).context("--rotate takes 0, 90, 180 or 270")?
            }
            other => bail!("unknown argument {other}"),
        }
    }
    Ok(look)
}

/// One end of the pipe. Only this user, Windows itself and its camera service (Local Service) may open it, and
/// nobody from another PC.
fn open(first: bool) -> Result<File> {
    // SAFETY: every pointer lives through its call; the handle goes to the File, which closes it.
    unsafe {
        let mut security = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from("D:P(A;;GA;;;SY)(A;;GA;;;LS)(A;;GA;;;OW)"), SDDL_REVISION_1, &mut security, None)?;
        let attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: security.0, bInheritHandle: false.into() };
        let pipe = CreateNamedPipeW(
            &HSTRING::from(PIPE),
            if first { PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE } else { PIPE_ACCESS_DUPLEX },
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            FRAME as u32,
            64,
            0,
            Some(&attributes),
        );
        let error = windows::core::Error::from_thread();
        LocalFree(Some(HLOCAL(security.0)));
        if pipe.is_invalid() {
            return Err(error.into());
        }
        Ok(File::from_raw_handle(pipe.0))
    }
}

fn wait_for_reader(pipe: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    // SAFETY: the pipe is open.
    match unsafe { ConnectNamedPipe(windows::Win32::Foundation::HANDLE(pipe.as_raw_handle()), None) } {
        Ok(()) => true,
        Err(e) => e.code() == ERROR_PIPE_CONNECTED.to_hresult(),
    }
}

/// Each byte that arrives is answered with the newest picture.
fn serve(mut pipe: File, latest: Latest) {
    let mut ask = [0];
    while pipe.read_exact(&mut ask).is_ok() {
        let picture = Arc::clone(&latest.lock().unwrap());
        if pipe.write_all(&picture).is_err() {
            return;
        }
    }
}

fn start_pipe(latest: &Latest) -> Result<()> {
    // a camera that was just turned over is still closing
    let mut first = open(true);
    for _ in 0..40 {
        if first.is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
        first = open(true);
    }
    let mut pipe = first.context("another Reefora Drop shows its camera already")?;
    let latest = Arc::clone(latest);
    thread::spawn(move || loop {
        if wait_for_reader(&pipe) {
            // the next reader's end exists before this one is served: nobody finds the door shut
            let next = open(false);
            let latest = Arc::clone(&latest);
            let reader = pipe;
            thread::spawn(move || serve(reader, latest));
            match next {
                Ok(next) => pipe = next,
                Err(_) => return,
            }
        } else {
            thread::sleep(Duration::from_millis(100));
            match open(false) {
                Ok(next) => pipe = next,
                Err(_) => return,
            }
        }
    });
    Ok(())
}

/// Keeps the newest picture ready until stdin ends. The phone's upload never waits: pictures that arrive while
/// one is drawn are dropped.
fn draw(look: Look, latest: &Latest) {
    let inbox: Arc<(Mutex<(Option<Vec<u8>>, bool)>, Condvar)> = Arc::default();
    let into = Arc::clone(&inbox);
    thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut splitter = Splitter::default();
        let mut chunk = vec![0u8; 256 * 1024];
        loop {
            let n = stdin.read(&mut chunk).unwrap_or(0);
            let newest = splitter.push(&chunk[..n]).pop();
            let mut slot = into.0.lock().unwrap();
            if n == 0 {
                slot.1 = true;
            } else if newest.is_some() {
                slot.0 = newest;
            } else {
                continue;
            }
            into.1.notify_all();
            if n == 0 {
                return;
            }
        }
    });
    loop {
        let jpeg = {
            let mut slot = inbox.1.wait_while(inbox.0.lock().unwrap(), |s| s.0.is_none() && !s.1).unwrap();
            match slot.0.take() {
                Some(jpeg) => jpeg,
                None => return,
            }
        };
        let Some((w, h, pixels)) = decode(&jpeg) else { continue };
        let mut picture = vec![0; FRAME];
        render(&pixels, w, h, look, WIDTH, HEIGHT, &mut picture);
        *latest.lock().unwrap() = Arc::new(picture);
    }
}

type CreateVirtualCamera = unsafe extern "system" fn(
    MFVirtualCameraType, MFVirtualCameraLifetime, MFVirtualCameraAccess, PCWSTR, PCWSTR, *const GUID, u32, *mut *mut std::ffi::c_void,
) -> HRESULT;

/// Windows 10 has no such function: it is looked up here, so that the helper's other parts still start there.
unsafe fn create_camera() -> Result<IMFVirtualCamera> {
    let library = LoadLibraryExW(w!("mfsensorgroup.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
    let create = GetProcAddress(library, s!("MFCreateVirtualCamera")).context("the phone as a webcam needs Windows 11")?;
    let create: CreateVirtualCamera = std::mem::transmute(create);
    let class = HSTRING::from(format!("{{{:?}}}", GUID::from_u128(CLSID)));
    let mut camera = std::ptr::null_mut();
    create(
        MFVirtualCameraType_SoftwareCameraSource,
        MFVirtualCameraLifetime_Session,
        MFVirtualCameraAccess_CurrentUser,
        w!("Reefora Drop camera"),
        PCWSTR(class.as_ptr()),
        std::ptr::null(),
        0,
        &mut camera,
    )
    .ok()
    .context("Windows did not make the camera")?;
    Ok(IMFVirtualCamera::from_raw(camera))
}

pub fn run(args: &[String]) -> Result<()> {
    // `--pipe-only`: for tests, without the camera itself
    let (test, args): (Vec<_>, Vec<_>) = args.iter().cloned().partition(|a| a == "--pipe-only");
    let look = parse(&args)?;
    let latest: Latest = Arc::new(Mutex::new(Arc::new(wire::black())));
    start_pipe(&latest)?;
    let camera = if test.is_empty() {
        // SAFETY: plain calls; the camera lives until the end of this function.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
            let camera = create_camera()?;
            camera.Start(None).context("Windows did not start the camera")?;
            Some(camera)
        }
    } else {
        None
    };
    draw(look, &latest);
    if let Some(camera) = camera {
        // SAFETY: as above.
        unsafe {
            let _ = camera.Remove();
            let _ = camera.Shutdown();
        }
    }
    Ok(())
}
