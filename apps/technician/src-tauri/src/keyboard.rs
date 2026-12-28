//! The keys that a browser never sees, such as Alt+Tab or the Windows key, or
//! that it takes for itself. While the technician works on the image, they are
//! for the client's PC and not for this one.
//!
//! It is a low-level hook of Windows, which hears every key of this PC: so it
//! only exists during a session with control, and lets everything through unless
//! the image has the focus and the window is in front. Which key it was is never
//! logged. Windows keeps Ctrl+Alt+Del and Windows+L for itself.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tracing::{info, warn};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_PACKET};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::page::{Key, Page, PageEvent};

/// A key that is down repeats at least twice a second. After this long without
/// hearing of it, it was lifted where nobody could hear it, as when Windows
/// locks the screen.
const FORGOTTEN_AFTER: Duration = Duration::from_secs(2);

/// What Windows says of a key.
#[derive(Clone, Copy)]
struct Stroke {
    scancode: u16,
    extended: bool,
    down: bool,
    /// For this PC it was already down: it had it before this.
    was_down: bool,
}

/// Which keys this PC has not got, although they are down.
#[derive(Default)]
struct Taken(HashMap<(u16, bool), Instant>);

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum Verdict {
    /// For this PC.
    Pass,
    /// Not for this PC. For the client's, unless it is `None`.
    Take(Option<Key>),
}

impl Taken {
    /// `active` if what is typed now is for the client's PC.
    ///
    /// Whoever got a press gets its release too, whatever has happened between
    /// them. Otherwise a key would stay down on one of the two PCs.
    fn decide(&mut self, stroke: Stroke, active: bool, now: Instant) -> Verdict {
        let id = (stroke.scancode, stroke.extended);
        let heard_at = self.0.get(&id).copied();
        let is_taken = heard_at.is_some_and(|at| now.duration_since(at) < FORGOTTEN_AFTER);
        if !stroke.down {
            return match heard_at {
                Some(_) => {
                    self.0.remove(&id);
                    Verdict::Take(stroke.key(false))
                }
                None => Verdict::Pass,
            };
        }
        // Without a scancode it is text, from a program and not from a key.
        if !is_taken && (!active || stroke.was_down || stroke.scancode == 0) {
            self.0.remove(&id);
            return Verdict::Pass;
        }
        self.0.insert(id, now);
        Verdict::Take(stroke.key(is_taken).filter(|_| active))
    }
}

impl Stroke {
    /// `None` for the Ctrl that Windows makes up before AltGr. The client's PC
    /// makes its own.
    fn key(self, repeat: bool) -> Option<Key> {
        (self.scancode <= 0xff).then_some(Key {
            scancode: self.scancode,
            extended: self.extended,
            down: self.down,
            repeat,
        })
    }
}

/// The hook, for as long as this lives.
pub struct Hook {
    has_focus: Arc<AtomicBool>,
    /// The thread that Windows calls for each key, and its id.
    thread: Option<(JoinHandle<()>, u32)>,
}

impl Hook {
    /// `window` is ours. If Windows does not want it, the page still hears of
    /// most keys by itself.
    pub fn start(window: isize, page: Page) -> Self {
        let has_focus = Arc::new(AtomicBool::new(false));
        let (keys, mut to_page) = mpsc::unbounded_channel();
        // Not from the hook, which cannot wait: the whole PC waits for it.
        tokio::spawn(async move {
            while let Some(key) = to_page.recv().await {
                page(PageEvent::Key(key));
            }
        });
        let focus = has_focus.clone();
        let is_active = move || {
            // SAFETY: it takes nothing and cannot fail.
            let front = unsafe { GetForegroundWindow() };
            focus.load(SeqCst) && front.0 as isize == window
        };
        Self {
            has_focus,
            thread: listen(Listener {
                taken: Taken::default(),
                is_active: Box::new(is_active),
                keys,
            }),
        }
    }
}

impl crate::signal::Hook for Hook {
    fn image_focus(&self, has_it: bool) {
        self.has_focus.store(has_it, SeqCst);
    }
}

impl Drop for Hook {
    /// Once it returns, Windows does not call it any more. If its thread cannot
    /// be told, it still takes nothing.
    fn drop(&mut self) {
        self.has_focus.store(false, SeqCst);
        if let Some((thread, id)) = self.thread.take() {
            // SAFETY: a plain call. The thread has a queue since it said its id.
            let told = unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) };
            if told.is_ok() {
                let _ = thread.join();
            }
        }
    }
}

