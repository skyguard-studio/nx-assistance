//! What stays down, with a mouse and a keyboard that the test plays. The real
//! ones are in `hardware`.

mod hardware;

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use nx_input::{InputError, InputSink, TrackedInput};
use nx_protocol::InputEvent;
use proptest::prelude::*;

const CTRL: InputEvent = key(0x1d, true);
const A: InputEvent = key(0x1e, true);
const MAIN: InputEvent = button(0, true);
const MOVE: InputEvent = InputEvent::MouseMove { x: 1, y: 2 };
const WHEEL: InputEvent = InputEvent::Wheel { dx: 0, dy: 120 };

const REFUSED: Result<(), InputError> = Err(InputError::Refused);

const fn key(scancode: u16, down: bool) -> InputEvent {
    InputEvent::Key {
        scancode,
        extended: false,
        down,
    }
}

const fn button(button: u8, down: bool) -> InputEvent {
    InputEvent::MouseButton { button, down }
}

fn up(event: InputEvent) -> InputEvent {
    match event {
        InputEvent::Key {
            scancode, extended, ..
        } => InputEvent::Key {
            scancode,
            extended,
            down: false,
        },
        InputEvent::MouseButton { button, .. } => InputEvent::MouseButton {
            button,
            down: false,
        },
        other => other,
    }
}

/// What the sink does with an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Works,
    Refuses,
    /// Once it has done it, which is the worst moment.
    Panics,
}

#[derive(Default)]
struct Desk {
    heard: Vec<InputEvent>,
    /// For the next events. After them, it works.
    next: Vec<Next>,
    /// Keys and buttons, by kind and code.
    down: BTreeSet<(u8, u16)>,
    refuses: bool,
}

/// The mouse and the keyboard of the test, seen from both sides.
#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Desk>>);

impl Fake {
    fn desk(&self) -> MutexGuard<'_, Desk> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What it has heard since the last time.
    fn heard(&self) -> Vec<InputEvent> {
        std::mem::take(&mut self.desk().heard)
    }

    fn will(&self, next: impl IntoIterator<Item = Next>) {
        self.desk().next = next.into_iter().collect();
    }

    fn down(&self) -> usize {
        self.desk().down.len()
    }
}

impl InputSink for Fake {
    fn apply(&mut self, e: &InputEvent) -> Result<(), InputError> {
        let mut desk = self.desk();
        desk.heard.push(*e);
        let next = match desk.next.is_empty() {
            true => Next::Works,
            false => desk.next.remove(0),
        };
        if next == Next::Refuses {
            return Err(InputError::Refused);
        }
        let done = match *e {
            InputEvent::Key {
                scancode,
                extended,
                down,
            } => Some(((u8::from(extended), scancode), down)),
            InputEvent::MouseButton { button, down } => Some(((2, button.into()), down)),
            _ => None,
        };
        match done {
            Some((what, true)) => _ = desk.down.insert(what),
            Some((what, false)) => _ = desk.down.remove(&what),
            None => {}
        }
        drop(desk);
        assert_ne!(next, Next::Panics, "on purpose");
        Ok(())
    }

    fn still_refuses(&mut self) -> bool {
        self.desk().refuses
    }
}

fn tracked() -> (TrackedInput<Fake>, Fake) {
    let fake = Fake::default();
    (TrackedInput::new(fake.clone()), fake)
}

/// They all have an effect, or nothing to do.
fn apply(input: &mut TrackedInput<Fake>, events: &[InputEvent]) {
    for event in events {
        assert_eq!(input.apply(event), Ok(()));
    }
}

fn panics(input: &mut TrackedInput<Fake>, event: InputEvent) {
    let result = catch_unwind(AssertUnwindSafe(|| input.apply(&event)));
    assert!(result.is_err(), "it did not panic");
}

