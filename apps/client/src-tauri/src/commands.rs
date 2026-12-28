//! What the pages may ask for. Which window may ask for what is in
//! `capabilities`, and whether it makes sense, in `desk`.

use tauri::State;
use tauri::ipc::Channel;
use tracing::warn;

use crate::desk::{Page, Request};
use crate::front::Door;
use crate::notice::Notice;
use crate::page::{NoticeEvent, PageEvent};

fn page<E: serde::Serialize + Send + Sync + 'static>(events: Channel<E>) -> Page<E> {
    Box::new(move |event| {
        // The page is gone. The one that takes its place will ask again.
        let _ = events.send(event);
    })
}

#[tauri::command]
pub fn watch(events: Channel<PageEvent>, door: State<'_, Door>) {
    door.ask(Request::Watch(page(events)));
}

#[tauri::command]
pub fn new_code(door: State<'_, Door>) {
    door.ask(Request::NewCode);
}

#[tauri::command]
pub fn go_back(door: State<'_, Door>) {
    door.ask(Request::GoBack);
}

/// Seeing the screen is not a choice: there is nothing to accept without it.
#[tauri::command]
pub fn accept(request: u32, control: bool, door: State<'_, Door>) {
    door.ask(Request::Accept { request, control });
}

#[tauri::command]
pub fn reject(request: u32, door: State<'_, Door>) {
    door.ask(Request::Reject { request });
}

#[tauri::command]
pub fn finish(door: State<'_, Door>) {
    door.ask(Request::Finish);
}

#[tauri::command]
pub fn watch_notice(events: Channel<Option<NoticeEvent>>, door: State<'_, Door>) {
    door.ask(Request::WatchNotice(page(events)));
}

#[tauri::command]
pub fn grab_notice(notice: State<'_, Notice>) {
    moved(notice.grab());
}

#[tauri::command]
pub fn drag_notice(notice: State<'_, Notice>) {
    moved(notice.drag());
}

fn moved(result: windows::core::Result<()>) {
    if let Err(error) = result {
        warn!(%error, "the notice does not move");
    }
}
