use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CO_MTA_USAGE_COOKIE, CoCreateInstance, CoDecrementMTAUsage,
    CoIncrementMTAUsage, CoTaskMemFree,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

use crate::rate::{self, Pace};
use crate::slice::Layout;
use crate::{Frame, Gpu, MediaError, Rotation};

/// Longest time that `encode` waits for the driver.
const PATIENCE: Duration = Duration::from_secs(1);
/// Wait between checks for an answer from the driver.
const POLL: Duration = Duration::from_micros(200);

/// How far the time of an output may be from that of its image, in units of
/// 100 ns. Video clocks run at 90 kHz: rounding to one of their ticks moves it
/// by less than 111.1 units, and rounding back by less than one more.
const TIME_ROUNDING: i64 = 112;
/// Least time between two images, so that the output of one never seems to be
/// that of the other. It is 22.5 us.
const TIME_SPACING: i64 = 2 * TIME_ROUNDING + 1;

const NAL_IDR: u8 = 5;
const NAL_SPS: u8 = 7;
const NAL_PPS: u8 = 8;
const NAL_DELIMITER: u8 = 9;
const NAL_FILLER: u8 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderConfig {
    /// Both sizes must be even.
    pub width: u32,
    pub height: u32,
    /// Highest expected rate. Images may come at any lower one.
    pub fps: u32,
    pub bitrate_bps: u32,
}

/// One image in H.264, Constrained Baseline. It has no `Debug`, so that images
/// do not end up in logs.
pub struct EncodedFrame {
    /// NAL units with start codes. Keyframes carry their SPS and PPS.
    pub annex_b: Vec<u8>,
    pub keyframe: bool,
    pub captured_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderKind {
    /// The encoder of the graphics card that the images are on.
    Hardware,
    /// The one included in Windows.
    Software,
}

/// Low latency H.264 encoder: each image comes out before the next goes in.
///
/// It stays on the thread that creates it.
pub struct Encoder {
    // Before `_runtime`, so that it is released while that is still running.
    mft: Mft,
    input: Input,
    device: Gpu,
    cfg: EncoderConfig,
    clock: SampleClock,
    keyframe_wanted: bool,
    /// The quantizer of the last keyframe.
    keyframe_qp: u32,
    /// The last SPS and PPS seen.
    parameter_sets: Option<Vec<u8>>,
    layout: Option<Layout>,
    /// The last image, if its quantizer could be told.
    last: Option<Outcome>,
    failed: Option<MediaError>,
    refusal: Option<MediaError>,
    _runtime: Runtime,
}

impl Encoder {
    /// If the hardware cannot be used, this creates a software encoder.
    pub fn new(gpu: &Gpu, cfg: EncoderConfig, prefer: EncoderKind) -> Result<Self, MediaError> {
        Self::create(gpu, cfg, prefer, open_hardware)
    }

    fn create(
        gpu: &Gpu,
        cfg: EncoderConfig,
        prefer: EncoderKind,
        open_hardware: impl FnOnce(&Gpu, &EncoderConfig) -> Result<(Mft, Input), MediaError>,
    ) -> Result<Self, MediaError> {
        let even = |n: u32| n != 0 && n.is_multiple_of(2);
        if !even(cfg.width) || !even(cfg.height) {
            return Err(MediaError::InvalidSize);
        }
        if cfg.fps == 0 || cfg.bitrate_bps == 0 {
            return Err(MediaError::InvalidEncoderConfig);
        }
        let runtime = Runtime::start()?;
        let hardware = || open_hardware(gpu, &cfg);
        let opened = open_preferred(prefer, hardware, || open_software(gpu, &cfg));
        let ((mft, input), refusal) = opened.map_err(|e| gpu.blame(e))?;
        Ok(Self {
            mft,
            input,
            device: gpu.clone(),
            cfg,
            clock: SampleClock::default(),
            keyframe_wanted: true,
            keyframe_qp: rate::SHARPEST,
            parameter_sets: None,
            layout: None,
            last: None,
            failed: None,
            refusal,
            _runtime: runtime,
        })
    }

    pub fn kind(&self) -> EncoderKind {
        match self.input {
            Input::Video(_) => EncoderKind::Hardware,
            Input::System(_) => EncoderKind::Software,
        }
    }

    /// Why this is a software encoder, if one of the hardware was asked for.
    pub fn why_software(&self) -> Option<&MediaError> {
        self.refusal.as_ref()
    }

    /// Encodes an image from `Converter`, on the same `Gpu` as this encoder.
    ///
    /// The first one is a keyframe, and later only those asked for: losing an
    /// image needs one, and nothing else does. A keyframe is as coarse as it has
    /// to be to leave in 250 ms at the current bitrate, and the images after it
    /// make it sharper, even if they are the same one again.
    ///
    /// `None` means that the software encoder skipped it; from a hardware one, a
    /// skipped image is `EncoderStalled`. After any error but `WrongFrame`, build
    /// a new `Encoder`.
    pub fn encode(
        &mut self,
        nv12: &Frame,
        force_keyframe: bool,
    ) -> Result<Option<EncodedFrame>, MediaError> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        self.check(nv12)?;
        self.keyframe_wanted |= force_keyframe;
        let result = if self.keyframe_wanted {
            self.encode_keyframe(nv12)
        } else {
            self.run(nv12, None)
        };
        // Of what is returned, and not of a try that nobody will get.
        let result = result.map(|coded| {
            coded.map(|coded| {
                self.last = coded.outcome;
                coded.frame
            })
        });
        let result = result.map_err(|e| self.device.blame(e));
        if let (Input::System(system), Ok(Some(encoded))) = (&mut self.input, &result) {
            let sent = (system.qp, encoded.annex_b.len());
            let (now, bps) = (encoded.captured_at, self.cfg.bitrate_bps);
            system.pace.spend(now, bps, sent, encoded.keyframe);
        }
        // Its answer could still arrive and be taken for that of a later image.
        self.failed = result.as_ref().err().cloned();
        result
    }

