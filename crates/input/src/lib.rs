//! Mouse and keyboard of the client's PC, moved by the technician.
//!
//! What is typed never reaches a log, and neither do these errors say it.
//!
//! In the product the sink is `TrackedInput::new(WinInput::default())`.

mod tracked;
mod win;

use std::fmt;

use nx_protocol::InputEvent;

pub use tracked::TrackedInput;
pub use win::WinInput;

/// Where the technician's mouse and keyboard end up.
///
/// # Who calls it
///
/// `nx-agent` gives it a thread of its own, always the same one, for as long as
/// there is an agent. It is created somewhere else, so whatever belongs to a
/// thread has to be prepared in the first `apply`.
///
/// All the sessions share it, one after another. The last event of each one is
/// a `ReleaseAll`, whatever the reason for its ending, and only then does the
/// next one begin. That is the time to forget everything about the session,
/// except what could not be lifted. A session that may only look does not use
/// it.
///
/// Nothing calls it if the process exits by itself: see `nx_agent::spawn`.
pub trait InputSink: Send {
    /// Does what the event says. `ReleaseAll` lifts every key and button that
    /// is still down, and does nothing if none is. It may also come from the
    /// technician, in the middle of a session.
    ///
    /// An error means that this event had no effect, and the session goes on. So
    /// a press that is refused must leave nothing down: nobody will lift it.
    ///
    /// # How long it may take
    ///
    /// As little as possible: the events that come meanwhile wait, and the
    /// technician notices from some tens of milliseconds on. It may block, as
    /// Windows does while other programs look at each event. But a call that
    /// lasts more than 3 s, or too many events waiting, ends the session with
    /// `EndReason::InputUnavailable`. That does not interrupt the call. Until it
    /// returns, and `ReleaseAll` after it, no other session can have control.
    ///
    /// # Panics
    ///
    /// A panic ends the session in the same way, but the sink goes on being
    /// used: for `ReleaseAll` right after, which must then lift even what the
    /// failed call pressed, and for the next sessions. Its message is not
    /// hidden, so it must not say what was typed.
    fn apply(&mut self, e: &InputEvent) -> Result<(), InputError>;

    /// Does several releases in that order, all at once if it can. It returns
    /// those that had no effect: they are still down.
    fn lift(&mut self, releases: &[InputEvent]) -> Vec<InputEvent> {
        let is_down = |release: &InputEvent| self.apply(release).is_err();
        releases.iter().copied().filter(is_down).collect()
    }

    /// Whether the last event that it refused would be refused again, or what
    /// had to be lifted could not be yet. This is the time to try, as nobody
    /// may send anything else.
    ///
    /// After a refusal it is asked several times per second until it says
    /// `false`, which is how the technician hears that it is over. If what is
    /// refused is the last `ReleaseAll` of a session, that goes on without a
    /// session, or during the next one. The same limits as for `apply` hold.
    fn still_refuses(&mut self) -> bool {
        false
    }
}

/// Why an event had no effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputError {
    /// Windows did not take it, as when the window in front belongs to an
    /// administrator.
    Refused,
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Refused => "Windows refused the input",
        })
    }
}

impl std::error::Error for InputError {}
