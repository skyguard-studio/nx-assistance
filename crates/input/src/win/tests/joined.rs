//! `TrackedInput` over the real `Injector`, with a Windows that refuses now and
//! then: what is really down there, and what its windows get.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use proptest::prelude::*;

use super::{MOVE, REFUSED, button, key_event};
use crate::win::*;
use crate::{InputSink, TrackedInput};

const CTRL: InputEvent = InputEvent::Key {
    scancode: 0x1d,
    extended: false,
    down: true,
};
const CTRL_UP: InputEvent = InputEvent::Key {
    scancode: 0x1d,
    extended: false,
    down: false,
};

/// Who would get what is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct View {
    is_desktop_shown: bool,
    is_pointed_above: bool,
    is_front_above: bool,
}

const NORMAL: View = View {
    is_desktop_shown: true,
    is_pointed_above: false,
    is_front_above: false,
};
/// A window of an administrator, in front and under the pointer.
const ADMINISTRATOR: View = View {
    is_pointed_above: true,
    is_front_above: true,
    ..NORMAL
};
const ADMINISTRATOR_POINTED: View = View {
    is_pointed_above: true,
    ..NORMAL
};
const ADMINISTRATOR_IN_FRONT: View = View {
    is_front_above: true,
    ..NORMAL
};
/// Windows asks for an authorization.
const PROMPT: View = View {
    is_desktop_shown: false,
    ..NORMAL
};

/// A physical button or key: its kind, and its code or its flags.
type Part = (u32, u32, u32);

impl View {
    fn reaches(self, part: Part) -> bool {
        let is_above = match INPUT_TYPE(part.0) {
            INPUT_MOUSE => self.is_pointed_above,
            _ => self.is_front_above,
        };
        self.is_desktop_shown && !is_above
    }
}

/// The button or the key of an input, and whether it goes down.
fn part(input: &INPUT) -> Option<(Part, bool)> {
    let kind = input.r#type;
    if kind == INPUT_KEYBOARD {
        // SAFETY: that is its type.
        let ki = unsafe { input.Anonymous.ki };
        let flags = ki.dwFlags & !KEYEVENTF_KEYUP;
        let part = (kind.0, ki.wScan.into(), flags.0);
        return Some((part, !ki.dwFlags.contains(KEYEVENTF_KEYUP)));
    }
    // SAFETY: the other ones are of the mouse.
    let mi = unsafe { input.Anonymous.mi };
    [
        (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP),
    ]
    .into_iter()
    .find(|(down, up)| [*down, *up].contains(&mi.dwFlags))
    .map(|(down, _)| ((kind.0, down.0, mi.mouseData), mi.dwFlags == down))
}

/// What happens in the client's PC.
struct Pc {
    view: View,
    /// Another one takes its place during the next call: before what is sent
    /// arrives, or right after it.
    turns: Option<(View, bool)>,
    /// It drops what is for somebody above, as its documentation says. If not,
    /// it does it. In neither case does it say so.
    drops: bool,
    /// How many it takes from each call.
    takes: usize,
    is_swapped: bool,
    down: BTreeSet<Part>,
    /// Nobody can know whether these are down, as Windows did not say what it
    /// did with the last thing that was sent.
    unknown: BTreeSet<Part>,
    /// Releases that a window within reach got, of what was not down.
    alone: Vec<Part>,
    /// How many releases there have been.
    releases: usize,
}

#[derive(Clone)]
struct Fake(Arc<Mutex<Pc>>);

impl Fake {
    fn pc(&self) -> MutexGuard<'_, Pc> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn shows(&self, view: View) {
        self.pc().view = view;
    }

    fn down(&self) -> usize {
        self.pc().down.len()
    }
}

impl System for Fake {
    fn monitor_size(&self) -> (i32, i32) {
        (1920, 1080)
    }

    fn is_swapped(&self) -> bool {
        self.pc().is_swapped
    }

    fn is_desktop_shown(&self) -> bool {
        self.pc().view.is_desktop_shown
    }

    fn is_above(&self, target: Target) -> bool {
        let view = self.pc().view;
        match target {
            Target::Pointed => view.is_pointed_above,
            Target::Front => view.is_front_above,
            Target::Any => false,
        }
    }

    fn send(&mut self, inputs: &[INPUT]) -> usize {
        let pc = &mut *self.pc();
        let before = pc.view;
        let (after, turns_first) = pc.turns.take().unwrap_or((before, false));
        let during = if turns_first { after } else { before };
        pc.view = after;
        let taken = inputs.len().min(pc.takes);
        for (part, down) in inputs[..taken].iter().filter_map(part) {
            let was_down = pc.down.contains(&part);
            let is_done = during.reaches(part) || !pc.drops;
            if down {
                match is_done {
                    true => _ = (pc.down.insert(part), pc.unknown.remove(&part)),
                    // It was within reach when somebody looked.
                    false if !was_down && before.reaches(part) => _ = pc.unknown.insert(part),
                    false => {}
                }
                continue;
            }
            pc.releases += 1;
            if during.reaches(part) && !was_down && !pc.unknown.contains(&part) {
                pc.alone.push(part);
            }
            if is_done {
                pc.down.remove(&part);
            }
            if before.reaches(part) && after.reaches(part) {
                pc.unknown.remove(&part);
            } else if is_done && was_down {
                pc.unknown.insert(part);
            }
        }
        taken
    }
}

