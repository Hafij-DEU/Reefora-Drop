//! `files ROOT ID TITLE ICON [--ask]`: paired devices (or Google Drive) as a folder in Explorer, the way OneDrive
//! shows its files: Windows' Cloud Files. Folders are listed when they are opened and a file's bytes come when it
//! is read; nothing has to be copied first. No driver, no size limit.
//!
//! The files come from the app's own WebDAV server on 127.0.0.1. Lines on stdin, JSON:
//!   {"url":"http://127.0.0.1:47820/<token>/"}   first, and again when the server moved
//!   {"id":1,"ok":true} or {"id":1,"error":"…"}  answers (with --ask)
//!   {"t":"remove"}                              takes the folder out of Explorer; files not sent yet are kept in
//!                                               "NAME (not sent)" beside it
//! Lines on stdout: {"ready":true} or {"error":"…"}; {"failed":"name","why":"…"}; {"removed":true,"kept":null}; and with --ask
//! (Google Drive: the app queues and checks what goes there) {"id":1,"op":"put","path":[…],"file":"C:\…"} |
//! "mkdir" | "delete" | "move" (+"to").
//!
//! What must never happen: losing a file. A local copy is only removed when it is a placeholder that Windows calls
//! "in sync", and that is only said after the other side has the whole file.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::io::{BufRead, BufReader, Read, Write};
use std::mem::{offset_of, size_of};
use std::net::TcpStream;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value as Json};
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Security::Cryptography::{BinaryStringEncoding, CryptographicBuffer};
use windows::Storage::Provider::*;
use windows::Storage::StorageFolder;
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::Storage::CloudFilters::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// What Windows keeps for us with every file: its size and time when both sides had the same. Windows calls a file
/// "in sync" even after something was added to its end, so that alone does not tell whether it was changed here.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
struct Known {
    size: i64,
    written: i64,
}

impl Known {
    fn of(meta: &std::fs::Metadata) -> Self {
        if meta.is_dir() { Self { size: 0, written: 0 } } else { Self { size: meta.len() as i64, written: meta.last_write_time() as i64 } }
    }
    fn bytes(&self) -> *const c_void {
        std::ptr::from_ref(self).cast()
    }
}
const KNOWN: u32 = size_of::<Known>() as u32;

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| (d.as_nanos() / 100) as i64) + EPOCH
}
const PIECE: usize = 1 << 20;
/// A folder's list counts for this long.
const FRESH: Duration = Duration::from_secs(5);
/// Windows' time is in 100 ns since 1601.
const EPOCH: i64 = 116_444_736_000_000_000;

static OUT: Mutex<()> = Mutex::new(());
static FILES: OnceLock<Files> = OnceLock::new();

fn out(value: Json) {
    let _line = OUT.lock().unwrap();
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{value}").and_then(|()| stdout.flush());
}

/// For development: REEFORA_DEBUG=1 shows why something failed.
fn debug(what: &str) {
    if std::env::var_os("REEFORA_DEBUG").is_some() {
        eprintln!("{what}");
    }
}

struct Files {
    root: PathBuf,
    /// the root as Windows' callbacks write it: without the drive letter
    root_on_volume: String,
    url: Mutex<String>,
    ask: bool,
    answers: Mutex<HashMap<u64, mpsc::Sender<Result<(), String>>>>,
    next: AtomicU64,
    changed: mpsc::Sender<Note>,
}

// ---- names: what a phone allows and Windows does not is written with a private character, and back

fn local_name(name: &str) -> String {
    let last = name.chars().count().saturating_sub(1);
    name.chars()
        .enumerate()
        .map(|(i, c)| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\u{1}'..='\u{1F}' => char::from_u32(0xF000 + c as u32).unwrap_or('_'),
            '.' | ' ' if i == last => char::from_u32(0xF000 + c as u32).unwrap_or('_'),
            c => c,
        })
        .collect()
}

fn remote_name(name: &str) -> String {
    name.chars().map(|c| if ('\u{F001}'..='\u{F07F}').contains(&c) { char::from_u32(c as u32 - 0xF000).unwrap_or(c) } else { c }).collect()
}

/// Files programs keep for themselves: they stay on this PC.
fn private(name: &str) -> bool {
    let n = name.to_lowercase();
    n == "desktop.ini" || n == "thumbs.db" || n.starts_with("~$") || n.ends_with(".tmp") || n.ends_with(".crdownload")
}

// ---- the app's WebDAV server

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    name: String,
    dir: bool,
    size: i64,
    /// Windows' time; 0: not told
    modified: i64,
}

fn encode(path: &[String]) -> String {
    let mut s = String::new();
    for part in path {
        for b in part.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                s.push(b as char);
            } else {
                s.push_str(&format!("%{b:02X}"));
            }
        }
        s.push('/');
    }
    s
}

fn decode(part: &str) -> Option<String> {
    let b = part.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(part.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn between<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
    let from = s.find(&format!("<D:{tag}>"))? + tag.len() + 4;
    Some(&s[from..from + s[from..].find(&format!("</D:{tag}>"))?])
}

/// "Tue, 15 Nov 1994 08:12:31 GMT" as Windows' time.
fn time_of(http: &str) -> Option<i64> {
    let p: Vec<&str> = http.split([' ', ':']).collect();
    let [_, day, month, year, h, m, s, "GMT"] = p[..] else { return None };
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|x| *x == month)? as i64 + 1;
    let (y, d): (i64, i64) = (year.parse().ok()?, day.parse().ok()?);
    // days since 1970 (the calendar repeats every 400 years)
    let (y, mp) = if month > 2 { (y, month - 3) } else { (y - 1, month + 9) };
    let era = y.div_euclid(400);
    let of_era = y - era * 400;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + (153 * mp + 2) / 5 + d - 1 - 719_468;
    let seconds = days * 86_400 + h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60 + s.parse::<i64>().ok()?;
    Some(seconds * 10_000_000 + EPOCH)
}

