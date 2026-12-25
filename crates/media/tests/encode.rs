//! These tests need the encoders of a real GPU and of Windows. Their images are
//! synthetic, and what they encode stays in memory.

use std::mem::ManuallyDrop;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nx_media::{
    Converter, EncodedFrame, Encoder, EncoderConfig, EncoderKind, Frame, Gpu, MediaError, Rotation,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::core::{Interface, w};

const KINDS: [EncoderKind; 2] = [EncoderKind::Hardware, EncoderKind::Software];
const HD: EncoderConfig = config(1280, 720);
const FULL_HD: EncoderConfig = config(1920, 1080);

const fn config(width: u32, height: u32) -> EncoderConfig {
    EncoderConfig {
        width,
        height,
        fps: 60,
        bitrate_bps: 8_000_000,
    }
}

/// The tests take turns, so that none slows down the ones that measure time.
fn primary_gpu() -> (MutexGuard<'static, ()>, Gpu) {
    static TURN: Mutex<()> = Mutex::new(());
    let guard = TURN.lock().unwrap_or_else(|e| e.into_inner());
    (guard, Gpu::primary().unwrap())
}

/// An encoder of exactly that kind, so that no test passes thanks to the other.
fn encoder(gpu: &Gpu, cfg: EncoderConfig, kind: EncoderKind) -> Encoder {
    let encoder = Encoder::new(gpu, cfg, kind).unwrap();
    assert_eq!(encoder.kind(), kind);
    encoder
}

fn texture(gpu: &Gpu, width: u32, height: u32, format: DXGI_FORMAT, data: &[u8]) -> Frame {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let pitch = match format {
        DXGI_FORMAT_NV12 => width,
        _ => width * 4,
    };
    let rows = match format {
        DXGI_FORMAT_NV12 => height * 3 / 2,
        _ => height,
    };
    assert_eq!(data.len(), (pitch * rows) as usize);
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: data.as_ptr().cast(),
        SysMemPitch: pitch,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    // SAFETY: the data has the size that the description needs.
    unsafe {
        gpu.device()
            .CreateTexture2D(&desc, Some(&data), Some(&mut texture))
    }
    .unwrap();
    Frame {
        texture: texture.unwrap(),
        width,
        height,
        rotation: Rotation::None,
        captured_at: Instant::now(),
    }
}

/// Four quadrants of different colours, given as Y, U and V.
type Picture = [[u8; 3]; 4];

/// Any two of these differ clearly in every quadrant.
const PICTURES: [Picture; 4] = [
    [
        [40, 90, 160],
        [90, 160, 90],
        [140, 128, 128],
        [190, 110, 150],
    ],
    [
        [90, 160, 90],
        [140, 128, 128],
        [190, 110, 150],
        [40, 90, 160],
    ],
    [
        [140, 128, 128],
        [190, 110, 150],
        [40, 90, 160],
        [90, 160, 90],
    ],
    [
        [190, 110, 150],
        [40, 90, 160],
        [90, 160, 90],
        [140, 128, 128],
    ],
];

fn picture(gpu: &Gpu, cfg: EncoderConfig, colours: Picture) -> Frame {
    let (w, h) = (cfg.width as usize, cfg.height as usize);
    let quadrant =
        |x: usize, y: usize| colours[usize::from(y >= h / 2) * 2 + usize::from(x >= w / 2)];
    let mut data = Vec::with_capacity(w * h * 3 / 2);
    for y in 0..h {
        data.extend((0..w).map(|x| quadrant(x, y)[0]));
    }
    for y in (0..h).step_by(2) {
        data.extend((0..w).map(|x| quadrant(x, y)[1 + x % 2]));
    }
    texture(gpu, cfg.width, cfg.height, DXGI_FORMAT_NV12, &data)
}

/// Something like a page of text, moved up by some rows. It repeats every 270.
fn page(gpu: &Gpu, cfg: EncoderConfig, scroll: u32) -> Frame {
    let ink = |x: u32, y: u32| {
        let hash = (x ^ y.wrapping_mul(0x9e37_79b9)).wrapping_mul(0x85eb_ca77);
        (hash ^ hash >> 15).wrapping_mul(0x2c1b_3c6d) >> 16
    };
    let (w, h) = (cfg.width, cfg.height);
    let mut data = vec![128; (w * h * 3 / 2) as usize];
    for (i, luma) in (0..w * h).zip(&mut data) {
        let (x, y) = (i % w, (i / w + scroll) % 270);
        // Letters of 7 x 12, made of strokes of 2 pixels.
        let written = x % 9 < 7 && y % 18 < 12 && ink(x / 2, y / 2) % 5 < 2;
        *luma = if written { 40 } else { 220 };
    }
    texture(gpu, w, h, DXGI_FORMAT_NV12, &data)
}

/// A screen full of small text, as Windows draws it: the hardest thing that
/// people often have on theirs. Also returns its brightness.
fn document(gpu: &Gpu, cfg: EncoderConfig) -> (Frame, Vec<u8>) {
    let (w, h) = (cfg.width as i32, cfg.height as i32);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            // Negative: the first row is the one at the top.
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut luma: Vec<u8>;
    // SAFETY: Windows gives `bits` room for the size above, and it is read
    // before releasing everything made here.
    unsafe {
        let dc = CreateCompatibleDC(None);
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old_bitmap = SelectObject(dc, bitmap.into());
        let font = CreateFontW(
            -13,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            w!("Segoe UI"),
        );
        let old_font = SelectObject(dc, font.into());
        let _ = PatBlt(dc, 0, 0, w, h, WHITENESS);
        let words = [
            "the",
            "client",
            "accepts",
            "and",
            "a",
            "technician",
            "sees",
            "his",
            "screen",
            "with",
            "120",
            "files",
            "of",
            "Windows",
            "(x86)",
            "until",
            "both",
            "finish;",
            "Settings",
            "or",
        ];
        for row in 0..h / 17 {
            let line: Vec<u16> = (0..60)
                .map(|n| words[((row * 31 + n * n * 7 + n) % 20) as usize])
                .collect::<Vec<_>>()
                .join(" ")
                .encode_utf16()
                .collect();
            let _ = TextOutW(dc, 8, row * 17, &line);
        }
        let _ = GdiFlush();
        let pixels = std::slice::from_raw_parts(bits.cast::<[u8; 4]>(), (w * h) as usize);
        // Shades of grey, within the limited range.
        luma = pixels
            .iter()
            .map(|p| 16 + (u32::from(p[1]) * 219 / 255) as u8)
            .collect();
        SelectObject(dc, old_font);
        SelectObject(dc, old_bitmap);
        let _ = DeleteObject(font.into());
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
    }
    luma.resize((w * h * 3 / 2) as usize, 128);
    let frame = texture(gpu, cfg.width, cfg.height, DXGI_FORMAT_NV12, &luma);
    luma.truncate((w * h) as usize);
    (frame, luma)
}

/// Pages that scroll without jumps when shown over and over.
fn scrolling(gpu: &Gpu, cfg: EncoderConfig) -> Vec<Frame> {
    (0..30).map(|i| page(gpu, cfg, i * 9)).collect()
}

/// A film full of noise in a window over a still page. It covers this share of
/// the screen, and has 16 images that are all different.
fn film(gpu: &Gpu, cfg: EncoderConfig, share: f64) -> Vec<Frame> {
    let grain = |x: u32, y: u32, n: u32| {
        let hash =
            x.wrapping_mul(0x466_f45d) ^ y.wrapping_mul(0x127_409f) ^ n.wrapping_mul(0x4f9_ffb7);
        let hash = (hash ^ hash >> 13).wrapping_mul(0x5bd1_e995);
        ((hash ^ hash >> 15) & 63) as u8
    };
    let (w, h) = (cfg.width, cfg.height);
    let part = |size: u32| (f64::from(size) * share.sqrt()) as u32;
    (0..16)
        .map(|n| {
            let mut data = vec![128; (w * h * 3 / 2) as usize];
            for (i, luma) in (0..w * h).zip(&mut data) {
                let (x, y) = (i % w, i / w);
                let inside = x < part(w) && y < part(h);
                *luma = if inside {
                    90 + grain(x / 6, y / 6, n)
                } else {
                    220
                };
            }
            texture(gpu, w, h, DXGI_FORMAT_NV12, &data)
        })
        .collect()
}

/// Plays a film for 10 s, with a new image every so many of the screen, and
/// returns the bits and the images per second of the last 5.
///
/// `gated` skips images like `VideoBudget`, in the transport: it lets through a
/// little more than the bitrate, and nothing while over 40 ms wait to be sent.
fn play(encoder: &mut Encoder, images: &[Frame], bps: u32, period: usize, gated: bool) -> [u32; 2] {
    let start = Instant::now();
    let rate = f64::from(bps) / 0.8 * 0.85;
    let (mut paid_at, mut bytes, mut count) = (0.0f64, 0, 0);
    for i in 0..600 {
        let time = i as f64 / 60.0;
        if gated && paid_at - 0.04 > time {
            continue;
        }
        let frame = at(
            &images[i / period % images.len()],
            start + Duration::from_secs_f64(time),
        );
        let encoded = encoder.encode(&frame, false).unwrap().unwrap();
        paid_at = paid_at.max(time) + encoded.annex_b.len() as f64 * 8.0 / rate;
        if i >= 300 {
            bytes += encoded.annex_b.len() as u32;
            count += 1;
        }
    }
    [bytes * 8 / 5, count / 5]
}

/// The same image, captured at another time.
fn at(frame: &Frame, captured_at: Instant) -> Frame {
    Frame {
        texture: frame.texture.clone(),
        captured_at,
        ..*frame
    }
}

/// The NAL units, without their start codes.
fn nals(annex_b: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<usize> = (0..annex_b.len().saturating_sub(2))
        .filter(|&i| annex_b[i..i + 3] == [0, 0, 1])
        .collect();
    assert!(
        matches!(annex_b, [0, 0, 1, ..] | [0, 0, 0, 1, ..]),
        "does not begin with a start code"
    );
    starts
        .iter()
        .enumerate()
        .map(|(n, &i)| &annex_b[i + 3..starts.get(n + 1).copied().unwrap_or(annex_b.len())])
        .collect()
}

fn nal_types(annex_b: &[u8]) -> Vec<u8> {
    nals(annex_b).iter().map(|nal| nal[0] & 0x1f).collect()
}

#[track_caller]
fn assert_keyframe(frame: &EncodedFrame) {
    assert!(frame.keyframe);
    let types = nal_types(&frame.annex_b);
    let position = |wanted| types.iter().position(|&t| t == wanted);
    let (sps, pps, idr) = (position(7), position(8), position(5));
    assert!(sps.is_some() && sps < pps && pps < idr, "{types:?}");
}

/// The decoder of Windows, to see what the other side would see.
struct Decoder {
    transform: IMFTransform,
    size: (usize, usize),
}

impl Decoder {
    fn new(cfg: EncoderConfig) -> Self {
        // Media Foundation and COM stay started until the test process ends.
        // SAFETY: plain values and interfaces that live through the calls.
        unsafe {
            CoIncrementMTAUsage().unwrap();
            MFStartup(MF_VERSION, MFSTARTUP_LITE).unwrap();
            let transform: IMFTransform =
                CoCreateInstance(&CMSH264DecoderMFT, None, CLSCTX_INPROC_SERVER).unwrap();
            let codec: ICodecAPI = transform.cast().unwrap();
            codec
                .SetValue(&CODECAPI_AVLowLatencyMode, &1u32.into())
                .unwrap();
            let input = MFCreateMediaType().unwrap();
            input
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .unwrap();
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).unwrap();
            transform.SetInputType(0, &input, 0).unwrap();
            let decoder = Self {
                transform,
                size: (cfg.width as usize, cfg.height as usize),
            };
            decoder.choose_output();
            decoder
        }
    }

    fn choose_output(&self) {
        // SAFETY: interfaces that live through the calls.
        unsafe {
            let output = self.transform.GetOutputAvailableType(0, 0).unwrap();
            assert_eq!(output.GetGUID(&MF_MT_SUBTYPE).unwrap(), MFVideoFormat_NV12);
            self.transform.SetOutputType(0, &output, 0).unwrap();
        }
    }

    fn decode(&self, frame: &EncodedFrame) -> Picture {
        self.quadrants(&self.show(frame))
    }

    /// Fails if the image needs any later one to be shown.
    fn show(&self, frame: &EncodedFrame) -> Shown {
        // SAFETY: every buffer is locked while it is used and has the length
        // that Media Foundation reports.
        unsafe {
            let buffer = MFCreateMemoryBuffer(frame.annex_b.len() as u32).unwrap();
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None).unwrap();
            data.copy_from_nonoverlapping(frame.annex_b.as_ptr(), frame.annex_b.len());
            buffer.Unlock().unwrap();
            buffer.SetCurrentLength(frame.annex_b.len() as u32).unwrap();
            let sample = MFCreateSample().unwrap();
            sample.AddBuffer(&buffer).unwrap();
            self.transform.ProcessInput(0, &sample, 0).unwrap();
            loop {
                let info = self.transform.GetOutputStreamInfo(0).unwrap();
                let sample = MFCreateSample().unwrap();
                sample
                    .AddBuffer(&MFCreateMemoryBuffer(info.cbSize).unwrap())
                    .unwrap();
                let mut output = [MFT_OUTPUT_DATA_BUFFER {
                    pSample: ManuallyDrop::new(Some(sample.clone())),
                    ..Default::default()
                }];
                let result = self.transform.ProcessOutput(0, &mut output, &mut 0);
                let [output] = &mut output;
                ManuallyDrop::drop(&mut output.pSample);
                ManuallyDrop::drop(&mut output.pEvents);
                match result {
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.choose_output(),
                    result => {
                        result.expect("the image cannot be shown yet");
                        return self.copy(&sample);
                    }
                }
            }
        }
    }

    fn copy(&self, sample: &IMFSample) -> Shown {
        // SAFETY: the buffer is locked while it is read and has the length that
        // Media Foundation reports.
        unsafe {
            let format = self.transform.GetOutputCurrentType(0).unwrap();
            // The decoded image may have padding at the right and the bottom.
            let size = format.GetUINT64(&MF_MT_FRAME_SIZE).unwrap();
            let rows = size as u32 as usize;
            let buffer = sample.ConvertToContiguousBuffer().unwrap();
            let (mut data, mut len) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut data, None, Some(&mut len)).unwrap();
            let bytes = std::slice::from_raw_parts(data, len as usize).to_vec();
            buffer.Unlock().unwrap();
            let pitch = bytes.len() / (rows * 3 / 2);
            assert!(pitch >= self.size.0 && rows >= self.size.1);
            Shown { bytes, pitch, rows }
        }
    }

    fn quadrants(&self, shown: &Shown) -> Picture {
        let (w, h) = self.size;
        let pixel = |x: usize, y: usize| {
            let chroma = (shown.rows + y / 2) * shown.pitch + x / 2 * 2;
            let bytes = &shown.bytes;
            [bytes[y * shown.pitch + x], bytes[chroma], bytes[chroma + 1]]
        };
        // Near the outer corners, where a wrong size or pitch shows.
        [
            pixel(8, 8),
            pixel(w - 8, 8),
            pixel(8, h - 8),
            pixel(w - 8, h - 8),
        ]
    }

    /// How close the brightness is to that of the original: the PSNR, in dB.
    fn likeness(&self, shown: &Shown, original: &[u8]) -> f64 {
        let (w, h) = self.size;
        let rows = shown.bytes.chunks(shown.pitch).zip(original.chunks(w));
        let error: f64 = rows
            .take(h)
            .flat_map(|(a, b)| a.iter().zip(b))
            .map(|(a, b)| f64::from(a.abs_diff(*b)).powi(2))
            .sum();
        10.0 * (255.0 * 255.0 / (error / (w * h) as f64)).log10()
    }
}

