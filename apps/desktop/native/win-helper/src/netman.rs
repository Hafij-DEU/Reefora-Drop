//! `netman`: hotspots without a router, with Windows' own functions. The same commands as native/helper's netman.rs:
//!
//!   netman wifi                {"device","network"} or null
//!   netman host                starts a hotspot: {"ssid","psk","concurrent"}. stdin: {"ssid","psk"} to use when
//!                              Windows' Mobile hotspot cannot run (it needs a network to share)
//!   netman join SSID USER      joins a phone's hotspot; the password is the first line of stdin
//!   netman stop                ends the hotspot, or leaves the joined one for the network before it
//!   netman guard               does nothing until stdin ends: changing routes needs an administrator on Windows
//!
//! This PC stays on its own Wi-Fi while it hosts. A user's own name and password in Windows' Mobile hotspot
//! settings are used, never changed.

use std::io::{BufRead, Read, Write};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};
use windows::core::{w, Ref, GUID, HSTRING, PCWSTR};
use windows::Devices::WiFiDirect::*;
use windows::Foundation::TypedEventHandler;
use windows::Networking::Connectivity::{ConnectionProfile, NetworkConnectivityLevel, NetworkInformation};
use windows::Networking::NetworkOperators::{NetworkOperatorTetheringManager, TetheringOperationStatus, TetheringOperationalState};
use windows::Security::Credentials::PasswordCredential;
use windows::Win32::Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAGS, HANDLE_FLAG_INHERIT, WAIT_TIMEOUT};
use windows::Win32::NetworkManagement::WiFi::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, OpenProcess, SetEvent, WaitForMultipleObjects, CREATE_NO_WINDOW, EVENT_MODIFY_STATE, INFINITE, PROCESS_SYNCHRONIZE,
};

const JOIN_PROFILE: &str = "Reefora Drop join";
const STOP_EVENT: PCWSTR = w!("Local\\ReeforaDropHotspotStop");

#[derive(Serialize, Deserialize, Default)]
struct Hotspot {
    ssid: String,
    psk: String,
}

/// What `stop` has to undo. No password in it.
#[derive(Serialize, Deserialize, Default)]
struct Started {
    #[serde(default)]
    mobile_hotspot: bool,
    /// the network this PC was on before it joined a phone's hotspot
    #[serde(default)]
    before: Option<String>,
}

impl Started {
    fn file() -> std::path::PathBuf {
        std::env::temp_dir().join("reefora-drop-hotspot.json")
    }
    fn take() -> Self {
        let it = std::fs::read(Self::file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let _ = std::fs::remove_file(Self::file());
        it
    }
    fn keep(&self) -> Result<()> {
        Ok(std::fs::write(Self::file(), serde_json::to_vec(self)?)?)
    }
}

// ---- which network

/// Windows' name of the Wi-Fi network this PC is on. (The WLAN functions ask for the location permission.)
fn wifi_profile() -> Option<String> {
    let on = |p: &ConnectionProfile| Ok::<_, windows::core::Error>(p.IsWlanConnectionProfile()? && p.GetNetworkConnectivityLevel()? != NetworkConnectivityLevel::None);
    NetworkInformation::GetConnectionProfiles().ok()?.into_iter().find(|p| on(p).unwrap_or(false))?.ProfileName().ok().map(|n| n.to_string())
}

struct Wlan(HANDLE);

impl Wlan {
    fn open() -> Result<Self> {
        let (mut version, mut handle) = (0, HANDLE::default());
        // SAFETY: plain call, closed on drop.
        let code = unsafe { WlanOpenHandle(2, None, &mut version, &mut handle) };
        ensure!(code == 0, "This PC has no Wi-Fi.");
        Ok(Self(handle))
    }

