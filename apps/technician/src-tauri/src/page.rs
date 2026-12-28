//! What crosses to the page. An SDP only does as the result of `send_offer`:
//! there is no event with one.

use std::fmt;
use std::sync::Arc;

use serde::Serialize;

/// How the page hears of what it has not asked for. The same as `RustEvent` in
/// `src/rust.ts`.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PageEvent {
    /// The client's PC, or the server, ended it through the server.
    Ended { reason: Problem },
    /// A key that Windows has not got, as it is for the client's PC.
    #[cfg_attr(not(test), expect(dead_code, reason = "its hook comes next"))]
    Key(Key),
    /// The person closes the window: the page has to finish the session and say
    /// so with `closed`.
    Closing,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Key {
    pub scancode: u16,
    pub extended: bool,
    pub down: bool,
    /// It was already down.
    pub repeat: bool,
}

/// Never blocks. Nothing happens if that page is gone.
pub type Page = Arc<dyn Fn(PageEvent) + Send + Sync>;

/// Why there is no session, or not any more. The same as `Problem` in
/// `src/state.ts`, which has a text for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Problem {
    MalformedCode,
    BadCode,
    WrongCode,
    Busy,
    RateLimited,
    Unauthorized,
    Version,
    NoService,
    Rejected,
    CodeGone,
    ClientFinished,
    ConnectionLost,
    Security,
    ScreenUnavailable,
    InputUnavailable,
    /// The technician left. There is nothing to tell.
    Cancelled,
    /// The page asked for something that makes no sense now.
    Refused,
}

/// What the client's PC answered, already verified. Only `signal.rs` makes one.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Accepted {
    pub sdp: String,
    /// Or only to look.
    pub control: bool,
}

// Written by hand so that neither a key nor an SDP reaches a log.
impl fmt::Debug for PageEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended { reason } => write!(f, "Ended({reason:?})"),
            Self::Key(_) => f.write_str("Key(***)"),
            Self::Closing => f.write_str("Closing"),
        }
    }
}

impl fmt::Debug for Accepted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Accepted")
            .field("sdp", &format_args!("{} bytes", self.sdp.len()))
            .field("control", &self.control)
            .finish()
    }
}