/// A decoded image, in NV12 and maybe with padding.
struct Shown {
    bytes: Vec<u8>,
    pitch: usize,
    rows: usize,
}

#[track_caller]
fn assert_picture(got: Picture, expected: Picture) {
    let close = got
        .iter()
        .flatten()
        .zip(expected.iter().flatten())
        .all(|(a, b)| a.abs_diff(*b) <= 10);
    assert!(close, "{got:?}, expected {expected:?}");
}

#[test]
#[ignore = "hardware"]
fn first_frame_is_keyframe_with_sps_pps() {
    let (_turn, gpu) = primary_gpu();
    for kind in KINDS {
        let mut encoder = encoder(&gpu, FULL_HD, kind);
        let frame = picture(&gpu, FULL_HD, PICTURES[0]);
        let encoded = encoder.encode(&frame, false).unwrap().unwrap();
        assert_keyframe(&encoded);
        let nals = nals(&encoded.annex_b);
        let sps = nals.iter().find(|nal| nal[0] & 0x1f == 7).unwrap();
        // Baseline with constraint_set1: Constrained Baseline, which has no
        // B-frames.
        assert_eq!(sps[1], 66, "{kind:?}");
        assert_eq!(sps[2] & 0x40, 0x40, "{kind:?}");
    }
}