/// What a PROPFIND answered, without the folder itself.
fn entries(xml: &str) -> Vec<Entry> {
    xml.split("<D:response>")
        .skip(2)
        // Google's own documents have no bytes: as empty files they would only mislead
        .filter(|r| r.contains("<D:collection/>") || !r.contains("<D:getcontenttype>application/vnd.google-apps."))
        .filter_map(|r| {
            let name = decode(&between(r, "href")?.replace("&amp;", "&").trim_end_matches('/').rsplit('/').next()?.replace("&quot;", "\""))?;
            Some(Entry {
                name,
                dir: r.contains("<D:collection/>"),
                size: between(r, "getcontentlength").and_then(|s| s.parse().ok()).unwrap_or(0),
                modified: between(r, "getlastmodified").and_then(time_of).unwrap_or(0),
            })
        })
        .filter(|e| !e.name.is_empty())
        .collect()
}

struct Answer {
    status: u16,
    head: String,
    body: BufReader<TcpStream>,
}

impl Files {
    fn request(&self, method: &str, path: &[String], more: &str, body: Option<(&mut std::fs::File, u64)>) -> Result<Answer> {
        let url = self.url.lock().unwrap().clone();
        let rest = url.strip_prefix("http://").context("no address")?;
        let (host, base) = rest.split_once('/').context("no address")?;
        let mut target = format!("/{base}{}", encode(path));
        if method != "PROPFIND" && target.ends_with('/') {
            target.pop();
        }
        let stream = TcpStream::connect(host)?;
        stream.set_read_timeout(Some(Duration::from_secs(130)))?;
        let length = body.as_ref().map_or(0, |b| b.1);
        // 1.0: the answer ends with the connection
        write!(&stream, "{method} {target} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {length}\r\n{more}\r\n")?;
        if let Some((file, length)) = body {
            let sent = std::io::copy(&mut file.take(length), &mut &stream)?;
            ensure!(sent == length, "the file changed while it was read");
        }
        let mut body = BufReader::with_capacity(256 * 1024, stream);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            ensure!(body.read_line(&mut head)? > 0 && head.len() < 65536, "no answer");
        }
        let status = head.split(' ').nth(1).and_then(|s| s.parse().ok()).context("no answer")?;
        Ok(Answer { status, head, body })
    }

    fn list(&self, path: &[String]) -> Result<Vec<Entry>> {
        let mut a = self.request("PROPFIND", path, "Depth: 1\r\n", None)?;
        ensure!(a.status == 207, "answer {}", a.status);
        let mut xml = String::new();
        a.body.read_to_string(&mut xml)?;
        ensure!(xml.trim_end().ends_with("</D:multistatus>"), "half an answer");
        Ok(entries(&xml))
    }

    /// Asks the app to do it, and waits as long as that takes.
    fn ask_app(&self, mut what: Json) -> Result<()> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tell, told) = mpsc::channel();
        self.answers.lock().unwrap().insert(id, tell);
        what["id"] = json!(id);
        out(what);
        told.recv().context("the app is gone")?.map_err(|e| anyhow::anyhow!(e))
    }

    fn change(&self, method: &str, path: &[String], more: &str) -> Result<()> {
        // devices and their top folders stay
        ensure!(path.len() >= 3, "this folder cannot be changed");
        let a = self.request(method, path, more, None)?;
        // deleting what is gone already is fine
        ensure!((200..300).contains(&a.status) || (method == "DELETE" && a.status == 404), "answer {}", a.status);
        Ok(())
    }

    fn delete(&self, path: &[String]) -> Result<()> {
        if self.ask { self.ask_app(json!({ "op": "delete", "path": path })) } else { self.change("DELETE", path, "") }
    }

    fn mkdir(&self, path: &[String]) -> Result<()> {
        if self.ask {
            return self.ask_app(json!({ "op": "mkdir", "path": path }));
        }
        let made = self.change("MKCOL", path, "");
        // there already
        made.or_else(|e| if e.to_string() == "answer 405" { Ok(()) } else { Err(e) })
    }

    fn rename(&self, path: &[String], to: &[String]) -> Result<()> {
        if self.ask {
            return self.ask_app(json!({ "op": "move", "path": path, "to": to }));
        }
        ensure!(to.len() >= 3 && path.first() == to.first(), "only within one device");
        let url = self.url.lock().unwrap().clone();
        let target = format!("{url}{}", encode(to));
        self.change("MOVE", path, &format!("Destination: {}\r\nOverwrite: T\r\n", target.trim_end_matches('/')))
    }

    fn put(&self, path: &[String], local: &Path) -> Result<()> {
        if self.ask {
            return self.ask_app(json!({ "op": "put", "path": path, "file": local }));
        }
        ensure!(path.len() >= 3, "choose a folder of the device");
        let mut file = std::fs::File::open(local)?;
        let length = file.metadata()?.len();
        let a = self.request("PUT", path, "", Some((&mut file, length)))?;
        ensure!((200..300).contains(&a.status), "answer {}", a.status);
        Ok(())
    }

    // ---- paths

    fn remote_path(&self, local: &Path) -> Option<Vec<String>> {
        local.strip_prefix(&self.root).ok()?.components().map(|c| c.as_os_str().to_str().map(remote_name)).collect()
    }

    fn local_path(&self, path: &[String]) -> PathBuf {
        path.iter().fold(self.root.clone(), |p, n| p.join(local_name(n)))
    }

    /// A callback's path, below the root.
    unsafe fn told(&self, on_volume: PCWSTR) -> Option<Vec<String>> {
        let text = on_volume.to_string().ok()?;
        let start = text.get(..self.root_on_volume.len())?;
        if start.to_lowercase() != self.root_on_volume.to_lowercase() {
            return None;
        }
        Some(text[self.root_on_volume.len()..].split('\\').filter(|p| !p.is_empty()).map(remote_name).collect())
    }
}

