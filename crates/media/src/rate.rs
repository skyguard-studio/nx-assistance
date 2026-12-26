//! How coarse the images have to be for their bytes to fit in the bitrate.
//!
//! The number that says it is the quantizer of H.264, from 0 to 51.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Text looks the same as in the original from here down.
pub(crate) const SHARPEST: u32 = 26;
pub(crate) const COARSEST: u32 = 51;

/// Longest time that a keyframe may take to be sent: nothing newer can be seen
/// meanwhile.
const KEYFRAME_TIME: Duration = Duration::from_millis(250);
/// The images of this long have to fit together in the bitrate.
const WINDOW: Duration = Duration::from_millis(400);
/// How much of it they should use, since the next ones may need more.
const SHARE: f64 = 0.9;
/// How long an image can take to be sent, on average, for 30 per second.
const IMAGE_TIME: Duration = Duration::from_millis(33);
/// Up to so many together may take longer: something that changed only once.
const FEW_IMAGES: usize = 4;
/// Steps that halve the bytes. It varies, but a wrong value is only slower to
/// get to the right quantizer, as each image is measured again.
const HALVING: f64 = 7.0;
/// With this much left to send, images can get sharper again.
const SHORT_QUEUE: Duration = Duration::from_millis(20);
/// The most that counts as left to send: a new screen and a little more.
const LONGEST_QUEUE: Duration = Duration::from_millis(300);
/// Share of the screen that changes at once when another window covers it.
const SUDDEN: f64 = 0.25;

/// Bytes per pixel of a screen full of small text, at both ends.
const TEXT_AT_SHARPEST: f64 = 0.35;
const TEXT_AT_COARSEST: f64 = 0.042;

pub(crate) fn keyframe_limit(bps: u32) -> usize {
    (f64::from(bps) / 8.0 * KEYFRAME_TIME.as_secs_f64()) as usize
}

/// What to try next if an image took more bytes than the limit.
pub(crate) fn coarser(qp: u32, bytes: usize, limit: usize) -> u32 {
    let excess = bytes as f64 / limit.max(1) as f64;
    // Photos halve their bytes every 6 steps, and text more slowly.
    let steps = (6.0 * excess.log2()).ceil().max(2.0);
    (qp + steps as u32).min(COARSEST)
}

/// The sharpest that a screen full of text can be within the limit.
fn for_text(limit: usize, pixels: usize) -> u32 {
    let share = limit as f64 / pixels as f64;
    let range = f64::from(COARSEST - SHARPEST) / (TEXT_AT_SHARPEST - TEXT_AT_COARSEST);
    let qp = f64::from(COARSEST) - (share - TEXT_AT_COARSEST) * range;
    qp.ceil().clamp(SHARPEST.into(), COARSEST.into()) as u32
}

/// Bytes at the sharpest of an image that took these at another quantizer.
fn at_sharpest(bytes: usize, qp: u32) -> f64 {
    bytes as f64 * (f64::from(qp - SHARPEST) / HALVING).exp2()
}

/// An image that was sent not long ago.
struct Sent {
    at: Instant,
    /// What it took.
    bits: f64,
    /// What it would have taken at the sharpest. `None` for a new screen, which
    /// says nothing of what comes after it.
    sharpest_bits: Option<f64>,
}

/// Chooses it for each image, for an encoder that does not do it by itself.
///
/// It looks at all the images of the last moments together, since most change
/// little and a few change a lot, and works out which quantizer would have made
/// them fit.
pub(crate) struct Pace {
    pixels: usize,
    qp: u32,
    sent: VecDeque<Sent>,
    /// When everything will have left.
    paid_at: Option<Instant>,
    /// Share of the screen that the previous image changed.
    changed: f64,
    /// When the last new screen came.
    sudden_at: Option<Instant>,
    /// Whether the image being encoded is one, and the only one of late. When
    /// they keep coming, as in a film, they are what has to fit.
    exception: bool,
}

impl Pace {
    pub(crate) fn new(pixels: usize) -> Self {
        Self {
            pixels,
            qp: SHARPEST,
            sent: VecDeque::new(),
            paid_at: None,
            changed: 0.0,
            sudden_at: None,
            exception: false,
        }
    }

