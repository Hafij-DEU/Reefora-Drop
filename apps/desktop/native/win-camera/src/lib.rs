//! The phone as a webcam on Windows 11 (`MFCreateVirtualCamera`). Windows' camera service loads this DLL and
//! asks it for pictures; they come from the app's helper over a named pipe. Without the app: black.
//!
//! It runs inside a Windows service, so it does as little as possible: no files, no network, no decoding.
#![cfg(windows)]
#![allow(non_snake_case)]

mod wire;

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{implement, IUnknownImpl, w, ComObject, IUnknown, Interface, Ref, Result, BOOL, GUID, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_POINTER, S_FALSE, S_OK};
use windows::Win32::Media::KernelStreaming::{IKsControl, IKsControl_Impl, KSCAMERAPROFILE_Legacy, KSIDENTIFIER, PINNAME_VIDEO_CAPTURE};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};

use wire::{CLSID, FRAME, HEIGHT, PIPE, WIDTH};

const FPS: u32 = 30;
/// ERROR_SET_NOT_FOUND: this camera has no such control (zoom, focus...).
const NO_CONTROL: HRESULT = HRESULT(0x8007_0492_u32 as i32);

/// Objects alive: Windows may unload the DLL when there are none.
static ALIVE: AtomicIsize = AtomicIsize::new(0);
struct Alive;
impl Alive {
    fn new() -> Self {
        ALIVE.fetch_add(1, Ordering::SeqCst);
        Self
    }
}
impl Drop for Alive {
    fn drop(&mut self) {
        ALIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Media Foundation's objects may be used from any thread.
struct AnyThread<T>(T);
unsafe impl<T> Send for AnyThread<T> {}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- the pictures

/// The app's side of the pipe, opened again when the app comes back.
#[derive(Default)]
struct Pictures {
    pipe: Option<File>,
    tried: Option<Instant>,
}

impl Pictures {
    /// Fills `into` with the newest picture; false without the app.
    fn next(&mut self, into: &mut [u8]) -> bool {
        if self.pipe.is_none() && self.tried.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
            self.tried = Some(Instant::now());
            // whoever serves the pipe learns who asks, but cannot act as the camera service
            self.pipe = OpenOptions::new().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION.0).open(PIPE).ok();
        }
        let Some(pipe) = &mut self.pipe else { return false };
        let got = pipe.write_all(&[1]).and_then(|()| pipe.read_exact(into));
        if got.is_err() {
            self.pipe = None;
        }
        got.is_ok()
    }
}

/// Answers each request for a picture, 30 a second at most.
fn deliver(requests: Receiver<AnyThread<Option<IUnknown>>>, events: AnyThread<IMFMediaEventQueue>) {
    let events = { events }.0;
    let mut pictures = Pictures::default();
    let every = Duration::from_secs(1) / FPS;
    let mut due = Instant::now();
    while let Ok(AnyThread(token)) = requests.recv() {
        let now = Instant::now();
        if due > now {
            std::thread::sleep(due - now);
        } else {
            due = now;
        }
        due += every;
        // SAFETY: plain Media Foundation calls on objects this thread holds.
        let sent = unsafe {
            picture(&mut pictures, token.as_ref()).and_then(|sample| events.QueueEventParamUnk(MEMediaSample.0 as u32, &GUID::zeroed(), S_OK, &sample))
        };
        if let Err(e) = sent {
            // SAFETY: as above; after Shutdown nobody listens any more.
            if unsafe { events.QueueEventParamVar(MEError.0 as u32, &GUID::zeroed(), e.code(), std::ptr::null()) }.is_err() {
                return;
            }
        }
    }
}

unsafe fn picture(pictures: &mut Pictures, token: Option<&IUnknown>) -> Result<IMFSample> {
    let buffer = MFCreateMemoryBuffer(FRAME as u32)?;
    let mut data = std::ptr::null_mut();
    buffer.Lock(&mut data, None, None)?;
    let into = std::slice::from_raw_parts_mut(data, FRAME);
    if !pictures.next(into) {
        into.copy_from_slice(&wire::black());
    }
    buffer.Unlock()?;
    buffer.SetCurrentLength(FRAME as u32)?;
    let sample = MFCreateSample()?;
    sample.AddBuffer(&buffer)?;
    sample.SetSampleTime(MFGetSystemTime())?;
    sample.SetSampleDuration(10_000_000 / FPS as i64)?;
    if let Some(token) = token {
        sample.SetUnknown(&MFSampleExtension_Token, token)?;
    }
    Ok(sample)
}