/// What the hook works with, in its own thread.
struct Listener {
    taken: Taken,
    is_active: Box<dyn Fn() -> bool + Send>,
    keys: mpsc::UnboundedSender<Key>,
}

thread_local! {
    /// Windows calls a function, with nothing of ours.
    static LISTENER: RefCell<Option<Listener>> = const { RefCell::new(None) };
}

/// Sets the hook in a thread that does nothing else, as Windows drops those that
/// take long to answer.
fn listen(listener: Listener) -> Option<(JoinHandle<()>, u32)> {
    let (ready, started) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new().name("keyboard".into());
    let thread = thread.spawn(move || {
        LISTENER.set(Some(listener));
        let mut message = MSG::default();
        // SAFETY: plain calls. The hook is removed before the thread ends, and
        // `on_key` only uses what belongs to this thread.
        unsafe {
            // It makes the queue where the end of all this arrives.
            let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
            let module = GetModuleHandleW(None).unwrap_or_default();
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), Some(module.into()), 0);
            let hook = match hook {
                Ok(hook) => hook,
                Err(error) => {
                    warn!(%error, "no hook: the keys of Windows are for this PC");
                    return;
                }
            };
            info!("the keys are for the client's PC");
            let _ = ready.send(GetCurrentThreadId());
            // Windows calls `on_key` from within it.
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {}
            if let Err(error) = UnhookWindowsHookEx(hook) {
                warn!(%error, "the hook could not be removed");
            }
            info!("the keys are for this PC");
        }
    });
    let id = started.recv().ok()?;
    Some((thread.ok()?, id))
}

unsafe extern "system" fn on_key(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: that is what Windows gives with this code, until it returns.
        let key = unsafe { &*(data.0 as *const KBDLLHOOKSTRUCT) };
        if key.vkCode != u32::from(VK_PACKET.0) && hear(key) {
            return LRESULT(1);
        }
    }
    // SAFETY: with what Windows gave.
    unsafe { CallNextHookEx(None, code, message, data) }
}

