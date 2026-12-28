//! What both applications need to be windows of Tauri that show only their own
//! pages, and that leave nothing behind.

mod data;
mod log;
mod server;
mod texts;
mod window;

pub use data::DataFolder;
pub use log::start as start_log;
pub use server::address as server_address;
pub use texts::{Native, Texts};
pub use window::{Crashed, guarded, watch_page};