// ---- the stream

struct Running {
    requests: Sender<AnyThread<Option<IUnknown>>>,
    worker: JoinHandle<()>,
}

#[implement(IMFMediaStream2)]
struct Stream {
    events: IMFMediaEventQueue,
    descriptor: IMFStreamDescriptor,
    attributes: IMFAttributes,
    source: Mutex<Option<IMFMediaSource>>,
    running: Mutex<Option<Running>>,
    _alive: Alive,
}

impl Stream {
    fn new() -> Result<Self> {
        // SAFETY: plain Media Foundation calls.
        unsafe {
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            kind.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_YUY2)?;
            kind.SetUINT64(&MF_MT_FRAME_SIZE, (WIDTH as u64) << 32 | HEIGHT as u64)?;
            kind.SetUINT64(&MF_MT_FRAME_RATE, (FPS as u64) << 32 | 1)?;
            kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
            kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            kind.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
            kind.SetUINT32(&MF_MT_FIXED_SIZE_SAMPLES, 1)?;
            kind.SetUINT32(&MF_MT_SAMPLE_SIZE, FRAME as u32)?;
            kind.SetUINT32(&MF_MT_DEFAULT_STRIDE, WIDTH as u32 * 2)?;
            kind.SetUINT32(&MF_MT_AVG_BITRATE, FRAME as u32 * 8 * FPS)?;
            kind.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT601.0 as u32)?;
            kind.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
            let descriptor = MFCreateStreamDescriptor(0, &[Some(kind.clone())])?;
            descriptor.GetMediaTypeHandler()?.SetCurrentMediaType(&kind)?;
            let attributes = new_attributes()?;
            for a in [&attributes, &descriptor.cast::<IMFAttributes>()?] {
                a.SetGUID(&MF_DEVICESTREAM_STREAM_CATEGORY, &PINNAME_VIDEO_CAPTURE)?;
                a.SetUINT32(&MF_DEVICESTREAM_STREAM_ID, 0)?;
                a.SetUINT32(&MF_DEVICESTREAM_FRAMESERVER_SHARED, 1)?;
                a.SetUINT32(&MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES, MFFrameSourceTypes_Color.0 as u32)?;
            }
            Ok(Self {
                events: MFCreateEventQueue()?,
                descriptor,
                attributes,
                source: Mutex::new(None),
                running: Mutex::new(None),
                _alive: Alive::new(),
            })
        }
    }

    fn start(&self) -> Result<()> {
        self.halt();
        let (requests, inbox) = mpsc::channel();
        let events = AnyThread(self.events.clone());
        let worker = std::thread::spawn(move || deliver(inbox, events));
        *lock(&self.running) = Some(Running { requests, worker });
        self.tell(MEStreamStarted, now())
    }

    fn stop(&self) -> Result<()> {
        self.halt();
        self.tell(MEStreamStopped, PROPVARIANT::default())
    }

    fn halt(&self) {
        let running = lock(&self.running).take();
        if let Some(Running { requests, worker }) = running {
            drop(requests);
            let _ = worker.join();
        }
    }

    fn tell(&self, what: MF_EVENT_TYPE, value: PROPVARIANT) -> Result<()> {
        // SAFETY: the value lives through the call.
        unsafe { self.events.QueueEventParamVar(what.0 as u32, &GUID::zeroed(), S_OK, &value) }
    }

    fn close(&self) {
        self.halt();
        *lock(&self.source) = None;
        // SAFETY: ends the queue; later calls get an error.
        let _ = unsafe { self.events.Shutdown() };
    }
}

fn now() -> PROPVARIANT {
    // SAFETY: reads a clock.
    PROPVARIANT::from(unsafe { MFGetSystemTime() })
}

unsafe fn new_attributes() -> Result<IMFAttributes> {
    let mut attributes = None;
    MFCreateAttributes(&mut attributes, 8)?;
    attributes.ok_or_else(|| E_POINTER.into())
}