// ---- what Windows knows of a local file

struct Protected(HANDLE);
impl Protected {
    fn open(path: &Path, flags: CF_OPEN_FILE_FLAGS) -> windows::core::Result<Self> {
        // SAFETY: closed on drop.
        unsafe { CfOpenFileWithOplock(&HSTRING::from(path), flags) }.map(Self)
    }
}
impl Drop for Protected {
    fn drop(&mut self) {
        // SAFETY: opened above.
        unsafe { CfCloseHandle(self.0) };
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    /// not a placeholder: new on this PC
    New,
    /// changed on this PC since the other side had it
    Changed,
    /// the other side has it; `here`: all its bytes are also on this PC
    Synced { here: bool },
}

fn state(path: &Path) -> Result<State> {
    state_of(&Protected::open(path, CF_OPEN_FILE_FLAG_NONE)?, path)
}

fn state_of(file: &Protected, path: &Path) -> Result<State> {
    let mut info = [0u64; 32];
    let mut got = 0;
    // SAFETY: the buffer is large enough and aligned; the identity is read only within it.
    unsafe {
        match CfGetPlaceholderInfo(file.0, CF_PLACEHOLDER_INFO_STANDARD, info.as_mut_ptr().cast(), size_of_val(&info) as u32, Some(&mut got)) {
            Err(e) if e.code() == ERROR_NOT_A_CLOUD_FILE.to_hresult() => return Ok(State::New),
            other => other?,
        }
        let base = info.as_ptr().cast::<u8>();
        let info = &*base.cast::<CF_PLACEHOLDER_STANDARD_INFO>();
        let meta = std::fs::symlink_metadata(path)?;
        let known = (info.FileIdentityLength == KNOWN).then(|| base.add(offset_of!(CF_PLACEHOLDER_STANDARD_INFO, FileIdentity)).cast::<Known>().read_unaligned());
        let changed = info.InSyncState != CF_IN_SYNC_STATE_IN_SYNC || (!meta.is_dir() && (info.ModifiedDataSize != 0 || known != Some(Known::of(&meta))));
        if changed {
            return Ok(State::Changed);
        }
        Ok(State::Synced { here: info.OnDiskDataSize >= meta.len() as i64 })
    }
}

/// Windows frees the space of files that it calls "in sync": not of one that was changed here.
fn mark_changed(path: &Path) -> Result<()> {
    let file = Protected::open(path, CF_OPEN_FILE_FLAG_WRITE_ACCESS)?;
    // SAFETY: plain call on an open handle.
    unsafe { CfSetInSyncState(file.0, CF_IN_SYNC_STATE_NOT_IN_SYNC, CF_SET_IN_SYNC_FLAG_NONE, None)? };
    Ok(())
}

/// Says that the other side has this file or folder as it was at `sent`. False: it changed since.
fn mark_synced(path: &Path, sent: &Known) -> Result<bool> {
    let new = state(path)? == State::New;
    let file = Protected::open(path, CF_OPEN_FILE_FLAG_WRITE_ACCESS | CF_OPEN_FILE_FLAG_EXCLUSIVE)?;
    // nobody writes to it now
    let meta = std::fs::symlink_metadata(path)?;
    if Known::of(&meta) != *sent {
        return Ok(false);
    }
    // SAFETY: the record lives through the calls.
    unsafe {
        if new {
            let flags = CF_CONVERT_FLAG_MARK_IN_SYNC | if meta.is_dir() { CF_CONVERT_FLAG_ENABLE_ON_DEMAND_POPULATION } else { CF_CONVERT_FLAG_NONE };
            CfConvertToPlaceholder(file.0, Some(sent.bytes()), KNOWN, flags, None, None)?;
        } else {
            CfUpdatePlaceholder(file.0, None, Some(sent.bytes()), KNOWN, None, CF_UPDATE_FLAG_MARK_IN_SYNC, None, None)?;
        }
    }
    Ok(true)
}

/// The next time this folder is opened, Windows asks for its list again.
fn ask_again(dir: &Path) -> Result<()> {
    let file = Protected::open(dir, CF_OPEN_FILE_FLAG_WRITE_ACCESS)?;
    // SAFETY: plain call on an open handle.
    unsafe { CfUpdatePlaceholder(file.0, None, None, 0, None, CF_UPDATE_FLAG_ENABLE_ON_DEMAND_POPULATION | CF_UPDATE_FLAG_MARK_IN_SYNC, None, None)? };
    Ok(())
}

/// Whether nothing below this folder waits to be sent.
fn all_synced(dir: &Path) -> bool {
    let Ok(list) = std::fs::read_dir(dir) else { return false };
    list.flatten().all(|e| {
        let path = e.path();
        matches!(state(&path), Ok(State::Synced { .. })) && (!e.file_type().is_ok_and(|t| t.is_dir()) || all_synced(&path))
    })
}

/// The entry with a time, also when none was told.
fn dated(e: &Entry) -> Entry {
    Entry { modified: if e.modified > 0 { e.modified } else { now() }, ..e.clone() }
}

fn known(e: &Entry) -> Known {
    if e.dir { Known { size: 0, written: 0 } } else { Known { size: e.size, written: e.modified } }
}

fn metadata(e: &Entry) -> CF_FS_METADATA {
    CF_FS_METADATA {
        BasicInfo: FILE_BASIC_INFO {
            CreationTime: e.modified,
            LastAccessTime: e.modified,
            LastWriteTime: e.modified,
            ChangeTime: e.modified,
            FileAttributes: if e.dir { FILE_ATTRIBUTE_DIRECTORY.0 } else { FILE_ATTRIBUTE_NORMAL.0 },
        },
        FileSize: e.size,
    }
}

/// Brings what is on this PC up to date with a listing; gives the entries that are not here yet.
fn reconcile(dir: &Path, listed: Vec<Entry>) -> Vec<(String, Entry)> {
    let mut missing: HashMap<String, (String, Entry)> = HashMap::new();
    for e in listed {
        let name = local_name(&e.name);
        // Windows sees "A" and "a" as one: the first stays
        missing.entry(name.to_lowercase()).or_insert((name, e));
    }
    for local in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = local.path();
        let Ok(meta) = local.metadata() else { continue };
        let name = local.file_name().to_string_lossy().to_lowercase();
        let there = missing.remove(&name);
        let Ok(State::Synced { .. }) = state(&path) else { continue };
        match there {
            Some((_, e)) if e.dir == meta.is_dir() => {
                let same = e.dir || (meta.len() as i64 == e.size && (e.modified == 0 || meta.last_write_time() as i64 == e.modified));
                if !same {
                    let _ = refresh(&path, &e);
                }
            }
            // gone there, or a folder took a file's place
            gone => {
                let removed = if !meta.is_dir() {
                    std::fs::remove_file(&path).is_ok()
                } else {
                    all_synced(&path) && std::fs::remove_dir_all(&path).is_ok()
                };
                if let (true, Some(e)) = (removed, gone) {
                    missing.insert(name, e);
                }
            }
        }
    }
    missing.into_values().collect()
}

