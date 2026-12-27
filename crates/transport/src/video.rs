//! What goes from the encoder to `rtc`: which frames, and when.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use nx_media::{EncodedFrame, LatestSlot};
use str0m::bwe::Bitrate;
use str0m::media::{MediaTime, Mid, Pt};
use str0m::{Rtc, RtcError};
use tokio::sync::Notify;

/// Share of the estimate that video may take when there is too much of it. Any
/// excess fills the queues of the network, and they only empty again if less
/// is sent than fits. Without this, images stayed about 500 ms late on a
/// simulated network of 1 Mbps.
const VIDEO_SHARE: f64 = 0.85;
/// How far ahead of that share a frame may go, since their sizes vary.
const VIDEO_SLACK: Duration = Duration::from_millis(40);
/// The most that messages may hold each image back. Many at once would stop the
/// video for seconds.
const MESSAGES_HOLD_VIDEO: Duration = Duration::from_millis(250);
/// Least time between two requests for a keyframe, as they are expensive and
/// the technician can cause them.
const KEYFRAME_REQUEST_SPACING: Duration = Duration::from_millis(100);

/// Puts frames on a connection from any thread, such as the one that captures.
///
/// It does not keep the connection open.
#[derive(Clone)]
pub struct VideoSender(pub(crate) Arc<VideoQueue>);

impl VideoSender {
    /// See `HostPeer::ready_for_video`.
    pub fn is_ready(&self) -> bool {
        *self.0.room() == Room::Free
    }

    /// Blocks until a frame encoded now would be sent at once, and returns
    /// `false` if the connection is over instead. Not for async code.
    ///
    /// Capturing and encoding only then makes every frame count: none is
    /// replaced, so the ones after it can be decoded without a new keyframe.
    pub fn wait_ready(&self) -> bool {
        let waited = self
            .0
            .room_changed
            .wait_while(self.0.room(), |room| *room == Room::Taken);
        *waited.unwrap_or_else(PoisonError::into_inner) == Room::Free
    }

    /// See `HostPeer::send_video`.
    pub fn send(&self, f: EncodedFrame) {
        self.0.put(f);
    }
}

/// Whether another frame can be sent.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Room {
    Free,
    /// Not connected yet, or the previous frame has not left.
    Taken,
    /// The connection is over. It does not change any more.
    Closed,
}

/// The way of the frames to the network thread.
pub(crate) struct VideoQueue {
    /// The only frame that may wait, with its number. It changes only with
    /// `room` locked, so that both always agree.
    frame: LatestSlot<(u64, EncodedFrame)>,
    next: AtomicU64,
    room: Mutex<Room>,
    room_changed: Condvar,
    /// Tells the network thread that there is a frame.
    wake: Arc<Notify>,
}

impl VideoQueue {
    pub(crate) fn new(wake: Arc<Notify>) -> Self {
        Self {
            frame: LatestSlot::new(),
            next: AtomicU64::new(0),
            room: Mutex::new(Room::Taken),
            room_changed: Condvar::new(),
            wake,
        }
    }

    fn room(&self) -> MutexGuard<'_, Room> {
        self.room.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn put(&self, frame: EncodedFrame) {
        let mut room = self.room();
        if *room == Room::Closed {
            return;
        }
        *room = Room::Taken;
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        self.frame.put((number, frame));
        drop(room);
        self.wake.notify_one();
    }

    /// The waiting frame. If there is none, the next one can go at once.
    fn take(&self) -> Option<(u64, EncodedFrame)> {
        let mut room = self.room();
        let frame = self.frame.take(Duration::ZERO);
        self.set_room(
            &mut room,
            if frame.is_some() {
                Room::Taken
            } else {
                Room::Free
            },
        );
        frame
    }

    /// The next frame would have to wait.
    fn block(&self) {
        self.set_room(&mut self.room(), Room::Taken);
    }

    /// The connection is over: wakes whoever waits.
    pub(crate) fn close(&self) {
        let mut room = self.room();
        self.frame.take(Duration::ZERO);
        self.set_room(&mut room, Room::Closed);
    }

