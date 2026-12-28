//! The window that says that a technician is connected. The technician may try
//! to hide it, so it is put back in sight whatever happened to it.
//!
//! Everything here belongs to the thread of the windows, and talks to Windows
//! directly: Tauri would give the window back the styles that it knows.

use std::sync::Mutex;

use tauri::WebviewWindow;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::Result;

/// In pixels of a screen at 100 %.
pub const SIZE: (i32, i32) = (320, 56);
/// From the top of the screen, where it appears.
const MARGIN: i32 = 8;

pub struct Notice {
    window: isize,
    /// Where the pointer has grabbed it, from its corner.
    grabbed: Mutex<Option<(i32, i32)>>,
}

impl Notice {
    /// It is hidden until `keep`.
    pub fn new(window: &WebviewWindow) -> tauri::Result<Self> {
        let notice = Self {
            window: window.hwnd()?.0 as isize,
            grabbed: Mutex::default(),
        };
        let hwnd = notice.hwnd();
        // SAFETY: plain calls about a window of this thread.
        unsafe {
            // Not in the taskbar nor in Alt+Tab, in every virtual desktop, and
            // never with the focus.
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
                | (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST).0 as isize;
            let style = style & !(WS_EX_APPWINDOW.0 as isize);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
        }
        if let Ok(area) = Area::now() {
            let x = area.work.left + (area.work.right - area.work.left - area.size.0) / 2;
            let _ = notice.put((x, area.work.top + MARGIN * area.size.1 / SIZE.1), false);
        }
        Ok(notice)
    }

    /// Puts it whole on the screen and on top of everything. `Some(false)` if
    /// it cannot, `None` if it is not in sight but may be later.
    pub fn keep(&self) -> Option<bool> {
        let hwnd = self.hwnd();
        // SAFETY: plain calls about a window of this thread.
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return Some(false);
            }
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_err()
                || self.put((rect.left, rect.top), true).is_err()
            {
                return Some(false);
            }
        }
        self.is_in_sight().then_some(true)
    }

    fn is_in_sight(&self) -> bool {
        let hwnd = self.hwnd();
        let mut cloaked = 0u32;
        // SAFETY: plain calls about a window of this thread, and `cloaked` is
        // as large as it says.
        unsafe {
            // It fails if there is nothing that could hide it that way.
            let _ = DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            );
            IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() && cloaked == 0
        }
    }

    pub fn hide(&self) {
        // SAFETY: a plain call, which fails if the window is gone.
        unsafe {
            let _ = ShowWindow(self.hwnd(), SW_HIDE);
        }
    }

    /// The person begins to move it.
    pub fn grab(&self) -> Result<()> {
        let mut rect = RECT::default();
        // SAFETY: a plain call.
        unsafe { GetWindowRect(self.hwnd(), &mut rect)? };
        let at = pointer()?;
        *self.grabbed.lock().unwrap() = Some((at.0 - rect.left, at.1 - rect.top));
        Ok(())
    }

    /// Takes it to where the pointer is now.
    pub fn drag(&self) -> Result<()> {
        let Some(grabbed) = *self.grabbed.lock().unwrap() else {
            return Ok(());
        };
        let at = pointer()?;
        self.put((at.0 - grabbed.0, at.1 - grabbed.1), false)
    }

    fn put(&self, corner: (i32, i32), show: bool) -> Result<()> {
        let area = Area::now()?;
        let (x, y) = area.within(corner);
        let mut flags = SWP_NOACTIVATE;
        if show {
            flags |= SWP_SHOWWINDOW;
        }
        let (width, height) = area.size;
        // It does nothing if all is as it should be.
        // SAFETY: a plain call.
        unsafe { SetWindowPos(self.hwnd(), Some(HWND_TOPMOST), x, y, width, height, flags) }
    }

    fn hwnd(&self) -> HWND {
        HWND(self.window as *mut _)
    }
}

/// Where it fits, in the pixels of the primary monitor.
#[derive(Debug, Clone, Copy)]
struct Area {
    work: RECT,
    size: (i32, i32),
}

impl Area {
    fn now() -> Result<Self> {
        let mut work = RECT::default();
        let (mut dpi, mut same) = (0, 0);
        // SAFETY: each pointer is of what the call expects.
        unsafe {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&raw mut work).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )?;
            let primary = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
            GetDpiForMonitor(primary, MDT_EFFECTIVE_DPI, &mut dpi, &mut same)?;
        }
        Ok(Self::of(work, dpi as i32))
    }

    fn of(work: RECT, dpi: i32) -> Self {
        Self {
            work,
            size: (SIZE.0 * dpi / 96, SIZE.1 * dpi / 96),
        }
    }

    /// The corner that is closest to that one with all of it inside.
    fn within(&self, (x, y): (i32, i32)) -> (i32, i32) {
        let fit = |at: i32, from: i32, to: i32, size: i32| at.min(to - size).max(from);
        (
            fit(x, self.work.left, self.work.right, self.size.0),
            fit(y, self.work.top, self.work.bottom, self.size.1),
        )
    }
}

fn pointer() -> Result<(i32, i32)> {
    let mut at = POINT::default();
    // SAFETY: a plain call.
    unsafe { GetCursorPos(&mut at)? };
    Ok((at.x, at.y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_never_leaves_the_work_area() {
        // The taskbar on the left, at 125 %.
        let work = RECT {
            left: 80,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let area = Area::of(work, 120);
        assert_eq!(area.size, (400, 70));
        assert_eq!(area.within((500, 300)), (500, 300));
        assert_eq!(area.within((-32_000, -32_000)), (80, 0));
        assert_eq!(area.within((5000, 5000)), (1520, 1010));
    }
}
