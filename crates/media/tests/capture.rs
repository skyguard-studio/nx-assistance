//! These tests need a real monitor and GPU. Pixels are read back only to check
//! them in memory; they are never written anywhere.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use nx_media::{CaptureEvent, Capturer, Converter, Frame, Gpu, declare_dpi_awareness};
use nx_protocol::{ControlMessage, MAX_CURSOR_SIDE};
use windows::Win32::Foundation::{COLORREF, HWND, POINT};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

const SECOND: Duration = Duration::from_secs(1);
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

/// The tests share one screen, so they take turns.
fn screen() -> MutexGuard<'static, ()> {
    static SCREEN: Mutex<()> = Mutex::new(());
    let guard = SCREEN.lock().unwrap_or_else(|e| e.into_inner());
    declare_dpi_awareness().unwrap();
    guard
}

/// A small borderless window that never takes the focus and closes on drop.
struct TestWindow(HWND);

impl TestWindow {
    const LEFT: i32 = 40;
    const TOP: i32 = 40;
    const SIDE: i32 = 120;

    fn open() -> Self {
        // SAFETY: "STATIC" is a system class and every argument outlives the call.
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("NX Assistance test"),
                WS_POPUP,
                Self::LEFT,
                Self::TOP,
                Self::SIDE,
                Self::SIDE,
                None,
                None,
                Some(GetModuleHandleW(None).unwrap().into()),
                None,
            )
            .unwrap();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            Self(hwnd)
        }
    }

    fn paint(&self, [r, g, b]: [u8; 3]) {
        // SAFETY: the window belongs to this thread; the brush and the device
        // context are released before returning.
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            let brush = CreateSolidBrush(COLORREF(u32::from_le_bytes([r, g, b, 0])));
            let dc = GetDC(Some(self.0));
            let mut area = Default::default();
            GetClientRect(self.0, &mut area).unwrap();
            assert_ne!(FillRect(dc, &area, brush), 0);
            ReleaseDC(Some(self.0), dc);
            let _ = DeleteObject(brush.into());
            let _ = GdiFlush();
        }
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        // SAFETY: created by this thread and destroyed once.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn physical_size() -> (u32, u32) {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `mode` carries its own size, as the call requires.
    assert!(unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool());
    (mode.dmPelsWidth, mode.dmPelsHeight)
}

/// Copies a frame to system memory. Returns the bytes and the row pitch.
fn read_back(frame: &Frame) -> (Vec<u8>, usize) {
    // SAFETY: the staging texture matches the frame's, and the mapped memory is
    // copied before it is unmapped.
    unsafe {
        let device = frame.texture.GetDevice().unwrap();
        let context = device.GetImmediateContext().unwrap();
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        frame.texture.GetDesc(&mut desc);
        assert_eq!((desc.Width, desc.Height), (frame.width, frame.height));
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut staging = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut staging))
            .unwrap();
        let staging = staging.unwrap();
        context.CopyResource(&staging, &frame.texture);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))
            .unwrap();
        let pitch = map.RowPitch as usize;
        let rows = match desc.Format {
            DXGI_FORMAT_NV12 => desc.Height as usize * 3 / 2,
            _ => desc.Height as usize,
        };
        let bytes = std::slice::from_raw_parts(map.pData.cast::<u8>(), pitch * rows).to_vec();
        context.Unmap(&staging, 0);
        (bytes, pitch)
    }
}

/// Colour at the centre of the test window.
fn window_colour(frame: &Frame) -> [u8; 3] {
    let (bytes, pitch) = read_back(frame);
    let x = (TestWindow::LEFT + TestWindow::SIDE / 2) as usize;
    let y = (TestWindow::TOP + TestWindow::SIDE / 2) as usize;
    let p = y * pitch + x * 4;
    [bytes[p + 2], bytes[p + 1], bytes[p]]
}

/// Paints the window until a frame shows that colour, for one second at most.
fn capture_colour(capturer: &mut Capturer, window: &TestWindow, colour: [u8; 3]) -> Frame {
    let started = Instant::now();
    while started.elapsed() < SECOND {
        window.paint(colour);
        if let CaptureEvent::Frame(frame) = capturer.next(Duration::from_millis(50)).unwrap()
            && window_colour(&frame) == colour
        {
            return frame;
        }
    }
    panic!("no frame showed the test colour within a second");
}