    /// For an image of which this share is different from the previous one.
    pub(crate) fn next(&mut self, now: Instant, bps: u32, changed: f64) -> u32 {
        // The last one stays, in case it made this one wait for longer than that.
        while self.sent.len() > 1 && self.sent[0].at + WINDOW <= now {
            self.sent.pop_front();
        }
        let fitting = self.fitting(bps);
        let queue = self.paid_at.map(|at| at.saturating_duration_since(now));
        if fitting > self.qp {
            self.qp = fitting;
        } else if fitting < self.qp && queue.is_none_or(|queue| queue < SHORT_QUEUE) {
            // The details that were missing take bytes too.
            self.qp -= 1;
        }
        // Its bytes are only known afterwards, which is too late for a screen
        // that is all new. One that keeps changing takes far fewer.
        self.exception = false;
        if changed > SUDDEN && self.changed <= SUDDEN {
            let before = self.sudden_at.replace(now);
            self.exception = before.is_none_or(|at| at + WINDOW <= now);
            // Also if it is not one, although a light film would not need it:
            // what comes after another new screen may be a page.
            self.qp = self.qp.max(for_text(keyframe_limit(bps), self.pixels));
        }
        self.changed = changed;
        self.qp
    }

    /// The sharpest that would have made the last images fit.
    fn fitting(&self, bps: u32) -> u32 {
        // While there are few because each one makes the next wait, they would
        // seem to fit as large as they are.
        let count = self.sent.len().max(FEW_IMAGES) as u32;
        let time = WINDOW.mul_f64(SHARE).min(IMAGE_TIME * count);
        let budget = f64::from(bps) * time.as_secs_f64();
        let (mut screens, mut others) = (0.0, 0.0);
        for sent in &self.sent {
            match sent.sharpest_bits {
                Some(bits) => others += bits,
                None => screens += sent.bits,
            }
        }
        // A new screen can take most of it, and the others are still needed.
        let left = (budget - screens).max(budget / 4.0);
        let steps = (HALVING * (others / left).log2()).ceil();
        SHARPEST + steps.clamp(0.0, f64::from(COARSEST - SHARPEST)) as u32
    }