#[test]
fn release_all_lifts_everything_pressed() {
    let (mut input, fake) = tracked();
    apply(&mut input, &[CTRL, A, MAIN]);
    assert_eq!(fake.heard(), [CTRL, A, MAIN]);
    apply(&mut input, &[InputEvent::ReleaseAll]);
    // The last one first, so that no key is left without its modifier.
    assert_eq!(fake.heard(), [up(MAIN), up(A), up(CTRL)]);
    // There is nothing else to lift.
    apply(&mut input, &[InputEvent::ReleaseAll]);
    drop(input);
    assert_eq!(fake.heard(), []);
}

#[test]
fn drop_releases_pressed_keys() {
    let (mut input, fake) = tracked();
    apply(&mut input, &[CTRL, A, MAIN]);
    drop(input);
    assert_eq!(fake.down(), 0);
}

#[test]
fn duplicate_up_is_ignored() {
    let (mut input, fake) = tracked();
    apply(&mut input, &[up(A), up(MAIN), A, up(A), up(A)]);
    assert_eq!(fake.heard(), [A, up(A)]);
}

/// It is how a keyboard repeats.
#[test]
fn a_repeated_press_goes_on_and_is_lifted_once() {
    let (mut input, fake) = tracked();
    apply(&mut input, &[A, A, A]);
    assert_eq!(fake.heard(), [A, A, A]);
    apply(&mut input, &[InputEvent::ReleaseAll]);
    assert_eq!(fake.heard(), [up(A)]);
}

#[test]
fn the_two_keys_of_a_scancode_are_not_the_same() {
    let (mut input, fake) = tracked();
    let right = |down| InputEvent::Key {
        scancode: 0x1d,
        extended: true,
        down,
    };
    apply(&mut input, &[CTRL, right(true), right(false)]);
    assert_eq!(fake.heard(), [CTRL, right(true), right(false)]);
    apply(&mut input, &[InputEvent::ReleaseAll]);
    assert_eq!(fake.heard(), [up(CTRL)]);
}

#[test]
fn movements_and_turns_only_pass() {
    let (mut input, fake) = tracked();
    apply(&mut input, &[MOVE, WHEEL, InputEvent::ReleaseAll]);
    assert_eq!(fake.heard(), [MOVE, WHEEL]);
    fake.will([Next::Refuses, Next::Refuses]);
    assert_eq!(input.apply(&MOVE), REFUSED);
    assert_eq!(input.apply(&WHEEL), REFUSED);
}

/// The technician may send any number.
#[test]
fn what_no_mouse_or_keyboard_has_is_ignored() {
    let (mut input, fake) = tracked();
    for down in [true, false] {
        for scancode in (0..=u16::MAX).filter(|code| !(1..=0x7f).contains(code)) {
            apply(&mut input, &[key(scancode, down)]);
        }
        for number in 5..=u8::MAX {
            apply(&mut input, &[button(number, down)]);
        }
    }
    apply(&mut input, &[InputEvent::ReleaseAll]);
    assert_eq!(fake.heard(), []);
}

#[test]
fn a_thousand_different_keys_are_a_few() {
    /// Each scancode of 7 bits, with its prefix and without it, and 5 buttons.
    const MOST: usize = 2 * 0x7f + 5;
    let (mut input, fake) = tracked();
    for n in 0..1_000 {
        let pressed = InputEvent::Key {
            scancode: n / 2,
            extended: n % 2 == 1,
            down: true,
        };
        apply(&mut input, &[pressed, button(n as u8, true)]);
    }
    assert_eq!(fake.down(), MOST);
    fake.heard();
    apply(&mut input, &[InputEvent::ReleaseAll]);
    assert_eq!(fake.down(), 0);
    assert_eq!(fake.heard().len(), MOST);
}

#[test]
fn what_a_failed_call_pressed_is_lifted_too() {
    let (mut input, fake) = tracked();
    apply(&mut input, &[CTRL]);
    fake.will([Next::Panics]);
    panics(&mut input, A);
    assert_eq!(fake.down(), 2);
    apply(&mut input, &[InputEvent::ReleaseAll]);
    assert_eq!(fake.down(), 0);
}

