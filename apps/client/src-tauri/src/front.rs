//! The two windows. All that the rest of the program asks for is done later, in
//! their thread, so that nobody waits for them.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use tauri::webview::NewWindowResponse;
use tauri::window::Color;
use tauri::{
    AppHandle, CloseRequestApi, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent, Wry,
};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{error, warn};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::ProcessFailedEventHandler;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::desk::{Request, Windows};
use crate::notice::{self, Notice};
use crate::texts::Texts;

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

/// WebView2 is gone, and with it both pages.
#[derive(Clone, Default)]
pub struct Crashed(Arc<AtomicBool>);

impl Crashed {
    pub fn is_so(&self) -> bool {
        self.0.load(SeqCst)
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
        .inner_size(640.0, 580.0)
        .min_inner_size(400.0, 400.0)
        .background_color(Color(0xf2, 0xf1, 0xf5, 0xff))
        .center()
        .prevent_overflow()
        .build()?;
    let (to_desk, gone) = (door.clone(), crashed.clone());
    watch_page(&main, move |browser_too| {
        if browser_too {
            gone.0.store(true, SeqCst);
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
        .background_color(Color(0x96, 0x43, 0xab, 0xff))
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

/// What both windows cannot do.
fn guarded<'a>(
    app: &'a AppHandle,
    label: &str,
    page: &str,
    texts: &Texts,
    data: &Path,
) -> WebviewWindowBuilder<'a, Wry, AppHandle> {
    let debug = cfg!(debug_assertions);
    WebviewWindowBuilder::new(app, label, WebviewUrl::App(page.into()))
        .title(&texts.title)
        .data_directory(data.to_owned())
        .incognito(true)
        .general_autofill_enabled(false)
        .browser_accelerator_keys(debug)
        .devtools(debug)
        .on_navigation(is_ours)
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_download(|_, _| false)
}

/// Whether an address is one of the pages of the program.
fn is_ours(url: &Url) -> bool {
    url.scheme() == "http" && url.host_str() == Some("tauri.localhost") && url.port().is_none()
}

/// Loads the page again if it crashes or hangs, and says so. `crashed` hears
/// whether the whole of WebView2 is gone, and then there is nothing to load.
fn watch_page(
    window: &WebviewWindow,
    crashed: impl Fn(bool) + Send + 'static,
) -> tauri::Result<()> {
    window.with_webview(move |webview| {
        // SAFETY: this runs in the thread of the window, as WebView2 needs.
        let watching = unsafe {
            webview.controller().CoreWebView2().and_then(|page| {
                page.Settings()?.SetAreDefaultContextMenusEnabled(false)?;
                let handler = ProcessFailedEventHandler::create(Box::new(move |page, failure| {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
                    if let Some(failure) = failure {
                        failure.ProcessFailedKind(&mut kind)?;
                    }
                    let browser_too = match kind {
                        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => true,
                        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                        | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => false,
                        // WebView2 replaces the others by itself.
                        _ => return Ok(()),
                    };
                    warn!(browser_too, "a page has crashed");
                    crashed(browser_too);
                    match page {
                        Some(page) if !browser_too => page.Reload(),
                        _ => Ok(()),
                    }
                }));
                let mut token = 0;
                page.add_ProcessFailed(&handler, &mut token)
            })
        };
        if let Err(error) = watching {
            warn!(%error, "a page that nobody watches");
        }
    })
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
                    // SAFETY: see `watch_page`.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pages_of_the_program_can_be_shown() {
        for (url, ours) in [
            ("http://tauri.localhost/", true),
            ("http://tauri.localhost/notice.html", true),
            ("https://tauri.localhost/", false),
            ("http://tauri.localhost:8080/", false),
            ("http://tauri.localhost.example/", false),
            ("https://example.com/", false),
            ("file:///C:/Windows/", false),
            ("data:text/html,x", false),
        ] {
            assert_eq!(is_ours(&url.parse().unwrap()), ours, "{url}");
        }
    }
}