macro_rules! event_generator {
    ($for:ident) => {
        impl IMFMediaEventGenerator_Impl for $for {
            fn GetEvent(&self, flags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> Result<IMFMediaEvent> {
                unsafe { self.events.GetEvent(flags.0) }
            }
            fn BeginGetEvent(&self, callback: Ref<IMFAsyncCallback>, state: Ref<IUnknown>) -> Result<()> {
                unsafe { self.events.BeginGetEvent(callback.as_ref(), state.as_ref()) }
            }
            fn EndGetEvent(&self, result: Ref<IMFAsyncResult>) -> Result<IMFMediaEvent> {
                unsafe { self.events.EndGetEvent(result.as_ref()) }
            }
            fn QueueEvent(&self, kind: u32, extended: *const GUID, status: HRESULT, value: *const PROPVARIANT) -> Result<()> {
                unsafe { self.events.QueueEventParamVar(kind, extended, status, value) }
            }
        }
    };
}
event_generator!(Stream_Impl);
event_generator!(Source_Impl);

impl IMFMediaStream_Impl for Stream_Impl {
    fn GetMediaSource(&self) -> Result<IMFMediaSource> {
        lock(&self.source).clone().ok_or_else(|| MF_E_SHUTDOWN.into())
    }
    fn GetStreamDescriptor(&self) -> Result<IMFStreamDescriptor> {
        Ok(self.descriptor.clone())
    }
    fn RequestSample(&self, token: Ref<IUnknown>) -> Result<()> {
        let running = lock(&self.running);
        let running = running.as_ref().ok_or(MF_E_MEDIA_SOURCE_WRONGSTATE)?;
        running.requests.send(AnyThread(token.as_ref().cloned())).map_err(|_| MF_E_SHUTDOWN.into())
    }
}

impl IMFMediaStream2_Impl for Stream_Impl {
    fn SetStreamState(&self, state: MF_STREAM_STATE) -> Result<()> {
        match state {
            MF_STREAM_STATE_RUNNING => self.start(),
            MF_STREAM_STATE_STOPPED | MF_STREAM_STATE_PAUSED => self.stop(),
            _ => Err(MF_E_INVALID_STATE_TRANSITION.into()),
        }
    }
    fn GetStreamState(&self) -> Result<MF_STREAM_STATE> {
        Ok(if lock(&self.running).is_some() { MF_STREAM_STATE_RUNNING } else { MF_STREAM_STATE_STOPPED })
    }
}

// ---- the camera

#[implement(IMFMediaSourceEx, IMFGetService, IKsControl)]
struct Source {
    events: IMFMediaEventQueue,
    attributes: IMFAttributes,
    descriptor: IMFPresentationDescriptor,
    stream: ComObject<Stream>,
    /// Started before: Windows is told of a known stream then.
    known: Mutex<bool>,
    _alive: Alive,
}

impl Source {
    fn new(settings: &IMFAttributes) -> Result<Self> {
        // SAFETY: plain Media Foundation calls.
        unsafe {
            let stream = ComObject::new(Stream::new()?);
            let descriptor = MFCreatePresentationDescriptor(Some(&[Some(stream.descriptor.clone())]))?;
            descriptor.SelectStream(0)?;
            let attributes = new_attributes()?;
            settings.CopyAllItems(&attributes)?;
            // tells the Camera app what this camera can do; it works without it too
            let profile = || -> Result<()> {
                let profiles = MFCreateSensorProfileCollection()?;
                let profile = MFCreateSensorProfile(&KSCAMERAPROFILE_Legacy, 0, PCWSTR::null())?;
                profile.AddProfileFilter(0, w!("((RES==;FRT<=30,1;SUT==))"))?;
                profiles.AddProfile(&profile)?;
                attributes.SetUnknown(&MF_DEVICEMFT_SENSORPROFILE_COLLECTION, &profiles)
            };
            let _ = profile();
            Ok(Self {
                events: MFCreateEventQueue()?,
                attributes,
                descriptor,
                stream,
                known: Mutex::new(false),
                _alive: Alive::new(),
            })
        }
    }

    fn create(settings: &IMFAttributes) -> Result<IMFMediaSource> {
        let source: IMFMediaSourceEx = Self::new(settings)?.into();
        source.cast()
    }
}

impl IMFMediaSource_Impl for Source_Impl {
    fn GetCharacteristics(&self) -> Result<u32> {
        Ok(MFMEDIASOURCE_IS_LIVE.0 as u32)
    }

    fn CreatePresentationDescriptor(&self) -> Result<IMFPresentationDescriptor> {
        unsafe { self.descriptor.Clone() }
    }

    fn Start(&self, wanted: Ref<IMFPresentationDescriptor>, _format: *const GUID, position: *const PROPVARIANT) -> Result<()> {
        // SAFETY: Windows' own pointers, used as documented.
        unsafe {
            let mut selected = BOOL(0);
            let mut chosen = None;
            wanted.ok()?.GetStreamDescriptorByIndex(0, &mut selected, &mut chosen)?;
            if selected.as_bool() {
                *lock(&self.stream.source) = Some(self.to_object().to_interface::<IMFMediaSourceEx>().cast()?);
                let known = std::mem::replace(&mut *lock(&self.known), true);
                let what = if known { MEUpdatedStream } else { MENewStream };
                let stream: IMFMediaStream2 = self.stream.to_interface();
                self.events.QueueEventParamUnk(what.0 as u32, &GUID::zeroed(), S_OK, &stream)?;
                self.stream.start()?;
            }
            let here = now();
            let at = if position.is_null() || (*position).is_empty() { &here } else { position };
            self.events.QueueEventParamVar(MESourceStarted.0 as u32, &GUID::zeroed(), S_OK, at)
        }
    }

    fn Stop(&self) -> Result<()> {
        self.stream.stop()?;
        unsafe { self.events.QueueEventParamVar(MESourceStopped.0 as u32, &GUID::zeroed(), S_OK, std::ptr::null()) }
    }

    fn Pause(&self) -> Result<()> {
        Err(MF_E_INVALID_STATE_TRANSITION.into())
    }

    fn Shutdown(&self) -> Result<()> {
        self.stream.close();
        unsafe { self.events.Shutdown() }
    }
}

impl IMFMediaSourceEx_Impl for Source_Impl {
    fn GetSourceAttributes(&self) -> Result<IMFAttributes> {
        Ok(self.attributes.clone())
    }
    fn GetStreamAttributes(&self, id: u32) -> Result<IMFAttributes> {
        if id == 0 { Ok(self.stream.attributes.clone()) } else { Err(MF_E_INVALIDSTREAMNUMBER.into()) }
    }
    fn SetD3DManager(&self, _manager: Ref<IUnknown>) -> Result<()> {
        Ok(()) // the pictures are in normal memory
    }
}

impl IMFGetService_Impl for Source_Impl {
    fn GetService(&self, _service: *const GUID, _iid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        if !out.is_null() {
            unsafe { *out = std::ptr::null_mut() };
        }
        Err(MF_E_UNSUPPORTED_SERVICE.into())
    }
}

impl IKsControl_Impl for Source_Impl {
    fn KsProperty(&self, _p: *const KSIDENTIFIER, _pl: u32, _d: *mut c_void, _dl: u32, _r: *mut u32) -> Result<()> {
        Err(NO_CONTROL.into())
    }
    fn KsMethod(&self, _p: *const KSIDENTIFIER, _pl: u32, _d: *mut c_void, _dl: u32, _r: *mut u32) -> Result<()> {
        Err(NO_CONTROL.into())
    }
    fn KsEvent(&self, _p: *const KSIDENTIFIER, _pl: u32, _d: *mut c_void, _dl: u32, _r: *mut u32) -> Result<()> {
        Err(NO_CONTROL.into())
    }
}

// ---- what Windows creates first: it holds Windows' settings and makes the camera

#[implement(IMFActivate)]
struct Activate {
    settings: IMFAttributes,
    source: Mutex<Option<IMFMediaSource>>,
    _alive: Alive,
}

impl IMFActivate_Impl for Activate_Impl {
    fn ActivateObject(&self, iid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        let mut made = lock(&self.source);
        if made.is_none() {
            *made = Some(Source::create(&self.settings)?);
        }
        // SAFETY: Windows' own pointers.
        unsafe { made.as_ref().expect("made above").query(iid, out).ok() }
    }
    fn ShutdownObject(&self) -> Result<()> {
        if let Some(source) = lock(&self.source).take() {
            let _ = unsafe { source.Shutdown() };
        }
        Ok(())
    }
    fn DetachObject(&self) -> Result<()> {
        *lock(&self.source) = None;
        Ok(())
    }
}

/// Passes a call on to the real settings store, pointers and all.
macro_rules! pass {
    ($self:ident . $name:ident ( $($arg:expr),* )) => {
        // SAFETY: Windows' own pointers go to Windows' own object.
        unsafe { (Interface::vtable(&$self.settings).$name)(Interface::as_raw(&$self.settings), $($arg),*).ok() }
    };
}

impl IMFAttributes_Impl for Activate_Impl {
    fn GetItem(&self, k: *const GUID, v: *mut PROPVARIANT) -> Result<()> {
        pass!(self.GetItem(k, v.cast()))
    }
    fn GetItemType(&self, k: *const GUID) -> Result<MF_ATTRIBUTE_TYPE> {
        unsafe { self.settings.GetItemType(k) }
    }
    fn CompareItem(&self, k: *const GUID, v: *const PROPVARIANT) -> Result<BOOL> {
        unsafe { self.settings.CompareItem(k, v) }
    }
    fn Compare(&self, theirs: Ref<IMFAttributes>, how: MF_ATTRIBUTES_MATCH_TYPE) -> Result<BOOL> {
        unsafe { self.settings.Compare(theirs.as_ref(), how) }
    }
    fn GetUINT32(&self, k: *const GUID) -> Result<u32> {
        unsafe { self.settings.GetUINT32(k) }
    }
    fn GetUINT64(&self, k: *const GUID) -> Result<u64> {
        unsafe { self.settings.GetUINT64(k) }
    }
    fn GetDouble(&self, k: *const GUID) -> Result<f64> {
        unsafe { self.settings.GetDouble(k) }
    }
    fn GetGUID(&self, k: *const GUID) -> Result<GUID> {
        unsafe { self.settings.GetGUID(k) }
    }
    fn GetStringLength(&self, k: *const GUID) -> Result<u32> {
        unsafe { self.settings.GetStringLength(k) }
    }
    fn GetString(&self, k: *const GUID, v: PWSTR, size: u32, len: *mut u32) -> Result<()> {
        pass!(self.GetString(k, v, size, len))
    }
    fn GetAllocatedString(&self, k: *const GUID, v: *mut PWSTR, len: *mut u32) -> Result<()> {
        pass!(self.GetAllocatedString(k, v, len))
    }
    fn GetBlobSize(&self, k: *const GUID) -> Result<u32> {
        unsafe { self.settings.GetBlobSize(k) }
    }
    fn GetBlob(&self, k: *const GUID, v: *mut u8, size: u32, len: *mut u32) -> Result<()> {
        pass!(self.GetBlob(k, v, size, len))
    }
    fn GetAllocatedBlob(&self, k: *const GUID, v: *mut *mut u8, len: *mut u32) -> Result<()> {
        pass!(self.GetAllocatedBlob(k, v, len))
    }
    fn GetUnknown(&self, k: *const GUID, iid: *const GUID, v: *mut *mut c_void) -> Result<()> {
        pass!(self.GetUnknown(k, iid, v))
    }
    fn SetItem(&self, k: *const GUID, v: *const PROPVARIANT) -> Result<()> {
        unsafe { self.settings.SetItem(k, v) }
    }
    fn DeleteItem(&self, k: *const GUID) -> Result<()> {
        unsafe { self.settings.DeleteItem(k) }
    }
    fn DeleteAllItems(&self) -> Result<()> {
        unsafe { self.settings.DeleteAllItems() }
    }
    fn SetUINT32(&self, k: *const GUID, v: u32) -> Result<()> {
        unsafe { self.settings.SetUINT32(k, v) }
    }
    fn SetUINT64(&self, k: *const GUID, v: u64) -> Result<()> {
        unsafe { self.settings.SetUINT64(k, v) }
    }
    fn SetDouble(&self, k: *const GUID, v: f64) -> Result<()> {
        unsafe { self.settings.SetDouble(k, v) }
    }
    fn SetGUID(&self, k: *const GUID, v: *const GUID) -> Result<()> {
        unsafe { self.settings.SetGUID(k, v) }
    }
    fn SetString(&self, k: *const GUID, v: &PCWSTR) -> Result<()> {
        unsafe { self.settings.SetString(k, *v) }
    }
    fn SetBlob(&self, k: *const GUID, v: *const u8, size: u32) -> Result<()> {
        pass!(self.SetBlob(k, v, size))
    }
    fn SetUnknown(&self, k: *const GUID, v: Ref<IUnknown>) -> Result<()> {
        unsafe { self.settings.SetUnknown(k, v.as_ref()) }
    }
    fn LockStore(&self) -> Result<()> {
        unsafe { self.settings.LockStore() }
    }
    fn UnlockStore(&self) -> Result<()> {
        unsafe { self.settings.UnlockStore() }
    }
    fn GetCount(&self) -> Result<u32> {
        unsafe { self.settings.GetCount() }
    }
    fn GetItemByIndex(&self, i: u32, k: *mut GUID, v: *mut PROPVARIANT) -> Result<()> {
        pass!(self.GetItemByIndex(i, k, v.cast()))
    }
    fn CopyAllItems(&self, to: Ref<IMFAttributes>) -> Result<()> {
        unsafe { self.settings.CopyAllItems(to.as_ref()) }
    }
}

// ---- the DLL's door

#[implement(IClassFactory)]
struct Factory(#[allow(dead_code)] Alive);

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, iid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        // SAFETY: Windows' own pointers.
        unsafe {
            let activate: IMFActivate = Activate {
                settings: new_attributes()?,
                source: Mutex::new(None),
                _alive: Alive::new(),
            }
            .into();
            activate.query(iid, out).ok()
        }
    }
    fn LockServer(&self, on: BOOL) -> Result<()> {
        ALIVE.fetch_add(if on.as_bool() { 1 } else { -1 }, Ordering::SeqCst);
        Ok(())
    }
}

