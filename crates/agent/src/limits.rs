//! Every limit of the client's session, of time and of amount. Those of the
//! connection to the server are in `nx-signal`.

use std::time::Duration;

/// From a technician's arrival to its first valid message. Its app only has to
/// find its own network addresses meanwhile.
pub const NEGOTIATION_WITHIN: Duration = Duration::from_secs(20);
/// For the person to read who asks, and decide.
pub const CONSENT_WITHIN: Duration = Duration::from_secs(120);
/// Preparing the direct connection. `HostPeer` gives the relays 2 s.
pub const ACCEPT_WITHIN: Duration = Duration::from_secs(10);

/// For the technician to come back after a cut, whatever it tries meanwhile.
pub const RECOVER_WITHIN: Duration = Duration::from_secs(30);
/// `HostPeer` notices a cut after 5 s of silence. If it took longer than this,
/// the PC was suspended.
pub const CUT_NOTICED_WITHIN: Duration = Duration::from_secs(6);
/// Between two looks at the clock during a cut. The time that this PC spends
/// suspended counts, but does not end any wait.
pub const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(1);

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
/// Events that may wait for the mouse and the keyboard: some 10 s of somebody
/// who types fast. The wheel does not turn any more once there is half as many.
pub const MAX_WAITING_INPUT: usize = 256;