    /// Whether text looks in the last image as in the original, so that encoding
    /// the same one again would gain little. It is always `false` if the encoder
    /// does not produce the H.264 that was asked for.
    pub fn is_sharp(&self) -> bool {
        let share = self.cfg.bitrate_bps / 8 / self.cfg.fps;
        self.last.is_some_and(|last| last.is_sharp(share as usize))
    }

    /// Applies from the next image on.
    pub fn set_bitrate(&mut self, bps: u32) -> Result<(), MediaError> {
        if bps == 0 {
            return Err(MediaError::InvalidEncoderConfig);
        }
        self.cfg.bitrate_bps = bps;
        if self.kind() == EncoderKind::Hardware {
            let set = self.mft.set(&CODECAPI_AVEncCommonMeanBitRate, bps);
            set.map_err(|e| self.device.blame(e))?;
        }
        Ok(())
    }

    /// Encodes it as coarse as needed to be small enough.
    fn encode_keyframe(&mut self, frame: &Frame) -> Result<Option<Coded>, MediaError> {
        let limit = rate::keyframe_limit(self.cfg.bitrate_bps);
        // Usually the same screen as the last time, but it may need less now.
        let mut qp = (self.keyframe_qp - 2).max(rate::SHARPEST);
        let mut limited = false;
        let encoded = smallest_keyframe(limit, &mut qp, |qp, again| {
            self.keyframe_wanted = true;
            if self.kind() == EncoderKind::Hardware {
                // Not all of them can do it. Then the next try is not smaller.
                limited |= self.mft.set(&CODECAPI_AVEncVideoMinQP, qp).is_ok();
            }
            self.run(frame, Some(KeyframeTry { qp, again }))
        })?;
        self.keyframe_qp = qp;
        if limited {
            // Otherwise all the images after it would be as coarse.
            self.mft.set(&CODECAPI_AVEncVideoMinQP, 0)?;
        }
        Ok(encoded)
    }

    fn check(&self, frame: &Frame) -> Result<(), MediaError> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: plain out parameter.
        unsafe { frame.texture.GetDesc(&mut desc) };
        let size = (self.cfg.width, self.cfg.height);
        if (frame.width, frame.height) == size
            && (desc.Width, desc.Height) == size
            && desc.Format == DXGI_FORMAT_NV12
            && frame.rotation == Rotation::None
        {
            Ok(())
        } else {
            Err(MediaError::WrongFrame)
        }
    }

    /// `keyframe` is there if one is wanted.
    fn run(
        &mut self,
        frame: &Frame,
        keyframe: Option<KeyframeTry>,
    ) -> Result<Option<Coded>, MediaError> {
        let deadline = Instant::now() + PATIENCE;
        let time = self.clock.next(frame.captured_at);
        if keyframe.is_some() {
            self.mft.set(&CODECAPI_AVEncVideoForceKeyFrame, 1)?;
        }
        let buffer = match &mut self.input {
            Input::Video(events) => {
                events.wait(METransformNeedInput, deadline)?;
                video_buffer(&frame.texture)?
            }
            Input::System(system) => {
                let buffer = system.readback.buffer(&frame.texture, deadline)?;
                // Only once for each image, or a repeated one would seem still.
                if !keyframe.as_ref().is_some_and(|k| k.again) {
                    let changed = system.readback.changed();
                    let (now, bps) = (frame.captured_at, self.cfg.bitrate_bps);
                    system.qp = system.pace.next(now, bps, changed);
                }
                if let Some(keyframe) = &keyframe {
                    system.qp = keyframe.qp;
                }
                self.mft.set_quantizer(system.qp)?;
                buffer
            }
        };
        // SAFETY: the sample and the buffer are owned interfaces.
        unsafe {
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(10_000_000 / i64::from(self.cfg.fps))?;
            self.mft.transform.ProcessInput(0, &sample, 0)?;
        }
        let output = loop {
            if let Input::Video(events) = &mut self.input {
                // If the encoder drops the image, this ends in `EncoderStalled`
                // and the encoder is not used again. A request for more input
                // does not mean a drop: encoders may ask at any time, also
                // before giving this output, which would then be left behind.
                events.wait(METransformHaveOutput, deadline)?;
            }
            match self.mft.output()? {
                Output::Sample(sample) => break sample,
                Output::Skipped => return Ok(None),
                Output::NewFormat if Instant::now() < deadline => {}
                Output::NewFormat => return Err(MediaError::EncoderStalled),
            }
        };
        // SAFETY: no pointers involved.
        if !same_image(time, unsafe { output.GetSampleTime() }?) {
            return Err(MediaError::BadEncoderOutput);
        }
        let (annex_b, keyframe) =
            finish(&sample_bytes(&output)?, &mut self.parameter_sets, || {
                self.mft.sequence_header()
            })?;
        let units = nal_units(&annex_b);
        if keyframe {
            self.keyframe_wanted = false;
            self.layout = Layout::read(&units);
        }
        let qp = self.layout.and_then(|layout| layout.quantizer(&units));
        let bytes = annex_b.len();
        Ok(Some(Coded {
            frame: EncodedFrame {
                annex_b,
                keyframe,
                captured_at: frame.captured_at,
            },
            outcome: qp.map(|qp| Outcome { qp, bytes }),
        }))
    }
}