/// The file changed on the other side: its old bytes here go. Not while it changed here too.
fn refresh(path: &Path, e: &Entry) -> Result<()> {
    let e = &dated(e);
    let file = Protected::open(path, CF_OPEN_FILE_FLAG_WRITE_ACCESS | CF_OPEN_FILE_FLAG_EXCLUSIVE)?;
    ensure!(matches!(state_of(&file, path)?, State::Synced { .. }), "it changed here");
    // SAFETY: the metadata lives through the call.
    unsafe {
        CfUpdatePlaceholder(
            file.0,
            Some(&metadata(e)),
            Some(known(e).bytes()),
            KNOWN,
            None,
            CF_UPDATE_FLAG_VERIFY_IN_SYNC | CF_UPDATE_FLAG_MARK_IN_SYNC | CF_UPDATE_FLAG_DEHYDRATE,
            None,
            None,
        )?;
    }
    Ok(())
}

// ---- Windows' questions

/// The parts of a callback that its answer needs.
#[derive(Clone, Copy)]
struct Call {
    connection: CF_CONNECTION_KEY,
    transfer: i64,
    request: i64,
}

impl Call {
    unsafe fn answer<T>(self, kind: CF_OPERATION_TYPE, mut part: CF_OPERATION_PARAMETERS_0) -> windows::core::Result<()> {
        let info = CF_OPERATION_INFO {
            StructSize: size_of::<CF_OPERATION_INFO>() as u32,
            Type: kind,
            ConnectionKey: self.connection,
            TransferKey: self.transfer,
            RequestKey: self.request,
            ..Default::default()
        };
        let mut all = CF_OPERATION_PARAMETERS {
            ParamSize: (offset_of!(CF_OPERATION_PARAMETERS, Anonymous) + size_of::<T>()) as u32,
            Anonymous: std::mem::take(&mut part),
        };
        CfExecute(&info, &mut all)
    }

    /// True when Windows took the list.
    unsafe fn give_list(self, found: Result<Vec<(String, Entry)>>) -> bool {
        if let Err(e) = &found {
            debug(&format!("list: {e:#}"));
        }
        let status = if found.is_ok() { STATUS_SUCCESS } else { STATUS_CLOUD_FILE_NETWORK_UNAVAILABLE };
        let found: Vec<(HSTRING, Entry, Known)> = found.unwrap_or_default().iter().map(|(n, e)| (HSTRING::from(n), dated(e))).map(|(n, e)| { let k = known(&e); (n, e, k) }).collect();
        let mut list: Vec<CF_PLACEHOLDER_CREATE_INFO> = found
            .iter()
            .map(|(name, e, k)| CF_PLACEHOLDER_CREATE_INFO {
                RelativeFileName: PCWSTR(name.as_ptr()),
                FsMetadata: metadata(e),
                FileIdentity: k.bytes(),
                FileIdentityLength: KNOWN,
                Flags: CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC,
                ..Default::default()
            })
            .collect();
        // Windows opens a folder only when its list is complete; ask_again makes it stale later
        let done = self.answer::<CF_OPERATION_PARAMETERS_0_4>(
            CF_OPERATION_TYPE_TRANSFER_PLACEHOLDERS,
            CF_OPERATION_PARAMETERS_0 {
                TransferPlaceholders: CF_OPERATION_PARAMETERS_0_4 {
                    Flags: CF_OPERATION_TRANSFER_PLACEHOLDERS_FLAG_DISABLE_ON_DEMAND_POPULATION,
                    CompletionStatus: status,
                    PlaceholderTotalCount: list.len() as i64,
                    PlaceholderArray: if list.is_empty() { std::ptr::null_mut() } else { list.as_mut_ptr() },
                    PlaceholderCount: list.len() as u32,
                    EntriesProcessed: 0,
                },
            },
        );
        if let Err(e) = &done {
            debug(&format!("list, answer: {e:#} {:?}", list.iter().map(|l| l.Result).collect::<Vec<_>>()));
        }
        done.is_ok() && status == STATUS_SUCCESS
    }

    unsafe fn give_data(self, status: NTSTATUS, data: *const c_void, offset: i64, length: i64) -> windows::core::Result<()> {
        self.answer::<CF_OPERATION_PARAMETERS_0_0>(
            CF_OPERATION_TYPE_TRANSFER_DATA,
            CF_OPERATION_PARAMETERS_0 {
                TransferData: CF_OPERATION_PARAMETERS_0_0 { Flags: CF_OPERATION_TRANSFER_DATA_FLAG_NONE, CompletionStatus: status, Buffer: data, Offset: offset, Length: length },
            },
        )
    }
}