    /// The first Wi-Fi adapter: its id, name and whether it is on a network.
    fn adapter(&self) -> Option<(GUID, String, bool)> {
        // SAFETY: the list is read before it is freed.
        unsafe {
            let mut list = std::ptr::null_mut();
            if WlanEnumInterfaces(self.0, None, &mut list) != 0 {
                return None;
            }
            let all = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), (*list).dwNumberOfItems as usize);
            let first = all.first().map(|i| {
                let end = i.strInterfaceDescription.iter().position(|c| *c == 0).unwrap_or(256);
                (i.InterfaceGuid, String::from_utf16_lossy(&i.strInterfaceDescription[..end]), i.isState == wlan_interface_state_connected)
            });
            WlanFreeMemory(list.cast());
            first
        }
    }

    fn connect(&self, adapter: &GUID, profile: &str) -> u32 {
        let name = HSTRING::from(profile);
        let wish = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(name.as_ptr()),
            dot11BssType: dot11_BSS_type_infrastructure,
            ..Default::default()
        };
        // SAFETY: the name lives through the call.
        unsafe { WlanConnect(self.0, adapter, &wish, None) }
    }

    fn forget(&self, adapter: &GUID) {
        // SAFETY: as above.
        unsafe { WlanDeleteProfile(self.0, adapter, &HSTRING::from(JOIN_PROFILE), None) };
    }
}

impl Drop for Wlan {
    fn drop(&mut self) {
        // SAFETY: opened in open().
        unsafe { WlanCloseHandle(self.0, None) };
    }
}

fn wifi() -> Json {
    let Some((_, device, _)) = Wlan::open().ok().and_then(|w| w.adapter()) else { return Json::Null };
    json!({ "device": device, "network": wifi_profile().filter(|n| n != JOIN_PROFILE).unwrap_or_default() })
}

// ---- hosting

/// Windows' Mobile hotspot, which shares this PC's internet. None: there is nothing to share.
fn mobile_hotspot() -> Result<Option<Hotspot>> {
    let Ok(profile) = NetworkInformation::GetInternetConnectionProfile() else { return Ok(None) };
    let Ok(manager) = NetworkOperatorTetheringManager::CreateFromConnectionProfile(&profile) else { return Ok(None) };
    if manager.TetheringOperationalState()? != TetheringOperationalState::On {
        // without this Windows ends it after five minutes with no phone on it
        let _ = NetworkOperatorTetheringManager::DisableNoConnectionsTimeout();
        let result = manager.StartTetheringAsync()?.join()?;
        if result.Status()? != TetheringOperationStatus::Success {
            return Ok(None);
        }
        let mut started = Started::take();
        started.mobile_hotspot = true;
        started.keep()?;
    }
    let point = manager.GetCurrentAccessPointConfiguration()?;
    Ok(Some(Hotspot { ssid: point.Ssid()?.to_string(), psk: point.Passphrase()?.to_string() }))
}

fn stop_mobile_hotspot() {
    let stop = || -> Result<()> {
        let profile = NetworkInformation::GetInternetConnectionProfile()?;
        NetworkOperatorTetheringManager::CreateFromConnectionProfile(&profile)?.StopTetheringAsync()?.join()?;
        Ok(())
    };
    let _ = stop();
    let _ = NetworkOperatorTetheringManager::EnableNoConnectionsTimeout();
}

fn stop_own_hotspot() {
    // SAFETY: the event is another process's; it closes with this one.
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, STOP_EVENT) {
            let _ = SetEvent(event);
            sleep(Duration::from_millis(500));
        }
    }
}

/// The program that started this one: the app.
fn parent() -> Option<u32> {
    // SAFETY: the snapshot closes with this short process.
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut one = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(all, &mut one);
        while more.is_ok() {
            if one.th32ProcessID == std::process::id() {
                return Some(one.th32ParentProcessID);
            }
            more = Process32NextW(all, &mut one);
        }
        None
    }
}

