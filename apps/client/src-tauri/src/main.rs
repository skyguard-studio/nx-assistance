//! The client's application: whoever needs help opens it, dictates its code and
//! decides who comes in.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
#[cfg(debug_assertions)]
mod demo;
mod desk;
mod front;
mod notice;
mod once;
mod page;

use std::sync::Arc;
use std::time::Duration;

use nx_agent::{AgentConfig, Screen};
use nx_input::{TrackedInput, WinInput};
use nx_shell::{Crashed, DataFolder, Texts};
use tauri::{AppHandle, Manager, RunEvent, async_runtime};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;
use tracing::level_filters::LevelFilter;
use tracing::{error, warn};
use windows::Win32::System::SystemInformation::GetTickCount64;

use crate::desk::{Agent, EXIT_WITHIN, Request};
use crate::front::{Door, Front};

fn main() {
    let level = LevelFilter::INFO;
    let ours = [(env!("CARGO_CRATE_NAME"), level), ("nx_shell", level)];
    nx_shell::start_log(nx_agent::log_filter(level).with_targets(ours));
    // Before any window: the technician sees and clicks real pixels.
    if let Err(error) = nx_media::declare_dpi_awareness() {
        warn!(%error, "sizes may be wrong");
    }
    let Some(_only) = once::claim() else {
        return;
    };
    let texts = Texts::load(include_str!("../../src/i18n/es.json"));
    if tauri::webview_version().is_err() {
        return texts.tell(&texts.native.no_webview);
    }
    let crashed = Crashed::default();
    let data = DataFolder::create("nx-assistance");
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

/// Returns when the program is closed, and any session is finished.
fn show(texts: &Texts, data: &DataFolder, crashed: &Crashed) -> tauri::Result<()> {
    let (requests, to_attend) = mpsc::unbounded_channel();
    let door = Door::new(requests);
    let app = tauri::Builder::default()
        .manage(door.clone())
        .invoke_handler(tauri::generate_handler![
            commands::watch,
            commands::new_code,
            commands::go_back,
            commands::accept,
            commands::reject,
            commands::finish,
            commands::watch_notice,
        ])
        .on_window_event(front::on_window_event)
        .build(tauri::generate_context!())?;
    front::open(app.handle(), texts, data.path(), &door, crashed)?;

    let (closed_tx, mut closed) = watch::channel(false);
    let windows = Front::new(app.handle().clone(), door.clone());
    let closing = Closing {
        app: app.handle().clone(),
        closed: closed_tx,
    };
    async_runtime::spawn(async move {
        let _closing = closing;
        desk::run(agent(), to_attend, windows, uptime).await;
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

/// Closes the program when the desk does, also if that is because of a failure:
/// without it nothing works, and the agent finishes the session by itself.
struct Closing {
    app: AppHandle,
    closed: watch::Sender<bool>,
}

impl Drop for Closing {
    fn drop(&mut self) {
        self.closed.send_replace(true);
        // Until its pages are gone WebView2 does not let go of its files.
        for window in self.app.webview_windows().values() {
            let _ = window.destroy();
        }
        self.app.exit(0);
    }
}

/// Alive as long as the program: between sessions it goes on lifting what one
/// left down. `None` if this build has no server.
fn agent() -> Option<Agent> {
    #[cfg(debug_assertions)]
    if let Some(agent) = demo::agent() {
        return Some(agent);
    }
    let input = TrackedInput::new(WinInput::default());
    let config = AgentConfig::new(
        nx_shell::server_address()?,
        Arc::new(Screen::default()),
        Box::new(input),
    );
    Some(nx_agent::spawn(config))
}

/// Also counts the time that the PC is suspended.
fn uptime() -> Duration {
    // SAFETY: it takes nothing and cannot fail.
    Duration::from_millis(unsafe { GetTickCount64() })
}
