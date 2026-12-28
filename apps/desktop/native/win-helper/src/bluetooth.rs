//! `bluetooth PIPE`: Reefora Drop over Bluetooth, through Windows' own Bluetooth sockets. The same JSON lines as
//! native/helper's bluetooth.rs (see there); each connection opens the app's named pipe, writes one JSON line
//! {"address","dial"?} and then carries the bytes both ways.
//!
//! A phone's sound on this PC (A2DP) needs a program that opens it on Windows: `audio-start` does, and the
//! sound plays until `audio-stop` or until the phone leaves.

use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::windows::io::{AsRawSocket, FromRawSocket};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value as Json};
use windows::core::{HSTRING, GUID, PWSTR};
use windows::Devices::Enumeration::DeviceInformation;
use windows::Foundation::TypedEventHandler;
use windows::Media::Audio::{AudioPlaybackConnection, AudioPlaybackConnectionOpenResultStatus, AudioPlaybackConnectionState};
use windows::Win32::Devices::Bluetooth::*;
use windows::Win32::Foundation::{CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Networking::WinSock::*;
use windows::Win32::Storage::FileSystem::{CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::CreateEventW;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

/// "meshdrop" in ASCII: the same service on every system.
const SERVICE: GUID = GUID::from_u128(match option_env!("MESHDROP_BT_TEST_UUID") {
    Some(_) => 0x6d657368_6472_6f70_0001_0000000000ff,
    None => 0x6d657368_6472_6f70_0001_000000000001,
});
/// The kinds of device (Bluetooth's "major class") that may run Reefora Drop.
const COMPUTER: u32 = 1;
const PHONE: u32 = 2;
const AUDIO: u32 = 4;
/// BT_PORT_ANY
const ANY_CHANNEL: u32 = u32::MAX;

static OUT: Mutex<()> = Mutex::new(());

fn out(value: Json) {
    let _line = OUT.lock().unwrap();
    let mut stdout = std::io::stdout().lock();
    if writeln!(stdout, "{value}").and_then(|()| stdout.flush()).is_err() {
        std::process::exit(0);
    }
}

fn text_of(address: u64) -> String {
    (0..6).rev().map(|i| format!("{:02X}", address >> (i * 8) & 0xFF)).collect::<Vec<_>>().join(":")
}

fn address_of(text: &str) -> Option<u64> {
    let parts: Vec<_> = text.split(':').collect();
    if parts.len() != 6 || parts.iter().any(|p| p.len() != 2) {
        return None;
    }
    parts.iter().try_fold(0, |all, p| Some(all << 8 | u64::from(u8::from_str_radix(p, 16).ok()?)))
}

fn major_class(class: u32) -> u32 {
    class >> 8 & 0x1F
}

struct Device {
    address: u64,
    name: String,
    class: u32,
    connected: bool,
}

/// The paired devices, as Windows remembers them (nothing is searched on the air).
fn paired() -> Vec<Device> {
    let mut found = Vec::new();
    // SAFETY: the structures carry their sizes, the search handle is closed.
    unsafe {
        let look = BLUETOOTH_DEVICE_SEARCH_PARAMS {
            dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
            fReturnAuthenticated: true.into(),
            ..Default::default()
        };
        let mut info = BLUETOOTH_DEVICE_INFO { dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32, ..Default::default() };
        let Ok(search) = BluetoothFindFirstDevice(&look, &mut info) else { return found };
        loop {
            let end = info.szName.iter().position(|c| *c == 0).unwrap_or(info.szName.len());
            let address = info.Address.Anonymous.ullLong & 0xFFFF_FFFF_FFFF;
            let name = String::from_utf16_lossy(&info.szName[..end]);
            found.push(Device {
                address,
                name: if name.is_empty() { text_of(address) } else { name },
                class: major_class(info.ulClassofDevice),
                connected: info.fConnected.as_bool(),
            });
            if BluetoothFindNextDevice(search, &mut info).is_err() {
                break;
            }
        }
        let _ = BluetoothFindDeviceClose(search);
    }
    found
}

fn may_run_the_app(d: &Device) -> bool {
    matches!(d.class, COMPUTER | PHONE)
}

fn has_radio() -> bool {
    // SAFETY: both handles are closed.
    unsafe {
        let look = BLUETOOTH_FIND_RADIO_PARAMS { dwSize: size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32 };
        let mut radio = HANDLE::default();
        let Ok(search) = BluetoothFindFirstRadio(&look, &mut radio) else { return false };
        let _ = CloseHandle(radio);
        let _ = BluetoothFindRadioClose(search);
        true
    }
}

// ---- Bluetooth sockets. std's TcpStream only sends, receives and shuts down here, which every socket can.

fn socket_error() -> std::io::Error {
    // SAFETY: reads this thread's last error.
    std::io::Error::from_raw_os_error(unsafe { WSAGetLastError() }.0)
}

/// A new socket that only talks to paired devices, encrypted.
fn new_socket() -> Result<TcpStream> {
    // SAFETY: the socket goes to the TcpStream, which closes it.
    unsafe {
        let s = socket(AF_BTH as i32, SOCK_STREAM, BTHPROTO_RFCOMM as i32).map_err(|_| socket_error())?;
        let stream = TcpStream::from_raw_socket(s.0 as _);
        for option in [SO_BTH_AUTHENTICATE as i32, SO_BTH_ENCRYPT as i32] {
            if setsockopt(s, SOL_RFCOMM as i32, option, Some(&1u32.to_ne_bytes())) != 0 {
                bail!(socket_error());
            }
        }
        Ok(stream)
    }
}

fn raw(s: &TcpStream) -> SOCKET {
    SOCKET(s.as_raw_socket() as usize)
}

/// Listens on a free channel and tells paired devices about it under SERVICE.
fn listen_on_air() -> Result<TcpStream> {
    let listener = new_socket()?;
    // SAFETY: every pointer lives through its call.
    unsafe {
        let mut here = SOCKADDR_BTH { addressFamily: AF_BTH, port: ANY_CHANNEL, ..Default::default() };
        let mut size = size_of::<SOCKADDR_BTH>() as i32;
        if bind(raw(&listener), (&raw const here).cast(), size) != 0
            || listen(raw(&listener), 4) != 0
            || getsockname(raw(&listener), (&raw mut here).cast(), &mut size) != 0
        {
            bail!(socket_error());
        }
        let mut service = SERVICE;
        let mut name: Vec<u16> = "Reefora Drop".encode_utf16().chain([0]).collect();
        let mut address = CSADDR_INFO {
            LocalAddr: SOCKET_ADDRESS { lpSockaddr: (&raw mut here).cast(), iSockaddrLength: size },
            RemoteAddr: SOCKET_ADDRESS { lpSockaddr: (&raw mut here).cast(), iSockaddrLength: size },
            iSocketType: SOCK_STREAM.0,
            iProtocol: BTHPROTO_RFCOMM as i32,
        };
        let entry = WSAQUERYSETW {
            dwSize: size_of::<WSAQUERYSETW>() as u32,
            lpszServiceInstanceName: PWSTR(name.as_mut_ptr()),
            lpServiceClassId: &mut service,
            dwNameSpace: NS_BTH,
            dwNumberOfCsAddrs: 1,
            lpcsaBuffer: &mut address,
            ..Default::default()
        };
        if WSASetServiceW(&entry, RNRSERVICE_REGISTER, 0) != 0 {
            bail!(socket_error());
        }
    }
    Ok(listener)
}

fn accept_one(listener: &TcpStream) -> std::io::Result<(TcpStream, u64)> {
    // SAFETY: as above.
    unsafe {
        let mut from = SOCKADDR_BTH::default();
        let mut size = size_of::<SOCKADDR_BTH>() as i32;
        let s = accept(raw(listener), Some((&raw mut from).cast()), Some(&mut size)).map_err(|_| socket_error())?;
        Ok((TcpStream::from_raw_socket(s.0 as _), from.btAddr))
    }
}

fn dial(address: u64) -> Result<TcpStream> {
    let stream = new_socket()?;
    let there = SOCKADDR_BTH { addressFamily: AF_BTH, btAddr: address, serviceClassId: SERVICE, port: 0 };
    // SAFETY: as above.
    if unsafe { connect(raw(&stream), (&raw const there).cast(), size_of::<SOCKADDR_BTH>() as i32) } != 0 {
        bail!(socket_error());
    }
    Ok(stream)
}

// ---- the app's named pipe, read and written at the same time (which a File cannot do on Windows)

struct AppPipe(HANDLE);
// SAFETY: a handle may be used from any thread.
unsafe impl Send for AppPipe {}
unsafe impl Sync for AppPipe {}

impl AppPipe {
    fn open(path: &str) -> Result<Self> {
        // SAFETY: plain call; the server learns who we are but cannot act as this user.
        Ok(Self(unsafe {
            CreateFileW(
                &HSTRING::from(path),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                None,
            )?
        }))
    }

    /// Runs one read or write to its end.
    fn wait(&self, start: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>) -> std::io::Result<usize> {
        // SAFETY: the OVERLAPPED and its event outlive the operation: it has ended when this returns.
        unsafe {
            let event = CreateEventW(None, true, false, None)?;
            let mut io = OVERLAPPED { hEvent: event, ..Default::default() };
            let mut done = 0;
            let result = match start(&mut io) {
                Err(e) if e.code() != ERROR_IO_PENDING.to_hresult() => Err(e),
                _ => GetOverlappedResult(self.0, &io, &mut done, true),
            };
            let _ = CloseHandle(event);
            result.map(|()| done as usize).map_err(Into::into)
        }
    }

    fn read(&self, into: &mut [u8]) -> std::io::Result<usize> {
        self.wait(|io| unsafe { ReadFile(self.0, Some(into), None, Some(io)) })
    }

    fn write_all(&self, mut data: &[u8]) -> std::io::Result<()> {
        while !data.is_empty() {
            let n = self.wait(|io| unsafe { WriteFile(self.0, Some(data), None, Some(io)) })?;
            data = &data[n..];
        }
        Ok(())
    }

    /// Ends a read that waits in another thread.
    fn cancel(&self) {
        // SAFETY: the handle is open.
        let _ = unsafe { CancelIoEx(self.0, None) };
    }
}

impl Drop for AppPipe {
    fn drop(&mut self) {
        // SAFETY: nobody uses it any more.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn bridge(pipe: &str, air: TcpStream, address: u64, dial: Option<u64>) {
    let mut head = json!({ "address": text_of(address) });
    if let Some(dial) = dial {
        head["dial"] = json!(dial);
    }
    let Ok(app) = AppPipe::open(pipe) else { return };
    if app.write_all(format!("{head}\n").as_bytes()).is_err() {
        return;
    }
    let ended = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering::SeqCst;
    thread::scope(|both| {
        both.spawn(|| {
            let mut data = [0; 32 * 1024];
            while let Ok(n @ 1..) = (&air).read(&mut data) {
                if app.write_all(&data[..n]).is_err() {
                    break;
                }
            }
            let _ = air.shutdown(Shutdown::Both);
            // the other side may be about to read: cancelled until it has noticed
            while !ended.load(SeqCst) {
                app.cancel();
                thread::sleep(Duration::from_millis(20));
            }
        });
        let mut data = [0; 32 * 1024];
        while let Ok(n @ 1..) = app.read(&mut data) {
            if (&air).write_all(&data[..n]).is_err() {
                break;
            }
        }
        ended.store(true, SeqCst);
        let _ = air.shutdown(Shutdown::Both);
    });
}

// ---- a phone's sound on this PC

#[derive(Default)]
struct Sound {
    open: Mutex<HashMap<u64, AudioPlaybackConnection>>,
}

impl Sound {
    fn report(&self) {
        let open: Vec<u64> = self.open.lock().unwrap().keys().copied().collect();
        let names: HashMap<u64, String> = paired().into_iter().map(|d| (d.address, d.name)).collect();
        let list: Vec<Json> = open.iter().map(|a| json!({ "address": text_of(*a), "name": names.get(a).cloned().unwrap_or_else(|| text_of(*a)) })).collect();
        out(json!({ "audio": list }));
    }

    fn start(self: &Arc<Self>, address: u64) -> Result<()> {
        if self.open.lock().unwrap().contains_key(&address) {
            return Ok(());
        }
        let bare = text_of(address).replace(':', "");
        let devices = DeviceInformation::FindAllAsyncAqsFilter(&AudioPlaybackConnection::GetDeviceSelector()?)?.join()?;
        let id = devices.into_iter().filter_map(|d| d.Id().ok()).find(|id| id.to_string().to_uppercase().contains(&bare)).context("this device sends no sound over Bluetooth")?;
        let connection = AudioPlaybackConnection::TryCreateFromId(&id)?;
        let me = Arc::clone(self);
        connection.StateChanged(&TypedEventHandler::new(move |c: windows::core::Ref<AudioPlaybackConnection>, _| {
            if c.ok()?.State()? == AudioPlaybackConnectionState::Closed && me.open.lock().unwrap().remove(&address).is_some() {
                me.report();
            }
            Ok(())
        }))?;
        connection.StartAsync()?.join()?;
        let result = connection.OpenAsync()?.join()?;
        if result.Status()? != AudioPlaybackConnectionOpenResultStatus::Success {
            let _ = connection.Close();
            bail!("the phone did not send its sound");
        }
        self.open.lock().unwrap().insert(address, connection);
        self.report();
        Ok(())
    }

    fn stop(&self, address: u64) -> Result<()> {
        let was = self.open.lock().unwrap().remove(&address);
        if let Some(connection) = was {
            connection.Close()?;
            self.report();
        }
        Ok(())
    }
}

/// Tells which paired devices came near, and whether this PC plays to Bluetooth headphones or a speaker.
fn watch() {
    let mut near = BTreeSet::new();
    let mut busy = None;
    loop {
        let devices = paired();
        let now: BTreeSet<u64> = devices.iter().filter(|d| d.connected && may_run_the_app(d)).map(|d| d.address).collect();
        for address in now.difference(&near) {
            out(json!({ "connected": text_of(*address) }));
        }
        near = now;
        let playing = devices.iter().any(|d| d.connected && d.class == AUDIO);
        if busy != Some(playing) {
            busy = Some(playing);
            out(json!({ "busy": playing }));
        }
        thread::sleep(Duration::from_secs(5));
    }
}

fn start() -> Result<TcpStream> {
    // SAFETY: plain calls.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let mut data = WSADATA::default();
        if WSAStartup(0x0202, &mut data) != 0 {
            bail!("Windows' sockets do not start");
        }
    }
    if !has_radio() {
        bail!("this PC has no Bluetooth, or it is off");
    }
    listen_on_air()
}

pub fn run(args: &[String]) -> Result<()> {
    let Some(pipe) = args.first().cloned() else { bail!("usage: reefora-drop-helper bluetooth PIPE") };
    let listener = match start() {
        Ok(listener) => listener,
        Err(e) => {
            out(json!({ "error": format!("Bluetooth is not available: {e:#}") }));
            std::process::exit(1);
        }
    };
    out(json!({ "ready": true }));
    let to = pipe.clone();
    thread::spawn(move || loop {
        match accept_one(&listener) {
            Ok((air, address)) => {
                let to = to.clone();
                thread::spawn(move || bridge(&to, air, address, None));
            }
            // Bluetooth was turned off: the app starts this again
            Err(_) => std::process::exit(1),
        }
    });
    thread::spawn(watch);

    let sound = Arc::new(Sound::default());
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(req) = serde_json::from_str::<Json>(&line) else { continue };
        let id = req["id"].as_u64().unwrap_or(0);
        let address = req["address"].as_str().and_then(address_of);
        let answer = move |done: Result<()>| match done {
            Ok(()) => out(json!({ "id": id, "ok": true })),
            Err(e) => out(json!({ "id": id, "error": format!("{e:#}") })),
        };
        let sound = Arc::clone(&sound);
        match (req["t"].as_str(), address) {
            (Some("bonded"), _) => {
                let list: Vec<Json> = paired().iter().filter(|d| may_run_the_app(d)).map(|d| json!({ "address": text_of(d.address), "name": d.name })).collect();
                out(json!({ "id": id, "bonded": list }));
            }
            (Some("dial"), Some(a)) => {
                let to = pipe.clone();
                thread::spawn(move || match dial(a) {
                    Ok(air) => bridge(&to, air, a, Some(id)),
                    Err(e) => answer(Err(e)),
                });
            }
            (Some("audio-start"), Some(a)) => drop(thread::spawn(move || answer(sound.start(a)))),
            (Some("audio-stop"), Some(a)) => drop(thread::spawn(move || answer(sound.stop(a)))),
            _ => answer(Err(anyhow::anyhow!("not a request"))),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_kinds() {
        assert_eq!(text_of(0xAABBCCDDEE0F), "AA:BB:CC:DD:EE:0F");
        assert_eq!(address_of("aa:bb:cc:dd:ee:0f"), Some(0xAABBCCDDEE0F));
        for bad in ["", "AA:BB", "AA:BB:CC:DD:EE:GG", "AA:BB:CC:DD:EE:0F:11", "+A:BB:CC:DD:EE:0F:"] {
            assert_eq!(address_of(bad), None, "{bad}");
        }
        assert_eq!(major_class(0x5A020C), PHONE);
        assert_eq!(major_class(0x240404), AUDIO);
    }

    /// The whole way between a "radio" (a local TCP connection) and the app's pipe, both directions at once.
    #[test]
    fn carries_both_directions_and_ends() {
        use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
        use windows::Win32::System::Pipes::{CreateNamedPipeW, PIPE_WAIT};
        let path = format!(r"\\.\pipe\reefora-drop-test-{}", std::process::id());
        let server = AppPipe(unsafe { CreateNamedPipeW(&HSTRING::from(path.as_str()), PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED, PIPE_WAIT, 1, 65536, 65536, 0, None) });
        let radio = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let phone = TcpStream::connect(radio.local_addr().unwrap()).unwrap();
        let air = radio.accept().unwrap().0;
        let bridging = thread::spawn(move || bridge(&path, air, 0xAABBCCDDEE0F, Some(7)));
        let mut got = Vec::new();
        let mut data = [0; 1000];
        while !got.contains(&b'\n') {
            // until the bridge has opened it the pipe answers with an error
            match server.read(&mut data) {
                Ok(n) => got.extend_from_slice(&data[..n]),
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        }
        assert_eq!(serde_json::from_slice::<Json>(&got).unwrap(), json!({ "address": "AA:BB:CC:DD:EE:0F", "dial": 7 }));
        let big: Vec<u8> = (0..500_000).map(|i| (i % 251) as u8).collect();
        thread::scope(|s| {
            s.spawn(|| (&phone).write_all(&big).unwrap());
            s.spawn(|| server.write_all(&big).unwrap());
            s.spawn(|| {
                let mut back = vec![0; big.len()];
                (&phone).read_exact(&mut back).unwrap();
                assert_eq!(back, big);
            });
            let mut up = Vec::new();
            while up.len() < big.len() {
                let n = server.read(&mut data).unwrap();
                up.extend_from_slice(&data[..n]);
            }
            assert_eq!(up, big);
        });
        phone.shutdown(Shutdown::Both).unwrap();
        bridging.join().unwrap();
    }
}