/// Whether it is not for this PC.
fn hear(key: &KBDLLHOOKSTRUCT) -> bool {
    let has = |flag: KBDLLHOOKSTRUCT_FLAGS| key.flags.contains(flag);
    // SAFETY: a plain call. This key has not changed yet what it says.
    let was_down = unsafe { GetAsyncKeyState(key.vkCode as i32) } < 0;
    let stroke = Stroke {
        scancode: key.scanCode as u16,
        extended: has(LLKHF_EXTENDED),
        down: !has(LLKHF_UP),
        was_down,
    };
    LISTENER.with_borrow_mut(|listener| {
        let Some(listener) = listener else {
            return false;
        };
        let active = (listener.is_active)();
        match listener.taken.decide(stroke, active, Instant::now()) {
            Verdict::Pass => false,
            Verdict::Take(key) => {
                if let Some(key) = key {
                    let _ = listener.keys.send(key);
                }
                true
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Stroke = Stroke {
        scancode: 30,
        extended: false,
        down: true,
        was_down: false,
    };
    const A_UP: Stroke = Stroke { down: false, ..A };

    fn sent(stroke: Stroke, repeat: bool) -> Verdict {
        Verdict::Take(Some(Key {
            scancode: stroke.scancode,
            extended: stroke.extended,
            down: stroke.down,
            repeat,
        }))
    }

    #[test]
    fn keys_are_for_the_client_only_while_the_image_has_the_focus() {
        let (mut taken, now) = (Taken::default(), Instant::now());
        assert_eq!(taken.decide(A, true, now), sent(A, false));
        assert_eq!(taken.decide(A, true, now), sent(A, true));
        assert_eq!(taken.decide(A_UP, true, now), sent(A_UP, false));
        assert_eq!(taken.decide(A, false, now), Verdict::Pass);
        assert_eq!(taken.decide(A_UP, false, now), Verdict::Pass);
    }

    #[test]
    fn the_same_key_twice_on_the_keyboard_is_two() {
        let (mut taken, now) = (Taken::default(), Instant::now());
        let right = Stroke {
            extended: true,
            ..A
        };
        assert_eq!(taken.decide(A, true, now), sent(A, false));
        assert_eq!(taken.decide(right, true, now), sent(right, false));
        assert_eq!(taken.decide(A_UP, true, now), sent(A_UP, false));
        assert_eq!(taken.decide(right, true, now), sent(right, true));
    }

    #[test]
    fn what_this_pc_had_down_it_gets_until_it_is_lifted() {
        let (mut taken, now) = (Taken::default(), Instant::now());
        // Pressed before the image had the focus.
        let held = Stroke {
            was_down: true,
            ..A
        };
        assert_eq!(taken.decide(held, true, now), Verdict::Pass);
        assert_eq!(taken.decide(A_UP, true, now), Verdict::Pass);
        assert_eq!(taken.decide(A, true, now), sent(A, false));
    }

    #[test]
    fn what_this_pc_did_not_get_it_never_does() {
        let (mut taken, now) = (Taken::default(), Instant::now());
        assert_eq!(taken.decide(A, true, now), sent(A, false));
        // The focus goes away with the key down.
        assert_eq!(taken.decide(A, false, now), Verdict::Take(None));
        assert_eq!(taken.decide(A_UP, false, now), sent(A_UP, false));
        assert_eq!(taken.decide(A, false, now), Verdict::Pass);
    }

    #[test]
    fn a_release_that_nobody_heard_does_not_leave_a_key_useless() {
        let (mut taken, now) = (Taken::default(), Instant::now());
        let soon = now + Duration::from_millis(600);
        let later = soon + FORGOTTEN_AFTER;
        assert_eq!(taken.decide(A, true, now), sent(A, false));
        assert_eq!(taken.decide(A, true, soon), sent(A, true));
        assert_eq!(taken.decide(A, false, later), Verdict::Pass);

        assert_eq!(taken.decide(A, true, now), sent(A, false));
        assert_eq!(taken.decide(A, true, later), sent(A, false));
    }

    #[test]
    fn text_that_is_no_key_goes_on() {
        let (mut taken, now) = (Taken::default(), Instant::now());
        let text = Stroke { scancode: 0, ..A };
        assert_eq!(taken.decide(text, true, now), Verdict::Pass);
        // The Ctrl that Windows makes up for AltGr would be one for the browser.
        let made_up = Stroke {
            scancode: 0x21d,
            ..A
        };
        assert_eq!(taken.decide(made_up, true, now), Verdict::Take(None));
        let lifted = Stroke {
            down: false,
            ..made_up
        };
        assert_eq!(taken.decide(lifted, true, now), Verdict::Take(None));
    }

    /// If its thread cannot be told, the hook must let everything through.
    #[test]
    fn a_hook_that_goes_takes_nothing_more() {
        let has_focus = Arc::new(AtomicBool::new(false));
        let hook = Hook {
            has_focus: has_focus.clone(),
            thread: None,
        };
        crate::signal::Hook::image_focus(&hook, true);
        assert!(has_focus.load(SeqCst));
        drop(hook);
        assert!(!has_focus.load(SeqCst));
    }

    /// As Windows would call it, without setting any hook nor touching the
    /// keyboard.
    #[test]
    fn windows_is_told_which_keys_are_not_for_this_pc() {
        let is_active = Arc::new(AtomicBool::new(true));
        let (keys, mut sent) = mpsc::unbounded_channel();
        let active = is_active.clone();
        LISTENER.set(Some(Listener {
            taken: Taken::default(),
            is_active: Box::new(move || active.load(SeqCst)),
            keys,
        }));
        let call = |scancode: u32, flags: KBDLLHOOKSTRUCT_FLAGS| {
            let key = KBDLLHOOKSTRUCT {
                // One that no keyboard has.
                vkCode: 0x0e,
                scanCode: scancode,
                flags,
                ..Default::default()
            };
            let data = LPARAM(&raw const key as isize);
            // SAFETY: with what it expects.
            unsafe { on_key(HC_ACTION as i32, WPARAM(0), data) }.0 != 0
        };
        assert!(call(0x5b, LLKHF_EXTENDED));
        assert!(call(0x5b, LLKHF_EXTENDED | LLKHF_UP));
        let heard: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok()).collect();
        assert_eq!(heard.len(), 2);
        assert!(heard.iter().all(|key| key.scancode == 0x5b && key.extended));
        assert_eq!([heard[0].down, heard[1].down], [true, false]);

        is_active.store(false, SeqCst);
        assert!(!call(0x5b, LLKHF_EXTENDED));
        assert!(!call(0x5b, LLKHF_EXTENDED | LLKHF_UP));
        assert!(sent.try_recv().is_err());
    }
}
