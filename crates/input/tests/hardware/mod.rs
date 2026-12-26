//! The real mouse and keyboard of this PC, over a window of the test.
//!
//! They only run if nobody has used the PC for a while. For a moment that window
//! covers the primary monitor and is the one in front. Nothing is injected
//! unless it is the one that gets it, and all stops as soon as somebody moves the
//! mouse or presses a key. At the end the pointer goes back to where it was, and
//! so does the window that was in front.

use std::cell::RefCell;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use nx_input::{InputSink, TrackedInput, WinInput};
use nx_protocol::InputEvent;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// Without anybody using the PC, before the first event of a run.
const QUIET: Duration = Duration::from_secs(5 * 60);
/// For what is injected to reach the window.
const PATIENCE: Duration = Duration::from_secs(2);

/// One at a time.
static RUN: Mutex<Run> = Mutex::new(Run {
    last: None,
    is_over: false,
});

/// All the tests that run together.
struct Run {
    /// When the last event was injected.
    last: Option<u32>,
    /// Somebody came to use the PC, so there will be no more events.
    is_over: bool,
}

impl Run {
    /// Fails if somebody is using the PC, and so does every test after that.
    fn check(&mut self) {
        self.look();
        assert!(!self.is_over, "somebody is using the PC");
    }

    fn look(&mut self) {
        // It also counts what is injected.
        let since = self.last.map(|last| last_input().wrapping_sub(last) as i32);
        self.is_over |= since.is_some_and(|since| since > 0);
    }
}

thread_local! {
    static HEARD: RefCell<Vec<Heard>> = const { RefCell::new(Vec::new()) };
}

/// A message of the mouse or the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Heard {
    message: u32,
    /// The key, or what the wheel turned, or which side button.
    what: i32,
    /// Where the pointer was, or the scancode with its prefix.
    place: (i32, i32),
}

/// It keeps them, so that Windows does nothing else with them.
extern "system" fn hear(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let (low, high) = (lparam.0 as i16, (lparam.0 >> 16) as i16);
    let (what, place) = match message {
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            (wparam.0 as i32, (i32::from(high) & 0x1ff, 0))
        }
        WM_MOUSEFIRST..=WM_MOUSELAST => (
            i32::from((wparam.0 >> 16) as i16),
            (i32::from(low), i32::from(high)),
        ),
        // SAFETY: the same arguments that Windows gave.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    };
    if message != WM_MOUSEMOVE {
        let heard = Heard {
            message,
            what,
            place,
        };
        HEARD.with_borrow_mut(|all| all.push(heard));
    }
    LRESULT(0)
}

fn last_input() -> u32 {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: the size is the one of the structure.
    assert!(unsafe { GetLastInputInfo(&mut info) }.as_bool());
    info.dwTime
}

fn now() -> u32 {
    // SAFETY: no pointers involved.
    unsafe { GetTickCount() }
}

fn pointer() -> (i32, i32) {
    let mut at = POINT::default();
    // SAFETY: the pointer is valid during the call.
    unsafe { GetCursorPos(&mut at) }.unwrap();
    (at.x, at.y)
}

/// The window of the test, with the mouse and the keyboard over it.
struct Desk {
    input: TrackedInput<WinInput>,
    window: HWND,
    size: (i32, i32),
    pointer_before: (i32, i32),
    /// Where the test has left it.
    pointer_left: (i32, i32),
    front_before: HWND,
    run: MutexGuard<'static, Run>,
}