unsafe fn call_of(info: *const CF_CALLBACK_INFO) -> (Call, Option<Vec<String>>, &'static Files) {
    let i = &*info;
    let files = FILES.get().expect("set before the callbacks");
    (Call { connection: i.ConnectionKey, transfer: i.TransferKey, request: i.RequestKey }, files.told(i.NormalizedPath), files)
}

/// Windows' search index would list every folder of every phone.
unsafe fn from_search(info: *const CF_CALLBACK_INFO) -> bool {
    let process = (*info).ProcessInfo;
    !process.is_null() && (*process).ImagePath.to_string().is_ok_and(|p| {
        let p = p.to_lowercase();
        p.ends_with("\\searchindexer.exe") || p.ends_with("\\searchprotocolhost.exe") || p.ends_with("\\searchfilterhost.exe")
    })
}

unsafe extern "system" fn on_list(info: *const CF_CALLBACK_INFO, _: *const CF_CALLBACK_PARAMETERS) {
    let (call, path, files) = call_of(info);
    if from_search(info) {
        call.give_list(Err(anyhow::anyhow!("not for the index")));
        return;
    }
    thread::spawn(move || {
        let Some(path) = path else {
            call.give_list(Err(anyhow::anyhow!("not ours")));
            return;
        };
        let local = files.local_path(&path);
        if call.give_list(files.list(&path).map(|l| reconcile(&local, l))) {
            thread::sleep(FRESH);
            if let Err(e) = ask_again(&local) {
                debug(&format!("ask again: {e:#}"));
            }
        }
    });
}

unsafe extern "system" fn on_read(info: *const CF_CALLBACK_INFO, parameters: *const CF_CALLBACK_PARAMETERS) {
    let (call, path, files) = call_of(info);
    let wanted = (*parameters).Anonymous.FetchData;
    let size = (*info).FileSize;
    let (from, length) = (wanted.RequiredFileOffset, wanted.RequiredLength);
    thread::spawn(move || {
        let mut at = from;
        let read = || -> Result<()> {
            let end = (from + length).min(size);
            let mut a = files.request("GET", &path.context("not ours")?, &format!("Range: bytes={from}-{}\r\n", end - 1), None)?;
            ensure!(a.status == 206 || (a.status == 200 && from == 0), "answer {}", a.status);
            // another size now: these are not the bytes Windows asks for
            let total = a.head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-range:").and_then(|r| r.rsplit('/').next()?.trim().parse::<i64>().ok()));
            ensure!(total.is_none_or(|t| t == size), "the file changed");
            let mut piece = vec![0; PIECE];
            while at < end {
                let n = PIECE.min((end - at) as usize);
                a.body.read_exact(&mut piece[..n])?;
                call.give_data(STATUS_SUCCESS, piece.as_ptr().cast(), at, n as i64)?;
                at += n as i64;
            }
            Ok(())
        };
        if let Err(e) = read() {
            debug(&format!("read: {e:#}"));
            let _ = call.give_data(STATUS_CLOUD_FILE_UNSUCCESSFUL, std::ptr::null(), at, from + length - at);
        }
    });
}

unsafe extern "system" fn on_delete(info: *const CF_CALLBACK_INFO, _: *const CF_CALLBACK_PARAMETERS) {
    let (call, path, files) = call_of(info);
    thread::spawn(move || {
        let status = match path.context("not ours").and_then(|p| files.delete(&p)) {
            Ok(()) => STATUS_SUCCESS,
            Err(e) => {
                debug(&format!("delete: {e:#}"));
                STATUS_CLOUD_FILE_ACCESS_DENIED
            }
        };
        let _ = call.answer::<CF_OPERATION_PARAMETERS_0_7>(
            CF_OPERATION_TYPE_ACK_DELETE,
            CF_OPERATION_PARAMETERS_0 { AckDelete: CF_OPERATION_PARAMETERS_0_7 { Flags: CF_OPERATION_ACK_DELETE_FLAG_NONE, CompletionStatus: status } },
        );
    });
}

unsafe extern "system" fn on_rename(info: *const CF_CALLBACK_INFO, parameters: *const CF_CALLBACK_PARAMETERS) {
    let (call, path, files) = call_of(info);
    let rename = (*parameters).Anonymous.Rename;
    let to = files.told(rename.TargetPath);
    let within = rename.Flags.contains(CF_CALLBACK_RENAME_FLAG_TARGET_IN_SCOPE);
    let ours = rename.Flags.contains(CF_CALLBACK_RENAME_FLAG_SOURCE_IN_SCOPE);
    let dir = rename.Flags.contains(CF_CALLBACK_RENAME_FLAG_IS_DIRECTORY);
    thread::spawn(move || {
        let run = || -> Result<()> {
            if !ours {
                return Ok(()); // comes in from elsewhere: sent like a new file
            }
            let path = path.context("not ours")?;
            if within {
                return files.rename(&path, &to.context("not ours")?);
            }
            // Out of the folder (the recycle bin is one place): only with all its bytes here, or they would be lost
            // with the other side's copy. Explorer then deletes for good, and asks before that.
            let local = files.local_path(&path);
            ensure!(!dir && state(&local)? == State::Synced { here: true }, "not on this PC");
            files.delete(&path)
        };
        let status = match run() {
            Ok(()) => STATUS_SUCCESS,
            Err(e) => {
                debug(&format!("rename: {e:#}"));
                STATUS_CLOUD_FILE_ACCESS_DENIED
            }
        };
        let _ = call.answer::<CF_OPERATION_PARAMETERS_0_6>(
            CF_OPERATION_TYPE_ACK_RENAME,
            CF_OPERATION_PARAMETERS_0 { AckRename: CF_OPERATION_PARAMETERS_0_6 { Flags: CF_OPERATION_ACK_RENAME_FLAG_NONE, CompletionStatus: status } },
        );
    });
}

// ---- what this PC adds or changes

