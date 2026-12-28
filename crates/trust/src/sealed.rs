//! Authenticated messages, once both ends share keys.

use std::fmt;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::pake::Role;

const KIND_LEN: usize = 1;
const HEADER_LEN: usize = KIND_LEN + size_of::<u64>();
const TAG_LEN: usize = 32;

pub(crate) type Key = Zeroizing<Vec<u8>>;

/// Why the other end is not trusted. It carries no detail on purpose: saying
/// which check failed would only help whoever is probing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustError {
    /// Another code, or a message altered, repeated, out of order or made up.
    InvalidMessage,
    /// The Host cannot send before it opens a valid message.
    HostMustWait,
    /// A check failed before, and the channel no longer serves.
    Closed,
}

impl fmt::Display for TrustError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidMessage => "invalid message",
            Self::HostMustWait => "host must wait for the technician",
            Self::Closed => "channel closed",
        })
    }
}

impl std::error::Error for TrustError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Offer,
    Answer,
    Rejected,
    End,
}

impl Kind {
    fn to_byte(self) -> u8 {
        match self {
            Self::Offer => 1,
            Self::Answer => 2,
            Self::Rejected => 3,
            Self::End => 4,
        }
    }

    fn from_byte(byte: u8) -> Option<Self> {
        Some(match byte {
            1 => Self::Offer,
            2 => Self::Answer,
            3 => Self::Rejected,
            4 => Self::End,
            _ => return None,
        })
    }
}

/// Seals and opens the messages between both ends.
pub struct SecureChannel {
    role: Role,
    /// `None` after a failed check: without keys nothing can be sent or opened.
    keys: Option<Keys>,
    last_sent: u64,
    /// Sequences start at 1, so 0 means that nothing valid has arrived.
    last_opened: u64,
}

struct Keys {
    send: Key,
    receive: Key,
}

impl SecureChannel {
    pub(crate) fn new(role: Role, send: Key, receive: Key) -> Self {
        Self {
            role,
            keys: Some(Keys { send, receive }),
            last_sent: 0,
            last_opened: 0,
        }
    }

    /// The Host fails with [`TrustError::HostMustWait`] until it opens a valid
    /// message: the technician is the first to prove that it knows the code.
    pub fn seal(&mut self, kind: Kind, body: &[u8]) -> Result<Vec<u8>, TrustError> {
        let keys = self.keys.as_ref().ok_or(TrustError::Closed)?;
        if self.role == Role::Host && self.last_opened == 0 {
            return Err(TrustError::HostMustWait);
        }
        self.last_sent = self.last_sent.checked_add(1).ok_or(TrustError::Closed)?;

        let mut msg = Vec::with_capacity(HEADER_LEN + body.len() + TAG_LEN);
        msg.push(kind.to_byte());
        msg.extend_from_slice(&self.last_sent.to_be_bytes());
        msg.extend_from_slice(body);
        let tag = mac(&keys.send, self.role, &msg).finalize().into_bytes();
        msg.extend_from_slice(&tag);
        Ok(msg)
    }

    /// The sequence of the last message sealed here, or 0. For the other end it is
    /// that of the same message.
    pub fn last_sent(&self) -> u64 {
        self.last_sent
    }

    /// The sequence of the last message opened here, or 0.
    pub fn last_opened(&self) -> u64 {
        self.last_opened
    }

    /// Any failure closes the channel for good.
    pub fn open(&mut self, msg: &[u8]) -> Result<(Kind, Vec<u8>), TrustError> {
        let keys = self.keys.as_ref().ok_or(TrustError::Closed)?;
        let peer = match self.role {
            Role::Host => Role::Technician,
            Role::Technician => Role::Host,
        };
        match verify(&keys.receive, peer, self.last_opened, msg) {
            Some((kind, sequence, body)) => {
                self.last_opened = sequence;
                Ok((kind, body.to_vec()))
            }
            None => {
                self.keys = None;
                Err(TrustError::InvalidMessage)
            }
        }
    }
}

impl fmt::Debug for SecureChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecureChannel")
            .field("role", &self.role)
            .finish_non_exhaustive()
    }
}

fn verify<'a>(
    key: &Key,
    sender: Role,
    last_opened: u64,
    msg: &'a [u8],
) -> Option<(Kind, u64, &'a [u8])> {
    let (signed, tag) = msg.split_last_chunk::<TAG_LEN>()?;
    // Compares in constant time. Nothing is interpreted before this.
    mac(key, sender, signed).verify_slice(tag).ok()?;

    let (header, body) = signed.split_first_chunk::<HEADER_LEN>()?;
    let (kind, sequence) = header.split_first_chunk::<KIND_LEN>()?;
    let kind = Kind::from_byte(kind[0])?;
    let sequence = u64::from_be_bytes(sequence.try_into().ok()?);
    (sequence > last_opened).then_some((kind, sequence, body))
}

fn mac(key: &Key, sender: Role, signed: &[u8]) -> Hmac<Sha256> {
    let direction = match sender {
        Role::Host => 1,
        Role::Technician => 2,
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(&[direction]);
    mac.update(signed);
    mac
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(byte: u8) -> Key {
        Zeroizing::new(vec![byte; 32])
    }

    fn tag(key: u8, input: &[u8]) -> Vec<u8> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&[key; 32]).unwrap();
        mac.update(input);
        mac.finalize().into_bytes().to_vec()
    }

    #[test]
    fn layout_is_the_documented_one() {
        let mut tech = SecureChannel::new(Role::Technician, key(1), key(2));
        tech.seal(Kind::Offer, b"").unwrap();
        let signed = b"\x04\0\0\0\0\0\0\0\x02body";
        let expected = [&signed[..], &tag(1, &[b"\x02", &signed[..]].concat())].concat();
        assert_eq!(tech.seal(Kind::End, b"body").unwrap(), expected);

        let signed = b"\x02\0\0\0\0\0\0\0\x07sdp";
        let msg = [&signed[..], &tag(2, &[b"\x01", &signed[..]].concat())].concat();
        assert_eq!(tech.open(&msg), Ok((Kind::Answer, b"sdp".to_vec())));
    }

    /// The direction protects by itself, even if both keys were the same.
    #[test]
    fn direction_is_authenticated() {
        let mut tech = SecureChannel::new(Role::Technician, key(1), key(1));
        let offer = tech.seal(Kind::Offer, b"sdp").unwrap();
        assert_eq!(tech.open(&offer), Err(TrustError::InvalidMessage));
    }

    #[test]
    fn authentic_but_impossible_messages_fail() {
        for signed in [
            &b""[..],
            b"\x01\0\0\0\0\0\0\0",
            b"\0\0\0\0\0\0\0\0\x01",
            b"\x05\0\0\0\0\0\0\0\x01",
            b"\x01\0\0\0\0\0\0\0\0",
        ] {
            let mut host = SecureChannel::new(Role::Host, key(1), key(2));
            let msg = [signed, &tag(2, &[b"\x02", signed].concat())].concat();
            assert_eq!(host.open(&msg), Err(TrustError::InvalidMessage));
            assert_eq!(host.seal(Kind::End, b""), Err(TrustError::Closed));
        }
    }

    #[test]
    fn sequences_run_out_without_panic_or_repetition() {
        let mut tech = SecureChannel::new(Role::Technician, key(1), key(2));
        tech.last_sent = u64::MAX - 1;
        tech.seal(Kind::End, b"").unwrap();
        for _ in 0..2 {
            assert_eq!(tech.seal(Kind::End, b""), Err(TrustError::Closed));
        }
    }
}