/// A frame of one colour, made without capturing anything.
fn solid_frame(gpu: &Gpu, width: u32, height: u32, [r, g, b]: [u8; 3]) -> Frame {
    let pixels = [b, g, r, 255].repeat((width * height) as usize);
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: width * 4,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    // SAFETY: `pixels` holds width * height BGRA pixels, as `data` declares.
    unsafe {
        gpu.device()
            .CreateTexture2D(&desc, Some(&data), Some(&mut texture))
    }
    .unwrap();
    Frame {
        texture: texture.unwrap(),
        width,
        height,
        captured_at: Instant::now(),
    }
}

fn assert_nv12_colour(frame: &Frame, [y, u, v]: [u8; 3]) {
    let (bytes, pitch) = read_back(frame);
    let (w, h) = (frame.width as usize, frame.height as usize);
    let near = |a: u8, b: u8| a.abs_diff(b) <= 3;
    // Corners included: a wrong size or scale leaves a border.
    for (row, col) in [(0, 0), (h / 2, w / 2), (h - 1, w - 1)] {
        let luma = bytes[row * pitch + col];
        let chroma = (h + row / 2) * pitch + col / 2 * 2;
        let got = [luma, bytes[chroma], bytes[chroma + 1]];
        assert!(
            near(got[0], y) && near(got[1], u) && near(got[2], v),
            "at row {row}, column {col}: {got:?}, expected {:?}",
            [y, u, v]
        );
    }
}

#[test]
#[ignore = "hardware"]
fn captures_primary_monitor() {
    let _screen = screen();
    let gpu = Gpu::primary().unwrap();
    let mut capturer = Capturer::new(&gpu).unwrap();
    let window = TestWindow::open();
    for colour in [RED, BLUE] {
        let before = Instant::now();
        let frame = capture_colour(&mut capturer, &window, colour);
        assert_eq!((frame.width, frame.height), physical_size());
        assert!(frame.captured_at >= before && frame.captured_at <= Instant::now());
    }
}

#[test]
#[ignore = "hardware"]
fn first_frame_does_not_wait_for_a_change() {
    let _screen = screen();
    let gpu = Gpu::primary().unwrap();
    let window = TestWindow::open();
    window.paint(RED);
    // Let the painting reach the screen before the capture starts.
    thread::sleep(Duration::from_millis(200));
    let mut capturer = Capturer::new(&gpu).unwrap();
    let started = Instant::now();
    while started.elapsed() < SECOND {
        if let CaptureEvent::Frame(frame) = capturer.next(Duration::from_millis(50)).unwrap() {
            assert_eq!(window_colour(&frame), RED);
            return;
        }
    }
    panic!("a still screen gave no frame");
}

#[test]
#[ignore = "hardware"]
fn frame_keeps_its_pixels_after_later_captures() {
    let _screen = screen();
    let gpu = Gpu::primary().unwrap();
    let mut capturer = Capturer::new(&gpu).unwrap();
    let window = TestWindow::open();
    let red = capture_colour(&mut capturer, &window, RED);
    let blue = capture_colour(&mut capturer, &window, BLUE);
    drop(capturer);
    assert_eq!(window_colour(&red), RED);
    assert_eq!(window_colour(&blue), BLUE);
}

#[test]
#[ignore = "hardware"]
fn cursor_matches_the_system_pointer() {
    let _screen = screen();
    let gpu = Gpu::primary().unwrap();
    let (width, height) = physical_size();
    let pointer = || {
        let mut p = POINT::default();
        // SAFETY: plain out parameter.
        unsafe { GetCursorPos(&mut p) }.unwrap();
        p
    };
    let mut capturer = Capturer::new(&gpu).unwrap();
    let (mut shape, mut cursor) = (None, None);
    let mut last_seen = pointer();
    let mut still_since = Instant::now();
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(20) {
        match capturer.next(Duration::from_millis(20)).unwrap() {
            CaptureEvent::Cursor(ControlMessage::CursorShape { id, w, h, rgba, .. }) => {
                assert!((1..=MAX_CURSOR_SIDE).contains(&w));
                assert!((1..=MAX_CURSOR_SIDE).contains(&h));
                assert_eq!(rgba.len(), usize::from(w) * usize::from(h) * 4);
                assert!(rgba.chunks(4).any(|p| p[3] != 0), "shape is invisible");
                shape = Some(id);
            }
            CaptureEvent::Cursor(ControlMessage::Cursor {
                x,
                y,
                visible,
                shape_id,
            }) => cursor = Some((x, y, visible, shape_id)),
            _ => {}
        }
        // Someone may be moving the mouse: compare once it has been still for
        // long enough to have received its last position.
        let now = pointer();
        if now != last_seen {
            last_seen = now;
            still_since = Instant::now();
        }
        if still_since.elapsed() < Duration::from_millis(200) {
            continue;
        }
        let (x, y, visible, shape_id) = cursor.expect("no cursor position");
        if !visible {
            eprintln!("the pointer is hidden: position not checked");
            return;
        }
        assert_eq!(Some(shape_id), shape);
        let px = f64::from(x) * f64::from(width - 1) / 65535.0;
        let py = f64::from(y) * f64::from(height - 1) / 65535.0;
        assert!(
            (px - f64::from(now.x)).abs() < 1.0 && (py - f64::from(now.y)).abs() < 1.0,
            "cursor at {px}, {py}; the system says {now:?}"
        );
        return;
    }
    panic!(
        "NOT CHECKED, THE MOUSE WAS IN USE: it did not stay still for 200 ms in 20 s. \
         This is not a wrong position; leave the mouse alone and run the test again."
    );
}

