//! What to ask of the encoder, given the network.

use std::time::{Duration, Instant};

const LOWEST_BITRATE: u32 = 300_000;
const HIGHEST_BITRATE: u32 = 20_000_000;
/// The transport lets video take 85 % of the estimate. The encoder aims a
/// little lower, not 85 % of that: with the same number, each image somewhat
/// larger than the average would make the next one wait.
const SHARE: f64 = 0.8;
/// The estimate moves all the time, and small changes cannot be seen. Going down
/// matters sooner: 6 % above this share is all that the transport lets through.
const WORTH_LOWERING: f64 = 0.95;
const WORTH_RAISING: f64 = 1.15;
/// What the transport supposes until it has measured something, in bits per
/// second. It is here because both sides need it, and the transport can see this
/// crate.
pub const FIRST_ESTIMATE: u32 = 4_000_000;

/// From which estimate on what moves may have so many images per second, and
/// this scale.
const LEVELS: [(u32, u32, f64); 4] = [
    (6_000_000, 60, 1.0),
    (3_000_000, 30, 1.0),
    (1_500_000, 30, 0.75),
    (0, 15, 0.5),
];
/// How long the estimate has to stay there before there may be more: it goes up
/// and down all the time.
const STEADY_FOR: Duration = Duration::from_secs(5);

/// What to encode with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreamParams {
    /// The most images per second of something that moves.
    pub fps: u32,
    /// Of each side, for what moves so much that the network cannot keep up.
    pub scale: f64,
    pub bitrate_bps: u32,
}

/// Follows the estimated capacity of the network.
#[derive(Debug, Clone)]
pub struct QualityController {
    /// Its place in `LEVELS`.
    level: usize,
    bitrate_bps: u32,
    /// Since when the estimate is enough for each level.
    enough_since: [Option<Instant>; LEVELS.len()],
}

impl Default for QualityController {
    fn default() -> Self {
        Self::new()
    }
}

impl QualityController {
    pub fn new() -> Self {
        Self {
            // Nothing says yet that there is anything to save.
            level: 0,
            bitrate_bps: bitrate_for(FIRST_ESTIMATE),
            enough_since: [None; LEVELS.len()],
        }
    }

    /// What there should be now.
    pub fn params(&self) -> StreamParams {
        let (_, fps, scale) = LEVELS[self.level];
        StreamParams {
            fps,
            scale,
            bitrate_bps: self.bitrate_bps,
        }
    }

    /// Takes the last estimate, in bits per second, and returns what there should
    /// be from now on if it is worth changing. Going up also takes time, so call
    /// it although the estimate is the same.
    pub fn on_bandwidth(&mut self, bps: u32, now: Instant) -> Option<StreamParams> {
        let before = self.params();
        self.level = self.level(bps, now);
        self.bitrate_bps = self.bitrate(bps);
        let params = self.params();
        (params != before).then_some(params)
    }

    /// Down at once, and up to the best one where the estimate is steady.
    fn level(&mut self, bps: u32, now: Instant) -> usize {
        for (since, (enough, ..)) in self.enough_since.iter_mut().zip(LEVELS) {
            *since = since.or(Some(now)).filter(|_| bps >= enough);
        }
        let is_steady =
            |since: &Option<Instant>| since.is_some_and(|since| since + STEADY_FOR <= now);
        let steady = self.enough_since.iter().position(is_steady);
        // It is never worse than this one, which was steady or has just gone down.
        steady.unwrap_or(level_for(bps).max(self.level))
    }

    fn bitrate(&self, bps: u32) -> u32 {
        let wanted = bitrate_for(bps);
        let ratio = f64::from(wanted) / f64::from(self.bitrate_bps);
        let at_the_top = wanted == HIGHEST_BITRATE && ratio > 1.0;
        if ratio > WORTH_LOWERING && ratio < WORTH_RAISING && !at_the_top {
            return self.bitrate_bps;
        }
        wanted
    }
}

fn level_for(estimate: u32) -> usize {
    let is_enough = |(enough, ..): &(u32, u32, f64)| estimate >= *enough;
    LEVELS
        .iter()
        .position(is_enough)
        .unwrap_or(LEVELS.len() - 1)
}

fn bitrate_for(estimate: u32) -> u32 {
    let share = (f64::from(estimate) * SHARE) as u32;
    share.clamp(LOWEST_BITRATE, HIGHEST_BITRATE)
}
