//! Every limit of the connection to the server, of time and of amount.

use std::time::Duration;

/// Finding the server and agreeing on TLS and WebSocket with it.
pub const CONNECT_WITHIN: Duration = Duration::from_secs(10);
/// The server's answer to whoever asks for a place.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(10);
/// One message towards the server.
pub const WRITE_WITHIN: Duration = Duration::from_secs(10);
/// Longest silence of the server, which sends a ping every 20 s.
pub const SILENCE: Duration = Duration::from_secs(45);
/// The same once somebody doubts that the connection is alive.
pub const CHECK_WITHIN: Duration = Duration::from_secs(3);
/// How long the server keeps a place for whoever lost the connection.
pub const RESUME_WITHIN: Duration = Duration::from_secs(30);
/// Leaving the server politely. Nobody waits for it.
pub const LEAVE_WITHIN: Duration = Duration::from_secs(2);

/// Between attempts to connect: each pause is twice the one before.
pub const FIRST_PAUSE: Duration = Duration::from_secs(1);
pub const LONGEST_PAUSE: Duration = Duration::from_secs(60);
/// Between attempts to come back to a place, which is lost in 30 s. The server
/// lets an address try 60 times a minute.
pub const LONGEST_RESUME_PAUSE: Duration = Duration::from_secs(2);
/// A connection that lasts this long makes the pauses start again. One that
/// ends sooner does not, or a server that takes and drops connections would
/// keep this PC busy.
pub const STEADY: Duration = Duration::from_secs(60);

/// Messages that may wait in each direction between the session and the
/// connection to the server.
pub const MAX_SIGNAL_QUEUE: usize = 16;