#[test]
#[ignore = "hardware"]
fn converts_to_even_nv12() {
    let gpu = Gpu::primary().unwrap();
    let mut converter = Converter::new(&gpu).unwrap();
    let source = solid_frame(&gpu, 1920, 1080, RED);
    let out = converter.convert(&source, 1365, 767).unwrap();
    assert_eq!((out.width, out.height), (1364, 766));
    assert_eq!(out.captured_at, source.captured_at);
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: plain out parameter.
    unsafe { out.texture.GetDesc(&mut desc) };
    assert_eq!(desc.Format, DXGI_FORMAT_NV12);
    // BT.709, limited range.
    assert_nv12_colour(&out, [63, 102, 240]);
}

#[test]
#[ignore = "hardware"]
fn converter_follows_size_changes() {
    let gpu = Gpu::primary().unwrap();
    let mut converter = Converter::new(&gpu).unwrap();
    let big = solid_frame(&gpu, 1920, 1080, [255, 255, 255]);
    let small = solid_frame(&gpu, 801, 601, BLUE);
    let first = converter.convert(&big, 1920, 1080).unwrap();
    let second = converter.convert(&small, 400, 300).unwrap();
    assert_nv12_colour(&first, [235, 128, 128]);
    assert_nv12_colour(&second, [32, 240, 118]);
    assert!(converter.convert(&big, 1, 1080).is_err());
}

#[test]
#[ignore = "hardware"]
fn frames_can_be_used_from_another_thread() {
    let _screen = screen();
    let gpu = Gpu::primary().unwrap();
    let mut capturer = Capturer::new(&gpu).unwrap();
    let window = TestWindow::open();
    let frame = capture_colour(&mut capturer, &window, RED);
    let mut converter = Converter::new(&gpu).unwrap();
    let worker = thread::spawn(move || {
        for _ in 0..100 {
            let out = converter.convert(&frame, frame.width, frame.height);
            assert_eq!(out.unwrap().width, frame.width & !1);
        }
        window_colour(&frame)
    });
    while !worker.is_finished() {
        window.paint(BLUE);
        capturer.next(Duration::from_millis(5)).unwrap();
    }
    assert_eq!(worker.join().unwrap(), RED);
}

#[test]
#[ignore = "hardware"]
fn waiting_for_a_change_leaves_the_gpu_free() {
    let _screen = screen();
    let gpu = Gpu::primary().unwrap();
    let mut capturer = Capturer::new(&gpu).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let waiting = thread::spawn({
        let stop = Arc::clone(&stop);
        move || {
            while !stop.load(Ordering::Relaxed) {
                capturer.next(Duration::from_millis(200)).unwrap();
            }
        }
    });
    let mut converter = Converter::new(&gpu).unwrap();
    let source = solid_frame(&gpu, 1280, 720, RED);
    let mut times: Vec<_> = (0..100)
        .map(|_| {
            let started = Instant::now();
            converter.convert(&source, 1280, 720).unwrap();
            let elapsed = started.elapsed();
            thread::sleep(Duration::from_millis(10));
            elapsed
        })
        .collect();
    stop.store(true, Ordering::Relaxed);
    waiting.join().unwrap();
    times.sort();
    assert!(
        times[94] < Duration::from_millis(8),
        "conversion took {:?} (p95) while the capture was waiting",
        times[94]
    );
}