/// Without a network to share: a hotspot of our own (Wi-Fi Direct), held by a process that ends with the app.
fn own_hotspot(wanted: Hotspot) -> Result<Hotspot> {
    stop_own_hotspot();
    let app = parent().context("the app is gone")?;
    // the app waits until our own output closes: the long-lived process must not hold it open
    for handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: this process's own handles.
        unsafe {
            if let Ok(h) = GetStdHandle(handle) {
                let _ = SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
            }
        }
    }
    let mut child = Command::new(std::env::current_exe()?)
        .args(["netman", "hold", &app.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()?;
    child.stdin.take().context("no stdin")?.write_all(&serde_json::to_vec(&wanted)?)?;
    let mut answer = String::new();
    std::io::BufReader::new(child.stdout.take().context("no stdout")?).read_line(&mut answer)?;
    ensure!(answer.trim() == "ready", "Windows could not start a hotspot on this PC's Wi-Fi.");
    Ok(wanted)
}

fn hold(app: u32) -> Result<()> {
    let mut given = Vec::new();
    std::io::stdin().read_to_end(&mut given)?;
    let wanted: Hotspot = serde_json::from_slice(&given)?;
    let publisher = WiFiDirectAdvertisementPublisher::new()?;
    let what = publisher.Advertisement()?;
    what.SetIsAutonomousGroupOwnerEnabled(true)?;
    let plain = what.LegacySettings()?;
    plain.SetIsEnabled(true)?;
    plain.SetSsid(&HSTRING::from(wanted.ssid))?;
    let password = PasswordCredential::new()?;
    password.SetPassword(&HSTRING::from(wanted.psk))?;
    plain.SetPassphrase(&password)?;
    // each phone that joins asks here first
    let joined: Arc<Mutex<Vec<WiFiDirectDevice>>> = Arc::default();
    let listener = WiFiDirectConnectionListener::new()?;
    let keep = Arc::clone(&joined);
    listener.ConnectionRequested(&TypedEventHandler::new(move |_, asked: Ref<WiFiDirectConnectionRequestedEventArgs>| {
        let id = asked.ok()?.GetConnectionRequest()?.DeviceInformation()?.Id()?;
        let keep = Arc::clone(&keep);
        std::thread::spawn(move || {
            if let Ok(device) = WiFiDirectDevice::FromIdAsync(&id).and_then(|w| w.join()) {
                keep.lock().unwrap().push(device);
            }
        });
        Ok(())
    }))?;
    publisher.Start()?;
    let started = Instant::now();
    loop {
        match publisher.Status()? {
            WiFiDirectAdvertisementPublisherStatus::Started => break,
            WiFiDirectAdvertisementPublisherStatus::Aborted => bail!("not started"),
            _ if started.elapsed() > Duration::from_secs(20) => bail!("not started in time"),
            _ => sleep(Duration::from_millis(50)),
        }
    }
    // SAFETY: both handles stay open to the end.
    unsafe {
        let stop = CreateEventW(None, true, false, STOP_EVENT)?;
        let app = OpenProcess(PROCESS_SYNCHRONIZE, false, app)?;
        println!("ready");
        loop {
            if WaitForMultipleObjects(&[stop, app], false, INFINITE) != WAIT_TIMEOUT {
                break;
            }
        }
    }
    publisher.Stop()?;
    Ok(())
}

fn valid(h: &Hotspot) -> bool {
    (1..=32).contains(&h.ssid.len()) && (8..=63).contains(&h.psk.len()) && h.psk.bytes().all(|b| (0x20..0x7F).contains(&b))
}

fn host() -> Result<Json> {
    let mut given = Vec::new();
    std::io::stdin().read_to_end(&mut given)?;
    let own: Hotspot = serde_json::from_slice(&given).unwrap_or_default();
    ensure!(Wlan::open().ok().and_then(|w| w.adapter()).is_some(), "This PC has no Wi-Fi to host a hotspot.");
    let h = match mobile_hotspot() {
        Ok(Some(h)) => h,
        _ => {
            ensure!(valid(&own), "no name and password for the hotspot");
            own_hotspot(own)?
        }
    };
    Ok(json!({ "ssid": h.ssid, "psk": h.psk, "concurrent": true }))
}

// ---- joining

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

fn profile(h: &Hotspot) -> String {
    let hex: String = h.ssid.bytes().map(|b| format!("{b:02X}")).collect();
    format!(
        r#"<?xml version="1.0"?><WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1"><name>{JOIN_PROFILE}</name><SSIDConfig><SSID><hex>{hex}</hex><name>{}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>manual</connectionMode><MSM><security><authEncryption><authentication>WPA2PSK</authentication><encryption>AES</encryption><useOneX>false</useOneX></authEncryption><sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey></security></MSM></WLANProfile>"#,
        xml(&h.ssid),
        xml(&h.psk)
    )
}

fn join(ssid: &str) -> Result<()> {
    let mut psk = String::new();
    std::io::stdin().read_line(&mut psk)?;
    let h = Hotspot { ssid: ssid.into(), psk: psk.trim_end_matches(['\r', '\n']).into() };
    ensure!(valid(&h), "not a hotspot's name and password");
    let wlan = Wlan::open()?;
    let (adapter, ..) = wlan.adapter().context("This PC has no Wi-Fi.")?;
    let before = wifi_profile().filter(|n| n != JOIN_PROFILE);
    wlan.forget(&adapter);
    let mut reason = 0;
    // SAFETY: the text lives through the call.
    let code = unsafe { WlanSetProfile(wlan.0, &adapter, WLAN_PROFILE_USER, &HSTRING::from(profile(&h)), PCWSTR::null(), true, None, &mut reason) };
    ensure!(code == 0, "Windows did not take the hotspot's name and password ({code}).");
    Started { before: before.clone(), ..Started::take() }.keep()?;
    // a hotspot that was just turned on is not in Windows' list yet: searched for again meanwhile
    let started = Instant::now();
    let mut asked: Option<Instant> = None;
    while started.elapsed() < Duration::from_secs(40) {
        if wifi_profile().as_deref() == Some(JOIN_PROFILE) {
            return Ok(());
        }
        if asked.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
            // SAFETY: plain call.
            unsafe { WlanScan(wlan.0, &adapter, None, None, None) };
            sleep(Duration::from_secs(3));
            wlan.connect(&adapter, JOIN_PROFILE);
            asked = Some(Instant::now());
        }
        sleep(Duration::from_millis(300));
    }
    leave(&wlan, before);
    let _ = Started::take();
    bail!("Could not join {ssid}. Is the hotspot on, and the password right?")
}