fn tracked() -> (TrackedInput<Injector<Fake>>, Fake) {
    let fake = Fake(Arc::new(Mutex::new(Pc {
        view: NORMAL,
        turns: None,
        drops: true,
        takes: usize::MAX,
        is_swapped: false,
        down: BTreeSet::new(),
        unknown: BTreeSet::new(),
        alone: Vec::new(),
        releases: 0,
    })));
    (TrackedInput::new(Injector::new(fake.clone())), fake)
}

/// A lone release is a context menu, or going back in a browser.
#[test]
fn a_click_that_was_refused_does_not_end_in_another_window() {
    for number in 0..5 {
        for refuses in [ADMINISTRATOR, PROMPT] {
            let (mut input, fake) = tracked();
            fake.shows(refuses);
            assert_eq!(input.apply(&button(number, true)), REFUSED);
            let _ = input.apply(&button(number, false));
            assert!(input.still_refuses());
            fake.shows(NORMAL);
            assert!(!input.still_refuses());
            assert_eq!(input.apply(&MOVE), Ok(()));
            assert_eq!(input.apply(&InputEvent::ReleaseAll), Ok(()));
            drop(input);
            assert_eq!(fake.pc().alone, [], "button {number}, {refuses:?}");
        }
    }
}

/// The window in front may change between looking at it and sending something.
#[test]
fn a_release_that_windows_dropped_is_sent_again() {
    for release in [CTRL_UP, InputEvent::ReleaseAll] {
        for (from, to) in [(ADMINISTRATOR, NORMAL), (NORMAL, ADMINISTRATOR)] {
            let (mut input, fake) = tracked();
            assert_eq!(input.apply(&CTRL), Ok(()));
            fake.shows(from);
            // It always arrives with the administrator's window in front.
            fake.pc().turns = Some((to, to == ADMINISTRATOR));
            assert_eq!(input.apply(&release), REFUSED, "{from:?}");
            assert_eq!(fake.down(), 1);
            fake.shows(NORMAL);
            assert!(!input.still_refuses());
            assert_eq!(fake.down(), 0);
        }
    }
}

#[test]
fn what_was_lifted_is_not_lifted_again_with_the_rest() {
    let (mut input, fake) = tracked();
    for event in [button(2, true), CTRL] {
        assert_eq!(input.apply(&event), Ok(()));
    }
    // The button reaches its window, and the key does not.
    fake.shows(ADMINISTRATOR_IN_FRONT);
    assert_eq!(input.apply(&InputEvent::ReleaseAll), REFUSED);
    assert_eq!((fake.down(), fake.pc().releases), (1, 2));
    assert_eq!(input.apply(&MOVE), Ok(()));
    assert_eq!((fake.down(), fake.pc().releases), (1, 3));
    fake.shows(NORMAL);
    assert!(!input.still_refuses());
    assert_eq!((fake.down(), fake.pc().releases), (0, 4));
    assert_eq!(fake.pc().alone, []);
}

/// A button and a key are let go of on the administrator's window, and then the
/// person goes to `then`, where only one of them can be lifted.
fn assert_only_this_one_is_left(then: View, left: INPUT_TYPE) {
    let both = [button(2, true), CTRL];
    // Whichever is the first one to be refused.
    for presses in [both, [both[1], both[0]]] {
        let (mut input, fake) = tracked();
        for event in presses {
            assert_eq!(input.apply(&event), Ok(()));
        }
        fake.shows(ADMINISTRATOR);
        assert_eq!(input.apply(&InputEvent::ReleaseAll), REFUSED);
        assert_eq!(fake.down(), 2);
        fake.shows(then);
        // The other one goes on being refused, and the technician hears so.
        assert!(input.still_refuses());
        let kinds = |pc: &Pc| pc.down.iter().map(|part| part.0).collect::<Vec<_>>();
        assert_eq!(kinds(&fake.pc()), [left.0], "{presses:?}");
        // Nothing is sent again where it could not have an effect.
        let releases = fake.pc().releases;
        assert!(input.still_refuses());
        assert_eq!(fake.pc().releases, releases);
        fake.shows(NORMAL);
        assert!(!input.still_refuses());
        assert_eq!(fake.down(), 0);
        assert_eq!(fake.pc().alone, []);
    }
}

#[test]
fn a_key_is_lifted_with_the_pointer_still_over_the_administrators_window() {
    assert_only_this_one_is_left(ADMINISTRATOR_POINTED, INPUT_MOUSE);
}

#[test]
fn a_button_is_lifted_with_the_administrators_window_still_in_front() {
    assert_only_this_one_is_left(ADMINISTRATOR_IN_FRONT, INPUT_KEYBOARD);
}

