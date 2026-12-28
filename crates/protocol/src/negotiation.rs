//! What the client's PC answers to an offer, inside a message sealed by
//! `nx-trust`. The offer itself is only its SDP, as text.

use std::fmt;

use serde::{Deserialize, Serialize};

/// What the person at the client's PC lets the technician do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    pub view: bool,
    pub control: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    /// The offer that it answers, by the sequence of the message that brought it:
    /// `SecureChannel::last_opened` here is `last_sent` there. After a cut there
    /// may be several, and an answer to an old one may still be on its way.
    pub offer: u64,
    pub sdp: String,
    pub permissions: Permissions,
}

// Written by hand so that the SDP never reaches a log.
impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Answer")
            .field("offer", &self.offer)
            .field("sdp", &format_args!("{} bytes", self.sdp.len()))
            .field("permissions", &self.permissions)
            .finish()
    }
}
