//! A window that shows only the pages of the program.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, Wry};
use tracing::warn;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::ProcessFailedEventHandler;

use crate::Texts;

/// WebView2 is gone, and with it every page.
#[derive(Clone, Default)]
pub struct Crashed(Arc<AtomicBool>);

impl Crashed {
    pub fn set(&self) {
        self.0.store(true, SeqCst);
    }

    pub fn is_so(&self) -> bool {
        self.0.load(SeqCst)
    }
}

/// A window with what none of them can do.
pub fn guarded<'a>(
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
pub fn watch_page(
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
