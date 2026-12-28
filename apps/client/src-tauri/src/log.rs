//! There is no log unless somebody asks for it, to find out what fails between
//! two PCs. It never has the code, the name or what is typed.

use std::fs::OpenOptions;
use std::sync::Mutex;

use nx_agent::log_filter;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::prelude::*;

/// Writes to the file that `NX_LOG_FILE` says, at the end if there is one.
pub fn start() {
    let Some(path) = std::env::var_os("NX_LOG_FILE") else {
        return;
    };
    let Ok(file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let lines = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(Mutex::new(file));
    let level = LevelFilter::INFO;
    tracing_subscriber::registry()
        .with(lines)
        .with(log_filter(level).with_target(env!("CARGO_CRATE_NAME"), level))
        .init();
}
