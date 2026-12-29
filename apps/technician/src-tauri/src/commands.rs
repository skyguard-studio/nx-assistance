//! What the page may ask for. The page is given to it by `capabilities`, and
//! whether what it asks makes sense is decided in `signal`.

use nx_protocol::IceServer;
use tauri::State;
use tauri::ipc::Channel;
use tokio::sync::oneshot;

use crate::front::Door;
use crate::key::{KeyFile, KeyProblem};
use crate::page::{Accepted, PageEvent, Problem};
use crate::signal::{Reply, Request};

#[tauri::command]
pub fn watch(events: Channel<PageEvent>, door: State<'_, Door>) {
    door.ask(Request::Watch(std::sync::Arc::new(move |event| {
        // The page is gone. The one that takes its place will ask again.
        let _ = events.send(event);
    })));
}

/// Never gives the key back: only whether there is one.
#[tauri::command]
pub fn has_key(file: State<'_, KeyFile>) -> bool {
    file.load().is_some()
}

#[tauri::command]
pub fn set_key(key: String, file: State<'_, KeyFile>) -> Result<(), KeyProblem> {
    file.save(&key)
}

#[tauri::command]
pub async fn connect(code: String, door: State<'_, Door>) -> Result<Vec<IceServer>, Problem> {
    answer(&door, |reply| Request::Connect { code, reply }).await
}

#[tauri::command]
pub async fn send_offer(sdp: String, door: State<'_, Door>) -> Result<Accepted, Problem> {
    answer(&door, |reply| Request::Offer { sdp, reply }).await
}

#[tauri::command]
pub fn connected(door: State<'_, Door>) {
    door.ask(Request::Connected);
}

#[tauri::command]
pub fn lost(door: State<'_, Door>) {
    door.ask(Request::Lost);
}

#[tauri::command]
pub fn image_focus(has_it: bool, door: State<'_, Door>) {
    door.ask(Request::ImageFocus(has_it));
}

#[tauri::command]
pub fn finish(door: State<'_, Door>, lost: bool) {
    door.ask(Request::Finish { lost });
}

#[tauri::command]
pub fn closed(door: State<'_, Door>) {
    door.ask(Request::Closed);
}

async fn answer<T>(door: &Door, request: impl FnOnce(Reply<T>) -> Request) -> Result<T, Problem> {
    let (reply, answer) = oneshot::channel();
    door.ask(request(reply));
    // Nobody answers once the program is closing.
    answer.await.unwrap_or(Err(Problem::Cancelled))
}