/// An image, and how it came out if its quantizer could be told.
struct Coded {
    frame: EncodedFrame,
    outcome: Option<Outcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Outcome {
    /// The one that it starts with.
    qp: u32,
    bytes: usize,
}

impl Outcome {
    /// `share` is what the bitrate leaves for each image. The hardware starts a
    /// new screen as sharp as the last image, and gets coarser on the way: what
    /// takes more than its share says nothing good of how it ends.
    fn is_sharp(self, share: usize) -> bool {
        self.qp <= rate::SHARPEST && self.bytes <= share
    }
}

/// One of the times that a keyframe is encoded.
struct KeyframeTry {
    qp: u32,
    /// Whether it is the same image as in the previous call.
    again: bool,
}

/// Repeats a keyframe, coarser each time, until it is within the limit. `encode`
/// gets the quantizer and whether it is a repetition, and `qp` ends up with the
/// last one.
///
/// The previous tries are not missed: nothing after a keyframe refers to
/// anything before it.
fn smallest_keyframe(
    limit: usize,
    qp: &mut u32,
    mut encode: impl FnMut(u32, bool) -> Result<Option<Coded>, MediaError>,
) -> Result<Option<Coded>, MediaError> {
    let mut last: Option<Coded> = None;
    loop {
        let coded = encode(*qp, last.is_some())?;
        let Some(coded) = coded.filter(|c| c.frame.keyframe || last.is_none()) else {
            // It refers to a try that nobody will get. The last one can still be
            // shown, and the keyframe is still wanted.
            return Ok(last);
        };
        let size = coded.frame.annex_b.len();
        let smaller = last.is_none_or(|last| size < last.frame.annex_b.len());
        if !coded.frame.keyframe || size <= limit || !smaller || *qp == rate::COARSEST {
            return Ok(Some(coded));
        }
        *qp = rate::coarser(*qp, size, limit);
        last = Some(coded);
    }
}

/// Gives every image the time that tells its output apart, in units of 100 ns.
#[derive(Default)]
struct SampleClock {
    first_captured_at: Option<Instant>,
    last: Option<i64>,
}

impl SampleClock {
    fn next(&mut self, captured_at: Instant) -> i64 {
        let first = *self.first_captured_at.get_or_insert(captured_at);
        let elapsed = captured_at.saturating_duration_since(first).as_nanos() / 100;
        let earliest = self.last.map_or(0, |last| last + TIME_SPACING);
        let time = (elapsed as i64).max(earliest);
        self.last = Some(time);
        time
    }
}

/// Whether an output with the time `got` belongs to the image sent with `sent`.
fn same_image(sent: i64, got: i64) -> bool {
    sent.abs_diff(got) <= TIME_ROUNDING as u64
}

/// Keeps COM and Media Foundation running. Windows counts the uses of both.
struct Runtime(CO_MTA_USAGE_COOKIE);

impl Runtime {
    fn start() -> Result<Self, MediaError> {
        // SAFETY: undone once, in `drop`. This puts a thread without COM in the
        // multithreaded apartment, and leaves alone one that already chose.
        unsafe {
            let cookie = CoIncrementMTAUsage()?;
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                let _ = CoDecrementMTAUsage(cookie);
                return Err(e.into());
            }
            Ok(Self(cookie))
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: undoes `start`, which succeeded.
        unsafe {
            let _ = MFShutdown();
            let _ = CoDecrementMTAUsage(self.0);
        }
    }
}

/// An encoder as Media Foundation offers it.
struct Mft {
    transform: IMFTransform,
    codec: ICodecAPI,
    /// Present if it was found by enumeration, and must be shut down.
    _activated: Option<Activated>,
}

/// Shuts down the encoder that it created.
struct Activated(IMFActivate);

impl Drop for Activated {
    fn drop(&mut self) {
        // SAFETY: no pointers involved.
        let _ = unsafe { self.0.ShutdownObject() };
    }
}

enum Output {
    Sample(IMFSample),
    Skipped,
    /// The encoder changed its output type; the image comes afterwards.
    NewFormat,
}

impl Mft {
    fn set(&self, property: &GUID, value: u32) -> Result<(), MediaError> {
        self.set_variant(property, value.into())
    }

    fn set_variant(&self, property: &GUID, value: VARIANT) -> Result<(), MediaError> {
        // SAFETY: both pointers outlive the call.
        Ok(unsafe { self.codec.SetValue(property, &value) }?)
    }

    /// For the images from the next one on. The software encoder ignores it in
    /// its very first image.
    fn set_quantizer(&self, qp: u32) -> Result<(), MediaError> {
        let qp = u64::from(qp);
        // For I, P and B images.
        let all = qp | qp << 16 | qp << 32;
        self.set_variant(&CODECAPI_AVEncVideoEncodeQP, all.into())
    }

