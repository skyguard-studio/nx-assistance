//! What the technician has to know, besides the image of the screen.

use std::sync::{Mutex, MutexGuard, PoisonError};

use nx_protocol::ControlMessage;
use nx_transport::TransportError;
use tokio::sync::Notify;

/// Holds the last message of each kind until the session takes it.
///
/// Only the last of each matters, so the screen never has to wait for the
/// session, nothing piles up, and nothing that matters is ever lost. Whoever
/// puts a shape that takes the place of another one gets that one back, since
/// each belongs in its own slot.
#[derive(Default)]
pub(crate) struct Board {
    state: Mutex<State>,
    added: Notify,
}

#[derive(Default)]
struct State {
    /// By `kind`, which is also the order in which they leave.
    messages: [Option<ControlMessage>; 5],
    /// A shape that was on its way, and there was no room for it. It goes first,
    /// even if there is a newer one: there may be positions that count on it.
    shape_on_its_way: Option<ControlMessage>,
    /// Nobody will add anything else.
    over: bool,
}

const SHAPE: usize = 1;
const POSITION: usize = 3;

/// `None` for what does not wait here.
fn kind(message: &ControlMessage) -> Option<usize> {
    match message {
        // It is rare, and those of the screen never end.
        ControlMessage::InputRefused { .. } => Some(0),
        // Before the positions, which name it.
        ControlMessage::CursorShape { .. } => Some(SHAPE),
        ControlMessage::ScreenProtected(_) => Some(2),
        ControlMessage::Cursor { .. } => Some(POSITION),
        ControlMessage::Stats { .. } => Some(4),
        ControlMessage::End { .. } => None,
    }
}

impl Board {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the place of the last one of its kind. If that was a shape, which
    /// now will never leave, it returns it.
    pub fn put(&self, message: ControlMessage) -> Option<ControlMessage> {
        let kind = kind(&message)?;
        let mut state = self.state();
        if kind == SHAPE {
            // It is of the shape before, and another one comes right after.
            state.messages[POSITION] = None;
        }
        let before = state.messages[kind].replace(message);
        drop(state);
        self.added.notify_one();
        before.filter(|_| kind == SHAPE)
    }

    /// Sends one that was taken. `false` if there was no room for it, and then
    /// it waits here: without it, the technician would see something false until
    /// the next change. Any other error means that the connection is ending.
    pub fn send(
        &self,
        message: ControlMessage,
        way: impl FnOnce(&ControlMessage) -> Result<(), TransportError>,
    ) -> bool {
        let no_room = way(&message) == Err(TransportError::QueueFull);
        if no_room {
            self.put_back(message);
        }
        !no_room
    }

    /// Returns one that could not be sent, unless there is a newer one.
    fn put_back(&self, message: ControlMessage) {
        let Some(kind) = kind(&message) else { return };
        let mut state = self.state();
        let outdated = kind == POSITION && state.messages[SHAPE].is_some();
        let State {
            messages,
            shape_on_its_way,
            ..
        } = &mut *state;
        let place = match kind {
            SHAPE => shape_on_its_way,
            _ => &mut messages[kind],
        };
        if !outdated && place.is_none() {
            *place = Some(message);
            drop(state);
            self.added.notify_one();
        }
    }

    /// The next one to send, or `None` once it is over. What is left then does
    /// not matter any more.
    pub async fn next(&self) -> Option<ControlMessage> {
        loop {
            {
                let mut state = self.state();
                if state.over {
                    return None;
                }
                if let Some(shape) = state.shape_on_its_way.take() {
                    return Some(shape);
                }
                if let Some(message) = state.messages.iter_mut().find_map(Option::take) {
                    return Some(message);
                }
            }
            self.added.notified().await;
        }
    }

    pub fn finish(&self) {
        self.state().over = true;
        self.added.notify_one();
    }

