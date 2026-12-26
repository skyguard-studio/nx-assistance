//! Every limit of the client's session, of time and of amount.

use std::time::Duration;

/// Finding the server and agreeing on TLS and WebSocket with it.
pub const CONNECT_WITHIN: Duration = Duration::from_secs(10);
/// The server's answer to a registration or to a `Resume`.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(10);
/// One message towards the server.
pub const WRITE_WITHIN: Duration = Duration::from_secs(10);
/// Longest silence of the server, which sends a ping every 20 s.
pub const SILENCE: Duration = Duration::from_secs(45);
/// How long the server keeps a place for whoever lost the connection.
pub const RESUME_WITHIN: Duration = Duration::from_secs(30);
/// Leaving the server politely. Nobody waits for it.
pub const LEAVE_WITHIN: Duration = Duration::from_secs(2);

/// Between attempts to connect: each pause is twice the one before.
pub const FIRST_PAUSE: Duration = Duration::from_secs(1);
pub const LONGEST_PAUSE: Duration = Duration::from_secs(60);
/// A connection that lasts this long makes the pauses start again. One that
/// ends sooner does not, or a server that takes and drops connections would
/// keep this PC busy.
pub const STEADY: Duration = Duration::from_secs(60);

/// From a technician's arrival to its first valid message. Its app only has to
/// find its own network addresses meanwhile.
pub const NEGOTIATION_WITHIN: Duration = Duration::from_secs(20);
/// For the person to read who asks, and decide.
pub const CONSENT_WITHIN: Duration = Duration::from_secs(120);
/// Preparing the direct connection. `HostPeer` gives the relays 2 s.
pub const ACCEPT_WITHIN: Duration = Duration::from_secs(10);

/// For the reason of the ending to reach the technician.
pub const FAREWELL_WITHIN: Duration = Duration::from_millis(500);
/// Closing the direct connection.
pub const CLOSE_WITHIN: Duration = Duration::from_secs(3);
/// For the video source to stop once the connection is closed.
pub const SOURCE_STOPS_WITHIN: Duration = Duration::from_secs(1);

/// One event for the mouse or the keyboard, which may have to wait for what
/// other programs do with it.
pub const INPUT_WITHIN: Duration = Duration::from_secs(3);
/// For the keys to be lifted once the session is over.
pub const RELEASE_WITHIN: Duration = Duration::from_secs(1);

/// Between two questions to the mouse and the keyboard on whether they still
/// refuse what the technician does.
pub const ASK_AGAIN_AFTER: Duration = Duration::from_millis(250);

/// Before trying again to tell something about the screen, after there was no
/// room for it on the way to the technician.
pub const ROOM_AFTER: Duration = Duration::from_millis(50);

/// Longest name of a technician, in characters.
pub const MAX_NAME: usize = 64;
/// Commands and events that may wait between the app and the session.
pub const MAX_APP_QUEUE: usize = 32;
/// Messages that may wait in each direction between the session and the
/// connection to the server.
pub const MAX_SIGNAL_QUEUE: usize = 16;
/// Events that may wait for the mouse and the keyboard: some 10 s of somebody
/// who types fast.
pub const MAX_WAITING_INPUT: usize = 256;