#[test]
#[ignore = "hardware"]
fn no_frame_is_held_back() {
    let (_turn, gpu) = primary_gpu();
    // The last one is a common laptop size that is not a multiple of 16.
    for cfg in [HD, FULL_HD, config(1366, 768)] {
        let pictures = PICTURES.map(|p| picture(&gpu, cfg, p));
        for kind in KINDS {
            let mut encoder = encoder(&gpu, cfg, kind);
            let decoder = Decoder::new(cfg);
            for i in 0..60 {
                let frame = at(&pictures[i % 4], Instant::now());
                let encoded = encoder.encode(&frame, false).unwrap().unwrap();
                assert_eq!(encoded.captured_at, frame.captured_at);
                assert_eq!(encoded.keyframe, i == 0, "{kind:?}, image {i}");
                assert_picture(decoder.decode(&encoded), PICTURES[i % 4]);
            }
        }
    }
}

#[test]
#[ignore = "hardware"]
fn images_captured_at_the_same_time_are_all_encoded() {
    let (_turn, gpu) = primary_gpu();
    let pictures = PICTURES.map(|p| picture(&gpu, HD, p));
    let together = Instant::now();
    for kind in KINDS {
        let mut encoder = encoder(&gpu, HD, kind);
        let decoder = Decoder::new(HD);
        for i in 0..20 {
            let frame = at(&pictures[i % 4], together);
            let encoded = encoder.encode(&frame, false).unwrap().unwrap();
            assert_eq!(encoded.captured_at, together);
            assert_picture(decoder.decode(&encoded), PICTURES[i % 4]);
        }
    }
}