/// Whatever is refused after it, the technician hears of that too.
#[test]
fn what_is_refused_later_does_not_hide_what_has_to_be_lifted() {
    for (down, later, then) in [
        (button(2, true), CTRL, ADMINISTRATOR_IN_FRONT),
        (CTRL, button(2, true), ADMINISTRATOR_POINTED),
    ] {
        let (mut input, fake) = tracked();
        assert_eq!(input.apply(&down), Ok(()));
        fake.shows(ADMINISTRATOR);
        assert_eq!(input.apply(&InputEvent::ReleaseAll), REFUSED);
        assert_eq!(input.apply(&later), REFUSED);
        assert_eq!(fake.down(), 1);
        fake.shows(then);
        assert!(input.still_refuses(), "{later:?} would be refused again");
        assert_eq!(fake.down(), 0, "{down:?}");
        fake.shows(NORMAL);
        assert!(!input.still_refuses());
    }
}

/// Otherwise both could be the same one for Windows.
#[test]
fn two_buttons_are_never_the_same_one() {
    let (mut input, fake) = tracked();
    assert_eq!(input.apply(&button(0, true)), Ok(()));
    fake.pc().is_swapped = true;
    assert_eq!(input.apply(&button(2, true)), Ok(()));
    assert_eq!(fake.down(), 2);
    for number in [0, 2] {
        assert_eq!(input.apply(&button(number, false)), Ok(()));
    }
    assert_eq!((fake.down(), fake.pc().releases), (0, 2));
}

#[derive(Debug, Clone)]
struct Step {
    /// If there is none, it is asked whether it still refuses.
    event: Option<InputEvent>,
    view: View,
    turns: Option<(View, bool)>,
    takes: usize,
    is_swapped: bool,
}

/// Few different ones, so that they meet.
fn any_event() -> impl Strategy<Value = InputEvent> {
    prop_oneof![
        6 => (0..5_u8, any::<bool>()).prop_map(|(number, down)| button(number, down)),
        4 => (0x1d..0x1f_u16, any::<bool>(), any::<bool>())
            .prop_map(|(code, extended, down)| key_event(code, extended, down)),
        1 => Just(InputEvent::ReleaseAll),
        1 => Just(MOVE),
    ]
}

fn any_view() -> impl Strategy<Value = View> {
    let above = (any::<bool>(), any::<bool>());
    prop_oneof![
        3 => Just(NORMAL),
        2 => above.prop_map(|(is_pointed_above, is_front_above)| View {
            is_pointed_above,
            is_front_above,
            ..NORMAL
        }),
        1 => Just(PROMPT),
    ]
}

fn any_step() -> impl Strategy<Value = Step> {
    let turns = prop::option::weighted(0.2, (any_view(), any::<bool>()));
    let takes = prop_oneof![5 => Just(usize::MAX), 1 => 0..3_usize];
    let event = prop::option::weighted(0.8, any_event());
    (event, any_view(), turns, takes, any::<bool>()).prop_map(
        |(event, view, turns, takes, is_swapped)| Step {
            event,
            view,
            turns,
            takes,
            is_swapped,
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    /// Whatever the technician does, and whenever Windows refuses.
    ///
    /// The only release that may be one too many is that of something that
    /// Windows did not say whether it lifted, or whether it pressed: its window
    /// was out of reach, or it changed at that moment. See `Pc::unknown`.
    #[test]
    fn nothing_stays_down_and_nothing_is_lifted_twice(
        steps in prop::collection::vec(any_step(), 0..40),
        drops in any::<bool>(),
        by_one in any::<bool>(),
        later in prop::collection::vec(any_view(), 0..3),
    ) {
        let (mut input, fake) = tracked();
        fake.pc().drops = drops;
        for step in steps {
            {
                let mut pc = fake.pc();
                (pc.view, pc.turns, pc.takes) = (step.view, step.turns, step.takes);
                pc.is_swapped = step.is_swapped;
            }
            match step.event {
                Some(event) => _ = input.apply(&event),
                None => _ = input.still_refuses(),
            }
            prop_assert_eq!(&fake.pc().alone, &[]);
        }
        // Everything is let go of, maybe in vain.
        if by_one {
            for number in 0..5 {
                let _ = input.apply(&button(number, false));
            }
            for (code, extended) in [(0x1d, false), (0x1d, true), (0x1e, false), (0x1e, true)] {
                let _ = input.apply(&key_event(code, extended, false));
            }
        } else {
            let _ = input.apply(&InputEvent::ReleaseAll);
        }
        (fake.pc().turns, fake.pc().takes) = (None, usize::MAX);
        // One question is enough for what is within reach, whatever else is not.
        for view in later.into_iter().chain([NORMAL]) {
            fake.shows(view);
            let refuses = input.still_refuses();
            let down = fake.pc().down.clone();
            prop_assert!(!down.iter().any(|part| view.reaches(*part)), "{view:?}: {down:?}");
            prop_assert!(refuses || down.is_empty());
        }
        prop_assert!(!input.still_refuses());
        prop_assert_eq!(&fake.pc().down, &BTreeSet::new());
        drop(input);
        prop_assert_eq!(&fake.pc().alone, &[]);
    }
}
