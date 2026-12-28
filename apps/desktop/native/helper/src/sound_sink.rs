//! `sound-sink`: a phone's sound (raw s16le PCM on stdin) played on this PC through PipeWire, with a
//! jitter buffer (was `pw-cat --latency 20ms`). Sound over Wi-Fi arrives in bursts. pw-cat played
//! whatever had arrived, so every late packet was a gap (an underrun). Here playback starts once
//! the target is buffered and refills to it after a gap. The target adapts: each gap raises it by
//! STEP_MS (up to CEIL_MS), and every CALM_S seconds without a gap it comes down by STEP_MS (to
//! FLOOR_MS). Sound beyond the target + SLACK_MS is dropped (oldest first), so the delay stays short.
//! Every 2 s one line of numbers goes to $XDG_RUNTIME_DIR/meshdrop-sound.stats.
//!
//! `sound-sink --node NAME --name "MEDIA NAME" [--rate 48000] [--channels 2] [--target NODE]`

use anyhow::{anyhow, Context, Result};
use crate::jitter::Jitter;
use pipewire as pw;
use pw::spa;
use pw::spa::pod::Pod;
use std::io::Read;
use std::sync::{Arc, Mutex};

pub fn run(args: &[String]) -> Result<()> {
    let value = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
    let node = value("--node").unwrap_or_else(|| "meshdrop-sound".into());
    let name = value("--name").unwrap_or_else(|| "Reefora Drop sound".into());
    let rate: u32 = value("--rate").map(|v| v.parse()).transpose().context("--rate")?.unwrap_or(48_000);
    let channels: u32 = value("--channels").map(|v| v.parse()).transpose().context("--channels")?.unwrap_or(2);
    anyhow::ensure!((8_000..=192_000).contains(&rate) && (1..=2).contains(&channels), "unsupported format");
    let target = value("--target");

    let jitter = Arc::new(Mutex::new(Jitter::new(rate as usize, channels as usize)));
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let mut props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Playback",
        *pw::keys::MEDIA_ROLE => "Music",
        *pw::keys::NODE_NAME => node.as_str(),
        *pw::keys::MEDIA_NAME => name.as_str(),
        *pw::keys::AUDIO_CHANNELS => channels.to_string(),
        // a whole quantum is ~21 ms here; the jitter buffer, not the graph, absorbs Wi-Fi delays
        *pw::keys::NODE_LATENCY => format!("1024/{rate}"),
    };
    if let Some(t) = &target {
        props.insert("target.object", t.as_str());
    }
    let stream = pw::stream::StreamRc::new(core, &node, props)?;
    let frame = 2 * channels as usize;
    let _listener = stream
        .add_local_listener_with_user_data(Arc::clone(&jitter))
        .process(move |stream, jitter| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let requested = buffer.requested() as usize;
            let data = &mut buffer.datas_mut()[0];
            let n = if let Some(slice) = data.data() {
                let mut n = slice.len() / frame;
                if requested > 0 {
                    n = n.min(requested);
                }
                if let Ok(mut j) = jitter.lock() {
                    j.pull(&mut slice[..n * frame]);
                } else {
                    slice[..n * frame].fill(0);
                }
                n
            } else {
                0
            };
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = frame as _;
            *chunk.size_mut() = (n * frame) as _;
        })
        .register()?;

    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::S16LE);
    info.set_rate(rate);
    info.set_channels(channels);
    let mut position = [0; spa::param::audio::MAX_CHANNELS];
    if channels == 2 {
        position[0] = spa::sys::SPA_AUDIO_CHANNEL_FL;
        position[1] = spa::sys::SPA_AUDIO_CHANNEL_FR;
    } else {
        position[0] = spa::sys::SPA_AUDIO_CHANNEL_MONO;
    }
    info.set_position(position);
    let bytes = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(spa::pod::Object { type_: spa::sys::SPA_TYPE_OBJECT_Format, id: spa::sys::SPA_PARAM_EnumFormat, properties: info.into() }),
    )
    .map_err(|e| anyhow!("format: {e:?}"))?
    .0
    .into_inner();
    let mut params = [Pod::from_bytes(&bytes).ok_or_else(|| anyhow!("format"))?];
    stream.connect(
        spa::utils::Direction::Output,
        None,
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS | pw::stream::StreamFlags::RT_PROCESS,
        &mut params,
    )?;

    // stdin on its own thread; its end (the sender closed) quits the loop
    let (quit_tx, quit_rx) = pw::channel::channel::<()>();
    let feed = Arc::clone(&jitter);
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = vec![0u8; 8192];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Ok(mut j) = feed.lock() {
                        j.push(&buf[..n]);
                    }
                }
            }
        }
        let _ = quit_tx.send(());
    });
    // numbers for checking it: target, buffered, gaps, dropped, received (ms)
    let stats_path = std::env::var_os("XDG_RUNTIME_DIR").map(|d| std::path::PathBuf::from(d).join("meshdrop-sound.stats"));
    let watch = Arc::clone(&jitter);
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        let Some(path) = &stats_path else { break };
        let line = match watch.lock() {
            Ok(j) => format!("target_ms={} buffered_ms={} gaps={} dropped_ms={} received_ms={}\n", j.target_ms(), j.buffered_ms(), j.gaps, j.dropped / j.ms, j.received / j.ms),
            Err(_) => break,
        };
        let _ = std::fs::write(path, line);
    });
    let ml = mainloop.clone();
    let _attached = quit_rx.attach(mainloop.loop_(), move |()| ml.quit());
    mainloop.run();
    let gaps = jitter.lock().map(|j| j.gaps).unwrap_or(0);
    eprintln!("sound-sink: done, {gaps} refills");
    Ok(())
}
