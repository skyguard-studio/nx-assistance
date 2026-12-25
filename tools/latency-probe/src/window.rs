//! The windows of the tool: small, without focus and closed on drop.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, GdiFlush, GetDC, GetPixel, ReleaseDC,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetSystemMetrics, MSG, PM_REMOVE,
    PeekMessageW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE, ShowWindow, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::w;

use crate::profile::Rgb;

const TARGET: RECT = RECT {
    left: 40,
    top: 40,
    right: 160,
    bottom: 160,
};
const MOVING: RECT = RECT {
    left: 180,
    top: 40,
    right: 580,
    bottom: 160,
};
/// Where the viewer goes, below the others.
pub const VIEWER: (i32, i32) = (40, 180);

/// Centre of the target over the primary monitor, `0..=65535` on each axis.
pub fn target_centre() -> [u16; 2] {
    // SAFETY: no pointers involved.
    let size = unsafe { [GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)] };
    let centre = [
        (TARGET.left + TARGET.right) / 2,
        (TARGET.top + TARGET.bottom) / 2,
    ];
    [0, 1].map(|i| (centre[i] * 65535 / size[i]) as u16)
}

/// Colour that the monitor gets at a point.
pub fn screen_colour(x: i32, y: i32) -> Rgb {
    // SAFETY: the device context of the screen is released before returning.
    unsafe {
        let dc = GetDC(None);
        let [r, g, b, _] = GetPixel(dc, x, y).0.to_le_bytes();
        ReleaseDC(None, dc);
        [r, g, b]
    }
}

struct Window(HWND);

impl Window {
    fn open(area: RECT) -> windows::core::Result<Self> {
        // SAFETY: "STATIC" is a system class and every argument outlives the call.
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("latency-probe"),
                WS_POPUP,
                area.left,
                area.top,
                area.right - area.left,
                area.bottom - area.top,
                None,
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )?;
            let window = Self(hwnd);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            window.answer();
            Ok(window)
        }
    }

    /// Windows takes a program that ignores its messages for a hung one.
    fn answer(&self) {
        let mut msg = MSG::default();
        // SAFETY: the messages are for this thread, and `msg` outlives the calls.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
    }

    fn fill(&self, area: RECT, [r, g, b]: Rgb) {
        // SAFETY: the brush and the device context are released before returning.
        unsafe {
            let brush = CreateSolidBrush(COLORREF(u32::from_le_bytes([r, g, b, 0])));
            let dc = GetDC(Some(self.0));
            FillRect(dc, &area, brush);
            ReleaseDC(Some(self.0), dc);
            let _ = DeleteObject(brush.into());
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: created by this thread and destroyed once.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn size(area: RECT) -> RECT {
    RECT {
        left: 0,
        top: 0,
        right: area.right - area.left,
        bottom: area.bottom - area.top,
    }
}

/// The window that receives the clicks. It paints as soon as it is told to.
pub struct Target {
    colours: Option<mpsc::Sender<Rgb>>,
    thread: Option<JoinHandle<Vec<Instant>>>,
}

impl Target {
    pub fn open(first: Rgb) -> Self {
        let (colours, orders) = mpsc::channel();
        let thread = thread::spawn(move || {
            let window = Window::open(TARGET).expect("cannot open the window");
            let mut painted = Vec::new();
            window.fill(size(TARGET), first);
            loop {
                match orders.recv_timeout(Duration::from_millis(50)) {
                    Ok(colour) => {
                        window.fill(size(TARGET), colour);
                        // SAFETY: no arguments.
                        let _ = unsafe { GdiFlush() };
                        painted.push(Instant::now());
                    }
                    Err(RecvTimeoutError::Timeout) => window.answer(),
                    Err(RecvTimeoutError::Disconnected) => return painted,
                }
            }
        });
        Self {
            colours: Some(colours),
            thread: Some(thread),
        }
    }

    pub fn paint(&self, colour: Rgb) {
        if let Some(colours) = &self.colours {
            let _ = colours.send(colour);
        }
    }

    /// Closes it and returns when each colour was painted.
    pub fn close(mut self) -> Vec<Instant> {
        self.colours = None;
        let thread = self.thread.take().expect("closed only once");
        thread.join().unwrap_or_default()
    }
}

/// A window where something moves on every refresh of the monitor.
pub struct Moving {
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Moving {
    pub fn open() -> Self {
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        let thread = thread::spawn(move || {
            const BAR: i32 = 40;
            let window = Window::open(MOVING).expect("cannot open the window");
            let area = size(MOVING);
            for step in 0.. {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let left = step * 4 % (area.right - BAR);
                window.fill(area, [30, 30, 30]);
                let bar = RECT {
                    left,
                    right: left + BAR,
                    ..area
                };
                window.fill(bar, [240, 200, 40]);
                window.answer();
                // Waits for the next composition of the desktop.
                // SAFETY: no arguments.
                if unsafe { DwmFlush() }.is_err() {
                    thread::sleep(Duration::from_millis(16));
                }
            }
        });
        Self {
            stopping,
            thread: Some(thread),
        }
    }
}

impl Drop for Moving {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
