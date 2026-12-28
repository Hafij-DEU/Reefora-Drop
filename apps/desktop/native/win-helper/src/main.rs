//! Reefora Drop's Windows helper. Each part speaks the same lines on stdin and stdout as its Linux
//! counterpart in native/helper, and ends when the app closes stdin (or stops reading stdout).
//!
//! `reefora-drop-helper bluetooth PIPE | files ROOT ID TITLE ICON | netman COMMAND | camera-sink | kvm-capture | sound-sink --name NAME | sound-capture | sound-devices | phone-media | window PROGRAM ARGS...`
//!
//! It shows no window of its own and is started by the app only.
#![cfg(windows)]

mod bluetooth;
mod camera;
#[path = "../../helper/src/camera_frame.rs"]
mod camera_frame;
#[path = "../../helper/src/jitter.rs"]
mod jitter;
mod files;
mod keys;
mod kvm;
mod media;
mod netman;
mod sound;
mod window;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or(&[]);
    let done = match args.first().map(String::as_str) {
        Some("bluetooth") => bluetooth::run(rest),
        Some("files") => files::run(rest),
        Some("files-state") => files::show(rest),
        Some("files-remove") => files::remove_all(),
        Some("netman") => netman::run(rest),
        Some("camera-sink") => camera::run(rest),
        Some("kvm-capture") => kvm::run(),
        Some("sound-sink") => sound::play(rest),
        Some("sound-capture") => sound::capture(),
        Some("sound-devices") => sound::list(),
        Some("phone-media") => media::run(),
        Some("window") => window::run(rest),
        _ => Err(anyhow::anyhow!("usage: reefora-drop-helper bluetooth | files | netman | camera-sink | kvm-capture | sound-sink | sound-capture | sound-devices | phone-media | window")),
    };
    if let Err(e) = done {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
}