    fn set_room(&self, room: &mut Room, new: Room) {
        if *room != new && *room != Room::Closed {
            *room = new;
            self.room_changed.notify_all();
        }
    }
}

/// The video of a connection, on the network thread.
pub(crate) struct VideoTrack {
    mid: Mid,
    pt: Pt,
    gate: VideoGate,
    budget: VideoBudget,
    /// Time zero of the video clock.
    started_at: Instant,
    last_media_time: u64,
}

impl VideoTrack {
    pub(crate) fn new(now: Instant, mid: Mid, pt: Pt, estimate: Bitrate) -> Self {
        Self {
            mid,
            pt,
            gate: VideoGate::default(),
            budget: VideoBudget::new(estimate),
            started_at: now,
            last_media_time: 0,
        }
    }

    pub(crate) fn set_estimate(&mut self, now: Instant, estimate: Bitrate) {
        self.budget.set_estimate(now, estimate);
    }

    /// So many bytes of something else are about to leave.
    ///
    /// `rtc` sends them at once and apart from the video. On top of it, a large
    /// shape of the cursor queues in a slow network, which then seems to have
    /// less capacity: with an animated one it went from 1 Mbps to 430 kbps.
    pub(crate) fn make_room(&mut self, now: Instant, bytes: usize) {
        self.budget.make_room(now, bytes);
    }

    /// The technician cannot decode what it gets.
    pub(crate) fn want_keyframe(&mut self) {
        self.gate.keyframe_wanted = true;
    }

    /// Whether to ask the application for a keyframe now.
    pub(crate) fn take_keyframe_request(&mut self, now: Instant) -> bool {
        let due = self.gate.request_at(now).is_some_and(|at| at <= now);
        if due {
            self.gate.requested(now);
        }
        due
    }

    /// When there will be something to do here, besides what `rtc` says.
    pub(crate) fn deadlines(&self, now: Instant) -> impl Iterator<Item = Instant> + use<> {
        let open_at = self.budget.open_at().filter(|at| *at > now);
        self.gate.request_at(now).into_iter().chain(open_at)
    }

    /// Hands the waiting frame to `rtc`, if there is one and it can go now.
    pub(crate) fn send_waiting(
        &mut self,
        now: Instant,
        rtc: &mut Rtc,
        queue: &VideoQueue,
    ) -> Result<bool, RtcError> {
        if self.budget.open_at().is_some_and(|at| at > now) || self.is_leaving(rtc) {
            queue.block();
            return Ok(false);
        }
        // A discarded frame leaves room for the next one.
        let frame = loop {
            let Some((number, frame)) = queue.take() else {
                return Ok(false);
            };
            if self.gate.admit(number, frame.keyframe) {
                break frame;
            }
        };
        let media_time = self.media_time(frame.captured_at);
        let Some(writer) = rtc.writer(self.mid) else {
            return Ok(false);
        };
        self.budget.spend(now, frame.annex_b.len());
        writer.write(self.pt, frame.captured_at, media_time, frame.annex_b)?;
        Ok(true)
    }

    /// Whether part of the previous frame, or something sent again, still waits
    /// inside `rtc`.
    ///
    /// `rtc` sends at the estimated rate, and what waits in it cannot be
    /// replaced by something newer. So nothing goes in until it is empty.
    fn is_leaving(&self, rtc: &mut Rtc) -> bool {
        rtc.direct_api()
            .stream_tx_by_mid(self.mid, None)
            .and_then(|stream| stream.queue_info())
            .is_some_and(|info| info.first_unsent().is_some())
    }

    /// Different for each frame, since that is what tells them apart.
    fn media_time(&mut self, captured_at: Instant) -> MediaTime {
        let elapsed = captured_at.saturating_duration_since(self.started_at);
        let ticks = (elapsed.as_micros() * 9 / 100) as u64;
        self.last_media_time = ticks.max(self.last_media_time + 1);
        MediaTime::from_90khz(self.last_media_time)
    }
}