impl Desk {
    fn new() -> Self {
        let mut run = RUN.lock().unwrap_or_else(PoisonError::into_inner);
        run.check();
        if run.last.is_none() {
            let quiet = Duration::from_millis(now().wrapping_sub(last_input()).into());
            assert!(quiet >= QUIET, "the PC was used {quiet:?} ago");
        }
        // SAFETY: every argument outlives the call that takes it, and the window
        // belongs to this thread, which destroys it.
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let module = GetModuleHandleW(None).unwrap().into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(hear),
                hInstance: module,
                lpszClassName: w!("nx-assistance-test"),
                ..Default::default()
            };
            // It fails if another test of this run has done it.
            RegisterClassW(&class);
            let size = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let pointer = pointer();
            let front_before = GetForegroundWindow();
            let window = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class.lpszClassName,
                w!("NX Assistance test"),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                size.0,
                size.1,
                None,
                None,
                Some(module),
                None,
            )
            .unwrap();
            let desk = Self {
                input: TrackedInput::new(WinInput::default()),
                window,
                size,
                pointer_before: pointer,
                pointer_left: pointer,
                front_before,
                run,
            };
            let _ = SetForegroundWindow(window);
            desk.until("the window is in front", || GetForegroundWindow() == window);
            desk
        }
    }

    /// Lets the window hear.
    fn listen(&self) {
        let mut message = MSG::default();
        // SAFETY: the message is valid during each call.
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            // SAFETY: the same.
            unsafe { DispatchMessageW(&message) };
        }
    }

    fn until(&self, what: &str, mut so: impl FnMut() -> bool) {
        let since = Instant::now();
        loop {
            self.listen();
            if so() {
                return;
            }
            assert!(since.elapsed() < PATIENCE, "never so: {what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Fails if somebody else would get it, or is using the PC.
    fn check(&mut self, event: InputEvent) {
        self.run.check();
        let gets_it = |(x, y)| {
            // SAFETY: no pointers involved.
            let window = unsafe { WindowFromPoint(POINT { x, y }) };
            window == self.window
        };
        // SAFETY: no pointers involved.
        let front = unsafe { GetForegroundWindow() } == self.window;
        assert!(front, "another window is in front");
        let ours = match event {
            InputEvent::MouseMove { x, y } => gets_it(self.pixel(x, y)),
            InputEvent::MouseButton { .. } | InputEvent::Wheel { .. } => gets_it(pointer()),
            InputEvent::Key { .. } | InputEvent::ReleaseAll => true,
        };
        assert!(ours, "another window would get it");
    }

    fn inject(&mut self, event: InputEvent) {
        self.check(event);
        let result = self.input.apply(&event);
        self.run.last = Some(now());
        self.pointer_left = pointer();
        assert_eq!(result, Ok(()), "{event:?}");
    }

    /// The one that a position means.
    fn pixel(&self, x: u16, y: u16) -> (i32, i32) {
        let over = |at: u16, side: i32| {
            let at = f64::from(at) / 65535.0 * f64::from(side - 1);
            at.round() as i32
        };
        (over(x, self.size.0), over(y, self.size.1))
    }

    /// Injects these, and gives the message of each one. It waits for it before
    /// the next: Windows joins those of a key that repeats, or of the wheel, if
    /// nobody has read them.
    fn heard_after(&mut self, events: &[InputEvent]) -> Vec<Heard> {
        let mut heard = Vec::new();
        for event in events {
            self.inject(*event);
            heard.extend(self.heard(1));
        }
        heard
    }

    fn heard(&self, amount: usize) -> Vec<Heard> {
        self.until("everything arrives", || {
            HEARD.with_borrow(|all| all.len() >= amount)
        });
        let heard = HEARD.take();
        assert_eq!(heard.len(), amount, "{heard:?}");
        heard
    }
}

/// Also if the test fails. Nothing here may panic.
impl Drop for Desk {
    fn drop(&mut self) {
        // Before it injects anything else, which would hide it.
        self.run.look();
        let _ = self.input.apply(&InputEvent::ReleaseAll);
        // SAFETY: this thread created the window, and destroys it once.
        unsafe {
            let mut at = POINT::default();
            let known = GetCursorPos(&mut at);
            // Otherwise somebody else has moved it.
            if known.is_ok() && (at.x, at.y) == self.pointer_left {
                let _ = SetCursorPos(self.pointer_before.0, self.pointer_before.1);
            }
            if GetForegroundWindow() == self.window {
                let _ = SetForegroundWindow(self.front_before);
            }
            let _ = DestroyWindow(self.window);
        }
        HEARD.take();
        // What Windows counts as an input of the test itself.
        self.run.last = self.run.last.map(|_| now());
    }
}

fn move_to(x: u16, y: u16) -> InputEvent {
    InputEvent::MouseMove { x, y }
}

fn button(button: u8, down: bool) -> InputEvent {
    InputEvent::MouseButton { button, down }
}

fn key(scancode: u16, extended: bool, down: bool) -> InputEvent {
    InputEvent::Key {
        scancode,
        extended,
        down,
    }
}

/// It injects nothing.
#[test]
fn a_run_is_over_for_good_once_somebody_uses_the_pc() {
    let mut run = Run {
        last: None,
        is_over: false,
    };
    for last in [None, Some(now().wrapping_add(60_000))] {
        run.last = last;
        run.look();
        assert!(!run.is_over);
    }
    run.last = Some(last_input().wrapping_sub(1));
    run.look();
    run.last = Some(now().wrapping_add(60_000));
    run.look();
    assert!(run.is_over);
}

const POSITIONS: [u16; 9] = [0, 35, 8_191, 21_845, 32_768, 43_690, 54_321, 65_500, 65_535];

/// With the scale that the primary monitor has now.
#[test]
#[ignore = "hardware"]
fn click_lands_with_scaling() {
    let mut desk = Desk::new();
    // SAFETY: no pointers involved.
    let scale = unsafe { GetDpiForWindow(desk.window) } * 100 / 96;
    println!("{:?} at {scale} %", desk.size);
    for x in POSITIONS {
        for y in POSITIONS {
            let events = [button(0, true), button(0, false)];
            desk.inject(move_to(x, y));
            let place = pointer();
            // The nearest one, and not only one next to it.
            assert_eq!(place, desk.pixel(x, y));
            let heard = desk.heard_after(&events).into_iter();
            let clicks: Vec<_> = heard.map(|heard| (heard.message, heard.place)).collect();
            assert_eq!(clicks, [(WM_LBUTTONDOWN, place), (WM_LBUTTONUP, place)]);
        }
    }
}

#[test]
#[ignore = "hardware"]
fn every_pixel_of_a_row_and_a_column_is_reached() {
    let mut desk = Desk::new();
    let told = |at: i32, side: i32| {
        let last = i64::from(side) - 1;
        ((i64::from(at) * 65535 + last / 2) / last) as u16
    };
    let (width, height) = desk.size;
    let mut times = Vec::new();
    let row = (0..width).map(|x| (x, height / 2));
    let column = (0..height).map(|y| (width / 2, y));
    for (x, y) in row.chain(column) {
        let since = Instant::now();
        desk.inject(move_to(told(x, width), told(y, height)));
        times.push(since.elapsed());
        assert_eq!(pointer(), (x, y));
        desk.listen();
    }
    times.sort();
    let (middle, last) = (times[times.len() / 2], times[times.len() - 1]);
    println!("a movement, checks of the test included: {middle:?}, at most {last:?}");
}

#[test]
#[ignore = "hardware"]
fn buttons_and_the_wheel_arrive_as_they_are() {
    let mut desk = Desk::new();
    desk.inject(move_to(32_768, 32_768));
    for (number, down, up, what) in [
        (0, WM_LBUTTONDOWN, WM_LBUTTONUP, 0),
        (1, WM_MBUTTONDOWN, WM_MBUTTONUP, 0),
        (2, WM_RBUTTONDOWN, WM_RBUTTONUP, 0),
        (3, WM_XBUTTONDOWN, WM_XBUTTONUP, 1),
        (4, WM_XBUTTONDOWN, WM_XBUTTONUP, 2),
    ] {
        let heard = desk.heard_after(&[button(number, true), button(number, false)]);
        let heard: Vec<_> = heard.iter().map(|h| (h.message, h.what)).collect();
        assert_eq!(heard, [(down, what), (up, what)], "button {number}");
    }
    let wheel = |dx, dy| InputEvent::Wheel { dx, dy };
    let heard = desk.heard_after(&[wheel(0, 120), wheel(0, -240), wheel(120, 0)]);
    let heard: Vec<_> = heard.iter().map(|h| (h.message, h.what)).collect();
    let expected = [
        (WM_MOUSEWHEEL, 120),
        (WM_MOUSEWHEEL, -240),
        (WM_MOUSEHWHEEL, 120),
    ];
    assert_eq!(heard, expected);
}

/// Letters, digits, arrows and modifiers, and never two modifiers together:
/// Windows gives a meaning to some.
#[test]
#[ignore = "hardware"]
fn keys_arrive_by_their_place_on_the_keyboard() {
    let mut desk = Desk::new();
    for (scancode, extended, expected) in [
        (0x1e, false, Some(VK_A)),
        (0x02, false, Some(VK_1)),
        (0x48, true, Some(VK_UP)),
        (0x4d, true, Some(VK_RIGHT)),
        (0x2a, false, Some(VK_SHIFT)),
        (0x1d, true, Some(VK_CONTROL)),
        // Where the ñ is on a Spanish keyboard: the layout decides.
        (0x27, false, None),
    ] {
        let events = [
            key(scancode, extended, true),
            key(scancode, extended, true),
            key(scancode, extended, false),
        ];
        let heard = desk.heard_after(&events);
        let messages: Vec<_> = heard.iter().map(|h| h.message).collect();
        assert_eq!(messages, [WM_KEYDOWN, WM_KEYDOWN, WM_KEYUP]);
        let place = i32::from(scancode) | if extended { 0x100 } else { 0 };
        for heard in heard {
            assert_eq!(heard.place.0, place);
            if let Some(expected) = expected {
                assert_eq!(heard.what, i32::from(expected.0));
            }
        }
    }
}

fn are_down(keys: &[VIRTUAL_KEY]) -> Vec<bool> {
    let is_down = |key: &VIRTUAL_KEY| {
        // SAFETY: no pointers involved.
        unsafe { GetAsyncKeyState(key.0.into()) < 0 }
    };
    keys.iter().map(is_down).collect()
}

#[test]
#[ignore = "hardware"]
fn everything_is_lifted_at_once_and_when_it_is_dropped() {
    let pressed = [VK_LCONTROL, VK_A, VK_LBUTTON];
    let mut desk = Desk::new();
    desk.inject(move_to(32_768, 32_768));
    for dropped in [false, true] {
        let events = [
            key(0x1d, false, true),
            key(0x1e, false, true),
            button(0, true),
        ];
        let heard = desk.heard_after(&events);
        let down: Vec<_> = heard.iter().map(|h| h.message).collect();
        assert_eq!(down, [WM_KEYDOWN, WM_KEYDOWN, WM_LBUTTONDOWN]);
        assert_eq!(are_down(&pressed), [true; 3]);
        if dropped {
            desk.check(InputEvent::ReleaseAll);
            desk.input = TrackedInput::new(WinInput::default());
            desk.run.last = Some(now());
        } else {
            desk.inject(InputEvent::ReleaseAll);
        }
        let up: Vec<_> = desk.heard(3).iter().map(|h| h.message).collect();
        assert_eq!(up, [WM_LBUTTONUP, WM_KEYUP, WM_KEYUP]);
        assert_eq!(are_down(&pressed), [false; 3]);
    }
}