/// # Safety
/// Called by COM with valid pointers.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(class: *const GUID, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if class.is_null() || iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    *out = std::ptr::null_mut();
    if *class != GUID::from_u128(CLSID) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory: IClassFactory = Factory(Alive::new()).into();
    factory.query(iid, out)
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if ALIVE.load(Ordering::SeqCst) == 0 { S_OK } else { S_FALSE }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    /// Reads the camera like Windows does: through its door, by settings, activation and a source reader.
    #[test]
    fn gives_black_pictures_without_the_app_and_goes_away() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
            {
                let mut factory: Option<IClassFactory> = None;
                DllGetClassObject(&GUID::from_u128(CLSID), &IClassFactory::IID, &mut factory as *mut _ as *mut _).ok().unwrap();
                let activate: IMFActivate = factory.unwrap().CreateInstance(None).unwrap();
                activate.SetUINT32(&MF_VIRTUALCAMERA_PROVIDE_ASSOCIATED_CAMERA_SOURCES, 1).unwrap();
                assert_eq!(activate.GetUINT32(&MF_VIRTUALCAMERA_PROVIDE_ASSOCIATED_CAMERA_SOURCES).unwrap(), 1);
                let source: IMFMediaSource = activate.ActivateObject().unwrap();
                source.cast::<IMFMediaSourceEx>().unwrap().GetStreamAttributes(0).unwrap();
                source.cast::<IKsControl>().unwrap();
                let reader = MFCreateSourceReaderFromMediaSource(&source, None).unwrap();
                let started = Instant::now();
                let mut got = 0;
                for _ in 0..40 {
                    let (mut flags, mut sample) = (0, None);
                    reader.ReadSample(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0, None, Some(&mut flags), None, Some(&mut sample)).unwrap();
                    assert_eq!(flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32, 0);
                    let Some(sample) = sample else { continue };
                    let buffer = sample.ConvertToContiguousBuffer().unwrap();
                    let (mut data, mut len) = (std::ptr::null_mut(), 0);
                    buffer.Lock(&mut data, None, Some(&mut len)).unwrap();
                    assert_eq!(std::slice::from_raw_parts(data, len as usize), wire::black());
                    buffer.Unlock().unwrap();
                    got += 1;
                }
                assert!(got >= 30, "{got} pictures");
                assert!(started.elapsed() > Duration::from_millis(900), "30 pictures a second at most");
                drop(reader);
                activate.ShutdownObject().unwrap();
                let _ = source.Shutdown();
            }
            // everything was given back: Windows can unload the DLL (an update replaces it)
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    /// With `reefora-drop-helper camera-sink --pipe-only` running and fed a white picture (scripts/check-camera-win.cjs).
    #[test]
    #[ignore]
    fn shows_the_phones_pictures() {
        let mut pictures = Pictures::default();
        let mut into = vec![0; FRAME];
        let started = Instant::now();
        while !(pictures.next(&mut into) && into[HEIGHT / 2 * WIDTH * 2 + WIDTH] > 200) {
            assert!(started.elapsed() < Duration::from_secs(10), "no picture of the phone");
            std::thread::sleep(Duration::from_millis(20));
        }
        // a 4:3 picture stands in the middle of the 16:9 one, black beside it
        assert_eq!(into[HEIGHT / 2 * WIDTH * 2], 16);
        let started = Instant::now();
        for _ in 0..100 {
            assert!(pictures.next(&mut into));
        }
        println!("100 pictures in {:?}", started.elapsed());
    }
}
