//! Nothing here is injected: the system is of the test, or it is only asked.

mod joined;

use std::cell::Cell;
use std::thread;

use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS, SetThreadDesktop,
};
use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;
use windows::core::{Error, w};

use super::*;

const MOVE: InputEvent = InputEvent::MouseMove { x: 0, y: 65535 };
const WHEEL: InputEvent = InputEvent::Wheel { dx: 0, dy: 120 };

fn button(button: u8, down: bool) -> InputEvent {
    InputEvent::MouseButton { button, down }
}

fn key_event(scancode: u16, extended: bool, down: bool) -> InputEvent {
    InputEvent::Key {
        scancode,
        extended,
        down,
    }
}

/// A Windows whose state the test decides.
struct Fake {
    swapped: Cell<bool>,
    shown: bool,
    above: Option<Target>,
    /// How many it takes from each call.
    takes: usize,
    calls: Vec<Vec<INPUT>>,
}

impl System for Fake {
    fn monitor_size(&self) -> (i32, i32) {
        (1920, 1080)
    }

    fn is_swapped(&self) -> bool {
        self.swapped.get()
    }

    fn is_desktop_shown(&self) -> bool {
        self.shown
    }

    fn is_above(&self, target: Target) -> bool {
        self.above == Some(target)
    }

    fn send(&mut self, inputs: &[INPUT]) -> usize {
        self.calls.push(inputs.to_vec());
        inputs.len().min(self.takes)
    }
}

fn injector() -> Injector<Fake> {
    Injector::new(Fake {
        swapped: Cell::new(false),
        shown: true,
        above: None,
        takes: usize::MAX,
        calls: Vec::new(),
    })
}

impl Injector<Fake> {
    /// How many inputs each call had, since the last time.
    fn calls(&mut self) -> Vec<usize> {
        self.system.calls.drain(..).map(|c| c.len()).collect()
    }

    /// The only input of the only call since the last time.
    fn sent(&mut self) -> INPUT {
        assert_eq!(self.system.calls.len(), 1);
        let call = self.system.calls.remove(0);
        assert_eq!(call.len(), 1);
        call[0]
    }