#[test]
#[ignore = "hardware"]
fn forced_keyframe_is_immediate() {
    let (_turn, gpu) = primary_gpu();
    let pictures = PICTURES.map(|p| picture(&gpu, HD, p));
    for kind in KINDS {
        let mut encoder = encoder(&gpu, HD, kind);
        for i in 0..40 {
            let forced = matches!(i, 7 | 8 | 30);
            let frame = at(&pictures[i % 4], Instant::now());
            let encoded = encoder.encode(&frame, forced).unwrap().unwrap();
            assert_eq!(encoded.keyframe, forced || i == 0, "{kind:?}, image {i}");
            if encoded.keyframe {
                assert_keyframe(&encoded);
                // Someone who joins here can see it without the previous ones.
                assert_picture(Decoder::new(HD).decode(&encoded), PICTURES[i % 4]);
            }
        }
    }
}

#[test]
#[ignore = "hardware"]
fn no_keyframe_comes_unasked() {
    let (_turn, gpu) = primary_gpu();
    let cfg = EncoderConfig {
        fps: 30,
        ..config(640, 360)
    };
    let pictures = PICTURES.map(|p| picture(&gpu, cfg, p));
    let start = Instant::now();
    for kind in KINDS {
        let mut encoder = encoder(&gpu, cfg, kind);
        // 28 s, with images less often than configured.
        let keyframes: Vec<u32> = (0..700)
            .filter(|&i| {
                let frame = at(
                    &pictures[i as usize % 4],
                    start + Duration::from_millis(40) * i,
                );
                let encoded = encoder.encode(&frame, false).unwrap().unwrap();
                encoded.keyframe
            })
            .collect();
        assert_eq!(keyframes, [0], "{kind:?}");
    }
}

