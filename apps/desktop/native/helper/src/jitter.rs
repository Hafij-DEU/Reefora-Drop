//! The jitter buffer for sound that arrives over Wi-Fi in bursts (see sound_sink.rs). The Windows helper
//! (native/win-helper) uses this same file: keep it free of anything of one system.

use std::collections::VecDeque;

const FLOOR_MS: usize = 60;
const START_MS: usize = 100;
const CEIL_MS: usize = 300;
const STEP_MS: usize = 40;
const SLACK_MS: usize = 150;
const CALM_S: u64 = 20;
/// Maximum gentle playback-rate nudge to absorb clock drift and keep latency tight around target.
const MAX_SLOW_NUDGE: f64 = 0.008;
const MAX_FAST_NUDGE: f64 = 0.020;

/// The buffered sound and whether it is playing (false: filling up to the target first).
#[derive(Default)]
pub(crate) struct Jitter {
    queue: VecDeque<u8>,
    playing: bool,
    target: usize,
    pub(crate) ms: usize,
    frame: usize,
    channels: usize,
    /// fractional input-frame position for gentle drift/buffer-level rate matching
    phase: f64,
    /// last output sample per channel (for smooth interpolation across buffer boundaries and fade-out)
    prev: [i16; 2],
    /// remaining fade-in frames after a silence gap (avoids clicks)
    fade_in: usize,
    /// bytes pulled since the last gap or the last lowering
    calm: usize,
    pub(crate) gaps: u64,
    pub(crate) dropped: usize,
    pub(crate) received: usize,
}

impl Jitter {
    pub(crate) fn new(rate: usize, channels: usize) -> Self {
        let frame = 2 * channels;
        let ms = rate / 1000 * frame;
        Jitter {
            queue: VecDeque::new(),
            playing: false,
            target: START_MS * ms,
            ms,
            frame,
            channels,
            phase: 0.0,
            prev: [0; 2],
            fade_in: 0,
            calm: 0,
            gaps: 0,
            dropped: 0,
            received: 0,
        }
    }

    pub(crate) fn target_ms(&self) -> usize {
        self.target / self.ms
    }

    pub(crate) fn buffered_ms(&self) -> usize {
        self.queue.len() / self.ms
    }

    pub(crate) fn push(&mut self, data: &[u8]) {
        self.received += data.len();
        self.queue.extend(data);
        if self.queue.len() > self.target + SLACK_MS * self.ms {
            // too far behind: keep only the newest target (whole frames)
            let drop = (self.queue.len() - self.target) / self.frame * self.frame;
            self.queue.drain(..drop);
            self.dropped += drop;
            self.phase = 0.0;
        }
    }

    fn read_frame(&self, frame_idx: usize) -> [i16; 2] {
        let base = frame_idx * self.frame;
        let mut s = [0i16; 2];
        for c in 0..self.channels {
            let lo = self.queue[base + c * 2];
            let hi = self.queue[base + c * 2 + 1];
            s[c] = i16::from_le_bytes([lo, hi]);
        }
        s
    }

    fn write_frame(&self, out: &mut [u8], frame_idx: usize, s: [i16; 2]) {
        let base = frame_idx * self.frame;
        for c in 0..self.channels {
            let b = s[c].to_le_bytes();
            out[base + c * 2] = b[0];
            out[base + c * 2 + 1] = b[1];
        }
    }

    /// Playback rate ratio (input frames per output frame): 1.0 in a tight band around `target`,
    /// slightly slower when low so the cushion rebuilds without muting, faster when above target + 30 ms
    /// so bursts drain back to low latency quickly.
    fn rate_ratio(&self) -> f64 {
        let low = self.target * 3 / 4;
        let high = self.target + 30 * self.ms;
        let len = self.queue.len();
        if len < low {
            let deficit = (low - len) as f64 / low.max(1) as f64;
            1.0 - MAX_SLOW_NUDGE * deficit.min(1.0)
        } else if len > high {
            let excess = (len - high) as f64 / (SLACK_MS * self.ms).max(1) as f64;
            1.0 + MAX_FAST_NUDGE * excess.min(1.0)
        } else {
            1.0
        }
    }

