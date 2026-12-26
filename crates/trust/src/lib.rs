//! Trust between the client (Host) and the Technician, from a dictated code.
//!
//! The server that introduces both PCs is not trusted: it, or anyone on the
//! network, may read, change, drop, replay, reorder or reflect every message.
//! The SDP offer and answer hold the DTLS fingerprints, so whoever could alter
//! them would sit in the middle of the session. This crate prevents that:
//!
//! 1. The code has 4 digits that the server knows and 8 that it never sees.
//! 2. Both ends run SPAKE2 with the 8 secret digits. Each run lets an attacker
//!    test one guess, and nothing recorded allows testing others offline.
//! 3. The resulting key authenticates every later message.
//!
//! Bodies are authenticated but **not encrypted**: the server can read them.
//!
//! # Messages
//!
//! The PAKE message is that of `spake2`: a side byte and 32 bytes. The Host is
//! side A. HKDF-SHA256 turns its result into one key per direction.
//!
//! A sealed message is `kind (1) | sequence (8, big endian) | body | tag (32)`.
//! The tag is HMAC-SHA256 of `direction (1) | kind | sequence | body`. Only the
//! body has variable length and it goes last, so two different messages never
//! give the same input. The direction is not sent: the receiver supplies it.
//!
//! # What callers must do
//!
//! - Host: call [`CodeGuard::begin_attempt`] before each [`Handshake::start`],
//!   and [`CodeGuard::succeeded`] as soon as a first message opens and is an
//!   [`Offer`](Kind::Offer). If it fails, another negotiation won: drop this
//!   one. If not, drop any other handshake or channel of the same code.
//! - Technician: never repeat a handshake without the user typing the code
//!   again. A false Host tests one guess per handshake, and nobody else counts
//!   those attempts.
//! - Both: end the connection on any [`TrustError`] of `finish` or `open`.
//!   Limit the size of a message before it gets here, as `nx-protocol` does.
//! - Both: check the [`Kind`] of every message that opens. The channel proves who
//!   sent it, not that it is the one expected now.
//! - Both: a message that is dropped is not reported. Do not wait forever, and
//!   do not take silence as an answer. A negotiation that is pending, until its
//!   first message opens, needs a limit of seconds: meanwhile it keeps out
//!   whoever has the right code.
//!
//! The code proves who was told it, not a name. A technician's name that comes
//! from the server is not proven by anything here.
//!
//! # Secrets in memory
//!
//! The secret digits and the derived keys are wiped when dropped, and live on
//! the heap so that moving them leaves no copies. This crate cannot wipe the
//! copies that `spake2` keeps (password, scalars and transcript), those that
//! the hash functions leave on the stack, nor the text given to
//! [`AccessCode::parse`] or returned by [`AccessCode::display`].

mod code;
mod pake;
mod sealed;

pub use code::{AccessCode, CodeError, CodeGuard, Secret};
pub use pake::{Handshake, Role};
pub use sealed::{Kind, SecureChannel, TrustError};
