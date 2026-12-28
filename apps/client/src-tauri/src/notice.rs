//! The window that says that a technician is connected. The technician may try
//! to hide it, so it is put back in sight whatever happened to it.
//!
//! Everything here belongs to the thread of the windows, and talks to Windows
//! directly: Tauri would give the window back the styles that it knows.
//!
//! The mouse is attended to here and not in the page. A click on a page takes
//! the focus, whatever its window says, and then what the technician types
//! would go to the notice. It also works if the page hangs.

use std::io;
use std::sync::Mutex;

use tauri::WebviewWindow;
use tracing::warn;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, OpenInputDesktop,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, ReleaseCapture, SetCapture};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::Result;

use crate::desk::Request;
use crate::front::Door;

/// In pixels of a screen at 100 %.
pub const SIZE: (i32, i32) = (320, 56);
/// From the right, what counts as the button. The same as in `style.css`.
const BUTTON: i32 = 104;
/// Around it, where it goes by itself.
const MARGIN: i32 = 8;

pub struct Notice {
    window: isize,
    door: Door,
    pressed: Mutex<Option<Pressed>>,
    cover: Mutex<Cover>,
}

/// The upper left one of the window, or of where it could be.
type Corner = (i32, i32);

/// What the button of the mouse has been pressed on.
#[derive(Clone, Copy)]
enum Pressed {
    Finish,
    /// The rest, to move it. Where, from its corner.
    Body(Corner),
}

/// Being on top of the windows that are always on top is not enough: Windows
/// has some that are above those whatever the rest do, such as the Task Manager
/// and the on-screen keyboard. All that is left is to go where they are not.
#[derive(Default)]
struct Cover {
    /// Looks in a row that have found it covered.
    looks: u32,
}

impl Cover {
    /// Whether the notice ends up in sight. `is_covered_at` takes it to a place
    /// and says whether it is covered there too.
    fn look(
        &mut self,
        is_covered: bool,
        places: &[Corner],
        is_covered_at: impl FnMut(Corner) -> bool,
    ) -> bool {
        self.looks = if is_covered { self.looks + 1 } else { 0 };
        // Once may be something that is passing by.
        let moves = self.looks > 1;
        if moves && !places.iter().copied().all(is_covered_at) {
            self.looks = 0;
        }
        self.looks == 0
    }
}

