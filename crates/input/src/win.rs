//! The mouse and the keyboard of Windows.

use std::slice;

use nx_protocol::InputEvent;
use windows::Win32::Foundation::{E_ACCESSDENIED, HANDLE, HWND, POINT};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::System::StationsAndDesktops::{
    GetThreadDesktop, GetUserObjectInformationW, UOI_IO,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, SM_CXSCREEN,
    SM_CYSCREEN, SM_SWAPBUTTON, WindowFromPoint, XBUTTON1, XBUTTON2,
};
use windows::core::{BOOL, Owned};

use crate::{InputError, InputSink};

/// Moves the mouse of this PC and presses its keys.
///
/// It does not know what is down, so `ReleaseAll` does nothing by itself: put it
/// inside a [`TrackedInput`](crate::TrackedInput).
///
/// Windows drops what is meant for a window with more privileges, such as those
/// of an administrator, **and does not say so**. So this looks at who will get
/// each press. It also counts as `Refused` what happens while Windows shows
/// another desktop, to ask for an authorization or because the PC is locked.
#[derive(Default)]
pub struct WinInput(Option<Injector<Windows>>);

impl WinInput {
    /// The first time prepares the thread, which is always the same one.
    fn ready(&mut self) -> &mut Injector<Windows> {
        self.0
            .get_or_insert_with(|| Injector::new(Windows::prepare()))
    }
}

impl InputSink for WinInput {
    fn apply(&mut self, e: &InputEvent) -> Result<(), InputError> {
        self.ready().apply(e)
    }

    fn lift(&mut self, releases: &[InputEvent]) -> Vec<InputEvent> {
        self.ready().lift(releases)
    }

    fn still_refuses(&mut self) -> bool {
        self.ready().still_refuses()
    }
}

/// Who gets an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    /// The window under the pointer.
    Pointed,
    /// The window in front.
    Front,
    /// It does not matter.
    Any,
}

/// What `Injector` needs from the system; tests replace it.
trait System: Send {
    /// Of the primary monitor, in real pixels.
    fn monitor_size(&self) -> (i32, i32);
    /// The main button of the mouse is the right one.
    fn is_swapped(&self) -> bool;
    /// Whether what the person sees is the desktop of this process.
    fn is_desktop_shown(&self) -> bool;
    /// Whether that window belongs to somebody with more privileges.
    fn is_above(&self, target: Target) -> bool;
    /// Sends them at once, and returns how many were taken from the first one.
    fn send(&mut self, inputs: &[INPUT]) -> usize;
}

struct Injector<S> {
    system: S,
    /// By button: whether it is down.
    pressed: [bool; 5],
    /// Whether the main button was the right one when the first of those went
    /// down. The technician may change that before they are lifted.
    swapped: bool,
    /// Who would have got what was refused, until they are within reach again.
    refused: Vec<Target>,
}

impl<S: System> Injector<S> {
    fn new(system: S) -> Self {
        Self {
            system,
            pressed: [false; 5],
            swapped: false,
            refused: Vec::new(),
        }
    }

    fn is_within_reach(&self, target: Target) -> bool {
        self.system.is_desktop_shown() && !self.system.is_above(target)
    }

    /// Who gets some of these, and is out of reach.
    fn out_of_reach(&self, events: &[InputEvent]) -> Vec<Target> {
        [Target::Pointed, Target::Front]
            .into_iter()
            .filter(|to| events.iter().any(|e| target(e) == *to))
            .filter(|to| !self.is_within_reach(*to))
            .collect()
    }

    fn note_refusal(&mut self, target: Target) {
        if !self.refused.contains(&target) {
            self.refused.push(target);
        }
    }

    /// Notes what a button is now.
    fn note(&mut self, e: &InputEvent) {
        if let InputEvent::MouseButton { button, down } = *e
            && let Some(pressed) = self.pressed.get_mut(usize::from(button))
        {
            *pressed = down;
        }
    }

    fn inputs(&mut self, e: &InputEvent) -> Vec<INPUT> {
        match *e {
            InputEvent::MouseMove { x, y } => {
                let (width, height) = self.system.monitor_size();
                vec![movement(over(x, width), over(y, height))]
            }
            InputEvent::MouseButton { button, down } => {
                if usize::from(button) >= self.pressed.len() {
                    return vec![];
                }
                if !self.pressed.contains(&true) {
                    self.swapped = self.system.is_swapped();
                }
                vec![press(button, self.swapped, down)]
            }
            InputEvent::Wheel { dx, dy } => [(MOUSEEVENTF_HWHEEL, dx), (MOUSEEVENTF_WHEEL, dy)]
                .into_iter()
                .filter(|(_, amount)| *amount != 0)
                .map(|(wheel, amount)| mouse(wheel, amount.into()))
                .collect(),
            InputEvent::Key {
                scancode,
                extended,
                down,
            } => vec![key(scancode, extended, down)],
            InputEvent::ReleaseAll => vec![],
        }
    }
}

