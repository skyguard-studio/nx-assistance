//! The mouse and the keyboard of this PC, on a thread of their own: each event
//! may have to wait for other programs, and nobody else should.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{self, Duration};

use nx_input::{InputError, InputSink};
use nx_protocol::{EndReason, InputEvent};
use tokio::sync::Notify;
use tokio::time::{Instant, timeout_at};
use tracing::warn;

use crate::limits::*;

/// The sink of the agent. Its thread ends after this is dropped and the sink has
/// tried once more to lift what is down.
pub(crate) struct Hands {
    shared: Arc<Shared>,
    /// Until when to wait for the last session to be over for the sink too.
    release_until: Option<Instant>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// For the thread: there is something to do.
    added: Condvar,
    /// For the session: the thread has started or finished something.
    progress: Notify,
}

#[derive(Default)]
struct State {
    waiting: VecDeque<InputEvent>,
    /// The session is over, and what it left down has to be lifted.
    release: bool,
    /// A call has not returned yet.
    busy: bool,
    /// When the last call began, if it was only a question.
    asked: Option<time::Instant>,
    /// How many calls there have been.
    calls: u64,
    /// The sink panicked in this session.
    panicked: bool,
    /// An event of the technician had no effect in this session. It is logged
    /// once, whatever they send: they could fill the log.
    refused: bool,
    /// The sink refuses what the technician does, or could not lift what the last
    /// session left down, and when to ask it whether that is still so.
    refusing: Option<time::Instant>,
    /// The agent is gone.
    over: bool,
}

/// What the thread does next.
#[derive(Clone, Copy)]
enum Task {
    Do(InputEvent),
    /// The session is over.
    LiftAll,
    /// Find out whether the sink still refuses.
    Ask,
}

impl State {
    /// Nothing of a session is left to do. A question may be at work, unless it
    /// takes too long.
    fn is_idle(&self) -> bool {
        let is_question = |at: time::Instant| at.elapsed() < INPUT_WITHIN;
        let is_stuck = self.busy && !self.asked.is_some_and(is_question);
        !is_stuck && !self.release && self.waiting.is_empty()
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the next task. `None` if there will be no more.
    fn next(&self) -> Option<Task> {
        let mut state = self.state();
        loop {
            let ask_in = state
                .refusing
                .map(|at| at.saturating_duration_since(time::Instant::now()));
            let next = if ask_in == Some(Duration::ZERO) {
                // First of all, as there may always be something waiting.
                Some(Task::Ask)
            } else if let Some(event) = state.waiting.pop_front() {
                Some(Task::Do(event))
            } else {
                std::mem::take(&mut state.release).then_some(Task::LiftAll)
            };
            if let Some(task) = next {
                state.asked = matches!(task, Task::Ask).then(time::Instant::now);
                state.busy = true;
                state.calls += 1;
                self.progress.notify_one();
                return next;
            }
            if state.over {
                return None;
            }
            state = match ask_in {
                Some(time) => {
                    let woken = self.added.wait_timeout(state, time);
                    woken.unwrap_or_else(PoisonError::into_inner).0
                }
                None => {
                    let woken = self.added.wait(state);
                    woken.unwrap_or_else(PoisonError::into_inner)
                }
            };
        }
    }

    fn serve(&self, mut sink: Box<dyn InputSink>) {
        while let Some(task) = self.next() {
            let result = catch_unwind(AssertUnwindSafe(|| match task {
                Task::Do(event) => sink.apply(&event),
                Task::LiftAll => sink.apply(&InputEvent::ReleaseAll),
                Task::Ask if sink.still_refuses() => Err(InputError::Refused),
                Task::Ask => Ok(()),
            }));
            let mut state = self.state();
            state.busy = false;
            state.refusing = match (task, &result) {
                // Also after the session, as it may have left something down.
                (_, Ok(Err(_))) => Some(time::Instant::now() + ASK_AGAIN_AFTER),
                // It may have been in another place.
                (Task::Do(_), _) => state.refusing,
                // Nothing is left, or it panicked, and it would for ever.
                (Task::LiftAll | Task::Ask, _) => None,
            };
            match result {
                Ok(Ok(())) => {}
                // There is one per session.
                Ok(Err(error)) if matches!(task, Task::LiftAll) => {
                    warn!(%error, "what is down was not lifted");
                }
                // A question is about something that is already in the log.
                Ok(Err(error)) if matches!(task, Task::Do(_)) && !state.refused => {
                    state.refused = true;
                    warn!(%error, "some input has no effect");
                }
                Ok(Err(_)) => {}
                Err(_) => {
                    warn!("the input panicked");
                    state.panicked = true;
                    state.waiting.clear();
                }
            }
            drop(state);
            self.progress.notify_one();
        }
    }
}

impl Hands {
    pub fn new(sink: Box<dyn InputSink>) -> Self {
        let shared = Arc::new(Shared::default());
        let inside = shared.clone();
        let started = thread::Builder::new()
            .name("nx-input".into())
            .spawn(move || inside.serve(sink));
        if started.is_err() {
            warn!("the thread of the input could not start");
            // As if a call never returned.
            shared.state().busy = true;
        }
        Self {
            shared,
            release_until: None,
        }
    }