#[test]
#[ignore = "hardware"]
fn bitrate_changes_while_running() {
    let (_turn, gpu) = primary_gpu();
    let images = film(&gpu, HD, 0.5);
    let start = Instant::now();
    for kind in KINDS {
        let cfg = EncoderConfig {
            bitrate_bps: 2_000_000,
            ..HD
        };
        let mut encoder = encoder(&gpu, cfg, kind);
        let mut n = 0;
        // Encodes three seconds and returns the bits per second of the last.
        let mut measure = |encoder: &mut Encoder| {
            let mut bytes = 0;
            for i in 0..180 {
                let time = start + Duration::from_secs(1) * n / 60;
                let frame = at(&images[n as usize % images.len()], time);
                n += 1;
                let encoded = encoder.encode(&frame, false).unwrap().unwrap();
                assert_eq!(encoded.keyframe, n == 1);
                if i >= 120 {
                    bytes += encoded.annex_b.len();
                }
            }
            bytes * 8
        };
        let low = measure(&mut encoder);
        encoder.set_bitrate(8_000_000).unwrap();
        let high = measure(&mut encoder);
        encoder.set_bitrate(2_000_000).unwrap();
        let low_again = measure(&mut encoder);
        eprintln!("{kind:?}: {low} b/s at 2 Mb/s, {high} at 8, {low_again} at 2");
        // The film needs more than either.
        for (got, asked) in [(low, 2), (high, 8), (low_again, 2)] {
            let expected = asked * 750_000..=asked * 1_250_000;
            assert!(expected.contains(&got), "{kind:?}: {got} at {asked} Mb/s");
        }
        assert_eq!(
            encoder.set_bitrate(0),
            Err(MediaError::InvalidEncoderConfig)
        );
    }
}

