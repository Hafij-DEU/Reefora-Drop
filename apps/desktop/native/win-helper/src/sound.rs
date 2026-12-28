//! Sound through WASAPI, always as s16le 48 kHz stereo; Windows converts when the sound card runs otherwise.
//! `sound-capture`: what this PC plays, on stdout, without a gap while nothing plays.
//! `sound-sink [--name NAME] [--to DEVICE] [--mono]`: stdin on the speakers (or on the output called DEVICE: a
//! virtual cable makes a microphone of it), through the jitter buffer of the Linux helper.
//! `sound-devices`: the names of the sound outputs, as a JSON list.
//! Both follow the default device: headphones plugged in or out only leave a short silence.

use crate::jitter::Jitter;
use anyhow::{Context, Result};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

const RATE: usize = 48_000;
const FRAME: usize = 4;
/// Windows' unit of time here: 100 ns.
const MS: i64 = 10_000;

fn id_of(device: &IMMDevice) -> Result<String> {
    unsafe {
        let id: PWSTR = device.GetId()?;
        let text = id.to_string();
        CoTaskMemFree(Some(id.0 as _));
        Ok(text?)
    }
}

fn name_of(device: &IMMDevice) -> Result<String> {
    Ok(unsafe { device.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)? }.to_string())
}

fn outputs(all: &IMMDeviceEnumerator) -> Result<Vec<IMMDevice>> {
    unsafe {
        let list = all.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        (0..list.GetCount()?).map(|i| Ok(list.Item(i)?)).collect()
    }
}

pub fn list() -> Result<()> {
    let names: Vec<String> = outputs(&devices()?)?.iter().filter_map(|d| name_of(d).ok()).collect();
    println!("{}", serde_json::to_string(&names)?);
    Ok(())
}

/// The default speakers, watched for another device taking their place; or one output chosen by its name.
struct Speakers {
    all: IMMDeviceEnumerator,
    device: IMMDevice,
    id: String,
    looked: Instant,
    chosen: bool,
}

impl Speakers {
    fn named(all: &IMMDeviceEnumerator, name: &str) -> Result<Self> {
        let device = outputs(all)?.into_iter().find(|d| name_of(d).is_ok_and(|n| n == name)).with_context(|| format!("no sound output {name}"))?;
        Ok(Speakers { all: all.clone(), id: id_of(&device)?, device, looked: Instant::now(), chosen: true })
    }

    fn open(all: &IMMDeviceEnumerator) -> Result<Self> {
        let device = unsafe { all.GetDefaultAudioEndpoint(eRender, eConsole) }?;
        Ok(Speakers { all: all.clone(), id: id_of(&device)?, device, looked: Instant::now(), chosen: false })
    }

    /// Whether another device is the default one now (asks Windows twice a second at most).
    fn changed(&mut self) -> bool {
        if self.chosen || self.looked.elapsed() < Duration::from_millis(500) {
            return false;
        }
        self.looked = Instant::now();
        unsafe { self.all.GetDefaultAudioEndpoint(eRender, eConsole) }.map_err(Into::into).and_then(|d| id_of(&d)).map_or(true, |id| id != self.id)
    }

    fn client(&self, flags: u32, buffer_ms: i64) -> Result<IAudioClient> {
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: RATE as u32,
            nAvgBytesPerSec: (RATE * FRAME) as u32,
            nBlockAlign: FRAME as u16,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        unsafe {
            let client: IAudioClient = self.device.Activate(CLSCTX_ALL, None)?;
            let flags = flags | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, buffer_ms * MS, 0, &format, None)?;
            Ok(client)
        }
    }
}

/// An event that Windows sets when sound can be read or written.
struct Tick(HANDLE);

impl Tick {
    fn new() -> Result<Self> {
        Ok(Tick(unsafe { CreateEventW(None, false, false, None) }?))
    }

    fn wait(&self, ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.0, ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for Tick {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn devices() -> Result<IMMDeviceEnumerator> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).context("Windows' sound service does not answer")
    }
}

/// Stops when the app no longer reads: the capture then has nobody to go to.
fn send(out: &mut impl Write, sound: &[u8]) {
    if out.write_all(sound).and_then(|()| out.flush()).is_err() {
        std::process::exit(0);
    }
}

pub fn capture() -> Result<()> {
    let all = devices()?;
    let mut out = std::io::stdout().lock();
    loop {
        // no speakers at all, or they went away while opening: silence until there are some
        if capture_from(&all, &mut out).is_err() {
            let pause = Duration::from_millis(200);
            std::thread::sleep(pause);
            send(&mut out, &vec![0; RATE / 1000 * FRAME * pause.as_millis() as usize]);
        }
    }
}

