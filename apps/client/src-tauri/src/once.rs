//! Only one copy of the program: whoever is in a hurry opens it twice, and two
//! codes on the screen would confuse them.

use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindowAsync,
};
use windows::core::{HSTRING, w};

use crate::front::MAIN_CLASS;

/// The first copy may be opening, without a window yet, or closing, and then
/// this one takes its place.
const PATIENCE: Duration = Duration::from_secs(10);

/// The right to be the only copy, for as long as the process lives.
pub struct Only(#[expect(dead_code, reason = "kept, not used")] HANDLE);

/// `None` if there is another copy, which has been brought to the front.
pub fn claim() -> Option<Only> {
    // SAFETY: plain calls, with a handle that is never closed.
    let mutex =
        unsafe { CreateMutexW(None, false, w!("Local\\com.nxcomputer.assistance.client")).ok()? };
    let until = Instant::now() + PATIENCE;
    loop {
        // SAFETY: see above.
        let waited = unsafe { WaitForSingleObject(mutex, 100) };
        if waited == WAIT_OBJECT_0 || waited == WAIT_ABANDONED {
            return Some(Only(mutex));
        }
        if show_the_other() || Instant::now() > until {
            return None;
        }
        sleep(Duration::from_millis(100));
    }
}

fn show_the_other() -> bool {
    // SAFETY: plain calls, which fail if the window is gone.
    unsafe {
        let Ok(window) = FindWindowW(&HSTRING::from(MAIN_CLASS), None) else {
            return false;
        };
        if IsIconic(window).as_bool() {
            let _ = ShowWindowAsync(window, SW_RESTORE);
        }
        // Windows allows it: this process is what the person has just opened.
        let _ = SetForegroundWindow(window);
    }
    true
}
