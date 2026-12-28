//! The connection of a PC, the client's or the technician's, to the server that
//! introduces them.
//!
//! The server is not trusted: it may hide, delay, repeat, reorder or make up any
//! message. So every wait has a limit here, and what a message says is for
//! `nx-trust` to verify.
//!
//! Nothing here logs what goes through it. The WebSocket library does, so
//! applications must leave it out of their logs.

mod connect;
mod limits;
mod line;

pub use connect::{AddressError, ServerAddress, SignalError};
pub use line::{Pauses, Server, Signal};
