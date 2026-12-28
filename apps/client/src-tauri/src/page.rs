//! What crosses to the pages. `AgentEvent` does not, because it holds the code
//! and must not be turned into text by accident.

use std::fmt;

use serde::Serialize;

/// What the main window has to show. Each one says all that its view needs, so
/// a page that has just been loaded only has to hear the last one. The same as
/// `AgentEvent` in `src/state.ts`.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PageEvent {
    NoServer,
    Preparing,
    Code { display: String, expires_in_ms: u64 },
    CodeExpired,
    CodeInvalidated,
    NoCode,
    ConsentRequested { request: u32, technician: String },
    Connecting { technician: String, control: bool },
    Started { technician: String, control: bool },
    Reconnecting { technician: String },
    Finishing,
    Ended { reason: Reason },
    ServerUnreachable,
}

/// Why there is no session any more. Not the same as `EndReason`: here it
/// matters whether it was the person who did it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    ClientFinished,
    TechnicianFinished,
    /// Nobody answered the request.
    TimedOut,
    ConnectionLost,
    Security,
    ScreenUnavailable,
    InputUnavailable,
    /// The notice could not be in sight, and there is no session without it.
    NoticeUnavailable,
    /// The agent is gone, so nothing works any more.
    Broken,
}

/// What the notice has to show, or `None` without a session. The same as
/// `NoticeEvent` in `src/notice.ts`. It never has the code.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeEvent {
    pub technician: String,
    pub phase: Phase,
}

/// How far a session has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Connecting,
    Connected,
    /// The connection was cut, and the technician may come back.
    Reconnecting,
    Finishing,
}

// Written by hand so that neither the code nor the name reaches a log.
impl fmt::Debug for PageEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoServer => "NoServer",
            Self::Preparing => "Preparing",
            Self::Code { .. } => "Code(***)",
            Self::CodeExpired => "CodeExpired",
            Self::CodeInvalidated => "CodeInvalidated",
            Self::NoCode => "NoCode",
            Self::ConsentRequested { .. } => "ConsentRequested(***)",
            Self::Connecting { .. } => "Connecting(***)",
            Self::Started { .. } => "Started(***)",
            Self::Reconnecting { .. } => "Reconnecting(***)",
            Self::Finishing => "Finishing",
            Self::Ended { reason } => return write!(f, "Ended({reason:?})"),
            Self::ServerUnreachable => "ServerUnreachable",
        })
    }
}

impl fmt::Debug for NoticeEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoticeEvent")
            .field("technician", &"***")
            .field("phase", &self.phase)
            .finish()
    }
}