fn watch(root: PathBuf, changed: mpsc::Sender<Note>) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = std::fs::OpenOptions::new().access_mode(FILE_LIST_DIRECTORY.0).share_mode(7).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(&root)?;
    thread::spawn(move || {
        let mut buffer = vec![0u32; 16 * 1024];
        loop {
            let mut n = 0;
            let what = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE;
            // SAFETY: the buffer lives through the call and is walked within what was written.
            unsafe {
                if ReadDirectoryChangesW(HANDLE(dir.as_raw_handle()), buffer.as_mut_ptr().cast(), (buffer.len() * 4) as u32, true, what, Some(&mut n), None, None).is_err() {
                    return;
                }
                if n == 0 {
                    // too many at once for the buffer: look at everything
                    let _ = changed.send(Note::Changed(root.clone()));
                    continue;
                }
                let mut at = buffer.as_ptr().cast::<u8>();
                loop {
                    let one = &*at.cast::<FILE_NOTIFY_INFORMATION>();
                    let name = std::slice::from_raw_parts(one.FileName.as_ptr(), one.FileNameLength as usize / 2);
                    if one.Action != FILE_ACTION_REMOVED && one.Action != FILE_ACTION_RENAMED_OLD_NAME {
                        let _ = changed.send(Note::Changed(root.join(String::from_utf16_lossy(name))));
                    }
                    if one.NextEntryOffset == 0 {
                        break;
                    }
                    at = at.add(one.NextEntryOffset as usize);
                }
            }
        }
    });
    Ok(())
}

/// Everything on this PC that the other side has not got yet.
fn unsent(dir: &Path, found: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = e.path();
        if !matches!(state(&path), Ok(State::Synced { .. })) {
            found.push(path.clone());
        }
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            unsent(&path, found);
        }
    }
}

enum Sent {
    Done,
    /// still being written, or the device is away: again later
    Later(String),
}

fn send(files: &Files, path: &Path) -> Sent {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return Sent::Done };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let hidden = FILE_ATTRIBUTE_TEMPORARY.0 | FILE_ATTRIBUTE_SYSTEM.0;
    if private(&name) || meta.file_attributes() & hidden != 0 || meta.file_type().is_symlink() {
        return Sent::Done;
    }
    let Some(there) = files.remote_path(path) else { return Sent::Done };
    match state(path) {
        Ok(State::Synced { .. }) => return Sent::Done,
        Ok(State::Changed) if meta.is_dir() => return mark_synced(path, &Known::of(&meta)).map_or_else(|e| Sent::Later(e.to_string()), |_| Sent::Done),
        Ok(State::Changed) => {
            if let Err(e) = mark_changed(path) {
                return Sent::Later(e.to_string());
            }
        }
        Ok(State::New) => {}
        Err(e) => return Sent::Later(e.to_string()),
    }
    let go = || -> Result<bool> {
        if meta.is_dir() {
            files.mkdir(&there)?;
        } else {
            // while a program still writes to it, this fails
            drop(Protected::open(path, CF_OPEN_FILE_FLAG_WRITE_ACCESS | CF_OPEN_FILE_FLAG_EXCLUSIVE)?);
            files.put(&there, path)?;
        }
        // changed meanwhile: what was sent is old
        mark_synced(path, &Known::of(&meta))
    };
    match go() {
        Ok(true) => Sent::Done,
        Ok(false) => Sent::Later("it changed meanwhile".into()),
        Err(e) => Sent::Later(format!("{e:#}")),
    }
}

enum Note {
    Changed(PathBuf),
    Finished(PathBuf, u32, Sent),
}

