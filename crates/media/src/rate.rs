//! How coarse the images have to be for their bytes to fit in the bitrate.
//!
//! The number that says it is the quantizer of H.264, from 0 to 51.

use std::time::{Duration, Instant};

/// Text looks the same as in the original from here down.
pub(crate) const SHARPEST: u32 = 26;
pub(crate) const COARSEST: u32 = 51;

/// Longest time that a keyframe may take to be sent: nothing newer can be seen
/// meanwhile.
const KEYFRAME_TIME: Duration = Duration::from_millis(250);
/// The bytes that may wait to be sent before the images have to get coarser.
const LONGEST_QUEUE: Duration = Duration::from_millis(100);
/// Below this they can get sharper again.
const SHORT_QUEUE: Duration = Duration::from_millis(20);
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

/// Chooses it for each image, for an encoder that does not do it by itself.
pub(crate) struct Pace {
    pixels: usize,
    qp: u32,
    /// Bits of the previous images that would still be waiting to be sent.
    queued: f64,
    /// The same just after the last image.
    last_queued: f64,
    /// How many images in a row have left it longer. A single large one, such as
    /// a keyframe, says nothing of those that follow.
    growing: u32,
    last_at: Option<Instant>,
    /// Share of the screen that the previous image changed.
    changed: f64,
}

impl Pace {
    pub(crate) fn new(pixels: usize) -> Self {
        Self {
            pixels,
            qp: SHARPEST,
            queued: 0.0,
            last_queued: 0.0,
            growing: 0,
            last_at: None,
            changed: 0.0,
        }
    }

    /// For an image of which this share is different from the previous one.
    pub(crate) fn next(&mut self, now: Instant, bps: u32, changed: f64) -> u32 {
        let since = self.last_at.replace(now);
        let elapsed = since.map_or(Duration::ZERO, |at| now.saturating_duration_since(at));
        self.queued = (self.queued - f64::from(bps) * elapsed.as_secs_f64()).max(0.0);
        let queue = Duration::from_secs_f64(self.queued / f64::from(bps));
        if queue > LONGEST_QUEUE && self.growing > 1 {
            self.qp = (self.qp + 2).min(COARSEST);
        } else if queue < SHORT_QUEUE {
            self.qp = (self.qp - 1).max(SHARPEST);
        }
        // Its bytes are only known afterwards, which is too late for a screen
        // that is all new. One that keeps changing takes far fewer.
        if changed > SUDDEN && self.changed <= SUDDEN {
            self.qp = self.qp.max(for_text(keyframe_limit(bps), self.pixels));
        }
        self.changed = changed;
        self.qp
    }

    /// The bytes that an image took at this quantizer.
    pub(crate) fn spend(&mut self, qp: u32, bytes: usize) {
        let queued = self.queued + bytes as f64 * 8.0;
        self.growing = if queued > self.last_queued {
            self.growing + 1
        } else {
            0
        };
        (self.queued, self.last_queued) = (queued, queued);
        self.qp = qp;
    }
}

#[cfg(test)]
mod tests {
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

    /// Feeds images of the size that `bytes` gives for a quantizer, and returns
    /// the quantizers.
    fn run(pace: &mut Pace, start: Instant, count: u32, bytes: impl Fn(u32) -> usize) -> Vec<u32> {
        (0..count)
            .map(|i| {
                let qp = pace.next(start + FRAME * i, 5 * MBPS, 0.0);
                pace.spend(qp, bytes(qp));
                qp
            })
            .collect()
    }

    #[test]
    fn small_images_are_as_sharp_as_possible() {
        let mut pace = Pace::new(PIXELS);
        let start = Instant::now();
        assert!(
            run(&mut pace, start, 60, |_| 1_000)
                .iter()
                .all(|&qp| qp == SHARPEST)
        );
        // Also after a coarse one, once it has left.
        pace.spend(48, 150_000);
        let qps = run(&mut pace, start + FRAME * 60, 60, |_| 1_000);
        assert_eq!(qps[0], 48);
        assert_eq!(qps[59], SHARPEST);
    }

    #[test]
    fn bytes_stay_within_the_bitrate() {
        let mut pace = Pace::new(PIXELS);
        // 28 Mbps at the sharpest, and a bit under 5 at the coarsest.
        let bytes = |qp| 60_000 - (qp - SHARPEST) as usize * 2_000;
        let start = Instant::now();
        let qps = run(&mut pace, start, 600, bytes);
        let sent: usize = qps[300..].iter().map(|&qp| bytes(qp) * 8).sum();
        assert!(
            (4 * MBPS as usize * 5..6 * MBPS as usize * 5).contains(&sent),
            "{sent}"
        );
    }

    #[test]
    fn a_whole_new_screen_is_coarse_from_the_start() {
        let start = Instant::now();
        let next = |pace: &mut Pace, i, changed| {
            let qp = pace.next(start + FRAME * i, 10 * MBPS, changed);
            pace.spend(qp, 1_000);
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
