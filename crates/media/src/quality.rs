//! What to ask of the encoder, given the network.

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

/// Follows the estimated capacity of the network.
#[derive(Debug, Clone)]
pub struct QualityController {
    bitrate: u32,
}

impl Default for QualityController {
    fn default() -> Self {
        Self::new()
    }
}

impl QualityController {
    pub fn new() -> Self {
        Self {
            bitrate: bitrate_for(FIRST_ESTIMATE),
        }
    }

    /// The bitrate that the encoder should have now.
    pub fn bitrate_bps(&self) -> u32 {
        self.bitrate
    }

    /// Takes a new estimate, in bits per second, and returns the new bitrate if
    /// it is worth changing.
    pub fn on_bandwidth(&mut self, bps: u32) -> Option<u32> {
        let wanted = bitrate_for(bps);
        let ratio = f64::from(wanted) / f64::from(self.bitrate);
        let at_the_top = wanted == HIGHEST_BITRATE && ratio > 1.0;
        if ratio > WORTH_LOWERING && ratio < WORTH_RAISING && !at_the_top {
            return None;
        }
        self.bitrate = wanted;
        Some(wanted)
    }
}

fn bitrate_for(estimate: u32) -> u32 {
    let share = (f64::from(estimate) * SHARE) as u32;
    share.clamp(LOWEST_BITRATE, HIGHEST_BITRATE)
}
