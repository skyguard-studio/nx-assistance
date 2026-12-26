//! Images to encode, and the decoder that shows how they arrive. Everything stays
//! in memory.

#![allow(dead_code, reason = "each test file uses a part of it")]

use std::mem::ManuallyDrop;
use std::time::Instant;

use nx_media::{EncodedFrame, EncoderConfig, Frame, Gpu, Rotation};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::core::{Interface, w};

pub fn texture(gpu: &Gpu, width: u32, height: u32, format: DXGI_FORMAT, data: &[u8]) -> Frame {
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

/// A screen full of small text, as Windows draws it: the hardest thing that
/// people often have on theirs. Rows of blue, green, red and nothing.
pub fn text(width: u32, height: u32) -> Vec<[u8; 4]> {
    let (w, h) = (width as i32, height as i32);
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
    let text;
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
        text = pixels.to_vec();
        SelectObject(dc, old_font);
        SelectObject(dc, old_bitmap);
        let _ = DeleteObject(font.into());
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
    }
    text
}

/// The brightness of shades of grey, within the limited range.
pub fn brightness(pixels: &[[u8; 4]]) -> Vec<u8> {
    let luma = |pixel: &[u8; 4]| 16 + (u32::from(pixel[1]) * 219 / 255) as u8;
    pixels.iter().map(luma).collect()
}

/// That text, ready to be encoded, and its brightness.
pub fn document(gpu: &Gpu, cfg: EncoderConfig) -> (Frame, Vec<u8>) {
    let luma = brightness(&text(cfg.width, cfg.height));
    let mut data = luma.clone();
    data.resize(luma.len() * 3 / 2, 128);
    let frame = texture(gpu, cfg.width, cfg.height, DXGI_FORMAT_NV12, &data);
    (frame, luma)
}

/// The same image, captured at another time.
pub fn at(frame: &Frame, captured_at: Instant) -> Frame {
    Frame {
        texture: frame.texture.clone(),
        captured_at,
        ..*frame
    }
}

/// Four quadrants of different colours, given as Y, U and V.
pub type Picture = [[u8; 3]; 4];

/// The decoder of Windows, to see what the other side would see.
pub struct Decoder {
    transform: IMFTransform,
    size: (usize, usize),
}

impl Decoder {
    pub fn new(cfg: EncoderConfig) -> Self {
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

    pub fn decode(&self, frame: &EncodedFrame) -> Picture {
        self.quadrants(&self.show(frame))
    }

    /// Fails if the image needs any later one to be shown.
    pub fn show(&self, frame: &EncodedFrame) -> Shown {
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

    pub fn quadrants(&self, shown: &Shown) -> Picture {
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
    pub fn likeness(&self, shown: &Shown, original: &[u8]) -> f64 {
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
pub struct Shown {
    pub bytes: Vec<u8>,
    pub pitch: usize,
    rows: usize,
}