impl<S: System> InputSink for Injector<S> {
    fn apply(&mut self, e: &InputEvent) -> Result<(), InputError> {
        if let InputEvent::MouseButton { down: false, .. } | InputEvent::Key { down: false, .. } = e
        {
            return match self.lift(slice::from_ref(e)).is_empty() {
                true => Ok(()),
                false => Err(InputError::Refused),
            };
        }
        let target = target(e);
        if self.is_within_reach(target) {
            let inputs = self.inputs(e);
            if self.system.send(&inputs) == inputs.len() {
                self.note(e);
                return Ok(());
            }
        }
        self.note_refusal(target);
        Err(InputError::Refused)
    }

    /// They are sent whoever gets them, so that nothing stays down.
    ///
    /// If one is for somebody out of reach, nobody knows what Windows did with
    /// it. That may change while they are sent, so it is looked at before and
    /// after, and in doubt it is still down. One too many does no harm if it is
    /// of a key. That of a button may open a menu, or go back in a browser, so
    /// `TrackedInput` only lifts those that went down.
    fn lift(&mut self, releases: &[InputEvent]) -> Vec<InputEvent> {
        let inputs: Vec<_> = releases.iter().flat_map(|e| self.inputs(e)).collect();
        let mut dropped = self.out_of_reach(releases);
        let taken = self.system.send(&inputs);
        dropped.extend(self.out_of_reach(releases));
        let mut left = vec![];
        for (i, release) in releases.iter().enumerate() {
            if i >= taken || dropped.contains(&target(release)) {
                left.push(*release);
                self.note_refusal(target(release));
            } else {
                self.note(release);
            }
        }
        left
    }

    /// `false` as soon as one of those that refused is within reach: maybe there
    /// is something to lift there. The next time it is only about the others.
    fn still_refuses(&mut self) -> bool {
        let mut refused = std::mem::take(&mut self.refused);
        let before = refused.len();
        refused.retain(|to| !self.is_within_reach(*to));
        self.refused = refused;
        before > 0 && self.refused.len() == before
    }
}

fn target(e: &InputEvent) -> Target {
    match e {
        InputEvent::MouseButton { .. } | InputEvent::Wheel { .. } => Target::Pointed,
        InputEvent::Key { .. } => Target::Front,
        InputEvent::MouseMove { .. } | InputEvent::ReleaseAll => Target::Any,
    }
}

fn mouse(flags: MOUSE_EVENT_FLAGS, data: i32) -> INPUT {
    let mi = MOUSEINPUT {
        // Negative numbers too, as Windows wants them.
        mouseData: data as u32,
        dwFlags: flags,
        ..Default::default()
    };
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi },
    }
}

fn movement(dx: i32, dy: i32) -> INPUT {
    let mi = MOUSEINPUT {
        dx,
        dy,
        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
        ..Default::default()
    };
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi },
    }
}

/// Where to say that a position of the protocol is, along a side of that many
/// pixels. There, 65535 is the last pixel. For Windows, 65536 is the whole side,
/// and it rounds down: with the middle of the pixel no rounding leaves it.
fn over(at: u16, side: i32) -> i32 {
    let side = i64::from(side.max(1));
    let pixel = (i64::from(at) * (side - 1) + 32767) / 65535;
    ((2 * pixel + 1) * 32768 / side) as i32
}

/// `swapped` if Windows is going to take the left button for the right one, and
/// the other way round.
fn press(button: u8, swapped: bool, down: bool) -> INPUT {
    let button = match button {
        0 if swapped => 2,
        2 if swapped => 0,
        other => other,
    };
    let (pressed, lifted, data) = match button {
        0 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
        1 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
        2 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
        3 => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON1),
        _ => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON2),
    };
    mouse(if down { pressed } else { lifted }, data.into())
}

