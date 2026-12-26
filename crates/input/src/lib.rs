//! Mouse and keyboard of the client's PC, moved by the technician.
//!
//! What is typed never reaches a log, and neither do these errors say it.

use std::fmt;

use nx_protocol::InputEvent;

/// Where the technician's mouse and keyboard end up.
pub trait InputSink: Send {
    /// Does what the event says. `ReleaseAll` lifts every key and button that
    /// is still down, and does nothing if none is.
    ///
    /// An error does not mean that the next event will fail too.
    fn apply(&mut self, e: &InputEvent) -> Result<(), InputError>;
}

/// Why an event had no effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputError {
    /// Windows did not take it, as when the window in front belongs to an
    /// administrator.
    Refused,
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Refused => "Windows refused the input",
        })
    }
}

impl std::error::Error for InputError {}
