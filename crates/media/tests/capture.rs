//! These tests need a real monitor and GPU. Pixels are read back only to check
//! them in memory; they are never written anywhere.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use nx_media::{
    CaptureEvent, Capturer, Converter, Frame, Gpu, Places, Rotation, declare_dpi_awareness,
};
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
        if let CaptureEvent::Frame { frame, .. } = capturer.next(Duration::from_millis(50)).unwrap()
            && window_colour(&frame) == colour
        {
            return frame;
        }
    }
    panic!("no frame showed the test colour within a second");
}

fn solid_frame(gpu: &Gpu, width: u32, height: u32, colour: [u8; 3]) -> Frame {
    drawn_frame(gpu, width, height, |_, _| colour)
}

/// A frame made without capturing anything.
fn drawn_frame(
    gpu: &Gpu,
    width: u32,
    height: u32,
    colour_at: impl Fn(u32, u32) -> [u8; 3],
) -> Frame {
    let pixels: Vec<u8> = (0..width * height)
        .flat_map(|i| {
            let [r, g, b] = colour_at(i % width, i / width);
            [b, g, r, 255]
        })
        .collect();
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
        rotation: Rotation::None,
        captured_at: Instant::now(),
    }
}

fn assert_nv12_colour(frame: &Frame, colour: [u8; 3]) {
    // Corners included: a wrong size or scale leaves a border.
    assert_nv12_corners(frame, [colour; 4]);
    assert_nv12_pixel(frame, frame.width / 2, frame.height / 2, colour);
}

/// Top left, top right, bottom left and bottom right.
fn assert_nv12_corners(frame: &Frame, colours: [[u8; 3]; 4]) {
    let (right, bottom) = (frame.width - 1, frame.height - 1);
    let corners = [(0, 0), (right, 0), (0, bottom), (right, bottom)];
    for ((x, y), colour) in corners.into_iter().zip(colours) {
        assert_nv12_pixel(frame, x, y, colour);
    }
}

fn assert_nv12_pixel(frame: &Frame, x: u32, y: u32, expected: [u8; 3]) {
    let (bytes, pitch) = read_back(frame);
    let (x, y, h) = (x as usize, y as usize, frame.height as usize);
    let chroma = (h + y / 2) * pitch + x / 2 * 2;
    let got = [bytes[y * pitch + x], bytes[chroma], bytes[chroma + 1]];
    assert!(
        got.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 3),
        "at {x}, {y}: {got:?}, expected {expected:?}"
    );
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
        assert_eq!(gpu.monitor_size(), Ok(physical_size()));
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
        if let CaptureEvent::Frame { frame, .. } = capturer.next(Duration::from_millis(50)).unwrap()
        {
            assert_eq!(window_colour(&frame), RED);
            return;
        }
    }
    panic!("a still screen gave no frame");
}

/// It is what tells a film in a page from the page going by.
#[test]
#[ignore = "hardware"]
fn a_frame_tells_which_places_of_the_screen_changed() {
    let _screen = screen();
    let gpu = Gpu::primary().unwrap();
    let mut capturer = Capturer::new(&gpu).unwrap();
    let window = TestWindow::open();
    let side = |from: i32| from as u32..(from + TestWindow::SIDE) as u32;
    let (x, y) = (side(TestWindow::LEFT), side(TestWindow::TOP));
    let of_window = Places::touched(x, y, physical_size());
    let started = Instant::now();
    let mut least = Places::ALL;
    let mut seen = 0;
    for colour in [RED, BLUE].into_iter().cycle() {
        if started.elapsed() > 2 * SECOND {
            break;
        }
        window.paint(colour);
        // The first frames may be from before.
        let mut changes = Places::default();
        loop {
            assert!(started.elapsed() < 5 * SECOND, "{colour:?} is not seen");
            let event = capturer.next(Duration::from_millis(50)).unwrap();
            if let CaptureEvent::Frame { frame, changed } = event {
                changes = changes | changed;
                if window_colour(&frame) == colour {
                    break;
                }
            }
        }
        assert!(changes | of_window == changes);
        seen += 1;
        if changes.count() < least.count() {
            least = changes;
        }
    }
    println!("{seen} colours; {of_window:?} and at least {least:?}");
    // Something else may be moving on the screen, but not all the time.
    assert!(least == of_window);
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
    let (mut shapes, mut cursor) = (HashSet::new(), None);
    let mut last_seen = pointer();
    let mut still_since = Instant::now();
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(20) {
        match capturer.next(Duration::from_millis(20)).unwrap() {
            CaptureEvent::Cursor(ControlMessage::CursorShape {
                slot, w, h, rgba, ..
            }) => {
                assert!((1..=MAX_CURSOR_SIDE).contains(&w));
                assert!((1..=MAX_CURSOR_SIDE).contains(&h));
                assert_eq!(rgba.len(), usize::from(w) * usize::from(h) * 4);
                assert!(rgba.chunks(4).any(|p| p[3] != 0), "shape is invisible");
                shapes.insert(slot);
            }
            CaptureEvent::Cursor(ControlMessage::Cursor {
                x,
                y,
                visible,
                slot,
                ..
            }) => cursor = Some((x, y, visible, slot)),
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
        let (x, y, visible, slot) = cursor.expect("no cursor position");
        if !visible {
            eprintln!("the pointer is hidden: position not checked");
            return;
        }
        assert!(shapes.contains(&slot));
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
fn rotated_monitors_come_out_upright() {
    const R: [u8; 3] = [63, 102, 240];
    const G: [u8; 3] = [173, 42, 26];
    const B: [u8; 3] = [32, 240, 118];
    const W: [u8; 3] = [235, 128, 128];
    let gpu = Gpu::primary().unwrap();
    let mut converter = Converter::new(&gpu).unwrap();
    // As Windows gives it: red, green / blue, white.
    let panel = || {
        drawn_frame(&gpu, 640, 360, |x, y| match (x < 320, y < 180) {
            (true, true) => [255, 0, 0],
            (false, true) => [0, 255, 0],
            (true, false) => [0, 0, 255],
            (false, false) => [255, 255, 255],
        })
    };
    // One converter for all: rotation may change with the sizes unchanged.
    for (rotation, width, height, corners) in [
        (Rotation::None, 640, 360, [R, G, B, W]),
        (Rotation::Clockwise90, 360, 640, [B, R, W, G]),
        (Rotation::Clockwise270, 360, 640, [G, W, R, B]),
        (Rotation::Clockwise180, 640, 360, [W, B, G, R]),
        (Rotation::None, 640, 360, [R, G, B, W]),
    ] {
        let source = Frame {
            width,
            height,
            rotation,
            ..panel()
        };
        for (out_w, out_h) in [(width, height), (width / 2, height / 2)] {
            eprintln!("{rotation:?}, {out_w} x {out_h}");
            let out = converter.convert(&source, out_w, out_h).unwrap();
            assert_eq!((out.width, out.height), (out_w, out_h));
            assert_eq!(out.rotation, Rotation::None);
            assert_nv12_corners(&out, corners);
        }
    }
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