    /// For one session. It fails if the sink is not done yet with the last one.
    pub fn grab(&mut self) -> Result<Grip<'_>, EndReason> {
        let mut state = self.shared.state();
        if !state.is_idle() {
            warn!("the input is still stuck");
            return Err(EndReason::InputUnavailable);
        }
        state.panicked = false;
        state.refused = false;
        // What the last session left down may not be lifted yet.
        let refused = state.refusing.is_some();
        drop(state);
        Ok(Grip {
            hands: self,
            watched: None,
            refused,
        })
    }

    /// Waits until nothing is down any more, but not for long. It must be
    /// after dropping what `grab` gave, if it gave anything.
    pub async fn released(&mut self) {
        let Some(until) = self.release_until.take() else {
            return;
        };
        let released = async {
            while !self.shared.state().is_idle() {
                self.shared.progress.notified().await;
            }
        };
        if timeout_at(until, released).await.is_err() {
            warn!("keys may still be down");
        }
    }
}

impl Drop for Hands {
    fn drop(&mut self) {
        self.shared.state().over = true;
        self.shared.added.notify_one();
    }
}

/// The technician's hands on this PC during a session. Dropping it, wherever
/// that is, lifts whatever is down. What was still waiting is not done.
pub(crate) struct Grip<'a> {
    hands: &'a mut Hands,
    /// The last call that was seen at work, and when it has taken too long.
    watched: Option<(u64, Instant)>,
    /// What `news` said last about that.
    refused: bool,
}

/// What a session has to know about its hands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GripNews {
    /// What the technician does has no effect, or it has again.
    Refused(bool),
    /// The sink has panicked or takes too long.
    Failed,
}

impl Grip<'_> {
    /// Leaves the event for the sink. After an error the session must end, or
    /// a key could stay down.
    pub fn apply(&mut self, event: InputEvent) -> Result<(), EndReason> {
        let mut state = self.hands.shared.state();
        if state.panicked {
            return Err(EndReason::InputUnavailable);
        }
        // After a cut of some seconds, all that the wheel turned arrives at once.
        // What is left out takes no place from keys and buttons, and without it
        // the movements come in a row: the last one stays, which is where the
        // next button goes.
        let is_wheel = matches!(event, InputEvent::Wheel { .. });
        if is_wheel && state.waiting.len() > MAX_WAITING_INPUT / 2 {
            return Ok(());
        }
        let is_move = |event: &InputEvent| matches!(event, InputEvent::MouseMove { .. });
        // Only the last position matters, if nothing happens in between.
        if is_move(&event)
            && let Some(last) = state.waiting.back_mut().filter(|last| is_move(last))
        {
            *last = event;
        } else if state.waiting.len() < MAX_WAITING_INPUT {
            state.waiting.push_back(event);
        } else {
            warn!("too much input is waiting");
            return Err(EndReason::InputUnavailable);
        }
        drop(state);
        self.hands.shared.added.notify_one();
        Ok(())
    }

    /// Whether what the technician does has no effect, as `news` said last.
    pub fn is_refused(&self) -> bool {
        self.refused
    }

    /// The next thing to know. It may be dropped and called again: the time that
    /// a call has taken is not forgotten.
    pub async fn news(&mut self) -> GripNews {
        let shared = &self.hands.shared;
        loop {
            let call = {
                let state = shared.state();
                if state.panicked {
                    return GripNews::Failed;
                }
                if state.refusing.is_some() != self.refused {
                    self.refused = !self.refused;
                    return GripNews::Refused(self.refused);
                }
                state.busy.then_some(state.calls)
            };
            let Some(call) = call else {
                shared.progress.notified().await;
                continue;
            };
            let until = match self.watched {
                Some((watched, until)) if watched == call => until,
                _ => Instant::now() + INPUT_WITHIN,
            };
            self.watched = Some((call, until));
            if timeout_at(until, shared.progress.notified()).await.is_err() {
                warn!("the input is stuck");
                return GripNews::Failed;
            }
        }
    }
}