    fn configure(
        &self,
        cfg: &EncoderConfig,
        mode: eAVEncCommonRateControlMode,
    ) -> Result<(), MediaError> {
        self.set(&CODECAPI_AVEncCommonRateControlMode, mode.0 as u32)?;
        self.set(&CODECAPI_AVEncCommonMeanBitRate, cfg.bitrate_bps)?;
        self.set_variant(&CODECAPI_AVLowLatencyMode, true.into())?;
        // Keyframes come only when `Encoder` asks: each one is as large as many
        // other images. There is no value for never, so this is an hour.
        self.set(&CODECAPI_AVEncMPVGOPSize, cfg.fps.saturating_mul(3600))?;
        // SAFETY: the types are owned interfaces.
        unsafe {
            let output = video_type(cfg, &MFVideoFormat_H264)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, cfg.bitrate_bps)?;
            // It has no B-frames.
            output.SetUINT32(
                &MF_MT_MPEG2_PROFILE,
                eAVEncH264VProfile_ConstrainedBase.0 as u32,
            )?;
            self.transform.SetOutputType(0, &output, 0)?;
            let input = video_type(cfg, &MFVideoFormat_NV12)?;
            self.transform.SetInputType(0, &input, 0)?;
            for message in [
                MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            ] {
                self.transform.ProcessMessage(message, 0)?;
            }
        }
        Ok(())
    }

    fn output(&self) -> Result<Output, MediaError> {
        // SAFETY: `output` outlives the call, and what it holds is released
        // here, which the structure does not do by itself.
        unsafe {
            let info = self.transform.GetOutputStreamInfo(0)?;
            let provided = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32;
            let sample = if info.dwFlags & provided == 0 {
                let sample = MFCreateSample()?;
                sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize)?)?;
                Some(sample)
            } else {
                None
            };
            let mut output = MFT_OUTPUT_DATA_BUFFER {
                pSample: ManuallyDrop::new(sample),
                ..Default::default()
            };
            let result = self
                .transform
                .ProcessOutput(0, std::slice::from_mut(&mut output), &mut 0);
            drop(ManuallyDrop::into_inner(output.pEvents));
            let sample = ManuallyDrop::into_inner(output.pSample);
            match result {
                Ok(()) => sample
                    .map(Output::Sample)
                    .ok_or(MediaError::BadEncoderOutput),
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Output::Skipped),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let format = self.transform.GetOutputAvailableType(0, 0)?;
                    self.transform.SetOutputType(0, &format, 0)?;
                    Ok(Output::NewFormat)
                }
                Err(e) => Err(e.into()),
            }
        }
    }

    /// SPS and PPS as the output type gives them, for the encoders that leave
    /// them out of the images.
    fn sequence_header(&self) -> Result<Vec<u8>, MediaError> {
        // SAFETY: the vector has the size that the type reports.
        unsafe {
            let format = self.transform.GetOutputCurrentType(0)?;
            let mut header = vec![0; format.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER)? as usize];
            format.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut header, None)?;
            Ok(header)
        }
    }
}

/// How the images reach the encoder.
enum Input {
    Video(Events),
    System(System),
}

/// What the software encoder needs besides itself.
struct System {
    readback: Readback,
    pace: Pace,
    /// The quantizer of the image being encoded.
    qp: u32,
}

/// Opens one of the two. The error is why it is not that of the hardware,
/// although it was the preferred one.
fn open_preferred<T>(
    prefer: EncoderKind,
    hardware: impl FnOnce() -> Result<T, MediaError>,
    software: impl FnOnce() -> Result<T, MediaError>,
) -> Result<(T, Option<MediaError>), MediaError> {
    let refusal = match prefer {
        EncoderKind::Hardware => match hardware() {
            Ok(opened) => return Ok((opened, None)),
            Err(e) => Some(e),
        },
        EncoderKind::Software => None,
    };
    Ok((software()?, refusal))
}

/// Finds an encoder of the graphics card that owns the images.
fn open_hardware(gpu: &Gpu, cfg: &EncoderConfig) -> Result<(Mft, Input), MediaError> {
    let mut error = windows::core::Error::from(MF_E_NOT_FOUND).into();
    for activate in hardware_encoders(gpu)? {
        match activate_hardware(gpu, cfg, activate) {
            Ok(opened) => return Ok(opened),
            Err(e) => error = e,
        }
    }
    Err(error)
}

fn hardware_encoders(gpu: &Gpu) -> Result<Vec<IMFActivate>, MediaError> {
    let kind = |subtype| MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let mut adapter = [0; 8];
    adapter[..4].copy_from_slice(&gpu.adapter.LowPart.to_ne_bytes());
    adapter[4..].copy_from_slice(&gpu.adapter.HighPart.to_ne_bytes());
    let (mut list, mut count) = (std::ptr::null_mut(), 0);
    // SAFETY: Windows returns an array of `count` owned interfaces. Each one is
    // moved out once before the array itself is freed.
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1)?;
        let attributes = attributes.expect("set on success");
        attributes.SetBlob(&MFT_ENUM_ADAPTER_LUID, &adapter)?;
        MFTEnum2(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&kind(MFVideoFormat_NV12)),
            Some(&kind(MFVideoFormat_H264)),
            &attributes,
            &mut list,
            &mut count,
        )?;
        let found = (0..count as usize)
            .filter_map(|i| list.add(i).read())
            .collect();
        CoTaskMemFree(Some(list.cast()));
        Ok(found)
    }
}