/// Forgets the joined hotspot and goes back to the network before it.
fn leave(wlan: &Wlan, before: Option<String>) {
    let Some((adapter, ..)) = wlan.adapter() else { return };
    wlan.forget(&adapter);
    if let Some(before) = before {
        sleep(Duration::from_millis(500));
        wlan.connect(&adapter, &before);
    }
}

fn stop() {
    let started = Started::take();
    if started.mobile_hotspot {
        stop_mobile_hotspot();
    }
    stop_own_hotspot();
    if let Ok(wlan) = Wlan::open() {
        leave(&wlan, started.before);
    }
}

pub fn run(args: &[String]) -> Result<()> {
    // SAFETY: plain call.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let answer = match args[..] {
        ["wifi"] => wifi(),
        ["host"] => host()?,
        ["hold", app] => return hold(app.parse()?),
        ["join", ssid, ..] => {
            join(ssid)?;
            Json::Null
        }
        ["stop"] => {
            stop();
            Json::Null
        }
        ["guard"] => {
            std::io::copy(&mut std::io::stdin().lock().take(4), &mut std::io::sink())?;
            return Ok(());
        }
        _ => bail!("usage: reefora-drop-helper netman wifi | host | join SSID | stop | guard"),
    };
    println!("{answer}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hotspots_name_cannot_change_the_profile() {
        let x = profile(&Hotspot { ssid: "a</name><x>&".into(), psk: "p<>&\"'word".into() });
        assert!(x.contains("<name>a&lt;/name&gt;&lt;x&gt;&amp;</name>"));
        assert!(x.contains("<hex>613C2F6E616D653E3C783E26</hex>"));
        assert!(x.contains("<keyMaterial>p&lt;&gt;&amp;&quot;&apos;word</keyMaterial>"));
        assert!(valid(&Hotspot { ssid: "x".into(), psk: "12345678".into() }));
        assert!(!valid(&Hotspot { ssid: "x".into(), psk: "1234567".into() }));
        assert!(!valid(&Hotspot { ssid: "x".repeat(33), psk: "12345678".into() }));
    }
}
