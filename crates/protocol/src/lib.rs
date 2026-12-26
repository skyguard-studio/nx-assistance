//! Messages shared by the client, the technician and the server.
//!
//! The wire format is JSON with a camelCase `type` tag; byte strings are base64.
//! Everything decoded here comes from an untrusted peer.

mod base64_bytes;
mod channel;
mod negotiation;
mod signal;

use std::fmt;

use serde::Serialize;
use serde::de::DeserializeOwned;

pub use channel::{CURSOR_SLOTS, ControlMessage, EndReason, InputEvent, MAX_CURSOR_SIDE};
pub use negotiation::{Answer, Permissions};
pub use signal::{ErrorCode, FromServer, IceServer, ToServer};

pub const PROTOCOL_VERSION: u16 = 1;
/// Largest message accepted from the signaling server or a client of it.
pub const MAX_SIGNAL_BYTES: usize = 64 * 1024;
/// Largest message accepted on a peer-to-peer data channel.
pub const MAX_CHANNEL_BYTES: usize = 16 * 1024;

/// Why a message was refused. It carries no detail on purpose: parser messages
/// quote the input, which may hold secrets, and end up in logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    TooLarge,
    Malformed,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooLarge => "message too large",
            Self::Malformed => "malformed message",
        })
    }
}

impl std::error::Error for DecodeError {}

pub fn decode_signal<T: DeserializeOwned>(b: &[u8]) -> Result<T, DecodeError> {
    decode(b, MAX_SIGNAL_BYTES)
}

pub fn decode_channel<T: DeserializeOwned>(b: &[u8]) -> Result<T, DecodeError> {
    decode(b, MAX_CHANNEL_BYTES)
}

fn decode<T: DeserializeOwned>(b: &[u8], max: usize) -> Result<T, DecodeError> {
    if b.len() > max {
        return Err(DecodeError::TooLarge);
    }
    serde_json::from_slice(b).map_err(|_| DecodeError::Malformed)
}

/// Serializes one of this crate's messages.
///
/// # Panics
///
/// If `v` cannot be written as JSON, which no type of this crate can cause.
pub fn encode<T: Serialize>(v: &T) -> Vec<u8> {
    serde_json::to_vec(v).expect("protocol messages are always valid JSON")
}