    /// Fills `out` (whole frames): sound when there is enough, silence while filling up.
    pub(crate) fn pull(&mut self, out: &mut [u8]) {
        // After a gap, resume at half target (at least FLOOR_MS) so silence is short, then let
        // rate matching gently rebuild the full cushion. On initial start, wait for full target.
        let resume_at = if self.gaps > 0 {
            (self.target / 2).max(FLOOR_MS * self.ms)
        } else {
            self.target
        };
        if !self.playing && self.queue.len() >= resume_at {
            self.playing = true;
            self.phase = 0.0;
            // ~5 ms fade-in after a gap to avoid clicks
            self.fade_in = if self.gaps > 0 { (5 * self.ms / self.frame).max(1) } else { 0 };
        }
        let out_frames = out.len() / self.frame;
        let mut written_frames = 0;
        if self.playing {
            let ratio = self.rate_ratio();
            if (ratio - 1.0).abs() < 1e-9 && self.phase == 0.0 && self.fade_in == 0 {
                // Fast exact 1:1 path
                let avail_frames = self.queue.len() / self.frame;
                written_frames = avail_frames.min(out_frames);
                let n = written_frames * self.frame;
                for (o, b) in out[..n].iter_mut().zip(self.queue.drain(..n)) {
                    *o = b;
                }
                if written_frames > 0 {
                    let base = (written_frames - 1) * self.frame;
                    for c in 0..self.channels {
                        self.prev[c] = i16::from_le_bytes([out[base + c * 2], out[base + c * 2 + 1]]);
                    }
                }
            } else {
                // Smooth linear-interpolation rate matching + optional fade-in
                let fade_total = (5 * self.ms / self.frame).max(1);
                while written_frames < out_frames {
                    let idx = self.phase.floor() as usize;
                    let avail_frames = self.queue.len() / self.frame;
                    if idx + 1 >= avail_frames {
                        break;
                    }
                    let frac = self.phase - idx as f64;
                    let a = self.read_frame(idx);
                    let b = self.read_frame(idx + 1);
                    let mut s = [0i16; 2];
                    for c in 0..self.channels {
                        let v = a[c] as f64 + (b[c] as f64 - a[c] as f64) * frac;
                        s[c] = v.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16;
                    }
                    if self.fade_in > 0 {
                        let gain = (fade_total - self.fade_in + 1) as f64 / fade_total as f64;
                        for c in 0..self.channels {
                            s[c] = (s[c] as f64 * gain).round() as i16;
                        }
                        self.fade_in -= 1;
                    }
                    self.write_frame(out, written_frames, s);
                    self.prev = s;
                    written_frames += 1;
                    self.phase += ratio;
                }
                let consume = (self.phase.floor() as usize).min(self.queue.len() / self.frame);
                self.queue.drain(..consume * self.frame);
                self.phase -= consume as f64;
            }

            if written_frames < out_frames {
                // ran dry: raise the cushion and wait for a short refill
                self.playing = false;
                self.gaps += 1;
                self.calm = 0;
                self.phase = 0.0;
                self.target = (self.target + STEP_MS * self.ms).min(CEIL_MS * self.ms);
            } else {
                self.calm += written_frames * self.frame;
                if self.calm >= CALM_S as usize * 1000 * self.ms && self.target > FLOOR_MS * self.ms {
                    self.calm = 0;
                    self.target = (self.target - STEP_MS * self.ms).max(FLOOR_MS * self.ms);
                }
            }
        }
        out[written_frames * self.frame..].fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::Jitter;

    #[test]
    fn fills_then_plays_then_refills_bigger() {
        // 1000 Hz mono: 2 bytes a frame, 1 ms = 2 bytes; target starts at 100 ms = 200 bytes
        let mut j = Jitter::new(1000, 1);
        let mut out = vec![9u8; 40];
        j.push(&[1; 160]);
        j.pull(&mut out);
        assert!(out.iter().all(|&b| b == 0), "silence until the target is buffered");
        j.push(&[1; 100]);
        j.pull(&mut out);
        assert!(out.iter().all(|&b| b == 1));
        let mut big = vec![9u8; 400];
        j.pull(&mut big);
        assert_eq!(&big[..220], &[1; 220][..]);
        assert!(big[220..].iter().all(|&b| b == 0));
        assert_eq!((j.gaps, j.target_ms()), (1, 140), "a gap raises the target");
    }

    #[test]
    fn keeps_delay_short_and_settles() {
        let mut j = Jitter::new(1000, 1);
        // 300 ms > START_MS (100) + SLACK_MS (150) = 250 ms -> trims to target (100 ms)
        j.push(&[1; 600]);
        assert_eq!(j.buffered_ms(), 100, "dropped down to the target");
        // 20 s without a gap: the target comes down a step
        let mut out = vec![0u8; 200];
        for _ in 0..200 {
            j.push(&[1; 200]);
            j.pull(&mut out);
        }
        assert_eq!((j.gaps, j.target_ms()), (0, 60));
    }

    #[test]
    fn absorbs_slow_clock_drift_without_underrun() {
        // 48000 Hz stereo: 4 bytes/frame, 1 ms = 192 bytes; simulate sender 0.5% slower than sink
        let mut j = Jitter::new(48_000, 2);
        let ms = 192;
        j.push(&vec![0u8; 120 * ms]); // fill to START_MS
        let mut out = vec![0u8; 20 * ms]; // 20 ms quanta
        // 200 iterations = 4 seconds of playback with sender 0.5% slow (19.9 ms pushed per 20 ms pulled)
        // Without rate matching, 20 ms of cushion would drain; with rate matching, 0 gaps!
        let push_bytes = 955 * 4; // 955 frames (~19.896 ms) per 960 frames (20 ms)
        let chunk = vec![10u8; push_bytes];
        for _ in 0..200 {
            j.push(&chunk);
            j.pull(&mut out);
        }
        assert_eq!(j.gaps, 0, "gentle rate matching should prevent clock-drift underruns");
    }
}