/// The code is the one of the messages of Windows, which for two keys is not the
/// one of the keyboard.
fn key(scancode: u16, extended: bool, down: bool) -> INPUT {
    let (virtual_key, mut flags) = match (scancode, extended) {
        // Pause has a prefix that no other key has, and that cannot be said
        // here. At least it is the same key in every layout.
        (0x45, false) => (VK_PAUSE, KEYBD_EVENT_FLAGS(0)),
        // NumLock has no prefix, although Windows says so.
        (0x45, true) | (_, false) => (VIRTUAL_KEY(0), KEYEVENTF_SCANCODE),
        (_, true) => (VIRTUAL_KEY(0), KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY),
    };
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    let ki = KEYBDINPUT {
        wVk: virtual_key,
        wScan: scancode,
        dwFlags: flags,
        ..Default::default()
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki },
    }
}

/// The desktop of this process, for the thread that prepared it.
struct Windows {
    /// The integrity level of this process.
    level: u32,
}

/// That of a program without any special privileges.
const MEDIUM: u32 = 0x2000;

impl Windows {
    fn prepare() -> Self {
        // SAFETY: no pointers involved.
        let level = unsafe {
            // Whatever the app is, positions here are in real pixels.
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            integrity_of(GetCurrentProcessId())
        };
        Self {
            level: level.unwrap_or(MEDIUM),
        }
    }

    fn is_window_above(&self, window: HWND) -> bool {
        let mut process = 0;
        // SAFETY: the pointer is valid during the call. The window may not be
        // there any more, and then neither is its process.
        unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
        self.is_process_above(process)
    }

    fn is_process_above(&self, process: u32) -> bool {
        is_out_of_reach(integrity_of(process), self.level)
    }
}

impl System for Windows {
    fn monitor_size(&self) -> (i32, i32) {
        // SAFETY: no pointers involved.
        unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
    }

    fn is_swapped(&self) -> bool {
        // SAFETY: no pointers involved.
        unsafe { GetSystemMetrics(SM_SWAPBUTTON) != 0 }
    }

    fn is_desktop_shown(&self) -> bool {
        let mut shown = BOOL(0);
        // SAFETY: the desktop belongs to the thread, which does not close it, and
        // Windows writes a `BOOL`.
        let known = unsafe {
            GetThreadDesktop(GetCurrentThreadId()).and_then(|desktop| {
                GetUserObjectInformationW(
                    HANDLE(desktop.0),
                    UOI_IO,
                    Some((&raw mut shown).cast()),
                    size_of::<BOOL>() as u32,
                    None,
                )
            })
        };
        // If it cannot be known, `send` has the last word.
        known.is_err() || shown.as_bool()
    }

    fn is_above(&self, target: Target) -> bool {
        // SAFETY: the pointer is valid during the call.
        let window = unsafe {
            match target {
                Target::Pointed => {
                    let mut at = POINT::default();
                    match GetCursorPos(&mut at) {
                        Ok(()) => WindowFromPoint(at),
                        Err(_) => return false,
                    }
                }
                Target::Front => GetForegroundWindow(),
                Target::Any => return false,
            }
        };
        self.is_window_above(window)
    }

    fn send(&mut self, inputs: &[INPUT]) -> usize {
        // SAFETY: the size is that of each one.
        unsafe { SendInput(inputs, size_of::<INPUT>() as i32) as usize }
    }
}

/// Whether Windows would drop what comes from the level `ours`. A process whose
/// level is a secret has more privileges.
fn is_out_of_reach(theirs: windows::core::Result<u32>, ours: u32) -> bool {
    match theirs {
        Ok(level) => level > ours,
        // Any other error is of a process that has ended.
        Err(error) => error.code() == E_ACCESSDENIED,
    }
}

fn integrity_of(process: u32) -> windows::core::Result<u32> {
    // A label and its SID, which has a single part.
    let mut label = [0_u64; 8];
    // SAFETY: the handles are closed once and by their owner. Windows writes at
    // most the size of `label`, which is aligned, and what it wrote points to
    // itself.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process)?;
        let process = Owned::new(process);
        let mut token = HANDLE::default();
        OpenProcessToken(*process, TOKEN_QUERY, &mut token)?;
        let token = Owned::new(token);
        GetTokenInformation(
            *token,
            TokenIntegrityLevel,
            Some(label.as_mut_ptr().cast()),
            size_of_val(&label) as u32,
            &mut 0,
        )?;
        let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let parts = *GetSidSubAuthorityCount(sid);
        Ok(*GetSidSubAuthority(sid, u32::from(parts) - 1))
    }
}

#[cfg(test)]
mod tests;
