//! The graphics chip's H.264 encoder through Windows' Media Foundation. It leaves the processor to
//! the apps; where a PC has none, encoder.rs uses OpenH264.

use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use windows::core::Interface;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VARIANT;

/// A picture that is not ready by then comes with the next one.
const WAIT: Duration = Duration::from_millis(250);
/// Pictures without any answer before the chip counts as broken.
const SILENT: u32 = 4;

pub struct MfEncoder {
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    codec: ICodecAPI,
    width: usize,
    height: usize,
    fps: u32,
    count: i64,
    wants_input: u32,
    has_output: u32,
    silent: u32,
    /// The encoder brings its own buffers for the pictures.
    own_buffers: bool,
    output_size: u32,
}

impl MfEncoder {
    /// Fails where the PC has no such encoder or it refuses this size.
    pub fn new(width: usize, height: usize, fps: u32, bitrate: u32) -> Result<Self> {
        // SAFETY: Media Foundation calls with values that live through each call; the encoder stays
        // on the video thread that made it.
        unsafe {
            // fails harmlessly where the thread was set up differently
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_LITE).context("MFStartup")?;
            let nv12 = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_NV12,
            };
            let h264 = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_H264,
            };
            let mut list = std::ptr::null_mut();
            let mut n = 0;
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&nv12),
                Some(&h264),
                &mut list,
                &mut n,
            )?;
            let found: Vec<IMFActivate> = (0..n as usize)
                .filter_map(|i| std::ptr::read(list.add(i)))
                .collect();
            CoTaskMemFree(Some(list.cast()));
            let mut last = None;
            for activate in found {
                match Self::open(&activate, width, height, fps, bitrate) {
                    Ok(encoder) => return Ok(encoder),
                    Err(e) => last = Some(e),
                }
            }
            Err(last.unwrap_or_else(|| anyhow::anyhow!("no hardware H.264 encoder")))
        }
    }

    unsafe fn open(
        activate: &IMFActivate,
        width: usize,
        height: usize,
        fps: u32,
        bitrate: u32,
    ) -> Result<Self> {
        let transform: IMFTransform = activate.ActivateObject()?;
        let attributes = transform.GetAttributes()?;
        if attributes.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 0 {
            bail!("not a hardware encoder");
        }
        attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
        let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
        let codec: ICodecAPI = transform.cast()?;
        // each only where the driver has it
        let set = |what, value: VARIANT| {
            let _ = codec.SetValue(what, &value);
        };
        set(&CODECAPI_AVLowLatencyMode, VARIANT::from(true));
        set(
            &CODECAPI_AVEncCommonRateControlMode,
            VARIANT::from(eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32),
        );
        set(&CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(bitrate));
        set(&CODECAPI_AVEncCommonMaxBitRate, VARIANT::from(bitrate));
        // no picture waits for a later one; a new full picture comes when the tablet asks
        set(&CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
        set(&CODECAPI_AVEncMPVGOPSize, VARIANT::from(fps * 60));

        let size = (width as u64) << 32 | height as u64;
        let rate = (fps as u64) << 32 | 1;
        let output = MFCreateMediaType()?;
        output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        output.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
        output.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_ConstrainedBase.0 as u32)?;
        output.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        output.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        output.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
        if transform.SetOutputType(0, &output, 0).is_err() {
            output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
            transform.SetOutputType(0, &output, 0).context("output type")?;
        }
        let input = MFCreateMediaType()?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        input.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        input.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
        transform.SetInputType(0, &input, 0).context("input type")?;

        let info = transform.GetOutputStreamInfo(0)?;
        let own = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
        let events: IMFMediaEventGenerator = transform.cast()?;
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        Ok(Self {
            transform,
            events,
            codec,
            width,
            height,
            fps,
            count: 0,
            wants_input: 0,
            has_output: 0,
            silent: 0,
            own_buffers: info.dwFlags & own != 0,
            output_size: info.cbSize.max((width * height) as u32),
        })
    }

    /// Encodes one picture (planes of 4:2:0, tightly packed). Empty when the chip is not done with it yet.
    pub fn encode(&mut self, y: &[u8], u: &[u8], v: &[u8], key: bool) -> Result<Vec<u8>> {
        // SAFETY: as in `new`; the buffer has room for the whole picture.
        unsafe {
            if key {
                let _ = self
                    .codec
                    .SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
            }
            let started = Instant::now();
            while self.wants_input == 0 {
                self.listen()?;
                if self.wants_input == 0 {
                    if started.elapsed() > WAIT * 4 {
                        bail!("the graphics chip's encoder takes no pictures");
                    }
                    std::thread::sleep(Duration::from_micros(500));
                }
            }
            self.wants_input -= 1;
            let picture = self.picture(y, u, v)?;
            self.transform.ProcessInput(0, &picture, 0)?;

            let started = Instant::now();
            let mut out = Vec::new();
            loop {
                self.listen()?;
                while self.has_output > 0 {
                    self.has_output -= 1;
                    self.collect(&mut out)?;
                }
                if !out.is_empty() {
                    self.silent = 0;
                    return Ok(out);
                }
                if started.elapsed() > WAIT {
                    self.silent += 1;
                    if self.silent >= SILENT {
                        bail!("the graphics chip's encoder does not answer");
                    }
                    return Ok(out);
                }
                std::thread::sleep(Duration::from_micros(500));
            }
        }
    }

    unsafe fn picture(&mut self, y: &[u8], u: &[u8], v: &[u8]) -> Result<IMFSample> {
        let luma = self.width * self.height;
        let total = luma * 3 / 2;
        if y.len() < luma || u.len() < luma / 4 || v.len() < luma / 4 {
            bail!("incomplete picture");
        }
        let buffer = MFCreateMemoryBuffer(total as u32)?;
        let mut data = std::ptr::null_mut();
        buffer.Lock(&mut data, None, None)?;
        let nv12 = std::slice::from_raw_parts_mut(data, total);
        nv12[..luma].copy_from_slice(&y[..luma]);
        for ((pair, &u), &v) in nv12[luma..].chunks_exact_mut(2).zip(u).zip(v) {
            pair[0] = u;
            pair[1] = v;
        }
        buffer.Unlock()?;
        buffer.SetCurrentLength(total as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        let each = 10_000_000 / self.fps as i64;
        sample.SetSampleTime(self.count * each)?;
        sample.SetSampleDuration(each)?;
        self.count += 1;
        Ok(sample)
    }

    unsafe fn listen(&mut self) -> Result<()> {
        loop {
            let event = match self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                Ok(event) => event,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(e.into()),
            };
            event.GetStatus()?.ok()?;
            let kind = event.GetType()?;
            if kind == METransformNeedInput.0 as u32 {
                self.wants_input += 1;
            } else if kind == METransformHaveOutput.0 as u32 {
                self.has_output += 1;
            } else if kind == MEError.0 as u32 {
                bail!("the graphics chip's encoder failed");
            }
        }
    }

    unsafe fn collect(&mut self, out: &mut Vec<u8>) -> Result<()> {
        let sample = if self.own_buffers {
            None
        } else {
            let sample = MFCreateSample()?;
            sample.AddBuffer(&MFCreateMemoryBuffer(self.output_size)?)?;
            Some(sample)
        };
        let mut data = [MFT_OUTPUT_DATA_BUFFER {
            pSample: ManuallyDrop::new(sample),
            ..Default::default()
        }];
        let mut status = 0;
        let result = self.transform.ProcessOutput(0, &mut data, &mut status);
        let [data] = data;
        let sample = ManuallyDrop::into_inner(data.pSample);
        drop(ManuallyDrop::into_inner(data.pEvents));
        if let Err(e) = result {
            if e.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                let kind = self.transform.GetOutputAvailableType(0, 0)?;
                self.transform.SetOutputType(0, &kind, 0)?;
                return Ok(());
            }
            return Err(e.into());
        }
        let Some(sample) = sample else { return Ok(()) };
        let buffer = sample.ConvertToContiguousBuffer()?;
        let mut bytes = std::ptr::null_mut();
        let mut len = 0;
        buffer.Lock(&mut bytes, None, Some(&mut len))?;
        let nal = std::slice::from_raw_parts(bytes, len as usize).to_vec();
        buffer.Unlock()?;
        // a full picture needs the stream's description in front; most drivers write it themselves
        if has_nal(&nal, 5) && !has_nal(&nal, 7) {
            let kind = self.transform.GetOutputCurrentType(0)?;
            if let Ok(size) = kind.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
                let mut header = vec![0; size as usize];
                kind.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut header, None)?;
                out.extend(header);
            }
        }
        out.extend(nal);
        Ok(())
    }
}

/// Whether an Annex B stream has a unit of this type (5: full picture, 7: description).
fn has_nal(data: &[u8], kind: u8) -> bool {
    data.windows(4)
        .any(|w| w[0] == 0 && w[1] == 0 && w[2] == 1 && w[3] & 31 == kind)
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        // SAFETY: ends the stream; what the driver answers does not matter any more. MFStartup stays:
        // the next tablet needs it again.
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
        }
    }
}