fn activate_hardware(
    gpu: &Gpu,
    cfg: &EncoderConfig,
    activate: IMFActivate,
) -> Result<(Mft, Input), MediaError> {
    let activate = Activated(activate);
    // SAFETY: every argument is a live interface or outlives its call. The
    // encoder takes its own reference to the device manager.
    unsafe {
        let transform: IMFTransform = activate.0.ActivateObject()?;
        // Hardware encoders are asynchronous, and refuse to work until the
        // caller says that it knows.
        transform
            .GetAttributes()?
            .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
        let (mut token, mut manager) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.expect("set on success");
        manager.ResetDevice(&gpu.device, token)?;
        transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
        let mft = Mft {
            codec: transform.cast()?,
            transform,
            _activated: Some(activate),
        };
        mft.configure(cfg, eAVEncCommonRateControlMode_CBR)?;
        let events = Events {
            generator: mft.transform.cast()?,
            pending: VecDeque::new(),
        };
        Ok((mft, Input::Video(events)))
    }
}

fn open_software(gpu: &Gpu, cfg: &EncoderConfig) -> Result<(Mft, Input), MediaError> {
    // SAFETY: `Runtime` keeps COM running.
    let transform: IMFTransform =
        unsafe { CoCreateInstance(&CMSH264EncoderMFT, None, CLSCTX_INPROC_SERVER) }?;
    let mft = Mft {
        codec: transform.cast()?,
        transform,
        _activated: None,
    };
    // It can also keep to a bitrate, but badly: its first keyframe always takes
    // the same bytes, no limit changes that, and after a few large images it may
    // go on at tens of Mbps with 2 asked for. So `Pace` does it.
    mft.configure(cfg, eAVEncCommonRateControlMode_Quality)?;
    let system = System {
        readback: Readback::new(gpu, cfg)?,
        pace: Pace::new((cfg.width * cfg.height) as usize),
        qp: rate::SHARPEST,
    };
    Ok((mft, Input::System(system)))
}

fn video_type(cfg: &EncoderConfig, subtype: &GUID) -> Result<IMFMediaType, MediaError> {
    let pair = |high: u32, low: u32| u64::from(high) << 32 | u64::from(low);
    // SAFETY: the identifiers outlive the calls.
    unsafe {
        let format = MFCreateMediaType()?;
        format.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        format.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        format.SetUINT64(&MF_MT_FRAME_SIZE, pair(cfg.width, cfg.height))?;
        format.SetUINT64(&MF_MT_FRAME_RATE, pair(cfg.fps, 1))?;
        format.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        format.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        // The colours that `Converter` produces.
        format.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        format.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        format.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        format.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(format)
    }
}

/// What an asynchronous encoder says, in order.
struct Events {
    generator: IMFMediaEventGenerator,
    /// Received while waiting for something else.
    pending: VecDeque<MF_EVENT_TYPE>,
}

impl Events {
    fn wait(&mut self, wanted: MF_EVENT_TYPE, deadline: Instant) -> Result<(), MediaError> {
        poll_until(deadline, || {
            while let Some(event) = self.receive()? {
                if [METransformNeedInput, METransformHaveOutput].contains(&event) {
                    self.pending.push_back(event);
                }
            }
            let found = self.pending.iter().position(|e| *e == wanted);
            Ok(found.and_then(|i| self.pending.remove(i)).map(|_| ()))
        })
    }

    fn receive(&self) -> Result<Option<MF_EVENT_TYPE>, MediaError> {
        // SAFETY: no pointers involved.
        unsafe {
            match self.generator.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                Ok(event) => {
                    event.GetStatus()?.ok()?;
                    Ok(Some(MF_EVENT_TYPE(event.GetType()? as i32)))
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => Ok(None),
                Err(e) => Err(e.into()),
            }
        }
    }
}

/// Calls `poll` until it returns something or the deadline passes.
fn poll_until<T>(
    deadline: Instant,
    mut poll: impl FnMut() -> Result<Option<T>, MediaError>,
) -> Result<T, MediaError> {
    loop {
        if let Some(value) = poll()? {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err(MediaError::EncoderStalled);
        }
        thread::sleep(POLL);
    }
}

/// Lends the texture to the encoder without copying it.
fn video_buffer(texture: &ID3D11Texture2D) -> Result<IMFMediaBuffer, MediaError> {
    // SAFETY: the buffer keeps its own reference to the texture.
    unsafe {
        let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false)?;
        // It starts at zero, which some encoders take for an empty image.
        buffer.SetCurrentLength(buffer.GetMaxLength()?)?;
        Ok(buffer)
    }
}

/// Copies images to system memory, where the software encoder needs them.
struct Readback {
    gpu: Gpu,
    staging: ID3D11Texture2D,
    width: usize,
    /// Of both planes.
    rows: usize,
    /// Some rows of the brightness of the last image.
    last_rows: Vec<u8>,
    /// The same of the one that `changed` compared.
    compared_rows: Vec<u8>,
}

/// One of every so many rows is compared with the previous image.
const COMPARED_ROWS: usize = 8;

