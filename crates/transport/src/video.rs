//! What goes from the encoder to `rtc`: which frames, and when.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use nx_media::{EncodedFrame, LatestSlot};
use str0m::bwe::Bitrate;
use str0m::media::{MediaTime, Mid, Pt};
use str0m::{Rtc, RtcError};

/// Share of the estimate that video may take when there is too much of it. The
/// rest lets the queues of the network empty, which are full after any excess.
const VIDEO_SHARE: f64 = 0.85;
/// How far ahead of that share a frame may go, since their sizes vary.
const VIDEO_SLACK: Duration = Duration::from_millis(40);
/// Least time between two requests for a keyframe, as they are expensive and
/// the technician can cause them.
const KEYFRAME_REQUEST_SPACING: Duration = Duration::from_millis(100);

/// The way of the frames to the network thread.
#[derive(Default)]
pub(crate) struct VideoQueue {
    /// The only frame that may wait, with its number.
    frame: LatestSlot<(u64, EncodedFrame)>,
    next: AtomicU64,
}

impl VideoQueue {
    pub(crate) fn put(&self, frame: EncodedFrame) {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        self.frame.put((number, frame));
    }

    fn take(&self) -> Option<(u64, EncodedFrame)> {
        self.frame.take(Duration::ZERO)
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
        rtc: &mut Rtc,
        queue: &VideoQueue,
    ) -> Result<bool, RtcError> {
        let now = Instant::now();
        if self.budget.open_at().is_some_and(|at| at > now) {
            return Ok(false);
        }
        // `rtc` sends at the estimated rate, and what does not fit waits inside
        // it, where it cannot be replaced by something newer. So a frame goes
        // in only when all of the previous one is out.
        let mut api = rtc.direct_api();
        let stream = api.stream_tx_by_mid(self.mid, None);
        let busy = stream
            .and_then(|stream| stream.queue_info())
            .is_some_and(|info| info.first_unsent().is_some());
        if busy {
            return Ok(false);
        }
        let Some((number, frame)) = queue.take() else {
            return Ok(false);
        };
        if !self.gate.admit(number, frame.keyframe) {
            return Ok(false);
        }
        let media_time = self.media_time(frame.captured_at);
        let Some(writer) = rtc.writer(self.mid) else {
            return Ok(false);
        };
        self.budget.spend(now, frame.annex_b.len());
        writer.write(self.pt, frame.captured_at, media_time, frame.annex_b)?;
        Ok(true)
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
}

impl VideoBudget {
    fn new(estimate: Bitrate) -> Self {
        Self {
            rate: Self::share_of(estimate),
            paid_at: None,
        }
    }

    fn share_of(estimate: Bitrate) -> f64 {
        // Never zero, or nothing would be sent again.
        estimate.as_f64().max(10_000.0) * VIDEO_SHARE
    }

    fn set_estimate(&mut self, now: Instant, estimate: Bitrate) {
        let rate = Self::share_of(estimate);
        // What is still owed takes more or less time from now on.
        if let Some(owed) = self.paid_at.and_then(|at| at.checked_duration_since(now)) {
            self.paid_at = Some(now + owed.mul_f64(self.rate / rate));
        }
        self.rate = rate;
    }

    /// When the next frame may go. It is in the past if it already can.
    fn open_at(&self) -> Option<Instant> {
        self.paid_at.map(|at| at - VIDEO_SLACK)
    }

    fn spend(&mut self, now: Instant, bytes: usize) {
        let time = Duration::from_secs_f64(bytes as f64 * 8.0 / self.rate);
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
    use super::*;

    const MS: Duration = Duration::from_millis(1);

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