    fn sent_by_mouse(&mut self) -> (MOUSE_EVENT_FLAGS, i32) {
        let input = self.sent();
        assert_eq!(input.r#type, INPUT_MOUSE);
        // SAFETY: that is its type.
        let mouse = unsafe { input.Anonymous.mi };
        (mouse.dwFlags, mouse.mouseData as i32)
    }

    fn sent_by_keyboard(&mut self) -> KEYBDINPUT {
        let input = self.sent();
        assert_eq!(input.r#type, INPUT_KEYBOARD);
        // SAFETY: that is its type.
        unsafe { input.Anonymous.ki }
    }
}

/// Where Windows puts the pointer with that: the hardware tests check it.
fn pixel(sent: i32, side: i32) -> i32 {
    (i64::from(sent) * i64::from(side) / 65536) as i32
}

#[test]
fn every_pixel_can_be_reached_at_any_size() {
    for side in [
        1, 2, 3, 480, 720, 768, 1080, 1366, 1920, 2160, 3440, 7680, 16_384, 32_767,
    ] {
        let last = i64::from(side) - 1;
        for wanted in 0..side {
            // As the screen capture says it, and the technician sees it.
            let told = i64::from(wanted) * 65535 + last / 2;
            let told = told.checked_div(last).unwrap_or(0) as u16;
            assert_eq!(pixel(over(told, side), side), wanted, "of {side}");
        }
    }
}

#[test]
fn a_position_goes_to_the_nearest_pixel() {
    for side in [600, 1080, 1366, 1920, 3840] {
        for told in 0..=u16::MAX {
            let wanted = f64::from(told) * f64::from(side - 1) / 65535.0;
            let reached = pixel(over(told, side), side);
            let away = (f64::from(reached) - wanted).abs();
            assert!(away <= 0.5, "{away} pixels away, of {side}");
        }
    }
    // As Windows says it when it does not know.
    assert_eq!(over(u16::MAX, 0), over(0, 1));
}

#[test]
fn movements_are_over_the_primary_monitor() {
    let mut injector = injector();
    let event = InputEvent::MouseMove { x: 1000, y: 2000 };
    assert_eq!(injector.apply(&event), Ok(()));
    let input = injector.sent();
    // SAFETY: a movement is of the mouse.
    let mouse = unsafe { input.Anonymous.mi };
    // Not over all of them, for which there is another flag.
    assert_eq!(mouse.dwFlags, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE);
    // Each one along its side.
    assert_eq!((mouse.dx, mouse.dy), (over(1000, 1920), over(2000, 1080)));
    let other_side = (over(1000, 1080), over(2000, 1920));
    assert!(mouse.dx != other_side.0 && mouse.dy != other_side.1);
}

#[test]
fn the_wheel_turns_as_much_as_it_is_told() {
    let mut injector = injector();
    for amount in [120, -120, 7, i16::MIN] {
        let up = InputEvent::Wheel { dx: 0, dy: amount };
        assert_eq!(injector.apply(&up), Ok(()));
        let sent = injector.sent_by_mouse();
        assert_eq!(sent, (MOUSEEVENTF_WHEEL, amount.into()));
        let right = InputEvent::Wheel { dx: amount, dy: 0 };
        assert_eq!(injector.apply(&right), Ok(()));
        let sent = injector.sent_by_mouse();
        assert_eq!(sent, (MOUSEEVENTF_HWHEEL, amount.into()));
    }
    let both = InputEvent::Wheel { dx: 1, dy: 1 };
    assert_eq!(injector.apply(&both), Ok(()));
    assert_eq!(injector.calls(), [2]);
}

#[test]
fn each_button_is_the_one_of_the_browser() {
    let mut injector = injector();
    for (number, down, up, data) in [
        (0, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
        (1, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
        (2, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
        (3, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, 1),
        (4, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, 2),
    ] {
        assert_eq!(injector.apply(&button(number, true)), Ok(()));
        assert_eq!(injector.sent_by_mouse(), (down, data));
        assert_eq!(injector.apply(&button(number, false)), Ok(()));
        assert_eq!(injector.sent_by_mouse(), (up, data));
    }
}

/// Windows turns them around by itself, so for it to arrive as the main one it
/// has to be the other one here.
#[test]
fn the_main_button_is_the_main_one_for_the_left_handed() {
    let mut injector = injector();
    injector.system.swapped.set(true);
    for (number, down, up) in [
        (0, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        (1, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        (2, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        (3, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP),
    ] {
        assert_eq!(injector.apply(&button(number, true)), Ok(()));
        assert_eq!(injector.sent_by_mouse().0, down);
        assert_eq!(injector.apply(&button(number, false)), Ok(()));
        assert_eq!(injector.sent_by_mouse().0, up);
    }
}

/// The technician may be the one who changes it, with that very button.
#[test]
fn a_button_is_lifted_as_it_went_down() {
    let mut injector = injector();
    for swapped in [false, true] {
        injector.system.swapped.set(swapped);
        assert_eq!(injector.apply(&button(0, true)), Ok(()));
        let (down, _) = injector.sent_by_mouse();
        injector.system.swapped.set(!swapped);
        assert_eq!(injector.lift(&[button(0, false)]), []);
        let (up, _) = injector.sent_by_mouse();
        let expected = match down {
            MOUSEEVENTF_LEFTDOWN => MOUSEEVENTF_LEFTUP,
            _ => MOUSEEVENTF_RIGHTUP,
        };
        assert_eq!(up, expected);
    }
}

/// Whatever comes in between: it is the first press that is down.
#[test]
fn a_button_pressed_again_is_still_the_same_one() {
    let mut injector = injector();
    let mut sent = |system: &dyn Fn(&mut Fake), event| {
        system(&mut injector.system);
        let result = injector.apply(&event);
        (result, injector.sent_by_mouse().0)
    };
    let (press, lift) = (button(0, true), button(0, false));
    let first = sent(&|_| {}, press);
    assert_eq!(first, (Ok(()), MOUSEEVENTF_LEFTDOWN));
    let again = sent(&|fake| fake.swapped.set(true), press);
    assert_eq!(again, (Ok(()), MOUSEEVENTF_LEFTDOWN));
    // A release without effect changes nothing.
    let refusals: [&dyn Fn(&mut Fake); 2] = [&|fake| fake.above = Some(Target::Pointed), &|fake| {
        fake.takes = 0
    }];
    for refuses in refusals {
        assert_eq!(sent(refuses, lift), (REFUSED, MOUSEEVENTF_LEFTUP));
        let is_over = |fake: &mut Fake| (fake.above, fake.takes) = (None, usize::MAX);
        assert_eq!(sent(&is_over, press), (Ok(()), MOUSEEVENTF_LEFTDOWN));
    }
    let lifted = sent(&|_| {}, lift);
    assert_eq!(lifted, (Ok(()), MOUSEEVENTF_LEFTUP));
    // The next one is another press.
    let next = sent(&|_| {}, press);
    assert_eq!(next, (Ok(()), MOUSEEVENTF_RIGHTDOWN));
}

#[test]
fn a_button_that_does_not_exist_is_nothing() {
    let mut injector = injector();
    assert_eq!(injector.apply(&button(5, true)), Ok(()));
    assert_eq!(injector.calls(), [0]);
}

/// The key that this PC would hear, and whether it is up.
fn heard(sent: KEYBDINPUT) -> (VIRTUAL_KEY, bool) {
    let up = sent.dwFlags.contains(KEYEVENTF_KEYUP);
    if !sent.dwFlags.contains(KEYEVENTF_SCANCODE) {
        return (sent.wVk, up);
    }
    let prefix = match sent.dwFlags.contains(KEYEVENTF_EXTENDEDKEY) {
        true => 0xe000,
        false => 0,
    };
    // SAFETY: no pointers involved. It only looks at the layout.
    let key = unsafe { MapVirtualKeyW(prefix | u32::from(sent.wScan), MAPVK_VSC_TO_VK_EX) };
    (VIRTUAL_KEY(key as u16), up)
}

/// All these are the same in any layout. The code is the one that Windows gives
/// in its messages, and so do the browser and a keyboard hook.
#[test]
fn windows_hears_the_key_that_was_pressed() {
    for (scancode, extended, expected) in [
        (0x01, false, VK_ESCAPE),
        (0x1c, false, VK_RETURN),
        (0x1c, true, VK_RETURN),
        (0x1d, false, VK_LCONTROL),
        (0x1d, true, VK_RCONTROL),
        (0x2a, false, VK_LSHIFT),
        (0x36, false, VK_RSHIFT),
        (0x38, false, VK_LMENU),
        (0x38, true, VK_RMENU),
        (0x47, true, VK_HOME),
        (0x48, true, VK_UP),
        (0x53, true, VK_DELETE),
        (0x5b, true, VK_LWIN),
        (0x5d, true, VK_APPS),
        // Those with exceptions: the key of Pause is a code that no other one
        // has, and Windows calls NumLock extended although it is not.
        (0x37, true, VK_SNAPSHOT),
        (0x54, false, VK_SNAPSHOT),
        (0x45, true, VK_NUMLOCK),
        (0x45, false, VK_PAUSE),
        (0x46, false, VK_SCROLL),
        (0x46, true, VK_CANCEL),
    ] {
        for down in [true, false] {
            let mut injector = injector();
            let event = key_event(scancode, extended, down);
            assert_eq!(injector.apply(&event), Ok(()));
            let sent = injector.sent_by_keyboard();
            assert_eq!(sent.wScan, scancode);
            assert_eq!(heard(sent), (expected, !down), "{scancode:#x} {extended}");
        }
    }
}

#[test]
fn everything_is_lifted_in_one_call() {
    let mut injector = injector();
    let releases = [
        button(0, false),
        key_event(0x1e, false, false),
        key_event(0x1d, true, false),
    ];
    assert_eq!(injector.lift(&releases), []);
    assert_eq!(injector.calls(), [3]);
    assert!(!injector.still_refuses());
    // Those that Windows did not take are still down.
    injector.system.takes = 1;
    assert_eq!(injector.lift(&releases), releases[1..]);
}

const REFUSED: Result<(), InputError> = Err(InputError::Refused);

/// Only for the window that gets it.
#[test]
fn what_is_for_somebody_above_is_refused() {
    let (key_down, key_up) = (key_event(0x1e, false, true), key_event(0x1e, false, false));
    let (press, lift) = (button(0, true), button(0, false));
    for (above, refused, release, sent) in [
        (
            Target::Pointed,
            [press, WHEEL],
            lift,
            [MOVE, key_down, key_up],
        ),
        (
            Target::Front,
            [key_down, key_event(0x48, true, true)],
            key_up,
            [MOVE, press, lift],
        ),
    ] {
        let mut injector = injector();
        injector.system.above = Some(above);
        for event in refused {
            assert_eq!(injector.apply(&event), REFUSED, "{event:?} {above:?}");
            assert!(injector.calls().is_empty(), "Windows drops it in silence");
            assert!(injector.still_refuses());
        }
        // It may have been of use, and nobody knows.
        assert_eq!(injector.apply(&release), REFUSED);
        assert_eq!(injector.calls(), [1]);
        assert!(injector.still_refuses());
        for event in sent {
            assert_eq!(injector.apply(&event), Ok(()), "{event:?} {above:?}");
            assert_eq!(injector.calls(), [1]);
            // What has an effect elsewhere does not change what happens there.
            assert!(injector.still_refuses());
        }
        injector.system.above = None;
        assert!(!injector.still_refuses());
    }
}

#[test]
fn only_what_somebody_above_gets_is_still_down() {
    let releases = [button(0, false), key_event(0x1e, false, false)];
    for (above, left) in [(Target::Pointed, 0), (Target::Front, 1)] {
        let mut injector = injector();
        injector.system.above = Some(above);
        assert_eq!(injector.lift(&releases), [releases[left]]);
        assert_eq!(injector.calls(), [2]);
        assert!(injector.still_refuses());
        injector.system.above = None;
        assert!(!injector.still_refuses());
        assert_eq!(injector.lift(&releases), []);
    }
}

/// It is about what is still down, and not about an older refusal.
#[test]
fn what_was_not_taken_can_be_tried_again() {
    let mut injector = injector();
    injector.system.above = Some(Target::Front);
    assert_eq!(injector.apply(&key_event(0x1e, false, true)), REFUSED);
    injector.system.takes = 0;
    assert_eq!(injector.apply(&button(0, false)), REFUSED);
    assert!(!injector.still_refuses());
}

#[test]
fn another_desktop_refuses_everything_and_releases_are_sent() {
    let mut injector = injector();
    injector.system.shown = false;
    for event in [MOVE, WHEEL, button(0, true), key_event(0x1e, false, true)] {
        assert_eq!(injector.apply(&event), REFUSED, "{event:?}");
        assert!(injector.calls().is_empty());
        assert!(injector.still_refuses());
    }
    injector.system.shown = true;
    assert!(!injector.still_refuses());
    injector.system.shown = false;
    let releases = [button(0, false), key_event(0x1e, false, false)];
    // They may have had no effect even if Windows took them.
    assert_eq!(injector.lift(&releases), releases);
    assert_eq!(injector.apply(&releases[0]), REFUSED);
    assert_eq!(injector.calls(), [2, 1]);
    assert!(injector.still_refuses());
}

#[test]
fn what_windows_does_not_take_is_refused() {
    let mut injector = injector();
    injector.system.takes = 0;
    let releases = [button(0, false), key_event(0x1e, false, false)];
    for event in [MOVE, WHEEL, button(0, true)].iter().chain(&releases) {
        assert_eq!(injector.apply(event), REFUSED, "{event:?}");
    }
    // Both parts of it have to be taken.
    injector.system.takes = 1;
    let both = InputEvent::Wheel { dx: 1, dy: 1 };
    assert_eq!(injector.apply(&both), REFUSED);
}

// --- What this PC says -------------------------------------------------------

const MEDIUM: u32 = 0x2000;
const HIGH: u32 = 0x3000;

#[test]
fn only_a_higher_level_or_a_secret_one_is_out_of_reach() {
    for (theirs, ours, out_of_reach) in [
        (Ok(HIGH), MEDIUM, true),
        // An assistive program, which is a little above the others.
        (Ok(MEDIUM + 0x10), MEDIUM, true),
        (Ok(MEDIUM), MEDIUM, false),
        (Ok(0x1000), MEDIUM, false),
        (Ok(HIGH), HIGH, false),
        (Err(E_ACCESSDENIED), MEDIUM, true),
        // It has just ended.
        (Err(E_INVALIDARG), MEDIUM, false),
        (Err(E_FAIL), MEDIUM, false),
    ] {
        let result = theirs.map_err(Error::from_hresult);
        assert_eq!(is_out_of_reach(result, ours), out_of_reach, "{theirs:?}");
    }
}

#[test]
fn the_level_of_processes_that_already_exist() {
    let windows = Windows::prepare();
    // SAFETY: no pointers involved.
    let own = unsafe { GetCurrentProcessId() };
    let level = integrity_of(own).unwrap();
    assert!((0x1000..0x4000).contains(&level), "{level:#x}");
    assert_eq!(windows.level, level);
    assert!(!windows.is_process_above(own));
    // The one behind everything belongs to the system itself.
    // SAFETY: the window always exists.
    let desktop = unsafe { GetDesktopWindow() };
    assert!(windows.is_window_above(desktop));
    // Nobody.
    assert!(!windows.is_window_above(HWND::default()));
    assert!(!windows.is_process_above(u32::MAX));
}

/// As when Windows asks for an authorization, but without showing anything: the
/// thread goes to a desktop of the test, which nobody sees.
#[test]
fn a_thread_knows_whether_its_desktop_is_shown() {
    let work = || {
        let windows = Windows::prepare();
        // DESKTOP_CREATEWINDOW and DESKTOP_READOBJECTS.
        let rights = 0x2 | 0x1;
        // SAFETY: this thread has no windows, and leaves the desktop, by ending,
        // before it is closed.
        unsafe {
            let hidden = CreateDesktopW(
                w!("nx-assistance-test"),
                None,
                None,
                DESKTOP_CONTROL_FLAGS(0),
                rights,
                None,
            )
            .unwrap();
            SetThreadDesktop(hidden).unwrap();
            (windows.is_desktop_shown(), hidden.0 as usize)
        }
    };
    let (shown, hidden) = thread::spawn(work).join().unwrap();
    // SAFETY: created above, and nobody uses it any more.
    unsafe {
        CloseDesktop(windows::Win32::System::StationsAndDesktops::HDESK(
            hidden as _,
        ))
    }
    .unwrap();
    assert!(!shown);
}
