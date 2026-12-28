//! The phone's camera pictures: JPEGs out of the stream, decoded, turned, mirrored and fitted into YUYV.
//! The virtual cameras of Linux (camera_sink.rs) and Windows (native/win-helper/src/camera.rs) use it.

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(crate) struct Look {
    pub mirror: bool,
    pub rotate: u16,
}

/// Splits a JPEG stream into whole images. Marker segments are skipped by their length (so an
/// EXIF thumbnail's own end marker is not taken for the frame's), entropy-coded data is scanned
/// for the end-of-image marker.
#[derive(Default)]
pub(crate) struct Splitter {
    buffer: Vec<u8>,
}

impl Splitter {
    pub(crate) fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buffer.extend_from_slice(data);
        let mut frames = Vec::new();
        loop {
            // drop anything before a start-of-image marker
            match self.buffer.windows(2).position(|w| w == [0xFF, 0xD8]) {
                Some(0) => {}
                Some(start) => drop(self.buffer.drain(..start)),
                None => {
                    let keep = usize::from(self.buffer.last() == Some(&0xFF));
                    let cut = self.buffer.len() - keep;
                    self.buffer.drain(..cut);
                    return frames;
                }
            }
            match end_of_image(&self.buffer) {
                Some(end) => frames.push(self.buffer.drain(..end).collect()),
                None => {
                    // a damaged stream must not grow without bound
                    if self.buffer.len() > 32 * 1024 * 1024 {
                        self.buffer.drain(..2);
                        continue;
                    }
                    return frames;
                }
            }
        }
    }
}

fn end_of_image(data: &[u8]) -> Option<usize> {
    let mut i = 2;
    let mut in_scan = false;
    while i + 1 < data.len() {
        if in_scan {
            if data[i] == 0xFF {
                match data[i + 1] {
                    0x00 | 0xD0..=0xD7 | 0xFF => i += if data[i + 1] == 0xFF { 1 } else { 2 },
                    0xD9 => return Some(i + 2),
                    _ => in_scan = false,
                }
            } else {
                i += 1;
            }
            continue;
        }
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = data[i + 1];
        match marker {
            0xD9 => return Some(i + 2),
            0xFF | 0x01 | 0xD0..=0xD7 => i += if marker == 0xFF { 1 } else { 2 },
            _ => {
                let length = u16::from_be_bytes([*data.get(i + 2)?, *data.get(i + 3)?]) as usize;
                i += 2 + length;
                in_scan = marker == 0xDA;
            }
        }
    }
    None
}

/// Full-range YCbCr (JPEG) to the limited range YUYV carries (BT.601).
#[inline]
fn luma(y: u8) -> u8 {
    (16 + (y as u32 * 219 + 127) / 255) as u8
}
#[inline]
fn chroma(c: u32) -> u8 {
    (128 + ((c as i32 - 128) * 224) / 255) as u8
}

/// Draws the decoded YCbCr picture (`sw`x`sh`, 3 bytes a pixel) turned and mirrored as `look` says,
/// scaled to fit `w`x`h` with its shape kept and centred on black, as packed YUYV into `out`.
/// Rows are drawn on all cores.
pub(crate) fn render(src: &[u8], sw: usize, sh: usize, look: Look, w: usize, h: usize, out: &mut [u8]) {
    use rayon::prelude::*;
    let (rw, rh) = if look.rotate % 180 == 90 { (sh, sw) } else { (sw, sh) };
    let scale = (w as f64 / rw as f64).min(h as f64 / rh as f64);
    let pw = ((rw as f64 * scale).round() as usize).clamp(1, w);
    let ph = ((rh as f64 * scale).round() as usize).clamp(1, h);
    let (ox, oy) = ((w - pw) / 2, (h - ph) / 2);
    // a source pixel's index is a column part plus a row part: both looked up from tables
    const BLACK: usize = usize::MAX;
    let col: Vec<usize> = (0..w)
        .map(|x| {
            if x < ox || x >= ox + pw {
                return BLACK;
            }
            let rx = (x - ox) * rw / pw;
            let rx = if look.mirror { rw - 1 - rx } else { rx };
            match look.rotate {
                90 => (sh - 1 - rx) * sw,
                180 => sw - 1 - rx,
                270 => rx * sw,
                _ => rx,
            }
        })
        .collect();
    let row_part = |ry: usize| match look.rotate {
        90 => ry,
        180 => (sh - 1 - ry) * sw,
        270 => sw - 1 - ry,
        _ => ry * sw,
    };
    // blocks of rows: a few threads with real work each (one per row costs more in handing out)
    let rows = 32;
    POOL.install(|| {
        out.par_chunks_mut(w * 2 * rows).enumerate().for_each(|(block, part)| {
            for (i, line) in part.chunks_exact_mut(w * 2).enumerate() {
                let y = block * rows + i;
                if y < oy || y >= oy + ph {
                    for px in line.chunks_exact_mut(4) {
                        px.copy_from_slice(&[16, 128, 16, 128]);
                    }
                    continue;
                }
                let base = row_part((y - oy) * rh / ph);
                for (pair, px) in line.chunks_exact_mut(4).enumerate() {
                    let (ca, cb) = (col[pair * 2], col[pair * 2 + 1]);
                    let a = if ca == BLACK { [0, 128, 128] } else { let i = (base + ca) * 3; [src[i], src[i + 1], src[i + 2]] };
                    let b = if cb == BLACK { [0, 128, 128] } else { let i = (base + cb) * 3; [src[i], src[i + 1], src[i + 2]] };
                    px.copy_from_slice(&[luma(a[0]), chroma((a[1] as u32 + b[1] as u32) / 2), luma(b[0]), chroma((a[2] as u32 + b[2] as u32) / 2)]);
                }
            }
        });
    });
}

static POOL: std::sync::LazyLock<rayon::ThreadPool> = std::sync::LazyLock::new(|| {
    let n = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 4);
    rayon::ThreadPoolBuilder::new().num_threads(n).build().expect("thread pool")
});

/// A JPEG frame as full-range YCbCr, 3 bytes a pixel.
pub(crate) fn decode(jpeg: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::YCbCr);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let pixels = decoder.decode().ok()?;
    let info = decoder.info()?;
    let (w, h) = (info.width as usize, info.height as usize);
    (w > 0 && h > 0 && pixels.len() == w * h * 3).then_some((w, h, pixels))
}
