//! The window.

use std::path::Path;

use nx_shell::{Crashed, Texts, guarded, watch_page};
use tauri::window::Color;
use tauri::{AppHandle, Manager, WindowEvent};
use tokio::sync::mpsc::UnboundedSender;

use crate::signal::Request;

const MAIN: &str = "main";

/// The way to what decides. Asking never waits.
#[derive(Clone)]
pub struct Door(UnboundedSender<Request>);

impl Door {
    pub fn new(requests: UnboundedSender<Request>) -> Self {
        Self(requests)
    }

    /// Once the program is closing there is nothing to ask.
    pub fn ask(&self, request: Request) {
        let _ = self.0.send(request);
    }
}

/// Returns the handle of the window.
pub fn open(
    app: &AppHandle,
    texts: &Texts,
    data: &Path,
    door: &Door,
    crashed: &Crashed,
) -> tauri::Result<isize> {
    let window = guarded(app, MAIN, "index.html", texts, data)
        .inner_size(1100.0, 720.0)
        .min_inner_size(640.0, 480.0)
        .background_color(Color(0xf2, 0xf1, 0xf5, 0xff))
        .center()
        .prevent_overflow()
        .build()?;
    let (to_desk, gone) = (door.clone(), crashed.clone());
    watch_page(&window, move |browser_too| {
        if browser_too {
            gone.set();
            to_desk.ask(Request::Close);
        } else {
            // Its session went with it. The keyboard must not wait for the page
            // that takes its place.
            to_desk.ask(Request::Finish);
        }
    })?;
    Ok(window.hwnd()?.0 as isize)
}

pub fn on_window_event(window: &tauri::Window, event: &WindowEvent) {
    match event {
        // First the session.
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            window.state::<Door>().ask(Request::Close);
        }
        WindowEvent::Destroyed => window.state::<Door>().ask(Request::Close),
        _ => {}
    }
}
