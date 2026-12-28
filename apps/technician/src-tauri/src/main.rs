//! The technician's application: it takes the code that the client dictates, and
//! shows and controls their PC.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod front;
mod key;
mod keyboard;
mod page;
mod signal;

use std::path::PathBuf;
use std::time::Duration;

use nx_shell::{Crashed, DataFolder, Texts};
use nx_signal::Server;
use tauri::{AppHandle, Manager, RunEvent, async_runtime};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;
use tracing::level_filters::LevelFilter;
use tracing::{error, warn};
use tracing_subscriber::filter::Targets;

use crate::front::Door;
use crate::key::KeyFile;
use crate::keyboard::Hook;
use crate::page::Page;
use crate::signal::{EXIT_WITHIN, Request, Surroundings};

fn main() {
    nx_shell::start_log(log_filter(LevelFilter::INFO));
    let texts = Texts::load(include_str!("../../src/i18n/es.json"));
    if tauri::webview_version().is_err() {
        return texts.tell(&texts.native.no_webview);
    }
    let crashed = Crashed::default();
    let data = DataFolder::create("nx-assistance-technician");
    let opened = data
        .as_ref()
        .map_err(ToString::to_string)
        .and_then(|data| show(&texts, data, &crashed).map_err(|error| error.to_string()));
    if let Ok(data) = data {
        data.delete();
    }
    if let Err(error) = &opened {
        error!(%error, "it could not open");
    }
    if opened.is_err() || crashed.is_so() {
        texts.tell(&texts.native.crashed);
    }
}

/// Only what is ours: the WebSocket library logs whole messages.
fn log_filter(level: LevelFilter) -> Targets {
    let ours = [env!("CARGO_CRATE_NAME"), "nx_shell", "nx_signal"];
    Targets::new().with_targets(ours.map(|name| (name, level)))
}

/// Returns when the program is closed, and any session is finished.
fn show(texts: &Texts, data: &DataFolder, crashed: &Crashed) -> tauri::Result<()> {
    let (requests, to_attend) = mpsc::unbounded_channel();
    let door = Door::new(requests);
    let app = tauri::Builder::default()
        .manage(door.clone())
        .invoke_handler(tauri::generate_handler![
            commands::watch,
            commands::has_key,
            commands::set_key,
            commands::connect,
            commands::send_offer,
            commands::connected,
            commands::lost,
            commands::image_focus,
            commands::finish,
            commands::closed,
        ])
        .on_window_event(front::on_window_event)
        .build(tauri::generate_context!())?;
    let key = KeyFile::in_folder(key_folder(app.handle()));
    app.manage(key.clone());
    let window = front::open(app.handle(), texts, data.path(), &door, crashed)?;

    let (closed_tx, mut closed) = watch::channel(false);
    let closing = Closing {
        app: app.handle().clone(),
        closed: closed_tx,
    };
    async_runtime::spawn(async move {
        let _closing = closing;
        let server = nx_shell::server_address().map(Server::new);
        signal::run(server, Desktop { key, window }, to_attend).await;
    });

    app.run_return(move |_, event| match event {
        // The last window, or the program itself: first the session.
        RunEvent::ExitRequested { api, .. } if !*closed.borrow() => {
            api.prevent_exit();
            door.ask(Request::Close);
        }
        // When Windows shuts down it comes without the one before, and the
        // process ends as soon as this returns.
        RunEvent::Exit => {
            door.ask(Request::Close);
            let patience = EXIT_WITHIN + Duration::from_millis(500);
            let closed = async { timeout(patience, closed.wait_for(|closed| *closed)).await };
            if async_runtime::block_on(closed).is_err() {
                warn!("exiting without waiting any more");
            }
        }
        _ => {}
    });
    Ok(())
}

/// The folder of this program and this user, which is not that of WebView2.
fn key_folder(app: &AppHandle) -> Option<PathBuf> {
    // To try things without touching the key of whoever develops.
    #[cfg(debug_assertions)]
    if let Some(folder) = std::env::var_os("NX_KEY_FOLDER") {
        return Some(folder.into());
    }
    app.path().app_local_data_dir().ok()
}

/// What `signal` needs of the PC.
struct Desktop {
    key: KeyFile,
    window: isize,
}

impl Surroundings for Desktop {
    type Hook = Hook;

    fn key(&self) -> Option<String> {
        self.key.load()
    }

    fn hook(&self, page: Page) -> Hook {
        Hook::start(self.window, page)
    }
}

/// Closes the program when there is nothing left to finish, also if that is
/// because of a failure: without it nothing works.
struct Closing {
    app: AppHandle,
    closed: watch::Sender<bool>,
}

impl Drop for Closing {
    fn drop(&mut self) {
        self.closed.send_replace(true);
        // Until its page is gone WebView2 does not let go of its files.
        for window in self.app.webview_windows().values() {
            let _ = window.destroy();
        }
        self.app.exit(0);
    }
}