#[test]
fn a_release_that_panics_is_tried_again() {
    let (mut input, fake) = tracked();
    apply(&mut input, &[CTRL, A, MAIN]);
    fake.will([Next::Panics]);
    panics(&mut input, up(A));
    fake.will([Next::Works, Next::Panics]);
    panics(&mut input, InputEvent::ReleaseAll);
    fake.heard();
    apply(&mut input, &[InputEvent::ReleaseAll]);
    // Nobody knows which ones had an effect.
    assert_eq!(fake.heard(), [up(MAIN), up(A), up(CTRL)]);
    assert_eq!(fake.down(), 0);
}

#[test]
fn a_refused_press_may_be_down() {
    let (mut input, fake) = tracked();
    fake.will([Next::Refuses, Next::Refuses]);
    assert_eq!(input.apply(&A), REFUSED);
    assert_eq!(input.apply(&MAIN), REFUSED);
    fake.heard();
    apply(&mut input, &[up(MAIN), InputEvent::ReleaseAll]);
    assert_eq!(fake.heard(), [up(MAIN), up(A)]);
}

#[test]
fn a_refused_release_is_still_down() {
    let (mut input, fake) = tracked();
    apply(&mut input, &[A]);
    fake.will([Next::Refuses, Next::Refuses]);
    assert_eq!(input.apply(&up(A)), REFUSED);
    assert_eq!(input.apply(&InputEvent::ReleaseAll), REFUSED);
    assert_eq!(fake.down(), 1);
    apply(&mut input, &[InputEvent::ReleaseAll]);
    assert_eq!(fake.down(), 0);
}

#[test]
fn only_what_was_not_lifted_is_tried_again() {
    let (mut input, fake) = tracked();
    apply(&mut input, &[CTRL, A, MAIN]);
    fake.will([Next::Works, Next::Refuses]);
    assert_eq!(input.apply(&InputEvent::ReleaseAll), REFUSED);
    fake.heard();
    drop(input);
    assert_eq!(fake.heard(), [up(A), up(CTRL)]);
}

#[test]
fn it_says_whether_the_sink_still_refuses() {
    let (mut input, fake) = tracked();
    assert!(!input.still_refuses());
    fake.desk().refuses = true;
    assert!(input.still_refuses());
}

/// Few different ones, so that they meet.
fn any_event() -> impl Strategy<Value = InputEvent> {
    let keys = (0..4_u16, any::<bool>(), any::<bool>());
    prop_oneof![
        4 => keys.prop_map(|(scancode, extended, down)| InputEvent::Key {
            scancode,
            extended,
            down,
        }),
        2 => (3..7_u8, any::<bool>()).prop_map(|(n, down)| button(n, down)),
        1 => Just(InputEvent::ReleaseAll),
        1 => Just(MOVE),
    ]
}

fn any_next() -> impl Strategy<Value = Next> {
    prop_oneof![
        4 => Just(Next::Works),
        2 => Just(Next::Refuses),
        1 => Just(Next::Panics),
    ]
}

proptest! {
    /// Whatever comes and whatever fails.
    #[test]
    fn nothing_stays_down_once_all_is_lifted(
        events in prop::collection::vec((any_event(), any_next()), 0..60),
    ) {
        let (mut input, fake) = tracked();
        for (event, next) in events {
            fake.will([next]);
            let result = catch_unwind(AssertUnwindSafe(|| input.apply(&event)));
            if event == InputEvent::ReleaseAll && matches!(result, Ok(Ok(()))) {
                prop_assert_eq!(fake.down(), 0);
            }
        }
        fake.will([]);
        prop_assert_eq!(input.apply(&InputEvent::ReleaseAll), Ok(()));
        prop_assert_eq!(fake.down(), 0);
    }
}
