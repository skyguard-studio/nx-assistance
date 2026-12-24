//! Messages between each PC and the signaling server.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::base64_bytes;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ToServer {
    HostRegister {
        version: u16,
    },
    TechJoin {
        version: u16,
        token: String,
        session_id: String,
    },
    Relay {
        #[serde(with = "base64_bytes")]
        payload: Vec<u8>,
    },
    Resume {
        resume_token: String,
    },
    Leave,
}

// Written by hand so that tokens never reach a log, nor relayed bytes.
impl fmt::Debug for ToServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HostRegister { version } => f
                .debug_struct("HostRegister")
                .field("version", version)
                .finish(),
            Self::TechJoin {
                version,
                token: _,
                session_id,
            } => f
                .debug_struct("TechJoin")
                .field("version", version)
                .field("token", &"***")
                .field("session_id", session_id)
                .finish(),
            Self::Relay { payload } => f
                .debug_struct("Relay")
                .field("payload", &format_args!("{} bytes", payload.len()))
                .finish(),
            Self::Resume { resume_token: _ } => f
                .debug_struct("Resume")
                .field("resume_token", &"***")
                .finish(),
            Self::Leave => f.write_str("Leave"),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FromServer {
    Registered {
        session_id: String,
        expires_in_s: u32,
        resume_token: String,
    },
    Joined {
        resume_token: String,
        ice: Vec<IceServer>,
    },
    PeerJoined {
        technician: String,
        ice: Vec<IceServer>,
    },
    Relay {
        #[serde(with = "base64_bytes")]
        payload: Vec<u8>,
    },
    PeerLeft,
    Error {
        code: ErrorCode,
    },
}

impl fmt::Debug for FromServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Registered {
                session_id,
                expires_in_s,
                resume_token: _,
            } => f
                .debug_struct("Registered")
                .field("session_id", session_id)
                .field("expires_in_s", expires_in_s)
                .field("resume_token", &"***")
                .finish(),
            Self::Joined {
                resume_token: _,
                ice,
            } => f
                .debug_struct("Joined")
                .field("resume_token", &"***")
                .field("ice", ice)
                .finish(),
            Self::PeerJoined { technician, ice } => f
                .debug_struct("PeerJoined")
                .field("technician", technician)
                .field("ice", ice)
                .finish(),
            Self::Relay { payload } => f
                .debug_struct("Relay")
                .field("payload", &format_args!("{} bytes", payload.len()))
                .finish(),
            Self::PeerLeft => f.write_str("PeerLeft"),
            Self::Error { code } => f.debug_struct("Error").field("code", code).finish(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    BadCode,
    Expired,
    Busy,
    RateLimited,
    Unauthorized,
    Version,
    Malformed,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IceServer {
    pub urls: Vec<String>,
    pub username: String,
    pub credential: String,
}

impl fmt::Debug for IceServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IceServer")
            .field("urls", &self.urls)
            .field("username", &self.username)
            .field("credential", &"***")
            .finish()
    }
}
