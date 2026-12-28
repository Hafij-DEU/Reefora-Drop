//! `phone-media`: what the phone plays, in Windows' media controls (the panel at the volume, the lock screen,
//! the media keys). The same JSON lines as native/helper's phone_media.rs:
//! stdin `{"session": {status, title, artist, album, actions, …}}` or `{"session": null}`, and `{"id": N, "ok": bool}`;
//! stdout `{"id": N, "action": "Play"}` when the user presses a button. `actions` is Android's PlaybackState mask.

use anyhow::Result;
use serde::Deserialize;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use windows::core::{w, HSTRING};
use windows::Foundation::TypedEventHandler;
use windows::Media::Playback::MediaPlayer;
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls, SystemMediaTransportControlsButton as Button, SystemMediaTransportControlsButtonPressedEventArgs,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

#[derive(Deserialize)]
struct Session {
    model: String,
    status: String,
    title: String,
    artist: String,
    album: String,
    actions: u64,
}

#[derive(Deserialize)]
struct Line {
    /// absent in answers, null when the phone plays nothing
    #[serde(default, deserialize_with = "given")]
    session: Option<Option<Session>>,
}

fn given<'a, D: serde::Deserializer<'a>>(d: D) -> Result<Option<Option<Session>>, D::Error> {
    Option::deserialize(d).map(Some)
}

fn action_of(button: Button) -> Option<&'static str> {
    Some(match button {
        Button::Play => "Play",
        Button::Pause => "Pause",
        Button::Stop => "Stop",
        Button::Next => "Next",
        Button::Previous => "Previous",
        _ => return None,
    })
}

fn show(controls: &SystemMediaTransportControls, session: Option<&Session>) -> windows::core::Result<()> {
    let Some(s) = session else {
        controls.SetPlaybackStatus(MediaPlaybackStatus::Closed)?;
        controls.DisplayUpdater()?.ClearAll()?;
        return controls.SetIsEnabled(false);
    };
    let can = |mask: u64| s.actions & mask != 0;
    controls.SetIsEnabled(true)?;
    controls.SetIsPlayEnabled(can(4 | 512))?;
    controls.SetIsPauseEnabled(can(2 | 512))?;
    controls.SetIsStopEnabled(can(1))?;
    controls.SetIsNextEnabled(can(32))?;
    controls.SetIsPreviousEnabled(can(16))?;
    controls.SetPlaybackStatus(if s.status == "Playing" { MediaPlaybackStatus::Playing } else { MediaPlaybackStatus::Paused })?;
    let show = controls.DisplayUpdater()?;
    show.SetType(MediaPlaybackType::Music)?;
    let music = show.MusicProperties()?;
    music.SetTitle(&HSTRING::from(if s.title.is_empty() { "Phone audio" } else { &s.title }))?;
    music.SetArtist(&HSTRING::from(if s.artist.is_empty() { &s.model } else { &s.artist }))?;
    music.SetAlbumTitle(&HSTRING::from(&s.album))?;
    show.Update()
}

pub fn run() -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        // the app's own id, so that Windows shows its name and icon
        SetCurrentProcessExplicitAppUserModelID(w!("io.github.hafijbge.reefora-drop"))?;
    }
    // a player that plays nothing: the way to these controls for a program without a window
    let player = MediaPlayer::new()?;
    player.CommandManager()?.SetIsEnabled(false)?;
    let controls = player.SystemMediaTransportControls()?;
    static ID: AtomicU64 = AtomicU64::new(1);
    controls.ButtonPressed(&TypedEventHandler::new(|_, args: windows::core::Ref<SystemMediaTransportControlsButtonPressedEventArgs>| {
        if let Some(action) = args.ok()?.Button().ok().and_then(action_of) {
            let mut out = std::io::stdout().lock();
            let line = serde_json::json!({ "id": ID.fetch_add(1, Ordering::Relaxed), "action": action });
            let _ = writeln!(out, "{line}").and_then(|()| out.flush());
        }
        Ok(())
    }))?;
    show(&controls, None)?;
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        // answers need nothing: the phone's next state shows what became of the button
        if let Ok(Line { session: Some(session) }) = serde_json::from_str(&line) {
            if let Err(e) = show(&controls, session.as_ref()) {
                eprintln!("media controls: {e}");
            }
        }
    }
    let _ = show(&controls, None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_no_session_from_an_answer() {
        let read = |s: &str| serde_json::from_str::<Line>(s).expect("valid").session;
        assert!(read(r#"{"id": 3, "ok": true}"#).is_none());
        assert!(matches!(read(r#"{"session": null}"#), Some(None)));
        let s = r#"{"session": {"serial":"a","model":"Phone","package":"p","status":"Playing","title":"T","artist":"","album":"","actions":514}}"#;
        assert!(matches!(read(s), Some(Some(s)) if s.title == "T" && s.actions == 514));
    }
}