    /// The bytes that an image took at this quantizer.
    pub(crate) fn spend(&mut self, now: Instant, bps: u32, sent: (u32, usize), keyframe: bool) {
        let (qp, bytes) = sent;
        self.qp = qp;
        let bits = bytes as f64 * 8.0;
        let time = Duration::from_secs_f64(bits / f64::from(bps)).min(LONGEST_QUEUE);
        let paid_at = self.paid_at.map_or(now, |at| at.max(now)) + time;
        // After a long time with too much, it must not take as long to end.
        self.paid_at = Some(paid_at.min(now + LONGEST_QUEUE));
        let new_screen = keyframe || self.exception;
        self.sent.push_back(Sent {
            at: now,
            bits,
            sharpest_bits: (!new_screen).then(|| 8.0 * at_sharpest(bytes, qp)),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use super::*;

    const MBPS: u32 = 1_000_000;
    const PIXELS: usize = 1920 * 1080;
    const FRAME: Duration = Duration::from_micros(16_667);

    #[test]
    fn a_keyframe_leaves_in_a_quarter_of_a_second() {
        assert_eq!(keyframe_limit(8 * MBPS), 250_000);
    }

    #[test]
    fn larger_excesses_need_larger_steps() {
        assert_eq!(coarser(26, 101, 100), 28);
        assert_eq!(coarser(26, 200, 100), 32);
        assert_eq!(coarser(26, 800, 100), 44);
        assert_eq!(coarser(50, 200, 100), COARSEST);
        assert_eq!(coarser(26, 200, 0), COARSEST);
    }

    /// Feeds images of the size that `bytes` gives for their number and their
    /// quantizer, and returns the quantizers.
    fn run(
        pace: &mut Pace,
        start: Instant,
        images: Range<u32>,
        bytes: impl Fn(u32, u32) -> usize,
    ) -> Vec<u32> {
        images
            .map(|i| {
                let now = start + FRAME * i;
                let qp = pace.next(now, 5 * MBPS, 0.0);
                pace.spend(now, 5 * MBPS, (qp, bytes(i, qp)), false);
                qp
            })
            .collect()
    }

    #[test]
    fn small_images_are_as_sharp_as_possible() {
        let mut pace = Pace::new(PIXELS);
        let start = Instant::now();
        let qps = run(&mut pace, start, 0..60, |_, _| 1_000);
        assert!(qps.iter().all(|&qp| qp == SHARPEST));
        // Also after a coarse keyframe, once it has left.
        pace.spend(start + FRAME * 60, 5 * MBPS, (48, 150_000), true);
        let qps = run(&mut pace, start, 61..121, |_, _| 1_000);
        assert_eq!(qps[0], 48);
        assert_eq!(qps[59], SHARPEST);
    }

    #[test]
    fn bytes_stay_within_the_bitrate() {
        // Images of very different sizes, that go down faster or more slowly
        // than expected.
        for period in 1..=4 {
            for halving in [4.0, 7.0, 10.0] {
                let bytes = |i, qp| {
                    let share = (f64::from(SHARPEST) - f64::from(qp)) / halving;
                    let large = 60_000.0 * share.exp2();
                    if i % period == 0 { large as usize } else { 200 }
                };
                let mut pace = Pace::new(PIXELS);
                let qps = run(&mut pace, Instant::now(), 0..600, bytes);
                let sent: usize = (300..600).map(|i| bytes(i, qps[i as usize]) * 8).sum();
                let mbps = sent as f64 / 5e6;
                assert!((3.5..5.5).contains(&mbps), "{period}, {halving}: {mbps}");
            }
        }
    }

    /// The transport makes the next image wait if one is too large, and few large
    /// ones fit in the bitrate as well as many small ones.
    #[test]
    fn images_that_have_to_wait_get_smaller() {
        let start = Instant::now();
        for (mbps, sharpest) in [(2, 40_000.0), (2, 90_000.0), (5, 160_000.0), (5, 230_000.0)] {
            let bps = mbps * MBPS;
            let mut pace = Pace::new(PIXELS);
            // As `VideoBudget`: 85 % of the estimate, of which `bps` is 80 %.
            let (mut paid_at, mut count) = (start, 0);
            for i in 0..600 {
                let now = start + FRAME * i;
                if paid_at > now + Duration::from_millis(40) {
                    continue;
                }
                let qp = pace.next(now, bps, 0.1);
                let steps = f64::from(qp - SHARPEST);
                let bytes = sharpest * (-steps / 7.0).exp2();
                pace.spend(now, bps, (qp, bytes as usize), i == 0);
                let time = bytes * 8.0 * 0.8 / 0.85 / f64::from(bps);
                paid_at = paid_at.max(now) + Duration::from_secs_f64(time);
                count += u32::from(i >= 300);
            }
            assert!(count >= 150, "{sharpest} bytes: {count} images in 5 s");
        }
    }

    /// Such as a film on the whole screen, with half as many images.
    #[test]
    fn a_screen_that_keeps_being_new_is_not_an_exception() {
        let start = Instant::now();
        let bps = 20 * MBPS;
        let mut pace = Pace::new(PIXELS);
        let mut bits = 0;
        for i in 0..600 {
            let now = start + FRAME * i;
            let new = i % 2 == 0;
            let qp = pace.next(now, bps, if new { 0.9 } else { 0.0 });
            let steps = f64::from(qp - SHARPEST);
            let bytes = if new {
                400_000.0 * (-steps / 7.0).exp2()
            } else {
                200.0
            };
            pace.spend(now, bps, (qp, bytes as usize), i == 0);
            bits += if i >= 300 { bytes as u32 * 8 } else { 0 };
        }
        assert!(bits / 5 < bps / 4 * 5, "{} b/s", bits / 5);
    }

    #[test]
    fn a_page_right_after_another_leaves_as_soon() {
        let start = Instant::now();
        let bps = 5 * MBPS;
        let mut pace = Pace::new(PIXELS);
        // Three pages per second, and meanwhile each one gets sharper.
        for i in 0..120 {
            let now = start + FRAME * i;
            let page = i % 20 == 0;
            let qp = pace.next(now, bps, if page { 0.9 } else { 0.0 });
            let sharpest = if page { 725_000.0 } else { 3_000.0 };
            let bytes = sharpest * (-f64::from(qp - SHARPEST) / 7.0).exp2();
            pace.spend(now, bps, (qp, bytes as usize), i == 0);
            let limit = keyframe_limit(bps) * 5 / 4;
            assert!(i == 0 || bytes as usize <= limit, "{bytes} for image {i}");
        }
    }

    #[test]
    fn a_long_excess_is_soon_forgotten() {
        let mut pace = Pace::new(PIXELS);
        let start = Instant::now();
        // Five times what fits, whatever the quantizer.
        let qps = run(&mut pace, start, 0..3_600, |_, _| 52_000);
        assert_eq!(qps[3_599], COARSEST);
        let qps = run(&mut pace, start, 3_600..3_675, |_, _| 300);
        assert_eq!(qps[74], SHARPEST);
    }

    #[test]
    fn a_whole_new_screen_is_coarse_from_the_start() {
        let start = Instant::now();
        let next = |pace: &mut Pace, i, changed| {
            let now = start + FRAME * i;
            let qp = pace.next(now, 10 * MBPS, changed);
            pace.spend(now, 10 * MBPS, (qp, 1_000), false);
            qp
        };
        let mut pace = Pace::new(PIXELS);
        assert_eq!(next(&mut pace, 0, 0.1), SHARPEST);
        let sudden = next(&mut pace, 1, 0.9);
        assert!((38..46).contains(&sudden), "{sudden}");
        // If it keeps changing, its real bytes are what counts.
        assert_eq!(next(&mut pace, 2, 0.9), sudden - 1);
        // With enough bitrate there is no need.
        assert_eq!(for_text(keyframe_limit(24 * MBPS), PIXELS), SHARPEST);
        assert_eq!(for_text(keyframe_limit(MBPS), PIXELS), COARSEST);
    }
}
