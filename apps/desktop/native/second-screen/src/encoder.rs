use anyhow::{Context, Result};
use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate, RateControlMode, UsageType};
use openh264::formats::{BgraSliceU8, YUVBuffer, YUVSource};
use openh264::OpenH264API;

use crate::backend::Frame;

/// H.264 encoder producing Annex B access units: OpenH264, on Windows the graphics chip where it can.
pub struct H264Encoder {
    encoder: Option<Encoder>,
    #[cfg(windows)]
    chip: Option<crate::encoder_mf::MfEncoder>,
    fps: u32,
    bitrate_bps: u32,
    yuv: YUVBuffer,
    width: usize,
    height: usize,
    /// Scratch buffer used when the source has odd dimensions.
    cropped: Vec<u8>,
}

impl H264Encoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Result<Self> {
        // H.264 4:2:0 needs even dimensions.
        let width = (width & !1) as usize;
        let height = (height & !1) as usize;
        #[cfg(windows)]
        let chip = crate::encoder_mf::MfEncoder::new(width, height, fps, bitrate_bps)
            .inspect_err(|e| log::info!("encoding on the processor: {e:#}"))
            .ok();
        let mut encoder = Self {
            encoder: None,
            #[cfg(windows)]
            chip,
            fps,
            bitrate_bps,
            yuv: YUVBuffer::new(width, height),
            width,
            height,
            cropped: Vec::new(),
        };
        #[cfg(windows)]
        if encoder.chip.is_some() {
            return Ok(encoder);
        }
        encoder.encoder = Some(encoder.software()?);
        Ok(encoder)
    }

    fn software(&self) -> Result<Encoder> {
        let config = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(self.bitrate_bps))
            .max_frame_rate(FrameRate::from_hz(self.fps as f32))
            .skip_frames(false)
            // OpenH264 only uses several cores when a frame is split into
            // slices: about 3x faster on a 2304x1438 desktop with 6 threads.
            .num_threads(encoder_threads())
            .max_slice_len(60_000);
        Encoder::with_api_config(OpenH264API::from_source(), config)
            .context("failed to create H.264 encoder")
    }

    /// Size the encoder was built for (always even).
    pub fn size(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    /// True when `frame` can't be fed to this encoder without rebuilding it.
    pub fn needs_rebuild(&self, frame: &Frame) -> bool {
        (frame.width & !1) as usize != self.width || (frame.height & !1) as usize != self.height
    }

    pub fn encode(&mut self, frame: &Frame, force_keyframe: bool) -> Result<Vec<u8>> {
        let src_w = frame.width as usize;
        let bgra: &[u8] = if src_w == self.width && frame.height as usize == self.height {
            &frame.bgra
        } else {
            // Drop the odd last column/row.
            self.cropped.clear();
            for row in 0..self.height {
                let start = row * src_w * 4;
                self.cropped
                    .extend_from_slice(&frame.bgra[start..start + self.width * 4]);
            }
            &self.cropped
        };
        self.yuv
            .read_bgra8(BgraSliceU8::new(bgra, (self.width, self.height)));
        #[cfg(windows)]
        if let Some(chip) = &mut self.chip {
            let yuv = &self.yuv;
            match chip.encode(yuv.y(), yuv.u(), yuv.v(), force_keyframe) {
                Ok(data) => return Ok(data),
                Err(e) => {
                    // the new encoder starts with a full picture of its own
                    log::warn!("encoding on the processor from now on: {e:#}");
                    self.chip = None;
                }
            }
        }
        if self.encoder.is_none() {
            self.encoder = Some(self.software()?);
        }
        let encoder = self.encoder.as_mut().expect("made above");
        if force_keyframe {
            encoder.force_intra_frame();
        }
        let bitstream = encoder
            .encode(&self.yuv)
            .context("H.264 encode failed")?;
        Ok(bitstream.to_vec())
    }
}

fn encoder_threads() -> u16 {
    let cpus = std::thread::available_parallelism().map_or(2, |n| n.get());
    (cpus / 2).clamp(2, 8) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a moving window costs: `cargo test --release speed -- --ignored --nocapture`.
    #[test]
    #[ignore = "measures"]
    fn speed() {
        let (w, h) = (1920usize, 1200usize);
        let mut frame = Frame {
            width: w as u32,
            height: h as u32,
            bgra: (0..w * h * 4).map(|i| (i / 4 % w / 8 * 3 + i / 4 / w / 5) as u8).collect(),
        };
        for software in [false, true] {
            let mut encoder = H264Encoder::new(w as u32, h as u32, 60, 16_000_000).unwrap();
            if software {
                #[cfg(windows)]
                {
                    encoder.chip = None;
                }
            }
            let (mut bytes, mut empty) = (0, 0);
            let started = std::time::Instant::now();
            for n in 0..120 {
                for row in frame.bgra.chunks_exact_mut(w * 4).skip(200).take(600) {
                    row.rotate_left(4 * (n % 7 + 1));
                }
                let data = encoder.encode(&frame, n == 0 || n == 60).unwrap();
                bytes += data.len();
                empty += data.is_empty() as u32;
                if n == 0 || n == 60 {
                    assert!(data.windows(4).any(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 7));
                }
            }
            println!(
                "software {software}: {:.1} ms a picture, {} KB, {empty} late",
                started.elapsed().as_secs_f64() * 1000.0 / 120.0,
                bytes / 1024
            );
        }
    }
}