impl Readback {
    fn new(gpu: &Gpu, cfg: &EncoderConfig) -> Result<Self, MediaError> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: cfg.width,
            Height: cfg.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut staging = None;
        // SAFETY: `desc` and `staging` outlive the call.
        unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut staging)) }?;
        Ok(Self {
            gpu: gpu.clone(),
            staging: staging.expect("set on success"),
            width: cfg.width as usize,
            rows: cfg.height as usize * 3 / 2,
            last_rows: Vec::new(),
            compared_rows: Vec::new(),
        })
    }

    fn buffer(
        &mut self,
        texture: &ID3D11Texture2D,
        deadline: Instant,
    ) -> Result<IMFMediaBuffer, MediaError> {
        let context = &self.gpu.context;
        let len = self.width * self.rows;
        // SAFETY: the caller checked that `texture` has the size and format of
        // `staging`. The mapped memory has `rows` rows of `RowPitch` bytes, the
        // buffer has `len`, and both are let go of after copying.
        unsafe {
            let buffer = MFCreateMemoryBuffer(len as u32)?;
            let mut to = std::ptr::null_mut();
            buffer.Lock(&mut to, None, None)?;
            context.CopyResource(&self.staging, texture);
            context.Flush();
            // Windows could do the waiting, but without a limit and holding the
            // lock of the device, which would stop the capture.
            let mapped = poll_until(deadline, || {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                let flags = D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32;
                match context.Map(&self.staging, 0, D3D11_MAP_READ, flags, Some(&mut mapped)) {
                    Ok(()) => Ok(Some(mapped)),
                    Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => Ok(None),
                    Err(e) => Err(e.into()),
                }
            })?;
            let from = mapped.pData.cast::<u8>();
            for row in 0..self.rows {
                to.add(row * self.width)
                    .copy_from_nonoverlapping(from.add(row * mapped.RowPitch as usize), self.width);
            }
            context.Unmap(&self.staging, 0);
            self.last_rows.clear();
            for row in (0..self.rows * 2 / 3).step_by(COMPARED_ROWS) {
                let row = std::slice::from_raw_parts(to.add(row * self.width), self.width);
                self.last_rows.extend_from_slice(row);
            }
            buffer.Unlock()?;
            buffer.SetCurrentLength(len as u32)?;
            Ok(buffer)
        }
    }

    /// How much of the last image is different from that of the last call.
    fn changed(&mut self) -> f64 {
        let changed = difference(&self.last_rows, &self.compared_rows);
        self.compared_rows.clone_from(&self.last_rows);
        changed
    }
}

/// Share of the blocks of 16 pixels with a visible difference.
fn difference(a: &[u8], b: &[u8]) -> f64 {
    let blocks = a.chunks(16).zip(b.chunks(16));
    let count = blocks.len().max(1);
    let changed = blocks.filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 8));
    changed.count() as f64 / count as f64
}

fn sample_bytes(sample: &IMFSample) -> Result<Vec<u8>, MediaError> {
    // SAFETY: the locked memory has the length that Windows reports, and is
    // copied before it is unlocked.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut data, mut len) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut data, None, Some(&mut len))?;
        let bytes = std::slice::from_raw_parts(data, len as usize).to_vec();
        buffer.Unlock()?;
        Ok(bytes)
    }
}

/// Type and bytes of every NAL unit, start code included.
fn nal_units(annex_b: &[u8]) -> Vec<(u8, &[u8])> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 < annex_b.len() {
        if annex_b[i..i + 3] == [0, 0, 1] {
            // The start code may have one more zero.
            let start = if i > 0 && annex_b[i - 1] == 0 {
                i - 1
            } else {
                i
            };
            starts.push((annex_b[i + 3] & 0x1f, start));
        }
        // No start code can go over a byte that is not zero, except at its end.
        i += if annex_b[i + 2] == 0 { 1 } else { 3 };
    }
    let ends = starts.iter().skip(1).map(|(_, start)| *start);
    let ends = ends.chain([annex_b.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|((kind, start), end)| (*kind, &annex_b[*start..end]))
        .collect()
}

/// The SPS and PPS among these units, if both are there.
fn parameter_sets(units: &[(u8, &[u8])]) -> Option<Vec<u8>> {
    let has = |wanted| units.iter().any(|(kind, _)| *kind == wanted);
    (has(NAL_SPS) && has(NAL_PPS)).then(|| {
        let sets = units.iter().filter(|u| matches!(u.0, NAL_SPS | NAL_PPS));
        sets.flat_map(|(_, bytes)| *bytes).copied().collect()
    })
}

