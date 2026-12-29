//! The two windows. All that the rest of the program asks for is done later, in
//! their thread, so that nobody waits for them.

use std::path::Path;

use nx_shell::{Crashed, Texts, guarded, watch_page};
use tauri::window::Color;
use tauri::{AppHandle, CloseRequestApi, Manager, Theme, WindowEvent};
use tokio::sync::mpsc::UnboundedSender;
use tracing::error;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::desk::{Request, Windows};
use crate::notice::{self, Notice};

pub const MAIN: &str = "main";
pub const NOTICE: &str = "notice";
/// So that another copy of the program finds the window.
pub const MAIN_CLASS: &str = "NxAssistanceClient";

/// The way to the desk. Asking never waits.
#[derive(Clone)]
pub struct Door(UnboundedSender<Request>);

impl Door {
    pub fn new(requests: UnboundedSender<Request>) -> Self {
        Self(requests)
    }

    /// Once the desk is closed there is nothing to ask.
    pub fn ask(&self, request: Request) {
        let _ = self.0.send(request);
    }
}

/// Opens the main window, and prepares the notice so that it does not come
/// late.
pub fn open(
    app: &AppHandle,
    texts: &Texts,
    data: &Path,
    door: &Door,
    crashed: &Crashed,
) -> tauri::Result<()> {
    let main = guarded(app, MAIN, "index.html", texts, data)
        .window_classname(MAIN_CLASS)
        .inner_size(440.0, 430.0)
        .min_inner_size(360.0, 360.0)
        .theme(Some(Theme::Dark))
        .background_color(Color(0x06, 0x04, 0x0c, 0xff))
        .center()
        .prevent_overflow()
        .build()?;
    let (to_desk, gone) = (door.clone(), crashed.clone());
    watch_page(&main, move |browser_too| {
        if browser_too {
            gone.set();
            to_desk.ask(Request::Close);
        }
    })?;

    // Without it nobody can connect, but the person can read why.
    if let Err(error) = open_notice(app, texts, data, door) {
        error!(%error, "no notice");
    }
    Ok(())
}

fn open_notice(app: &AppHandle, texts: &Texts, data: &Path, door: &Door) -> tauri::Result<()> {
    let (width, height) = notice::SIZE;
    let window = guarded(app, NOTICE, "notice.html", texts, data)
        .inner_size(width.into(), height.into())
        .background_color(Color(0x7b, 0x2c, 0xfe, 0xff))
        .decorations(false)
        // It would leave a border that cannot be seen, within its size.
        .shadow(false)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .focusable(false)
        .visible(false)
        .build()?;
    app.manage(Notice::open(&window, door)?);
    let to_desk = door.clone();
    watch_page(&window, move |_| to_desk.ask(Request::NoticeCrashed))
}

/// What Windows, or the person with the keyboard, does to them.
pub fn on_window_event(window: &tauri::Window, event: &WindowEvent) {
    let door = window.state::<Door>();
    let is_main = window.label() == MAIN;
    let instead = |api: &CloseRequestApi, request| {
        api.prevent_close();
        door.ask(request);
    };
    match event {
        WindowEvent::CloseRequested { api, .. } if is_main => instead(api, Request::Close),
        WindowEvent::CloseRequested { api, .. } => instead(api, Request::Finish),
        WindowEvent::Destroyed if is_main => door.ask(Request::Close),
        WindowEvent::Destroyed => door.ask(Request::Notice { in_sight: false }),
        // WebView2 does not know that the window is minimised unless it is told,
        // and what cannot be seen must not count as seen.
        WindowEvent::Resized(_) if is_main => {
            let seen = !window.is_minimized().unwrap_or(false);
            if let Some(main) = window.get_webview_window(MAIN) {
                let _ = main.with_webview(move |webview| {
                    // SAFETY: this runs in the thread of the window, as WebView2
                    // needs.
                    let _ = unsafe { webview.controller().SetIsVisible(seen) };
                });
            }
        }
        _ => {}
    }
}

/// The windows, for the desk.
pub struct Front {
    app: AppHandle,
    door: Door,
}

impl Front {
    pub fn new(app: AppHandle, door: Door) -> Self {
        Self { app, door }
    }

    fn later(&self, what: impl FnOnce(&AppHandle, &Door) + Send + 'static) {
        let (app, door) = (self.app.clone(), self.door.clone());
        let _ = self.app.run_on_main_thread(move || what(&app, &door));
    }
}

impl Windows for Front {
    fn keep_notice(&self) {
        self.later(|app, door| {
            let in_sight = match app.try_state::<&Notice>() {
                Some(notice) => notice.keep(),
                None => Some(false),
            };
            if let Some(in_sight) = in_sight {
                door.ask(Request::Notice { in_sight });
            }
        });
    }

    fn hide_notice(&self) {
        self.later(|app, _| {
            if let Some(notice) = app.try_state::<&Notice>() {
                notice.hide();
            }
        });
    }

    /// Without taking the focus: the person may be writing something else.
    fn call_person(&self) {
        self.later(|app, _| {
            let Some(main) = app.get_webview_window(MAIN).and_then(|w| w.hwnd().ok()) else {
                return;
            };
            let main = HWND(main.0);
            // SAFETY: plain calls about a window of this thread.
            unsafe {
                if IsIconic(main).as_bool() {
                    let _ = ShowWindow(main, SW_SHOWNOACTIVATE);
                }
                if GetForegroundWindow() == main {
                    return;
                }
                // On top of the rest, but it does not stay there.
                for place in [HWND_TOPMOST, HWND_NOTOPMOST] {
                    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                    let _ = SetWindowPos(main, Some(place), 0, 0, 0, 0, flags);
                }
                let _ = FlashWindowEx(&FLASHWINFO {
                    cbSize: size_of::<FLASHWINFO>() as u32,
                    hwnd: main,
                    dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
                    ..Default::default()
                });
            }
        });
    }
}