/// Sends what changed once it is quiet; what fails is tried again, less and less often.
fn sender(files: &'static Files, notes: mpsc::Receiver<Note>) {
    const QUIET: Duration = Duration::from_millis(700);
    // the app queues for Google Drive itself, and one upload may be paused there for long
    let at_once = if files.ask { 64 } else { 3 };
    // when to send, and how often it failed
    let mut waiting: HashMap<PathBuf, (Instant, u32)> = HashMap::new();
    let mut flying: HashSet<PathBuf> = HashSet::new();
    loop {
        let next = waiting.iter().filter(|(p, _)| flying.len() < at_once && !flying.contains(*p)).map(|(_, w)| w.0).min();
        match notes.recv_timeout(next.map_or(Duration::from_secs(3600), |t| t.saturating_duration_since(Instant::now()))) {
            Ok(Note::Changed(path)) => {
                let tries = waiting.get(&path).map_or(0, |w| w.1);
                waiting.insert(path, (Instant::now() + QUIET, tries));
                continue;
            }
            Ok(Note::Finished(path, tries, sent)) => {
                flying.remove(&path);
                if let Sent::Later(why) = sent {
                    debug(&format!("send: {why}"));
                    if tries == 3 {
                        out(json!({ "failed": path.file_name().unwrap_or_default().to_string_lossy(), "why": why }));
                    }
                    // the user took it off the app's list: not again until it changes, or the app starts anew
                    if why == "The upload was cancelled." {
                        continue;
                    }
                    let pause = Duration::from_secs(2u64.pow(tries.min(8)));
                    waiting.entry(path).or_insert((Instant::now() + pause, tries + 1));
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let now = Instant::now();
        // a folder before what is in it
        let mut due: Vec<PathBuf> = waiting.iter().filter(|(p, w)| w.0 <= now && !flying.contains(*p)).map(|(p, _)| p.clone()).collect();
        due.sort_by_key(|p| p.components().count());
        for path in due {
            let dir = path.is_dir();
            if !dir && flying.len() >= at_once {
                continue;
            }
            let tries = waiting.remove(&path).map_or(0, |w| w.1);
            // a folder that was moved in, or the note that some changes were missed: only the folder is named
            if dir && (path == files.root || matches!(state(&path), Ok(State::New))) {
                let mut inside = Vec::new();
                unsent(&path, &mut inside);
                for p in inside {
                    waiting.entry(p).or_insert((now, 0));
                }
            }
            if path == files.root {
                continue;
            }
            flying.insert(path.clone());
            let work = move || {
                let sent = send(files, &path);
                let _ = files.changed.send(Note::Finished(path, tries, sent));
            };
            if dir {
                work();
            } else {
                thread::spawn(work);
            }
        }
    }
}

// ---- the folder in Explorer

fn my_sid() -> Result<String> {
    // SAFETY: the token's buffer lives through its use; the text is freed.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut buffer = [0u64; 32];
        let mut n = 0;
        let got = GetTokenInformation(token, TokenUser, Some(buffer.as_mut_ptr().cast()), size_of_val(&buffer) as u32, &mut n);
        let _ = CloseHandle(token);
        got?;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text)?;
        let sid = text.to_string()?;
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(sid)
    }
}

fn register(root: &Path, id: &str, title: &str, icon: &str) -> Result<()> {
    let info = StorageProviderSyncRootInfo::new()?;
    info.SetId(&HSTRING::from(id))?;
    info.SetPath(&StorageFolder::GetFolderFromPathAsync(&HSTRING::from(root))?.join()?)?;
    info.SetDisplayNameResource(&HSTRING::from(title))?;
    info.SetIconResource(&HSTRING::from(icon))?;
    info.SetVersion(&HSTRING::from("1"))?;
    info.SetHydrationPolicy(StorageProviderHydrationPolicy::Partial)?;
    info.SetHydrationPolicyModifier(StorageProviderHydrationPolicyModifier::StreamingAllowed | StorageProviderHydrationPolicyModifier::AutoDehydrationAllowed)?;
    info.SetPopulationPolicy(StorageProviderPopulationPolicy::Full)?;
    info.SetInSyncPolicy(StorageProviderInSyncPolicy::FileLastWriteTime)?;
    info.SetHardlinkPolicy(StorageProviderHardlinkPolicy::None)?;
    info.SetShowSiblingsAsGroup(false)?;
    info.SetAllowPinning(false)?;
    info.SetContext(&CryptographicBuffer::ConvertStringToBinary(&HSTRING::from(id), BinaryStringEncoding::Utf8)?)?;
    StorageProviderSyncRootManager::Register(&info)?;
    Ok(())
}

fn connect(root: &Path) -> Result<CF_CONNECTION_KEY> {
    let on = |kind, callback: CF_CALLBACK| CF_CALLBACK_REGISTRATION { Type: kind, Callback: callback };
    let table = [
        on(CF_CALLBACK_TYPE_FETCH_PLACEHOLDERS, Some(on_list)),
        on(CF_CALLBACK_TYPE_FETCH_DATA, Some(on_read)),
        on(CF_CALLBACK_TYPE_NOTIFY_DELETE, Some(on_delete)),
        on(CF_CALLBACK_TYPE_NOTIFY_RENAME, Some(on_rename)),
        on(CF_CALLBACK_TYPE_NONE, None),
    ];
    // SAFETY: the callbacks live as long as the program; Windows copies the table.
    Ok(unsafe { CfConnectSyncRoot(&HSTRING::from(root), table.as_ptr(), None, CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH | CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO)? })
}

/// Clears away what the other side has too. What was not sent stays on this PC.
fn clear(dir: &Path) -> bool {
    let mut empty = true;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = e.path();
        let synced = matches!(state(&path), Ok(State::Synced { .. }));
        let gone = if e.file_type().is_ok_and(|t| t.is_dir()) {
            clear(&path) && synced && std::fs::remove_dir(&path).is_ok()
        } else {
            (synced || private(&e.file_name().to_string_lossy())) && std::fs::remove_file(&path).is_ok()
        };
        empty &= gone;
    }
    empty
}