/// Prepares an encoded image to be sent, and says whether it is a keyframe.
///
/// Every keyframe gets its SPS and PPS: `known` holds the last ones seen, and
/// `header` gives them if there are none. The filler that some encoders add to
/// reach the bitrate is removed.
fn finish(
    encoded: &[u8],
    known: &mut Option<Vec<u8>>,
    header: impl FnOnce() -> Result<Vec<u8>, MediaError>,
) -> Result<(Vec<u8>, bool), MediaError> {
    let mut units = nal_units(encoded);
    units.retain(|(kind, _)| *kind != NAL_FILLER);
    let keyframe = units.iter().any(|(kind, _)| *kind == NAL_IDR);
    let own = parameter_sets(&units);
    let bare = keyframe && own.is_none();
    if own.is_some() {
        *known = own;
    } else if bare && known.is_none() {
        *known = parameter_sets(&nal_units(&header()?));
    }
    if bare {
        let sets = known.as_deref().ok_or(MediaError::BadEncoderOutput)?;
        // They go first, except for the delimiter that opens an image.
        let at = usize::from(units[0].0 == NAL_DELIMITER);
        units.insert(at, (NAL_SPS, sets));
    }
    let units: Vec<&[u8]> = units.iter().map(|(_, bytes)| *bytes).collect();
    Ok((units.concat(), keyframe))
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

    use super::*;
    use crate::Converter;

    const DELIMITER: &[u8] = &[0, 0, 0, 1, 0x09, 0xf0];
    const SPS: &[u8] = &[0, 0, 0, 1, 0x67, 66, 0xc0];
    const PPS: &[u8] = &[0, 0, 1, 0x68, 0xce];
    const IDR: &[u8] = &[0, 0, 1, 0x65, 0x88, 0x84];
    const DELTA: &[u8] = &[0, 0, 0, 1, 0x41, 0x9a];
    const FILLER: &[u8] = &[0, 0, 1, 0x0c, 0xff, 0xff, 0x80];

    fn no_header() -> Result<Vec<u8>, MediaError> {
        panic!("not needed")
    }

    #[test]
    fn start_codes_are_found_anywhere() {
        for before in 0..7 {
            for zeros in 2..4 {
                let first = [&[0, 0, 1, 0x65][..], &vec![0xff; before]].concat();
                let second = [&vec![0; zeros][..], &[1, 0x41, 1, 0, 1, 0, 2]].concat();
                let both = [&first[..], &second].concat();
                let units = nal_units(&both);
                assert_eq!(units, [(NAL_IDR, &first[..]), (1, &second)]);
            }
        }
    }

    #[test]
    fn complete_images_are_left_as_they_are() {
        let mut known = None;
        let whole = [DELIMITER, SPS, PPS, IDR].concat();
        let result = finish(&whole, &mut known, no_header);
        assert_eq!(result, Ok((whole, true)));
        assert_eq!(known, Some([SPS, PPS].concat()));
        let result = finish(DELTA, &mut known, no_header);
        assert_eq!(result, Ok((DELTA.to_vec(), false)));
    }

    #[test]
    fn bare_keyframes_get_their_parameter_sets() {
        let mut known = None;
        let header = || Ok([SPS, PPS].concat());
        let result = finish(&[DELIMITER, IDR, IDR].concat(), &mut known, header);
        let whole = [DELIMITER, SPS, PPS, IDR, IDR].concat();
        assert_eq!(result, Ok((whole, true)));
        // From now on they are known.
        let result = finish(IDR, &mut known, no_header);
        assert_eq!(result, Ok(([SPS, PPS, IDR].concat(), true)));
    }

    #[test]
    fn a_keyframe_nobody_can_decode_is_an_error() {
        let result = finish(IDR, &mut None, || Ok(SPS.to_vec()));
        assert_eq!(result, Err(MediaError::BadEncoderOutput));
    }

    #[test]
    fn filler_is_not_sent() {
        let encoded = [DELIMITER, DELTA, FILLER].concat();
        let result = finish(&encoded, &mut None, no_header);
        assert_eq!(result, Ok(([DELIMITER, DELTA].concat(), false)));
    }

    #[test]
    fn difference_is_the_share_of_the_screen_that_changed() {
        let before = vec![200; 1600];
        let mut now = before.clone();
        assert_eq!(difference(&now, &before), 0.0);
        now[..400].fill(205);
        assert_eq!(difference(&now, &before), 0.0);
        // A thin letter in each block of a quarter.
        now[..400].iter_mut().step_by(16).for_each(|p| *p = 20);
        assert_eq!(difference(&now, &before), 0.25);
        // There is nothing before the first image.
        assert_eq!(difference(&now, &[]), 0.0);
    }

    #[test]
    fn sharp_images_are_fine_and_have_bytes_to_spare() {
        for (qp, bytes, sharp) in [
            (26, 1_000, true),
            (10, 10, true),
            (27, 10, false),
            (10, 1_001, false),
        ] {
            assert_eq!(Outcome { qp, bytes }.is_sharp(1_000), sharp);
        }
    }

    /// Encodes a keyframe of at most 100 bytes with these results, given as size
    /// and whether they are keyframes. Returns the size of the one chosen, and
    /// the quantizers used.
    fn chosen(results: &[Option<(usize, bool)>]) -> (Option<usize>, Vec<u32>) {
        let mut used = Vec::new();
        let encoded = smallest_keyframe(100, &mut 26, |qp, again| {
            assert_eq!(again, !used.is_empty());
            used.push(qp);
            Ok(results[used.len() - 1].map(|(bytes, keyframe)| Coded {
                frame: EncodedFrame {
                    annex_b: vec![0; bytes],
                    keyframe,
                    captured_at: Instant::now(),
                },
                outcome: Some(Outcome { qp, bytes }),
            }))
        });
        let size = encoded.ok().unwrap().map(|coded| {
            // What is said of it is how that very one came out.
            let bytes = coded.frame.annex_b.len();
            assert_eq!(coded.outcome.map(|outcome| outcome.bytes), Some(bytes));
            bytes
        });
        (size, used)
    }

    #[test]
    fn keyframes_are_repeated_until_they_fit() {
        let key = |size| Some((size, true));
        assert_eq!(chosen(&[key(100)]), (Some(100), vec![26]));
        let (size, used) = chosen(&[key(400), key(150), key(90)]);
        assert_eq!((size, used), (Some(90), vec![26, 38, 42]));
        // The coarsest is as far as it goes.
        assert_eq!(chosen(&[key(9_000), key(200)]), (Some(200), vec![26, 51]));
        // An encoder that ignores the limit: its last one is what counts.
        assert_eq!(chosen(&[key(400), key(401)]).0, Some(401));
    }

    #[test]
    fn what_refers_to_a_discarded_keyframe_is_not_sent() {
        // Asked for a keyframe, it gave something else.
        assert_eq!(chosen(&[Some((400, false))]), (Some(400), vec![26]));
        assert_eq!(chosen(&[Some((400, true)), Some((50, false))]).0, Some(400));
        assert_eq!(chosen(&[Some((400, true)), None]).0, Some(400));
        assert_eq!(chosen(&[None]).0, None);
    }

    /// Times of images captured at these microseconds.
    fn sample_times(captured_at: &[u64]) -> Vec<i64> {
        let start = Instant::now();
        let mut clock = SampleClock::default();
        let at = |us: &u64| start + Duration::from_micros(*us);
        captured_at.iter().map(|us| clock.next(at(us))).collect()
    }

    #[test]
    fn images_keep_their_real_times() {
        let times = sample_times(&[0, 16_667, 33_333, 5_000_000]);
        assert_eq!(times, [0, 166_670, 333_330, 50_000_000]);
    }

    #[test]
    fn rounded_times_are_matched_to_their_image_and_no_other() {
        // As far apart as at 60 Hz, together, 1 us apart, and going back.
        let mut captured_at: Vec<u64> = (0..500).map(|i| i * 16_667).collect();
        captured_at.extend([8_400_000; 500]);
        captured_at.extend((0..500).map(|i| 8_500_000 + i));
        captured_at.extend([8_000_000, 8_000_001]);
        let times = sample_times(&captured_at);
        // Down, to the nearest and up, both on the way in and on the way out.
        let roundings: [fn(f64) -> f64; 3] = [f64::floor, f64::round, f64::ceil];
        for (i, &sent) in times.iter().enumerate() {
            for into in roundings {
                for back in roundings {
                    let ticks = into(sent as f64 * 90_000.0 / 1e7);
                    let got = back(ticks * 1e7 / 90_000.0) as i64;
                    assert!(same_image(sent, got), "{sent} came back as {got}");
                    for other in [i.checked_sub(1), Some(i + 1)].into_iter().flatten() {
                        if let Some(&other) = times.get(other) {
                            assert!(!same_image(other, got), "{got} is not {other}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_silent_driver_is_an_error() {
        let started = Instant::now();
        let deadline = started + Duration::from_millis(20);
        let result = poll_until::<()>(deadline, || Ok(None));
        assert_eq!(result, Err(MediaError::EncoderStalled));
        assert!((20..500).contains(&started.elapsed().as_millis()));
    }

    fn converted(gpu: &Gpu, width: u32, height: u32) -> Frame {
        let format = DXGI_FORMAT_B8G8R8A8_UNORM;
        let texture = gpu.texture(width, height, format, D3D11_BIND_RENDER_TARGET);
        let blank = Frame {
            texture: texture.unwrap(),
            width,
            height,
            rotation: Rotation::None,
            captured_at: Instant::now(),
        };
        let mut converter = Converter::new(gpu).unwrap();
        converter.convert(&blank, width, height).unwrap()
    }

    const CONFIG: EncoderConfig = EncoderConfig {
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_bps: 4_000_000,
    };

    #[test]
    fn says_why_it_does_not_have_the_encoder_that_was_wanted() {
        use EncoderKind::{Hardware, Software};
        let refusal = || Err(MediaError::EncoderStalled);
        let opened = open_preferred(Hardware, || Ok(Hardware), || Ok(Software));
        assert_eq!(opened, Ok((Hardware, None)));
        let opened = open_preferred(Hardware, refusal, || Ok(Software));
        assert_eq!(opened, Ok((Software, Some(MediaError::EncoderStalled))));
        let opened = open_preferred(Software, || Ok(Hardware), || Ok(Software));
        assert_eq!(opened, Ok((Software, None)));
        // With neither of them it is the last one that counts.
        let nothing = open_preferred(Hardware, refusal, || Err(MediaError::InvalidSize));
        assert_eq!(nothing, Err(MediaError::InvalidSize));
    }

    #[test]
    #[ignore = "hardware"]
    fn falls_back_to_software() {
        let gpu = Gpu::primary().unwrap();
        let mut encoder = Encoder::create(&gpu, CONFIG, EncoderKind::Hardware, |_, _| {
            Err(MediaError::NoPrimaryMonitor)
        })
        .unwrap();
        assert_eq!(encoder.kind(), EncoderKind::Software);
        assert_eq!(encoder.why_software(), Some(&MediaError::NoPrimaryMonitor));
        for i in 0..10 {
            let frame = converted(&gpu, 1280, 720);
            let encoded = encoder.encode(&frame, false).unwrap().unwrap();
            assert_eq!(encoded.keyframe, i == 0);
        }
    }

    #[test]
    #[ignore = "hardware"]
    fn a_failed_encoder_stays_failed() {
        let gpu = Gpu::primary().unwrap();
        let mut encoder = Encoder::new(&gpu, CONFIG, EncoderKind::Hardware).unwrap();
        let Input::Video(events) = &mut encoder.input else {
            panic!("no hardware encoder");
        };
        // Swallow the request for the first image, as if it never came.
        let deadline = Instant::now() + PATIENCE;
        events.wait(METransformNeedInput, deadline).unwrap();
        events.pending.clear();
        let frame = converted(&gpu, 1280, 720);
        let started = Instant::now();
        let stalled = Some(MediaError::EncoderStalled);
        assert_eq!(encoder.encode(&frame, false).err(), stalled);
        assert!(started.elapsed() < PATIENCE * 2);
        let started = Instant::now();
        assert_eq!(encoder.encode(&frame, false).err(), stalled);
        assert!(started.elapsed() < PATIENCE / 2);
    }
}