impl Notice {
    /// It is hidden until `keep`. There is one, for as long as the program.
    pub fn open(window: &WebviewWindow, door: &Door) -> tauri::Result<&'static Self> {
        let notice: &'static Self = Box::leak(Box::new(Self {
            window: window.hwnd()?.0 as isize,
            door: door.clone(),
            pressed: Mutex::default(),
            cover: Mutex::default(),
        }));
        let hwnd = notice.hwnd();
        // SAFETY: plain calls about a window of this thread. What `attend` gets
        // lives for ever.
        unsafe {
            // Not in the taskbar nor in Alt+Tab, in every virtual desktop, and
            // never with the focus.
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
                | (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST).0 as isize;
            let style = style & !(WS_EX_APPWINDOW.0 as isize);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
            // The mouse goes through a window that is disabled, to the one that
            // holds it.
            let page = GetWindow(hwnd, GW_CHILD).map_err(io::Error::from)?;
            let _ = EnableWindow(page, false);
            SetWindowSubclass(hwnd, Some(attend), 1, &raw const *notice as usize)
                .ok()
                .map_err(io::Error::from)?;
        }
        if let Ok(area) = Area::now() {
            let _ = notice.put(area.places()[0], false);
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
        }
        let mut rect = RECT::default();
        // SAFETY: a plain call.
        let here = unsafe { GetWindowRect(hwnd, &mut rect) }.map(|()| (rect.left, rect.top));
        let (Ok(here), Ok(area)) = (here, Area::now()) else {
            return Some(false);
        };
        if self.put(here, true).is_err() {
            return Some(false);
        }
        if another_desktop() {
            return Some(true);
        }
        if !self.is_shown() {
            return None;
        }
        let in_sight =
            self.cover
                .lock()
                .unwrap()
                .look(self.is_covered(), &area.places(), |place| {
                    self.put(place, true).is_err() || self.is_covered()
                });
        if !in_sight {
            let _ = self.put(here, true);
        }
        in_sight.then_some(true)
    }

    /// Whether Windows would draw it, if nothing covered it.
    fn is_shown(&self) -> bool {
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

    /// Whether another window is over its name, its middle or its button. Those
    /// that let clicks through do not count.
    fn is_covered(&self) -> bool {
        let mut rect = RECT::default();
        // SAFETY: a plain call.
        if unsafe { GetWindowRect(self.hwnd(), &mut rect) }.is_err() {
            return true;
        }
        let (width, y) = (rect.right - rect.left, (rect.top + rect.bottom) / 2);
        [2, 5, 9].into_iter().any(|tenths| {
            let x = rect.left + width * tenths / 10;
            // SAFETY: plain calls, which take any point and any window.
            unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) != self.hwnd() }
        })
    }

    pub fn hide(&self) {
        // SAFETY: a plain call, which fails if the window is gone.
        unsafe {
            let _ = ShowWindow(self.hwnd(), SW_HIDE);
        }
    }

    fn press(&self, x: i32) -> Result<()> {
        let mut rect = RECT::default();
        // SAFETY: a plain call.
        unsafe { GetWindowRect(self.hwnd(), &mut rect)? };
        let pressed = if self.is_button(x, rect) {
            Pressed::Finish
        } else {
            let at = pointer()?;
            Pressed::Body((at.0 - rect.left, at.1 - rect.top))
        };
        *self.pressed.lock().unwrap() = Some(pressed);
        // SAFETY: a plain call about a window of this thread.
        unsafe { SetCapture(self.hwnd()) };
        Ok(())
    }

    /// Takes it to where the pointer is now, if the person has grabbed it.
    fn drag(&self) -> Result<()> {
        let pressed = *self.pressed.lock().unwrap();
        let Some(Pressed::Body(grabbed)) = pressed else {
            return Ok(());
        };
        let at = pointer()?;
        self.put((at.0 - grabbed.0, at.1 - grabbed.1), false)
    }

    fn release(&self, x: i32) -> Result<()> {
        let pressed = self.pressed.lock().unwrap().take();
        // SAFETY: a plain call.
        unsafe { ReleaseCapture()? };
        let mut rect = RECT::default();
        // SAFETY: a plain call.
        unsafe { GetWindowRect(self.hwnd(), &mut rect)? };
        if matches!(pressed, Some(Pressed::Finish)) && self.is_button(x, rect) {
            self.door.ask(Request::Finish);
        }
        Ok(())
    }

    /// The whole height, so that it is easy to press.
    fn is_button(&self, x: i32, window: RECT) -> bool {
        let width = window.right - window.left;
        (width - BUTTON * width / SIZE.0..width).contains(&x)
    }

    fn put(&self, corner: Corner, show: bool) -> Result<()> {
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

/// What the mouse does to the window.
unsafe extern "system" fn attend(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    notice: usize,
) -> LRESULT {
    // SAFETY: it is the one that `open` left there for ever.
    let notice = unsafe { &*(notice as *const Notice) };
    let x = i32::from(lparam.0 as i16);
    let done = match message {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => notice.press(x),
        WM_MOUSEMOVE => notice.drag(),
        WM_LBUTTONUP => notice.release(x),
        WM_CAPTURECHANGED => {
            notice.pressed.lock().unwrap().take();
            Ok(())
        }
        // SAFETY: the same that came.
        _ => return unsafe { DefSubclassProc(window, message, wparam, lparam) },
    };
    if let Err(error) = done {
        warn!(%error, "the notice does not hear the mouse");
    }
    LRESULT(0)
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

    /// Where it can go, the first one to begin with: the middle of the top and
    /// of the bottom, and the four corners.
    fn places(&self) -> [Corner; 6] {
        let margin = MARGIN * self.size.1 / SIZE.1;
        let (left, top) = (self.work.left + margin, self.work.top + margin);
        let right = self.work.right - self.size.0 - margin;
        let bottom = self.work.bottom - self.size.1 - margin;
        let middle = (left + right) / 2;
        [
            (middle, top),
            (middle, bottom),
            (left, top),
            (right, top),
            (left, bottom),
            (right, bottom),
        ]
    }

    /// The corner that is closest to that one with all of it inside.
    fn within(&self, (x, y): Corner) -> Corner {
        let fit = |at: i32, from: i32, to: i32, size: i32| at.min(to - size).max(from);
        (
            fit(x, self.work.left, self.work.right, self.size.0),
            fit(y, self.work.top, self.work.bottom, self.size.1),
        )
    }
}

/// Whether the desktop in front is that of a UAC prompt or of the lock screen.
/// Nobody controls the PC there, and what covers the notice is not the
/// technician's doing.
fn another_desktop() -> bool {
    // SAFETY: plain calls, and the handle is closed once.
    unsafe {
        match OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) {
            Ok(desktop) => {
                let _ = CloseDesktop(desktop);
                false
            }
            Err(_) => true,
        }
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
        for place in area.places() {
            assert_eq!(area.within(place), place);
        }
    }

    #[test]
    fn it_leaves_a_place_where_it_is_covered() {
        let places = [(0, 0), (1, 0), (2, 0), (3, 0)];
        let mut cover = Cover::default();
        let mut at = None;
        // The first two are covered.
        let mut try_at = |place: Corner| {
            at = Some(place);
            place.0 < 2
        };
        assert!(cover.look(false, &places, &mut try_at));
        assert!(!cover.look(true, &places, &mut try_at), "only once");
        assert!(cover.look(true, &places, &mut try_at));
        assert_eq!(at, Some((2, 0)), "the first free one, and there it stays");

        // Not in a row.
        let nowhere = |_: Corner| -> bool { panic!("it moved") };
        assert!(!cover.look(true, &places, nowhere));
        assert!(cover.look(false, &places, nowhere));
        assert!(!cover.look(true, &places, nowhere));
    }

    /// The desk ends the session after 10 s of this.
    #[test]
    fn covered_everywhere_it_is_not_in_sight_until_a_place_is_free() {
        let places = [(0, 0), (1, 0)];
        let mut cover = Cover::default();
        for _ in 0..30 {
            assert!(!cover.look(true, &places, |_| true));
        }
        assert!(cover.look(true, &places, |place| place.0 == 0));
    }
}