/// Keeps video within its share of the estimated capacity.
///
/// `str0m` sends at the estimate or a little faster, so when the encoder makes
/// more than that the network's queues would stay as full as they got.
struct VideoBudget {
    /// In bits per second.
    rate: f64,
    /// When all that was sent fits in the share.
    paid_at: Option<Instant>,
    /// How much of that is for the messages since the last frame.
    held: Duration,
}

impl VideoBudget {
    fn new(estimate: Bitrate) -> Self {
        Self {
            rate: Self::share_of(estimate),
            paid_at: None,
            held: Duration::ZERO,
        }
    }

    fn share_of(estimate: Bitrate) -> f64 {
        // Never zero, or nothing would be sent again.
        estimate.as_f64().max(10_000.0) * VIDEO_SHARE
    }

    fn set_estimate(&mut self, now: Instant, estimate: Bitrate) {
        let rate = Self::share_of(estimate);
        // What is still owed takes more or less time from now on. The messages,
        // which are the last part, still have their limit.
        if let Some(owed) = self.paid_at.and_then(|at| at.checked_duration_since(now)) {
            let messages = owed.min(self.held);
            let gone = self.held - messages;
            let changed = |time: Duration| time.mul_f64(self.rate / rate);
            self.held = MESSAGES_HOLD_VIDEO.min(gone + changed(messages));
            self.paid_at = Some(now + changed(owed - messages) + self.held - gone);
        }
        self.rate = rate;
    }

    /// When the next frame may go. It is in the past if it already can.
    fn open_at(&self) -> Option<Instant> {
        self.paid_at.map(|at| at - VIDEO_SLACK)
    }

    /// For messages.
    fn make_room(&mut self, now: Instant, bytes: usize) {
        let time = self.time_of(bytes).min(MESSAGES_HOLD_VIDEO - self.held);
        self.held += time;
        self.owe(now, time);
    }

    /// For a frame.
    fn spend(&mut self, now: Instant, bytes: usize) {
        self.held = Duration::ZERO;
        self.owe(now, self.time_of(bytes));
    }

    fn time_of(&self, bytes: usize) -> Duration {
        Duration::from_secs_f64(bytes as f64 * 8.0 / self.rate)
    }

    fn owe(&mut self, now: Instant, time: Duration) {
        self.paid_at = Some(self.paid_at.map_or(now, |at| at.max(now)) + time);
    }
}

/// Decides which frames the technician could decode, and when to ask for a
/// keyframe.
#[derive(Default)]
struct VideoGate {
    last_sent: Option<u64>,
    keyframe_wanted: bool,
    last_request: Option<Instant>,
}

impl VideoGate {
    fn admit(&mut self, number: u64, keyframe: bool) -> bool {
        if keyframe {
            self.keyframe_wanted = false;
        } else if self.last_sent.is_none_or(|last| number != last + 1) {
            self.keyframe_wanted = true;
            return false;
        }
        self.last_sent = Some(number);
        true
    }

    /// When to ask for a keyframe, if one is needed.
    fn request_at(&self, now: Instant) -> Option<Instant> {
        self.keyframe_wanted.then(|| {
            self.last_request
                .map_or(now, |last| last + KEYFRAME_REQUEST_SPACING)
        })
    }

