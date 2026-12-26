//! The mouse and the keyboard of this PC, on a thread of their own: each event
//! may have to wait for other programs, and nobody else should.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use nx_input::InputSink;
use nx_protocol::{EndReason, InputEvent};
use tokio::sync::Notify;
use tokio::time::{Instant, timeout_at};
use tracing::warn;

use crate::limits::*;

/// The sink of the agent. Its thread ends after this is dropped, once nothing
/// is down.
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
    /// How many calls there have been.
    calls: u64,
    /// The sink panicked in this session.
    panicked: bool,
    /// An event of the technician had no effect in this session. It is logged
    /// once, whatever they send: they could fill the log.
    refused: bool,
    /// The agent is gone.
    over: bool,
}

impl State {
    fn is_idle(&self) -> bool {
        !self.busy && !self.release && self.waiting.is_empty()
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the next event for the sink, and says whether it is the end of
    /// the session that needs it. `None` if there will be no more.
    fn next(&self) -> Option<(InputEvent, bool)> {
        let mut state = self.state();
        loop {
            let mut next = state.waiting.pop_front().map(|event| (event, false));
            if next.is_none() && std::mem::take(&mut state.release) {
                next = Some((InputEvent::ReleaseAll, true));
            }
            if next.is_some() {
                state.busy = true;
                state.calls += 1;
                self.progress.notify_one();
                return next;
            }
            if state.over {
                return None;
            }
            state = self
                .added
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn serve(&self, mut sink: Box<dyn InputSink>) {
        while let Some((event, at_the_end)) = self.next() {
            let result = catch_unwind(AssertUnwindSafe(|| sink.apply(&event)));
            let mut state = self.state();
            state.busy = false;
            match result {
                Ok(Ok(())) => {}
                // There is one per session.
                Ok(Err(error)) if at_the_end => {
                    warn!(%error, "what is down was not lifted");
                }
                Ok(Err(error)) if !state.refused => {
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
        drop(state);
        Ok(Grip {
            hands: self,
            watched: None,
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
}

impl Grip<'_> {
    /// Leaves the event for the sink. After an error the session must end, or
    /// a key could stay down.
    pub fn apply(&mut self, event: InputEvent) -> Result<(), EndReason> {
        let mut state = self.hands.shared.state();
        if state.panicked {
            return Err(EndReason::InputUnavailable);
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

    /// Resolves when the sink panics or takes too long. It may be dropped and
    /// called again: the time that a call has taken is not forgotten.
    pub async fn failed(&mut self) {
        let shared = &self.hands.shared;
        loop {
            let call = {
                let state = shared.state();
                if state.panicked {
                    return;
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
                return;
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
    use std::sync::mpsc;
    use std::time::Duration;

    use nx_input::InputError;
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
        timeout(time, grip.failed()).await.is_ok()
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
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || shared.serve(Box::new(Refusing)));
        let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        log.lines().map(str::to_owned).collect()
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