/// The film may have fewer images than the screen, which is then still in
/// between.
#[test]
#[ignore = "hardware"]
fn a_film_keeps_to_the_bitrate() {
    let (_turn, gpu) = primary_gpu();
    let mut wrong = Vec::new();
    // On all the screen, 2 Mbps are too few for the software encoder.
    for (share, rates) in [(0.16, [2, 5]), (0.9, [5, 10])] {
        let images = film(&gpu, FULL_HD, share);
        for kind in KINDS {
            for mbps in rates {
                for period in 1..=4 {
                    let bps = mbps * 1_000_000;
                    let cfg = EncoderConfig {
                        bitrate_bps: bps,
                        ..FULL_HD
                    };
                    let play =
                        |gated| play(&mut encoder(&gpu, cfg, kind), &images, bps, period, gated);
                    let ([free, _], [_, fps]) = (play(false), play(true));
                    let case = format!("{kind:?}, {share}, {mbps} Mbps, 1 of every {period}");
                    eprintln!("{case}: {free} b/s, and {fps} fps if it has to wait");
                    if free > bps / 4 * 5 || fps < 30 {
                        wrong.push(case);
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Nothing newer can be seen while a keyframe is on its way.
#[test]
#[ignore = "hardware"]
fn keyframes_leave_in_a_quarter_of_a_second() {
    let (_turn, gpu) = primary_gpu();
    let scroll = scrolling(&gpu, FULL_HD);
    let (still, _) = document(&gpu, FULL_HD);
    let start = Instant::now();
    for kind in KINDS {
        for mbps in [1, 2, 3, 5, 10, 20] {
            let cfg = EncoderConfig {
                bitrate_bps: mbps * 1_000_000,
                ..FULL_HD
            };
            let mut encoder = encoder(&gpu, cfg, kind);
            // At the start, while it moves, and after being still for a while.
            let sizes: Vec<usize> = (0..300)
                .filter_map(|i| {
                    let image = if i < 150 {
                        &scroll[i as usize % 30]
                    } else {
                        &still
                    };
                    let frame = at(image, start + Duration::from_secs(1) * i / 60);
                    let forced = matches!(i, 100 | 250);
                    let encoded = encoder.encode(&frame, forced).unwrap().unwrap();
                    encoded.keyframe.then_some(encoded.annex_b.len())
                })
                .collect();
            let times: Vec<usize> = sizes.iter().map(|s| s * 8 / mbps as usize / 1000).collect();
            eprintln!("{kind:?}, {mbps} Mbps: {sizes:?} bytes, {times:?} ms");
            assert_eq!(sizes.len(), 3);
            // Below this not even the coarsest image of 1080p fits.
            let limit = if mbps >= 5 { 250 } else { 1100 / mbps as usize };
            assert!(times.iter().all(|&ms| ms <= limit), "{kind:?}: {times:?}");
        }
    }
}

/// The images after a coarse keyframe bring the details, also of a still screen.
#[test]
#[ignore = "hardware"]
fn text_gets_sharp_after_a_keyframe() {
    let (_turn, gpu) = primary_gpu();
    let (still, original) = document(&gpu, FULL_HD);
    let start = Instant::now();
    for kind in KINDS {
        for (mbps, wanted) in [(5, 24.0), (10, 32.0)] {
            let cfg = EncoderConfig {
                bitrate_bps: mbps * 1_000_000,
                ..FULL_HD
            };
            let mut encoder = encoder(&gpu, cfg, kind);
            let decoder = Decoder::new(FULL_HD);
            let likeness: Vec<f64> = (0..60)
                .map(|i| {
                    let frame = at(&still, start + Duration::from_secs(1) * i / 60);
                    let encoded = encoder.encode(&frame, false).unwrap().unwrap();
                    decoder.likeness(&decoder.show(&encoded), &original)
                })
                .collect();
            let [first, last] = [likeness[0], likeness[59]];
            eprintln!("{kind:?}, {mbps} Mbps: {first:.0} dB, after 1 s {last:.0}");
            assert!(first > 15.0 && last > wanted, "{kind:?}: {likeness:?}");
        }
    }
}

/// The encoder of Windows may ignore the bitrate for good once it is behind.
#[test]
#[ignore = "hardware"]
fn a_keyframe_while_scrolling_does_not_break_the_bitrate() {
    let (_turn, gpu) = primary_gpu();
    let images = scrolling(&gpu, FULL_HD);
    let start = Instant::now();
    for kind in KINDS {
        let cfg = EncoderConfig {
            bitrate_bps: 2_000_000,
            ..FULL_HD
        };
        let mut encoder = encoder(&gpu, cfg, kind);
        let mut bytes = 0;
        for i in 0..360 {
            let frame = at(
                &images[i as usize % 30],
                start + Duration::from_secs(1) * i / 60,
            );
            let encoded = encoder.encode(&frame, i == 60).unwrap().unwrap();
            if i >= 120 {
                bytes += encoded.annex_b.len();
            }
        }
        let bps = bytes * 8 / 4;
        eprintln!("{kind:?}: {bps} b/s at 2 Mb/s");
        assert!(bps < 3_000_000, "{kind:?}: {bps}");
    }
}

#[test]
#[ignore = "hardware"]
fn converted_images_keep_their_colours() {
    let (_turn, gpu) = primary_gpu();
    let mut converter = Converter::new(&gpu).unwrap();
    // As BGRA, and as BT.709 with limited range.
    let colours = [
        ([0, 0, 255, 255], [63, 102, 240]),
        ([255, 0, 0, 255], [32, 240, 118]),
    ];
    let images = colours.map(|(bgra, _)| {
        let data = bgra.repeat((HD.width * HD.height) as usize);
        texture(&gpu, HD.width, HD.height, DXGI_FORMAT_B8G8R8A8_UNORM, &data)
    });
    for kind in KINDS {
        let mut encoder = encoder(&gpu, HD, kind);
        let decoder = Decoder::new(HD);
        for i in 0..20 {
            // Encoded at once, while the GPU may still be converting it.
            let nv12 = converter.convert(&images[i % 2], HD.width, HD.height);
            let encoded = encoder.encode(&nv12.unwrap(), false).unwrap().unwrap();
            assert_picture(decoder.decode(&encoded), [colours[i % 2].1; 4]);
        }
    }
}

/// Such as the threads that have windows.
#[test]
#[ignore = "hardware"]
fn works_again_and_again_in_a_single_threaded_apartment() {
    let work = || {
        // SAFETY: undone at the end of the thread, with the encoders released.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
        let (_turn, gpu) = primary_gpu();
        let frame = picture(&gpu, HD, PICTURES[0]);
        for _ in 0..10 {
            for kind in KINDS {
                let mut encoder = encoder(&gpu, HD, kind);
                assert_keyframe(&encoder.encode(&frame, false).unwrap().unwrap());
            }
        }
        // SAFETY: undoes the call above.
        unsafe { CoUninitialize() };
    };
    std::thread::spawn(work).join().unwrap();
}

#[test]
#[ignore = "hardware"]
fn wrong_frames_are_a_clear_error() {
    let (_turn, gpu) = primary_gpu();
    let good = picture(&gpu, HD, PICTURES[0]);
    let small = picture(&gpu, config(640, 360), PICTURES[0]);
    let bgra = texture(
        &gpu,
        1280,
        720,
        DXGI_FORMAT_B8G8R8A8_UNORM,
        &[0; 1280 * 720 * 4],
    );
    let mut turned = at(&good, Instant::now());
    turned.rotation = Rotation::Clockwise180;
    let mut lying = at(&small, Instant::now());
    (lying.width, lying.height) = (1280, 720);
    for kind in KINDS {
        let mut encoder = encoder(&gpu, HD, kind);
        for bad in [&small, &bgra, &turned, &lying] {
            let result = encoder.encode(bad, false);
            assert!(matches!(result, Err(MediaError::WrongFrame)), "{kind:?}");
        }
        // They do not spoil the encoder.
        assert_keyframe(&encoder.encode(&good, false).unwrap().unwrap());
    }
}

#[test]
#[ignore = "hardware"]
fn invalid_configurations_are_rejected() {
    let (_turn, gpu) = primary_gpu();
    for (width, height) in [(0, 720), (1280, 0), (1281, 720), (1280, 721)] {
        let result = Encoder::new(&gpu, config(width, height), EncoderKind::Software);
        assert_eq!(result.err(), Some(MediaError::InvalidSize));
    }
    for cfg in [
        EncoderConfig { fps: 0, ..HD },
        EncoderConfig {
            bitrate_bps: 0,
            ..HD
        },
    ] {
        let result = Encoder::new(&gpu, cfg, EncoderKind::Software);
        assert_eq!(result.err(), Some(MediaError::InvalidEncoderConfig));
    }
}

/// Encodes 300 images at 60 per second, as in a session: a GPU that works
/// without pause runs at a higher clock. Returns p50 and p95.
fn latency(kind: EncoderKind) -> [Duration; 2] {
    let (_turn, gpu) = primary_gpu();
    let mut encoder = encoder(&gpu, FULL_HD, kind);
    let images = scrolling(&gpu, FULL_HD);
    let mut times: Vec<Duration> = (0..300)
        .map(|i| {
            let frame = at(&images[i % 30], Instant::now());
            encoder.encode(&frame, false).unwrap().unwrap();
            let time = frame.captured_at.elapsed();
            std::thread::sleep(Duration::from_micros(16_667).saturating_sub(time));
            time
        })
        .collect();
    times.sort();
    let result = [times[150], times[285]];
    eprintln!("{kind:?}: p50 {:?}, p95 {:?}", result[0], result[1]);
    result
}

/// Keeping up with 60 images per second is required; 12 ms is the target, which
/// is only reported. Both are for a release build. Run it alone:
/// `cargo test --release -p nx-media --test encode hardware_encode -- --ignored --nocapture`
#[test]
#[ignore = "hardware"]
fn hardware_encode_p95_under_one_frame_at_60_fps() {
    let [_, p95] = latency(EncoderKind::Hardware);
    let met = p95 < Duration::from_millis(12);
    eprintln!(
        "12 ms target for p95: {}",
        if met { "met" } else { "missed" }
    );
    if cfg!(debug_assertions) {
        eprintln!("the frame interval is not asserted in debug: use --release");
        return;
    }
    assert!(p95 < Duration::from_secs(1) / 60, "{p95:?}");
}

/// Only informative: the software encoder has no limit to meet.
#[test]
#[ignore = "hardware"]
fn software_encode_latency() {
    latency(EncoderKind::Software);
}