    /// Resolves once it is over.
    pub async fn finished(&self) {
        while self.next().await.is_some() {}
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;

    use futures_util::FutureExt;
    use nx_protocol::EndReason;

    use super::*;

    fn shape(slot: u8) -> ControlMessage {
        ControlMessage::CursorShape {
            slot,
            w: 1,
            h: 1,
            hot_x: 0,
            hot_y: 0,
            rgba: vec![0; 4],
        }
    }

    fn position(slot: u8, x: u16) -> ControlMessage {
        ControlMessage::Cursor {
            x,
            y: 0,
            visible: true,
            slot,
            screen_w: NonZeroU16::MIN,
        }
    }

    fn stats(fps: u8) -> ControlMessage {
        ControlMessage::Stats {
            fps,
            hardware: true,
            relayed: false,
        }
    }

    const PROTECTED: ControlMessage = ControlMessage::ScreenProtected(true);
    const REFUSED: ControlMessage = ControlMessage::InputRefused { refused: true };

    /// Everything that can be taken now.
    fn taken(board: &Board) -> Vec<ControlMessage> {
        std::iter::from_fn(|| board.next().now_or_never().map(Option::unwrap)).collect()
    }

    #[test]
    fn only_the_last_of_each_kind_is_kept() {
        let board = Board::default();
        for i in 0..1_000 {
            board.put(stats(i as u8));
            board.put(position(1, i));
            board.put(ControlMessage::ScreenProtected(i % 2 == 1));
            let refused = i % 2 == 1;
            let before = board.put(ControlMessage::InputRefused { refused });
            assert_eq!(before, None);
        }
        let last = [REFUSED, PROTECTED, position(1, 999), stats(231)];
        assert_eq!(taken(&board), last);
        assert_eq!(taken(&board), []);
    }

    #[test]
    fn a_shape_goes_before_its_positions() {
        let board = Board::default();
        board.put(position(1, 5));
        board.put(shape(2));
        // That position was of the other shape.
        assert_eq!(taken(&board), [shape(2)]);
        board.put(shape(3));
        board.put(position(3, 6));
        assert_eq!(taken(&board), [shape(3), position(3, 6)]);
    }

    #[test]
    fn a_shape_that_will_not_leave_comes_back() {
        let board = Board::default();
        assert_eq!(board.put(shape(1)), None);
        assert_eq!(board.put(shape(2)), Some(shape(1)));
        assert_eq!(taken(&board), [shape(2)]);
        // Neither did one that has left, nor one that is on its way.
        assert_eq!(board.put(shape(3)), None);
        let sending = board.next().now_or_never().flatten().unwrap();
        assert_eq!(board.put(shape(4)), None);
        board.put(position(3, 5));
        assert!(!board.send(sending, |_| Err(TransportError::QueueFull)));
        assert_eq!(board.put(shape(5)), Some(shape(4)));
        board.put(position(3, 6));
        // Whoever put them counts on the third one.
        assert_eq!(taken(&board), [shape(3), shape(5), position(3, 6)]);
    }

    #[test]
    fn what_could_not_be_sent_waits_unless_it_is_outdated() {
        let board = Board::default();
        for message in [PROTECTED, stats(1), position(1, 5), shape(1), REFUSED] {
            board.put_back(message);
        }
        let all = [shape(1), REFUSED, PROTECTED, position(1, 5), stats(1)];
        assert_eq!(taken(&board), all);
        board.put(shape(2));
        board.put(ControlMessage::ScreenProtected(false));
        let accepted = ControlMessage::InputRefused { refused: false };
        board.put(accepted.clone());
        for message in all {
            board.put_back(message);
        }
        let shown = ControlMessage::ScreenProtected(false);
        let left = [shape(1), accepted, shape(2), shown, stats(1)];
        assert_eq!(taken(&board), left);
    }

    #[test]
    fn only_what_finds_no_room_waits() {
        let board = Board::default();
        for (result, sent) in [
            (Ok(()), true),
            (Err(TransportError::ChannelClosed), true),
            (Err(TransportError::QueueFull), false),
        ] {
            let way = |message: &ControlMessage| {
                assert_eq!(*message, PROTECTED);
                result
            };
            assert_eq!(board.send(PROTECTED, way), sent);
            let waiting = if sent { vec![] } else { vec![PROTECTED] };
            assert_eq!(taken(&board), waiting);
        }
    }

    #[test]
    fn the_end_is_not_hidden_by_what_is_left() {
        let board = Board::default();
        board.put(PROTECTED);
        board.finish();
        assert_eq!(board.next().now_or_never(), Some(None));
        assert_eq!(board.finished().now_or_never(), Some(()));
    }

    #[test]
    fn whoever_waits_hears_of_it() {
        let put = |board: &Board| assert_eq!(board.put(PROTECTED), None);
        let put_back = |board: &Board| board.put_back(PROTECTED);
        for act in [put, put_back, Board::finish] {
            let board = Board::default();
            let mut waiting = std::pin::pin!(board.next());
            assert!(waiting.as_mut().now_or_never().is_none());
            act(&board);
            assert!(waiting.now_or_never().is_some());
        }
    }

    #[test]
    fn only_the_session_says_that_it_ends() {
        let board = Board::default();
        let reason = EndReason::ClientFinished;
        board.put(ControlMessage::End { reason });
        board.put_back(ControlMessage::End { reason });
        assert_eq!(taken(&board), []);
    }
}