/// Takes the folder out of Explorer. What could not be sent is then in a folder of its own beside it.
fn remove(root: &Path, id: &str, connection: CF_CONNECTION_KEY) -> Result<()> {
    // the last changes are perhaps on their way
    for _ in 0..50 {
        let mut waiting = Vec::new();
        unsent(root, &mut waiting);
        waiting.retain(|p| !private(&p.file_name().unwrap_or_default().to_string_lossy()));
        if waiting.is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    clear(root);
    // SAFETY: made in connect().
    unsafe { CfDisconnectSyncRoot(connection)? };
    StorageProviderSyncRootManager::Unregister(&HSTRING::from(id))?;
    let mut kept = None;
    if std::fs::remove_dir(root).is_err() && root.exists() {
        let name = root.file_name().unwrap_or_default().to_string_lossy();
        let to = (1..1000).map(|n| root.with_file_name(if n == 1 { format!("{name} (not sent)") } else { format!("{name} (not sent {n})") })).find(|p| !p.exists()).context("no name left")?;
        std::fs::rename(root, &to)?;
        kept = Some(to);
    }
    out(json!({ "removed": true, "kept": kept }));
    Ok(())
}

fn start(root: &Path, id: &str, title: &str, icon: &str) -> Result<CF_CONNECTION_KEY> {
    std::fs::create_dir_all(root)?;
    register(root, id, title, icon)?;
    connect(root)
}

pub fn run(args: &[String]) -> Result<()> {
    // SAFETY: plain call.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let (flags, given): (Vec<&String>, Vec<&String>) = args.iter().partition(|a| a.starts_with("--"));
    let [root, id, title, icon] = given[..] else { bail!("usage: reefora-drop-helper files ROOT ID TITLE ICON [--ask]") };
    let root = PathBuf::from(root);
    ensure!(root.is_absolute() && root.components().count() > 2, "not a folder for this");
    let text = root.to_str().context("not a path")?.to_owned();
    let id = format!("ReeforaDrop!{}!{id}", my_sid()?);
    let mut input = std::io::stdin().lock().lines();
    let first: Json = serde_json::from_str(&input.next().context("no address")??)?;
    let (changed, changes) = mpsc::channel();
    let _ = FILES.set(Files {
        root: root.clone(),
        root_on_volume: text[2..].trim_end_matches('\\').to_owned(),
        url: Mutex::new(first["url"].as_str().context("no address")?.to_owned()),
        ask: flags.iter().any(|f| *f == "--ask"),
        answers: Mutex::default(),
        next: AtomicU64::new(1),
        changed: changed.clone(),
    });
    let files = FILES.get().expect("just set");
    let connection = match start(&root, &id, title, icon) {
        Ok(connection) => connection,
        Err(e) => {
            out(json!({ "error": format!("{e:#}") }));
            std::process::exit(1);
        }
    };
    watch(root.clone(), changed)?;
    thread::spawn(move || sender(files, changes));
    // what could not be sent the last time
    let _ = files.changed.send(Note::Changed(root.clone()));
    out(json!({ "ready": true }));
    for line in input {
        let Ok(line) = line else { break };
        let Ok(m) = serde_json::from_str::<Json>(&line) else { continue };
        if let Some(url) = m["url"].as_str() {
            *files.url.lock().unwrap() = url.to_owned();
        } else if m["t"] == "remove" {
            let (root, id) = (root.clone(), id.clone());
            // beside the answers, which are still read here
            thread::spawn(move || std::process::exit(remove(&root, &id, connection).map_or_else(|e| { debug(&format!("remove: {e:#}")); 1 }, |()| 0)));
        } else if let Some(tell) = m["id"].as_u64().and_then(|id| files.answers.lock().unwrap().remove(&id)) {
            let _ = tell.send(m["error"].as_str().map_or(Ok(()), |e| Err(e.to_owned())));
        }
    }
    // SAFETY: made in connect().
    let _ = unsafe { CfDisconnectSyncRoot(connection) };
    Ok(())
}

/// `files-remove`, for the uninstaller: all of the app's folders leave Explorer.
pub fn remove_all() -> Result<()> {
    // SAFETY: plain call.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let sid = my_sid()?;
    let all = registered(&sid)?;
    let _ = FILES.set(Files {
        root: PathBuf::new(),
        root_on_volume: "?".into(), // nothing is asked of a device here
        url: Mutex::default(),
        ask: false,
        answers: Mutex::default(),
        next: AtomicU64::new(1),
        changed: mpsc::channel().0,
    });
    for (root, id) in all {
        if connect(&root).and_then(|c| remove(&root, &id, c)).is_err() {
            // the folder is gone, or cannot be opened: at least Explorer's list forgets it
            StorageProviderSyncRootManager::Unregister(&HSTRING::from(id))?;
        }
    }
    Ok(())
}

/// This user's folders of the app, from where Windows keeps them: its own function leaves out those whose program
/// is not running.
fn registered(sid: &str) -> Result<Vec<(PathBuf, String)>> {
    const LIST: PCWSTR = w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager");
    let mut found = Vec::new();
    // SAFETY: the buffers are as long as said; the key is closed.
    unsafe {
        let mut list = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, LIST, None, KEY_READ, &mut list).is_err() {
            return Ok(found);
        }
        for i in 0.. {
            let mut name = [0u16; 256];
            let mut n = name.len() as u32;
            if RegEnumKeyExW(list, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None).is_err() {
                break;
            }
            let id = String::from_utf16_lossy(&name[..n as usize]);
            if !id.starts_with(&format!("ReeforaDrop!{sid}!")) {
                continue;
            }
            let mut path = [0u16; 1024];
            let mut bytes = size_of_val(&path) as u32;
            let key = HSTRING::from(format!(r"{id}\UserSyncRoots"));
            if RegGetValueW(list, &key, &HSTRING::from(sid), RRF_RT_REG_SZ, None, Some(path.as_mut_ptr().cast()), Some(&mut bytes)).is_ok() {
                let end = path.iter().position(|c| *c == 0).unwrap_or(path.len());
                found.push((PathBuf::from(String::from_utf16_lossy(&path[..end])), id));
            }
        }
        let _ = RegCloseKey(list);
    }
    Ok(found)
}

/// `files-state FILE…`, for development: what Windows says about them.
pub fn show(paths: &[String]) -> Result<()> {
    for p in paths {
        let meta = std::fs::symlink_metadata(p)?;
        println!("{p}: {:?}, {} bytes, attributes {:x}, written {}", state(Path::new(p)), meta.len(), meta.file_attributes(), meta.last_write_time());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_go_there_and_back() {
        for name in ["a b ü.txt", "12:30?.jpg", "ends. ", "dot.", "<>\"|*\\", "😀"] {
            let local = local_name(name);
            assert!(!local.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*']) && !local.ends_with(['.', ' ']), "{local:?}");
            assert_eq!(remote_name(&local), name);
        }
        assert_eq!(encode(&["ü b".into(), "c&d".into()]), "%C3%BC%20b/c%26d/");
        assert_eq!(decode("%C3%BC%20b"), Some("ü b".into()));
        assert!(private("~$letter.docx") && private("Desktop.ini") && !private("letter.docx"));
    }

    #[test]
    fn reads_a_listing() {
        let xml = "<?xml?><D:multistatus xmlns:D=\"DAV:\"><D:response><D:href>/t/P/</D:href><D:resourcetype><D:collection/></D:resourcetype></D:response>\
            <D:response><D:href>/t/P/In%20ner/</D:href><D:resourcetype><D:collection/></D:resourcetype></D:response>\
            <D:response><D:href>/t/P/a%26b.txt</D:href><D:resourcetype/><D:getlastmodified>Tue, 29 Feb 2000 12:00:01 GMT</D:getlastmodified><D:getcontentlength>5</D:getcontentlength></D:response></D:multistatus>";
        let list = entries(xml);
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].name.as_str(), list[0].dir), ("In ner", true));
        assert_eq!(list[1], Entry { name: "a&b.txt".into(), dir: false, size: 5, modified: 951_825_601 * 10_000_000 + EPOCH });
    }
}