/// Until the default device changes (Ok) or fails.
fn capture_from(all: &IMMDeviceEnumerator, out: &mut impl Write) -> Result<()> {
    let mut speakers = Speakers::open(all)?;
    unsafe {
        // while no program plays anything Windows captures nothing at all: silence of our own keeps it going
        let quiet = speakers.client(0, 200)?;
        let silence: IAudioRenderClient = quiet.GetService()?;
        let room = quiet.GetBufferSize()?;
        let hush = || -> windows::core::Result<()> {
            let free = room - quiet.GetCurrentPadding()?;
            if free > 0 {
                silence.GetBuffer(free)?;
                silence.ReleaseBuffer(free, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            }
            Ok(())
        };
        hush()?;
        let client = speakers.client(AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 40)?;
        let tick = Tick::new()?;
        client.SetEventHandle(tick.0)?;
        let sound: IAudioCaptureClient = client.GetService()?;
        quiet.Start()?;
        client.Start()?;
        while !speakers.changed() {
            tick.wait(20);
            hush()?;
            while sound.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                sound.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let n = frames as usize * FRAME;
                let packet = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 { vec![0; n] } else { std::slice::from_raw_parts(data, n).to_vec() };
                sound.ReleaseBuffer(frames)?;
                send(out, &packet);
            }
        }
        let _ = client.Stop();
        let _ = quiet.Stop();
    }
    Ok(())
}

pub fn play(args: &[String]) -> Result<()> {
    let value = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
    let name = value("--name").unwrap_or_else(|| "Reefora Drop".into());
    let to = value("--to");
    let mono = args.iter().any(|a| a == "--mono");
    let all = devices()?;
    if let Some(to) = &to {
        Speakers::named(&all, to)?;
    }
    let jitter = Arc::new(Mutex::new(Jitter::new(RATE, if mono { 1 } else { 2 })));
    let feed = Arc::clone(&jitter);
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = vec![0u8; 8192];
        while let Ok(n @ 1..) = stdin.read(&mut buf) {
            feed.lock().expect("not poisoned").push(&buf[..n]);
        }
        let j = feed.lock().expect("not poisoned");
        eprintln!("sound-sink: done, target_ms={} buffered_ms={} gaps={} dropped_ms={} received_ms={}", j.target_ms(), j.buffered_ms(), j.gaps, j.dropped / j.ms, j.received / j.ms);
        std::process::exit(0);
    });
    loop {
        if play_on(&all, &name, to.as_deref(), mono, &jitter).is_err() {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

fn play_on(all: &IMMDeviceEnumerator, name: &str, to: Option<&str>, mono: bool, jitter: &Mutex<Jitter>) -> Result<()> {
    let mut speakers = match to {
        Some(to) => Speakers::named(all, to)?,
        None => Speakers::open(all)?,
    };
    let mut one = Vec::new();
    unsafe {
        let client = speakers.client(AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 20)?;
        let tick = Tick::new()?;
        client.SetEventHandle(tick.0)?;
        // the name in Windows' volume mixer
        let session: IAudioSessionControl = client.GetService()?;
        let _ = session.SetDisplayName(&HSTRING::from(name), std::ptr::null());
        let sound: IAudioRenderClient = client.GetService()?;
        let room = client.GetBufferSize()?;
        client.Start()?;
        while !speakers.changed() {
            tick.wait(100);
            let free = room - client.GetCurrentPadding()?;
            if free > 0 {
                let data = sound.GetBuffer(free)?;
                let into = std::slice::from_raw_parts_mut(data, free as usize * FRAME);
                if mono {
                    one.resize(into.len() / 2, 0);
                    jitter.lock().expect("not poisoned").pull(&mut one);
                    both_sides(&one, into);
                } else {
                    jitter.lock().expect("not poisoned").pull(into);
                }
                sound.ReleaseBuffer(free, 0)?;
            }
        }
        let _ = client.Stop();
    }
    Ok(())
}

/// The same sound left and right.
fn both_sides(one: &[u8], into: &mut [u8]) {
    for (sample, both) in one.chunks_exact(2).zip(into.chunks_exact_mut(4)) {
        both[..2].copy_from_slice(sample);
        both[2..].copy_from_slice(sample);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn mono_plays_on_both_sides() {
        let mut out = [0; 8];
        super::both_sides(&[1, 2, 3, 4], &mut out);
        assert_eq!(out, [1, 2, 1, 2, 3, 4, 3, 4]);
    }
}
