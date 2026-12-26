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
/// The technician is not trusted: a button or a key that nobody has is ignored,
/// so what may be down is never more than a few hundred.
pub struct TrackedInput<S: InputSink> {
    sink: S,
    /// What would lift each one, in the order in which they were pressed.
    releases: Vec<InputEvent>,
}

impl<S: InputSink> TrackedInput<S> {
    pub fn new(sink: S) -> Self {
        Self {
            sink,
            releases: Vec::new(),
        }
    }

    /// What had no effect is still down: the next time tries again.
    fn release_all(&mut self) -> Result<(), InputError> {
        // The last one first, so that no key is left without its modifier.
        let releases: Vec<_> = self.releases.iter().rev().copied().collect();
        let left = releases.len().saturating_sub(self.sink.lift(&releases));
        self.releases.truncate(left);
        match left {
            0 => Ok(()),
            _ => Err(InputError::Refused),
        }
    }
}

impl<S: InputSink> InputSink for TrackedInput<S> {
    fn apply(&mut self, e: &InputEvent) -> Result<(), InputError> {
        let (release, down) = match *e {
            InputEvent::ReleaseAll => return self.release_all(),
            InputEvent::MouseMove { .. } | InputEvent::Wheel { .. } => return self.sink.apply(e),
            InputEvent::MouseButton { button, down } if button <= LAST_BUTTON => (
                InputEvent::MouseButton {
                    button,
                    down: false,
                },
                down,
            ),
            InputEvent::Key {
                scancode,
                extended,
                down,
            } if SCANCODES.contains(&scancode) => (
                InputEvent::Key {
                    scancode,
                    extended,
                    down: false,
                },
                down,
            ),
            InputEvent::MouseButton { .. } | InputEvent::Key { .. } => return Ok(()),
        };
        let known = self.releases.iter().position(|known| *known == release);
        if down {
            // Before anything else, as the sink may panic once it is down.
            if known.is_none() {
                self.releases.push(release);
            }
            return self.sink.apply(e);
        }
        if let Some(at) = known {
            self.sink.apply(e)?;
            self.releases.remove(at);
        }
        Ok(())
    }

    fn still_refuses(&mut self) -> bool {
        self.sink.still_refuses()
    }
}

impl<S: InputSink> Drop for TrackedInput<S> {
    fn drop(&mut self) {
        // Nobody is left to try again.
        let _ = self.release_all();
    }
}
