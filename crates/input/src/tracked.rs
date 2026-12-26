//! Remembers what is down, to be able to lift it.

use std::ops::RangeInclusive;

use nx_protocol::InputEvent;

use crate::{InputError, InputSink};

const LAST_BUTTON: u8 = 4;

/// The codes that a key may have. They are 7 bits: the eighth one says that the
/// key was lifted, and zero that the keyboard failed. Which of them exist, with
/// a prefix or without it, depends on each layout. Those that do not exist in
/// that of the client do nothing.
const SCANCODES: RangeInclusive<u16> = 1..=0x7f;

/// Passes on what it hears, and remembers which keys and buttons are down.
/// `ReleaseAll` lifts them, and so does dropping it.
///
/// Windows may refuse to lift one, and then it stays down although nobody holds
/// it. It is lifted as soon as Windows allows it: when `still_refuses` is asked,
/// and before any other event has an effect. Otherwise a click could arrive with
/// a Ctrl that was let go of long ago.
///
/// The technician is not trusted: a button or a key that nobody has is ignored,
/// so what may be down is never more than a few hundred.
pub struct TrackedInput<S: InputSink> {
    sink: S,
    /// In the order in which they were pressed.
    down: Vec<Down>,
}

/// A key or a button that is down in this PC.
struct Down {
    /// What would lift it.
    release: InputEvent,
    /// The technician does not hold it any more.
    let_go: bool,
}

impl<S: InputSink> TrackedInput<S> {
    pub fn new(sink: S) -> Self {
        Self {
            sink,
            down: Vec::new(),
        }
    }

    fn release_all(&mut self) -> Result<(), InputError> {
        for down in &mut self.down {
            down.let_go = true;
        }
        self.lift_let_go()
    }

    /// What has no effect is still down: the next time tries again.
    fn lift_let_go(&mut self) -> Result<(), InputError> {
        // The last one first, so that no key is left without its modifier.
        let let_go = self.down.iter().rev().filter(|down| down.let_go);
        let releases: Vec<_> = let_go.map(|down| down.release).collect();
        if releases.is_empty() {
            return Ok(());
        }
        let left = self.sink.lift(&releases);
        self.down
            .retain(|down| !down.let_go || left.contains(&down.release));
        match left.is_empty() {
            true => Ok(()),
            false => Err(InputError::Refused),
        }
    }
}

impl<S: InputSink> InputSink for TrackedInput<S> {
    fn apply(&mut self, e: &InputEvent) -> Result<(), InputError> {
        let change = match *e {
            InputEvent::ReleaseAll => return self.release_all(),
            InputEvent::MouseMove { .. } | InputEvent::Wheel { .. } => None,
            InputEvent::MouseButton { button, down } if button <= LAST_BUTTON => Some((
                InputEvent::MouseButton {
                    button,
                    down: false,
                },
                down,
            )),
            InputEvent::Key {
                scancode,
                extended,
                down,
            } if SCANCODES.contains(&scancode) => Some((
                InputEvent::Key {
                    scancode,
                    extended,
                    down: false,
                },
                down,
            )),
            InputEvent::MouseButton { .. } | InputEvent::Key { .. } => return Ok(()),
        };
        // If something cannot be lifted yet, this event may be what puts an end
        // to that, such as a click on another window.
        let _ = self.lift_let_go();
        let Some((release, down)) = change else {
            return self.sink.apply(e);
        };
        let known = self.down.iter().position(|known| known.release == release);
        if down {
            // Before anything else, as the sink may panic once it is down.
            match known {
                Some(at) => self.down[at].let_go = false,
                None => self.down.push(Down {
                    release,
                    let_go: false,
                }),
            }
            let result = self.sink.apply(e);
            if result.is_err() && known.is_none() {
                // It never went down. To lift it would be the end of a click
                // that did not begin, maybe on another window.
                self.down.pop();
            }
            return result;
        }
        if let Some(at) = known {
            self.down[at].let_go = true;
            self.sink.apply(e)?;
            self.down.remove(at);
        }
        Ok(())
    }

    fn still_refuses(&mut self) -> bool {
        // Of several windows that refused, one may not do it any more. What was
        // for that one is lifted, and then the others count.
        self.sink.still_refuses() || self.lift_let_go().is_err() || self.sink.still_refuses()
    }
}

impl<S: InputSink> Drop for TrackedInput<S> {
    fn drop(&mut self) {
        // Nobody is left to try again.
        let _ = self.release_all();
    }
}