    fn requested(&mut self, now: Instant) {
        self.keyframe_wanted = false;
        self.last_request = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::net::SocketAddr;

    use str0m::media::{Direction, MediaKind};
    use str0m::net::{Protocol, Receive, Transmit};
    use str0m::{Candidate, Input, Output};

    use super::*;

    const MS: Duration = Duration::from_millis(1);
    const HOST_PORT: u16 = 1;

    fn frame(keyframe: bool, bytes: usize) -> EncodedFrame {
        let mut annex_b = vec![0, 0, 0, 1, if keyframe { 0x65 } else { 0x41 }];
        annex_b.resize(bytes, 0xaa);
        EncodedFrame {
            annex_b,
            keyframe,
            captured_at: Instant::now(),
        }
    }

    /// Two sides connected without sockets, where time goes at will.
    struct Pair {
        now: Instant,
        host: Rtc,
        technician: Rtc,
    }

    impl Pair {
        fn connect() -> (Self, Mid) {
            let now = Instant::now();
            let build = |port| {
                let mut rtc = Rtc::builder()
                    .clear_codecs()
                    .enable_h264(true)
                    .enable_bwe(Some(Bitrate::mbps(4)))
                    .build(now);
                let address = SocketAddr::from(([127, 0, 0, 1], port));
                rtc.add_local_candidate(Candidate::host(address, "udp").unwrap());
                rtc
            };
            let (mut host, mut technician) = (build(HOST_PORT), build(HOST_PORT + 1));
            let mut changes = technician.sdp_api();
            let mid = changes.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
            let (offer, pending) = changes.apply().unwrap();
            let answer = host.sdp_api().accept_offer(offer).unwrap();
            technician.sdp_api().accept_answer(pending, answer).unwrap();
            let mut pair = Self {
                now,
                host,
                technician,
            };
            while !(pair.host.is_connected() && pair.technician.is_connected()) {
                assert!(pair.now < now + 5000 * MS, "not connected");
                pair.advance();
            }
            (pair, mid)
        }

        /// Lets 1 ms go by.
        fn advance(&mut self) {
            self.now += MS;
            let mut packets = VecDeque::new();
            for rtc in [&mut self.host, &mut self.technician] {
                rtc.handle_input(Input::Timeout(self.now)).unwrap();
                drain(rtc, &mut packets);
            }
            while let Some(p) = packets.pop_front() {
                let to = match p.destination.port() {
                    HOST_PORT => &mut self.host,
                    _ => &mut self.technician,
                };
                let packet = Receive::new(Protocol::Udp, p.source, p.destination, &p.contents);
                to.handle_input(Input::Receive(self.now, packet.unwrap()))
                    .unwrap();
                drain(to, &mut packets);
            }
        }
    }

    fn drain(rtc: &mut Rtc, packets: &mut VecDeque<Transmit>) {
        loop {
            match rtc.poll_output().unwrap() {
                Output::Timeout(_) => break,
                Output::Transmit(packet) => packets.push_back(packet),
                Output::Event(_) => {}
            }
        }
    }

    /// The budget does not know about packets sent again, so it can allow a
    /// frame while `rtc` still has others waiting.
    #[test]
    fn nothing_goes_in_behind_packets_that_wait() {
        let (mut pair, mid) = Pair::connect();
        let writer = pair.host.writer(mid).unwrap();
        let pt = writer.payload_params().next().unwrap().pt();
        // As if everything were paid for.
        let mut video = VideoTrack::new(pair.now, mid, pt, Bitrate::gbps(100));
        let queue = VideoQueue::new(Arc::default());

        // 200 ms at 4 Mbps.
        queue.put(frame(true, 100_000));
        assert!(
            video
                .send_waiting(pair.now, &mut pair.host, &queue)
                .unwrap()
        );
        pair.advance();
        queue.put(frame(false, 1_000));
        let mut waited = 0;
        while !video
            .send_waiting(pair.now, &mut pair.host, &queue)
            .unwrap()
        {
            assert!(*queue.room() == Room::Taken);
            assert!(waited < 1000, "never sent");
            waited += 1;
            pair.advance();
        }
        assert!(waited > 50, "sent after {waited} ms");
    }

    #[test]
    fn gate_holds_back_until_a_keyframe() {
        let mut gate = VideoGate::default();
        let now = Instant::now();
        assert!(!gate.admit(0, false));
        assert_eq!(gate.request_at(now), Some(now));
        assert!(gate.admit(1, true));
        assert_eq!(gate.request_at(now), None);
        assert!(gate.admit(2, false));
        // 3 was replaced while it waited.
        assert!(!gate.admit(4, false));
        assert!(!gate.admit(5, false));
        assert!(gate.admit(6, true));
        assert!(gate.admit(7, false));
    }

    #[test]
    fn gate_insists_but_not_too_often() {
        let mut gate = VideoGate::default();
        let now = Instant::now();
        gate.admit(0, false);
        gate.requested(now);
        assert_eq!(gate.request_at(now), None);
        // The keyframe did not come.
        gate.admit(1, false);
        assert_eq!(gate.request_at(now), Some(now + KEYFRAME_REQUEST_SPACING));
    }

    #[test]
    fn budget_leaves_room_for_the_network_to_recover() {
        let mut budget = VideoBudget::new(Bitrate::mbps(1));
        let start = Instant::now();
        assert_eq!(budget.open_at(), None);
        // 100 ms at 85 % of 1 Mbps.
        budget.spend(start, 10_625);
        assert_eq!(budget.open_at(), Some(start + 100 * MS - VIDEO_SLACK));
        budget.spend(start + 60 * MS, 10_625);
        assert_eq!(budget.open_at(), Some(start + 200 * MS - VIDEO_SLACK));
        // Time without video is not saved up.
        budget.spend(start + 1000 * MS, 10_625);
        assert_eq!(budget.open_at(), Some(start + 1100 * MS - VIDEO_SLACK));
    }

    #[test]
    fn messages_hold_the_video_back_only_for_a_while() {
        let mut budget = VideoBudget::new(Bitrate::mbps(1));
        let start = Instant::now();
        budget.make_room(start, 10_625);
        assert_eq!(budget.open_at(), Some(start + 100 * MS - VIDEO_SLACK));
        // However many there are, until an image leaves.
        for _ in 0..2 {
            budget.make_room(start, 1_000_000);
            let most = start + MESSAGES_HOLD_VIDEO - VIDEO_SLACK;
            assert_eq!(budget.open_at(), Some(most));
        }
        let start = start + MESSAGES_HOLD_VIDEO;
        budget.spend(start, 10_625);
        budget.make_room(start, 10_625);
        assert_eq!(budget.open_at(), Some(start + 200 * MS - VIDEO_SLACK));
    }

    #[test]
    fn messages_hold_the_video_back_for_no_longer_if_the_estimate_falls() {
        let start = Instant::now();
        // How long the image before still takes, that of the messages, and how much
        // of both goes by. The estimate after that, in kbps. And when the next image
        // may leave, also if there are many more messages. All in ms.
        for (image, messages, gone, estimate, expected, with_more) in [
            (0, 100, 0, 100, 250, 250),
            (0, 100, 60, 100, 190, 190),
            (0, 100, 60, 500, 80, 190),
            (10, 100, 0, 100, 350, 350),
            (10, 100, 5, 100, 300, 300),
            (50, 100, 50, 100, 250, 250),
            (10, 1000, 0, 100, 350, 350),
        ] {
            let mut budget = VideoBudget::new(Bitrate::mbps(1));
            // 100 ms at 85 % of 1 Mbps.
            let bytes = |ms: usize| ms * 10_625 / 100;
            budget.spend(start, bytes(image));
            budget.make_room(start, bytes(messages));
            let now = start + MS * gone;
            budget.set_estimate(now, Bitrate::kbps(estimate));
            for expected in [expected, with_more] {
                let waits = budget.open_at().unwrap() + VIDEO_SLACK - now;
                assert!(
                    waits.abs_diff(MS * expected) < MS,
                    "{waits:?} for {image}, {messages}, {gone}, {estimate}"
                );
                budget.make_room(now, 1_000_000);
            }
        }
    }

    #[test]
    fn budget_follows_the_estimate() {
        let mut budget = VideoBudget::new(Bitrate::mbps(1));
        let start = Instant::now();
        // 1 s at 85 % of 1 Mbps, which is a tenth of that at 10 Mbps.
        budget.spend(start, 106_250);
        budget.set_estimate(start, Bitrate::mbps(10));
        let open_at = budget.open_at().unwrap();
        assert!(open_at <= start + 101 * MS - VIDEO_SLACK);
        assert!(open_at >= start + 99 * MS - VIDEO_SLACK);
    }
}