impl Drop for Grip<'_> {
    fn drop(&mut self) {
        let mut state = self.hands.shared.state();
        state.waiting.clear();
        state.release = true;
        drop(state);
        self.hands.shared.added.notify_one();
        self.hands.release_until = Some(Instant::now() + RELEASE_WITHIN);
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::atomic::Ordering::Relaxed;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::mpsc;

    use nx_input::TrackedInput;
    use tokio::time::timeout;

    use super::*;

    const CLICK: InputEvent = InputEvent::MouseButton {
        button: 0,
        down: true,
    };

    fn key(scancode: u16) -> InputEvent {
        InputEvent::Key {
            scancode,
            extended: false,
            down: true,
        }
    }

    fn move_to(x: u16) -> InputEvent {
        InputEvent::MouseMove { x, y: 0 }
    }

    enum Order {
        Return,
        Panic,
    }

    /// It does nothing until the test says so.
    struct Puppet {
        calls: mpsc::Sender<InputEvent>,
        orders: mpsc::Receiver<Order>,
    }

    impl InputSink for Puppet {
        fn apply(&mut self, e: &InputEvent) -> Result<(), InputError> {
            let _ = self.calls.send(*e);
            match self.orders.recv() {
                Ok(Order::Panic) => panic!("on purpose"),
                _ => Ok(()),
            }
        }
    }

    struct Strings {
        calls: mpsc::Receiver<InputEvent>,
        orders: mpsc::Sender<Order>,
    }

    impl Strings {
        /// What reaches the sink next.
        fn call(&self) -> InputEvent {
            let call = self.calls.recv_timeout(Duration::from_secs(5));
            call.expect("nothing reached the sink")
        }

        fn order(&self, order: Order) {
            self.orders.send(order).unwrap();
        }
    }

    fn puppet() -> (Hands, Strings) {
        let (calls_tx, calls) = mpsc::channel();
        let (orders, orders_rx) = mpsc::channel();
        let hands = Hands::new(Box::new(Puppet {
            calls: calls_tx,
            orders: orders_rx,
        }));
        (hands, Strings { calls, orders })
    }

    /// Waits for the thread, whose time is real.
    fn until(mut so: impl FnMut() -> bool) {
        for _ in 0..5_000 {
            if so() {
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
        panic!("never so");
    }

    async fn fails_within(grip: &mut Grip<'_>, time: Duration) -> bool {
        timeout(time, grip.news()).await == Ok(GripNews::Failed)
    }

    #[test]
    fn only_movements_in_a_row_replace_each_other() {
        let (mut hands, strings) = puppet();
        let mut grip = hands.grab().unwrap();
        grip.apply(move_to(1)).unwrap();
        assert_eq!(strings.call(), move_to(1));
        // These wait. The first cannot replace the one that is being done.
        for event in [
            move_to(2),
            move_to(3),
            CLICK,
            move_to(4),
            move_to(5),
            key(1),
            key(1),
        ] {
            grip.apply(event).unwrap();
        }
        for expected in [move_to(3), CLICK, move_to(5), key(1), key(1)] {
            strings.order(Order::Return);
            assert_eq!(strings.call(), expected);
        }
        drop(strings);
    }

    #[test]
    fn only_so_many_wait() {
        let (mut hands, strings) = puppet();
        let mut grip = hands.grab().unwrap();
        grip.apply(CLICK).unwrap();
        strings.call();
        for n in 1..MAX_WAITING_INPUT {
            grip.apply(key(n as u16)).unwrap();
        }
        // The last one, which can still change.
        grip.apply(move_to(1)).unwrap();
        grip.apply(move_to(2)).unwrap();
        assert_eq!(grip.apply(key(0)), Err(EndReason::InputUnavailable));
        drop(grip);
        strings.order(Order::Return);
        assert_eq!(strings.call(), InputEvent::ReleaseAll);
    }

    /// All of it arrives at once after a cut of some seconds.
    #[test]
    fn turning_the_wheel_is_never_too_much() {
        const TURN: InputEvent = InputEvent::Wheel { dx: 0, dy: -120 };
        let (mut hands, strings) = puppet();
        let mut grip = hands.grab().unwrap();
        let shared = grip.hands.shared.clone();
        let waiting = || Vec::from(shared.state().waiting.clone());
        grip.apply(key(0)).unwrap();
        strings.call();
        for x in 0..1_000 {
            grip.apply(move_to(x)).unwrap();
            grip.apply(TURN).unwrap();
        }
        let turns = waiting().iter().filter(|e| **e == TURN).count();
        assert_eq!(turns, MAX_WAITING_INPUT / 4, "some of them count");
        // The rest is done, and each button where it has to be.
        for x in [2_000, 3_000] {
            for event in [move_to(1), TURN, move_to(x), CLICK, TURN, key(1)] {
                grip.apply(event).unwrap();
            }
        }
        let expected = [move_to(2_000), CLICK, key(1), move_to(3_000), CLICK, key(1)];
        assert!(waiting().ends_with(&expected));
        // And too much of that is still too much.
        let keys = (0..MAX_WAITING_INPUT).map(|_| grip.apply(key(2)));
        assert!(keys.collect::<Result<Vec<_>, _>>().is_err());
        drop(strings);
    }

    #[tokio::test(start_paused = true)]
    async fn each_call_has_3_s() {
        let (mut hands, strings) = puppet();
        let mut grip = hands.grab().unwrap();
        for event in [key(1), key(2)] {
            grip.apply(event).unwrap();
        }
        for event in [key(1), key(2)] {
            assert_eq!(strings.call(), event);
            // As the session does, which listens to others in between.
            for time in [1_000, 1_000, 999] {
                assert!(!fails_within(&mut grip, Duration::from_millis(time)).await);
            }
            if event == key(1) {
                strings.order(Order::Return);
            }
        }
        assert!(fails_within(&mut grip, Duration::from_millis(2)).await);
        strings.order(Order::Return);
        // Nothing to do is no failure.
        until(|| grip.hands.shared.state().is_idle());
        assert!(!fails_within(&mut grip, 10 * INPUT_WITHIN).await);
    }

    /// Nothing else happens in the session that could wake it.
    #[tokio::test(start_paused = true)]
    async fn a_call_that_begins_later_is_noticed() {
        let (mut hands, strings) = puppet();
        let shared = hands.shared.clone();
        let mut grip = hands.grab().unwrap();
        let begin = async {
            tokio::task::yield_now().await;
            shared.state().waiting.push_back(key(1));
            shared.added.notify_one();
            strings.call();
        };
        let failed = fails_within(&mut grip, 2 * INPUT_WITHIN);
        let ((), failed) = tokio::join!(begin, failed);
        assert!(failed);
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_leaves_nothing_to_the_next() {
        let (mut hands, strings) = puppet();
        let mut grip = hands.grab().unwrap();
        for event in [key(1), key(2)] {
            grip.apply(event).unwrap();
        }
        assert_eq!(strings.call(), key(1));
        drop(grip);
        let since = Instant::now();
        hands.released().await;
        assert_eq!(since.elapsed(), RELEASE_WITHIN);
        // A session that only looks does not wait for the one before.
        hands.released().await;
        assert_eq!(since.elapsed(), RELEASE_WITHIN);
        assert!(hands.grab().is_err(), "still at work for the last one");
        strings.order(Order::Return);
        assert_eq!(strings.call(), InputEvent::ReleaseAll);
        assert!(hands.grab().is_err(), "still at work for the last one");

        strings.order(Order::Return);
        until(|| hands.grab().is_ok());
        // Not even a session without events is an exception, nor the moment
        // before the thread wakes up.
        assert!(hands.grab().is_err(), "still at work for the last one");
        assert_eq!(strings.call(), InputEvent::ReleaseAll);
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_else_is_done_after_a_panic() {
        let (mut hands, strings) = puppet();
        for _ in 0..2 {
            let mut grip = hands.grab().unwrap();
            for event in [key(1), key(2)] {
                grip.apply(event).unwrap();
            }
            assert_eq!(strings.call(), key(1));
            strings.order(Order::Panic);
            until(|| grip.hands.shared.state().panicked);
            assert!(fails_within(&mut grip, INPUT_WITHIN / 2).await);
            assert_eq!(grip.apply(key(3)), Err(EndReason::InputUnavailable));
            drop(grip);
            assert_eq!(strings.call(), InputEvent::ReleaseAll);
            strings.order(Order::Panic);
            until(|| hands.shared.state().is_idle());
        }
    }

    /// It refuses while the test says so, except the movements.
    #[derive(Clone, Default)]
    struct Moody(Arc<Mood>);

    #[derive(Default)]
    struct Mood {
        refuses: AtomicBool,
        /// How many times it was asked whether it still does.
        asked: AtomicUsize,
        /// What it does then, besides answering.
        when_asked: Mutex<Option<fn()>>,
        /// As many events as it gets are added here, so that some always wait.
        flooded: Mutex<Option<Arc<Shared>>>,
        /// What had an effect.
        done: Mutex<Vec<InputEvent>>,
    }

    impl Moody {
        fn set(&self, refuses: bool) {
            self.0.refuses.store(refuses, Relaxed);
        }

        fn asked(&self) -> usize {
            self.0.asked.load(Relaxed)
        }

        fn done(&self) -> Vec<InputEvent> {
            self.0.done.lock().unwrap().clone()
        }

        fn answer(&self) -> Result<(), InputError> {
            match self.0.refuses.load(Relaxed) {
                true => Err(InputError::Refused),
                false => Ok(()),
            }
        }
    }

    impl InputSink for Moody {
        fn apply(&mut self, e: &InputEvent) -> Result<(), InputError> {
            if let Some(shared) = &*self.0.flooded.lock().unwrap() {
                shared.state().waiting.push_back(*e);
            }
            if !matches!(e, InputEvent::MouseMove { .. }) {
                self.answer()?;
            }
            self.0.done.lock().unwrap().push(*e);
            Ok(())
        }

        fn still_refuses(&mut self) -> bool {
            self.0.asked.fetch_add(1, Relaxed);
            let act = *self.0.when_asked.lock().unwrap();
            if let Some(act) = act {
                act();
            }
            self.answer().is_err()
        }
    }

    /// The next news, in real time.
    async fn heard(grip: &mut Grip<'_>) -> GripNews {
        let news = timeout(Duration::from_secs(5), grip.news()).await;
        news.expect("nothing happened")
    }

    async fn is_quiet(grip: &mut Grip<'_>) -> bool {
        timeout(3 * ASK_AGAIN_AFTER, grip.news()).await.is_err()
    }

    #[tokio::test]
    async fn a_refusal_is_told_once_and_so_is_its_end() {
        let sink = Moody::default();
        let mut hands = Hands::new(Box::new(sink.clone()));
        let mut grip = hands.grab().unwrap();
        grip.apply(key(1)).unwrap();
        assert!(is_quiet(&mut grip).await);
        assert!(!grip.is_refused());
        for _ in 0..2 {
            sink.set(true);
            for _ in 0..50 {
                grip.apply(key(1)).unwrap();
            }
            assert_eq!(heard(&mut grip).await, GripNews::Refused(true));
            assert!(grip.is_refused());
            assert!(is_quiet(&mut grip).await);
            // Without anybody doing anything.
            sink.set(false);
            assert_eq!(heard(&mut grip).await, GripNews::Refused(false));
            assert!(!grip.is_refused());
            let asked = sink.asked();
            assert!(is_quiet(&mut grip).await);
            assert_eq!(sink.asked(), asked, "there is nothing to ask");
        }
    }

    /// What was so while nobody listened is not told if it is over.
    #[tokio::test]
    async fn only_how_it_is_now_is_told() {
        let sink = Moody::default();
        let mut hands = Hands::new(Box::new(sink.clone()));
        let mut grip = hands.grab().unwrap();
        sink.set(true);
        grip.apply(key(1)).unwrap();
        until(|| sink.asked() > 0);
        sink.set(false);
        until(|| grip.hands.shared.state().refusing.is_none());
        assert!(is_quiet(&mut grip).await);
    }

    /// The technician goes on moving the mouse over that window.
    #[tokio::test]
    async fn what_has_an_effect_elsewhere_does_not_end_a_refusal() {
        let sink = Moody::default();
        let mut hands = Hands::new(Box::new(sink.clone()));
        let mut grip = hands.grab().unwrap();
        sink.set(true);
        grip.apply(key(1)).unwrap();
        assert_eq!(heard(&mut grip).await, GripNews::Refused(true));
        for x in 0..50 {
            grip.apply(InputEvent::MouseMove { x, y: 0 }).unwrap();
            let news = timeout(Duration::from_millis(5), grip.news()).await;
            assert!(news.is_err(), "{news:?}");
        }
    }

    #[tokio::test]
    async fn a_flood_does_not_hide_the_end_of_a_refusal() {
        let sink = Moody::default();
        let mut hands = Hands::new(Box::new(sink.clone()));
        *sink.0.flooded.lock().unwrap() = Some(hands.shared.clone());
        let mut grip = hands.grab().unwrap();
        for _ in 0..2 {
            grip.apply(InputEvent::MouseMove { x: 1, y: 1 }).unwrap();
        }
        sink.set(true);
        grip.apply(key(1)).unwrap();
        assert_eq!(heard(&mut grip).await, GripNews::Refused(true));
        sink.set(false);
        let news = heard(&mut grip).await;
        // Otherwise the thread would never end.
        *sink.0.flooded.lock().unwrap() = None;
        assert_eq!(news, GripNews::Refused(false));
    }

    /// Unless it left something down.
    #[tokio::test]
    async fn a_refusal_ends_with_its_session() {
        let (mut hands, sink) = tracked();
        let mut grip = hands.grab().unwrap();
        sink.set(true);
        grip.apply(InputEvent::Wheel { dx: 0, dy: 120 }).unwrap();
        assert_eq!(heard(&mut grip).await, GripNews::Refused(true));
        drop(grip);
        hands.released().await;
        let asked = sink.asked();
        tokio::time::sleep(2 * ASK_AGAIN_AFTER).await;
        assert_eq!(sink.asked(), asked);
        let mut grip = hands.grab().unwrap();
        assert!(!grip.is_refused());
        assert!(is_quiet(&mut grip).await);
    }

    /// It has the same limits as any other call.
    #[tokio::test]
    async fn a_question_that_fails_ends_the_session() {
        let panic: fn() = || panic!("on purpose");
        let hang: fn() = || thread::sleep(INPUT_WITHIN + Duration::from_secs(1));
        for act in [panic, hang] {
            let sink = Moody::default();
            *sink.0.when_asked.lock().unwrap() = Some(act);
            let mut hands = Hands::new(Box::new(sink.clone()));
            let mut grip = hands.grab().unwrap();
            sink.set(true);
            grip.apply(key(1)).unwrap();
            assert_eq!(heard(&mut grip).await, GripNews::Refused(true));
            assert_eq!(heard(&mut grip).await, GripNews::Failed);
        }
    }

    fn up(scancode: u16) -> InputEvent {
        InputEvent::Key {
            scancode,
            extended: false,
            down: false,
        }
    }

    /// Hands that remember what is down, as in the product.
    fn tracked() -> (Hands, Moody) {
        let sink = Moody::default();
        (Hands::new(Box::new(TrackedInput::new(sink.clone()))), sink)
    }

    /// A session that ends while Windows refuses, with a key down.
    async fn left_down() -> (Hands, Moody) {
        let (mut hands, sink) = tracked();
        leave_down(&mut hands, &sink).await;
        (hands, sink)
    }

    async fn leave_down(hands: &mut Hands, sink: &Moody) {
        let mut grip = hands.grab().unwrap();
        grip.apply(key(1)).unwrap();
        until(|| sink.done() == [key(1)]);
        sink.set(true);
        drop(grip);
        hands.released().await;
    }

    #[tokio::test]
    async fn what_was_let_go_of_is_lifted_without_another_event() {
        let (mut hands, sink) = tracked();
        let mut grip = hands.grab().unwrap();
        for event in [key(1), key(2)] {
            grip.apply(event).unwrap();
        }
        until(|| sink.done().len() == 2);
        sink.set(true);
        grip.apply(up(1)).unwrap();
        assert_eq!(heard(&mut grip).await, GripNews::Refused(true));
        sink.set(false);
        assert_eq!(heard(&mut grip).await, GripNews::Refused(false));
        // The other one is still held.
        assert_eq!(sink.done(), [key(1), key(2), up(1)]);
    }

    #[tokio::test]
    async fn what_a_session_left_down_is_lifted_after_it() {
        let (hands, sink) = left_down().await;
        until(|| sink.asked() > 0);
        let since = time::Instant::now();
        let asked = sink.asked();
        until(|| sink.asked() > asked + 1);
        // It waits between two of them, however slow this PC is now.
        let times = sink.asked() - asked;
        let most = since.elapsed().div_duration_f64(ASK_AGAIN_AFTER) + 1.0;
        assert!(times as f64 <= most, "{times} times, and {most} at most");
        sink.set(false);
        until(|| sink.done() == [key(1), up(1)]);
        // Then there is nothing to ask.
        until(|| hands.shared.state().refusing.is_none());
        let asked = sink.asked();
        tokio::time::sleep(2 * ASK_AGAIN_AFTER).await;
        assert_eq!(sink.asked(), asked);
        assert_eq!(sink.done(), [key(1), up(1)]);
    }

    #[tokio::test]
    async fn the_next_session_knows_that_it_is_still_refused() {
        let (mut hands, sink) = left_down().await;
        let mut grip = hands.grab().unwrap();
        assert!(grip.is_refused());
        assert!(is_quiet(&mut grip).await);
        sink.set(false);
        assert_eq!(heard(&mut grip).await, GripNews::Refused(false));
        assert_eq!(sink.done(), [key(1), up(1)]);
    }

    #[tokio::test]
    async fn a_session_may_begin_during_a_question() {
        let (mut hands, sink) = tracked();
        *sink.0.when_asked.lock().unwrap() = Some(|| thread::sleep(Duration::from_secs(1)));
        leave_down(&mut hands, &sink).await;
        until(|| sink.asked() > 0);
        assert!(hands.shared.state().busy);
        let mut grip = hands.grab().unwrap();
        // It is as any other call for that session.
        *sink.0.when_asked.lock().unwrap() = None;
        sink.set(false);
        assert_eq!(heard(&mut grip).await, GripNews::Refused(false));
    }

    #[tokio::test]
    async fn nobody_has_control_if_a_question_hangs() {
        let hang: fn() = || thread::sleep(INPUT_WITHIN + Duration::from_secs(2));
        let (mut hands, sink) = tracked();
        *sink.0.when_asked.lock().unwrap() = Some(hang);
        leave_down(&mut hands, &sink).await;
        until(|| sink.asked() > 0);
        *sink.0.when_asked.lock().unwrap() = None;
        tokio::time::sleep(INPUT_WITHIN + Duration::from_millis(100)).await;
        let grabbed = hands.grab().map(|_| ());
        assert_eq!(grabbed, Err(EndReason::InputUnavailable));
        until(|| hands.grab().is_ok());
    }

    #[tokio::test]
    async fn a_question_that_panics_between_sessions_is_not_repeated() {
        let (mut hands, sink) = tracked();
        *sink.0.when_asked.lock().unwrap() = Some(|| panic!("on purpose"));
        leave_down(&mut hands, &sink).await;
        until(|| sink.asked() > 0);
        tokio::time::sleep(2 * ASK_AGAIN_AFTER).await;
        assert_eq!(sink.asked(), 1);
        // The next one can begin, and lifts it at its end.
        *sink.0.when_asked.lock().unwrap() = None;
        sink.set(false);
        drop(hands.grab().unwrap());
        until(|| sink.done() == [key(1), up(1)]);
    }

    #[tokio::test]
    async fn the_thread_ends_with_the_agent_after_a_last_attempt() {
        for refuses in [true, false] {
            let (hands, sink) = left_down().await;
            until(|| sink.asked() > 0);
            sink.set(refuses);
            drop(hands);
            // The thread had the other one.
            until(|| Arc::strong_count(&sink.0) == 1);
            let lifted = sink.done() == [key(1), up(1)];
            assert_eq!(lifted, !refuses);
        }
    }

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// It lifts nothing, and does nothing else either.
    struct Refusing;

    impl InputSink for Refusing {
        fn apply(&mut self, _: &InputEvent) -> Result<(), InputError> {
            Err(InputError::Refused)
        }
    }

    /// What a session logs when nothing has any effect: neither what the
    /// technician sends nor, if it ends, lifting what is down.
    fn logged(sent: &[InputEvent], ends: bool) -> Vec<String> {
        let shared = Shared::default();
        shared.state().waiting.extend(sent);
        shared.state().release = ends;
        shared.state().over = true;
        logged_while(|| shared.serve(Box::new(Refusing)))
    }

    fn logged_while(work: impl FnOnce()) -> Vec<String> {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, work);
        let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        log.lines().map(str::to_owned).collect()
    }

    /// Neither after a session nor during the next one.
    #[test]
    fn questions_are_not_logged() {
        let sink = Moody::default();
        let shared = Arc::new(Shared::default());
        shared.state().waiting.push_back(key(1));
        let (served, tracked) = (shared.clone(), TrackedInput::new(sink.clone()));
        let serve = move || logged_while(|| served.serve(Box::new(tracked)));
        let log = thread::spawn(serve);
        until(|| sink.done() == [key(1)]);
        sink.set(true);
        shared.state().waiting.push_back(up(1));
        shared.state().release = true;
        shared.added.notify_one();
        until(|| sink.asked() > 0);
        // As `grab` does.
        shared.state().refused = false;
        let asked = sink.asked();
        until(|| sink.asked() > asked + 1);
        shared.state().over = true;
        shared.added.notify_one();
        let log = log.join().unwrap();
        // What the technician did, and what was not lifted at the end.
        assert_eq!(log.len(), 2, "{log:?}");
    }

    #[test]
    fn the_technician_cannot_fill_the_log() {
        let release = InputEvent::ReleaseAll;
        for sent in [[release; 50], [key(1); 50]] {
            assert_eq!(logged(&sent, false).len(), 1);
        }
        assert_eq!(logged(&[release, key(1), release, key(2)], false).len(), 1);
    }

    #[test]
    fn keys_that_are_not_lifted_at_the_end_are_always_logged() {
        let release = InputEvent::ReleaseAll;
        // Whatever was refused before.
        for sent in [&[][..], &[key(1), key(2)], &[release; 50]] {
            let log = logged(sent, true);
            let lines = 1 + usize::from(!sent.is_empty());
            let at_the_end = log.iter().filter(|line| line.contains("was not lifted"));
            assert_eq!((log.len(), at_the_end.count()), (lines, 1), "{log:?}");
        }
    }

    #[test]
    fn the_thread_ends_when_the_agent_is_gone() {
        let (mut hands, strings) = puppet();
        let mut grip = hands.grab().unwrap();
        for event in [key(1), key(2)] {
            grip.apply(event).unwrap();
        }
        assert_eq!(strings.call(), key(1));
        drop(grip);
        drop(hands);
        strings.order(Order::Return);
        assert_eq!(strings.call(), InputEvent::ReleaseAll);
        strings.order(Order::Return);
        let end = strings.calls.recv_timeout(Duration::from_secs(5));
        assert_eq!(end, Err(mpsc::RecvTimeoutError::Disconnected));
    }
}
