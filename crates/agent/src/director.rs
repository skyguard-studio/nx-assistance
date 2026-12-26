//! What to do with the screen at each moment: which image to encode, when to
//! repeat a still one, and what to tell the technician.
//!
//! Nothing here touches Windows or the network, so it is tested without them.

use std::time::{Duration, Instant};

use nx_media::{EncodedFrame, MediaError, QualityController};
use nx_protocol::ControlMessage;

/// Longest wait for a change, and so what a request for a keyframe may wait on a
/// still screen, or the end of the session.
const LOOK: Duration = Duration::from_millis(50);
/// Without changes for this long, a screen is still. Repeating an image any
/// sooner would make the next change wait for it.
const STILL_AFTER: Duration = Duration::from_millis(50);
/// Between two repetitions. The encoder is set up for 60 images per second, and
/// with fewer it takes longer to use up the bitrate.
const IMAGE_TIME: Duration = Duration::from_micros(16_667);

/// What a screen full of text takes to get sharp, twice over.
const ENOUGH_BITS: f64 = 20_000_000.0;
/// How many times what a change took may be spent on making it sharp: the
/// smaller it is, the less there is to gain.
const TIMES_THE_CHANGE: f64 = 20.0;
/// With very little bitrate.
const LONGEST_REPEATING: Duration = Duration::from_secs(30);
/// How long to insist on an image that the encoder skips.
const INSIST_FOR: Duration = Duration::from_secs(1);

/// Between two positions of the cursor, if there are no images.
const CURSOR_TIME: Duration = Duration::from_millis(16);
const STATS_TIME: Duration = Duration::from_secs(1);

/// The way to the technician.
pub(crate) trait Line {
    /// Whether an image encoded now would leave at once. It waits until then,
    /// and `false` is the end.
    fn wait_ready(&self) -> bool;
    fn send(&self, frame: EncodedFrame);
    fn tell(&self, message: ControlMessage);
    fn keyframe_wanted(&self) -> bool;
    fn take_keyframe_request(&self) -> bool;
    fn take_bandwidth(&self) -> Option<u32>;
    fn relayed(&self) -> bool;
}

/// What captures and encodes.
pub(crate) trait Works {
    /// Ready to be encoded.
    type Image;

    fn now(&self) -> Instant;
    /// The next news of the screen, waiting for it up to `patience`.
    fn look(&mut self, patience: Duration) -> Result<Sight<Self::Image>, MediaError>;
    fn size(image: &Self::Image) -> (u32, u32);
    /// Starts to encode images of that size, the first one as a keyframe.
    fn open(&mut self, size: (u32, u32), bitrate_bps: u32) -> Result<(), MediaError>;
    fn set_bitrate(&mut self, bps: u32) -> Result<(), MediaError>;
    /// `again` is the time of now for an image that had already been encoded.
    /// `None` if the encoder skipped it.
    fn encode(
        &mut self,
        image: &mut Self::Image,
        again: Option<Instant>,
        keyframe: bool,
    ) -> Result<Option<Encoded>, MediaError>;
    fn is_hardware(&self) -> bool;
}

pub(crate) enum Sight<I> {
    Image(I),
    /// The shape of the cursor or its position. A shape comes before the first
    /// position with it, and both before the image that changed with them.
    Pointer(ControlMessage),
    /// Windows is showing something that cannot be captured.
    Protected(bool),
    Nothing,
}

pub(crate) struct Encoded {
    pub frame: EncodedFrame,
    /// Whether the same image again would gain little.
    pub sharp: bool,
}

/// Shows the screen until the line ends. The first image should have that size.
pub(crate) fn show<W: Works>(
    line: &impl Line,
    works: &mut W,
    mut size: (u32, u32),
) -> Result<(), MediaError> {
    let mut quality = QualityController::new();
    works.open(size, quality.bitrate_bps())?;
    // What is on the screen, if it is known and may be seen.
    let mut last: Option<W::Image> = None;
    let mut still = Still::default();
    let mut reporter = Reporter::default();
    while line.wait_ready() {
        let now = works.now();
        let patience = LOOK.min(still.patience(now)).min(reporter.patience(now));
        let mut sight = works.look(patience)?;
        // A new image may come right after the pointer. The last one must not
        // go before it.
        for _ in 0..2 {
            let Sight::Pointer(message) = sight else {
                break;
            };
            reporter.pointer(message, line);
            sight = works.look(Duration::ZERO)?;
        }
        let new = matches!(sight, Sight::Image(_));
        match sight {
            Sight::Image(image) => last = Some(image),
            Sight::Pointer(message) => reporter.pointer(message, line),
            Sight::Protected(protected) => {
                reporter.protected = protected;
                last = None;
                still = Still::default();
            }
            Sight::Nothing => {}
        }
        let now = works.now();
        let wanted = new || still.repeats(now) || line.keyframe_wanted();
        let image = last.as_mut().filter(|_| wanted);
        reporter.report(now, image.is_some(), works.is_hardware(), line);
        let Some(image) = image else { continue };

        let estimate = line.take_bandwidth();
        let bitrate = estimate.and_then(|bps| quality.on_bandwidth(bps));
        if W::size(image) != size {
            size = W::size(image);
            works.open(size, quality.bitrate_bps())?;
        } else if let Some(bitrate) = bitrate {
            works.set_bitrate(bitrate)?;
        }
        let keyframe = line.take_keyframe_request();
        let encoded = works.encode(image, (!new).then_some(now), keyframe)?;
        still.encoded(
            now,
            new || keyframe,
            encoded.as_ref(),
            quality.bitrate_bps(),
        );
        if let Some(encoded) = encoded {
            reporter.images += 1;
            line.send(encoded.frame);
        }
    }
    Ok(())
}

/// Decides when to encode again an image that has not changed.
///
/// A large change comes out coarse, so that it leaves soon, and each repetition
/// makes it sharper. It goes on until the encoder says that there is little to
/// gain, or until the image has had its time.
#[derive(Default)]
struct Still {
    encoded_at: Option<Instant>,
    /// When to encode it again. `None` if there is nothing to gain.
    repeat_at: Option<Instant>,
    /// How much longer it may be repeated. It only counts while the screen is
    /// still, and small changes do not add to it: one that never ends, such as
    /// a caret, would keep the images coming for ever.
    left: Duration,
    /// The encoder skipped it when it was new.
    unsent: bool,
}

impl Still {
    fn patience(&self, now: Instant) -> Duration {
        let until = |at: Instant| at.saturating_duration_since(now);
        self.repeat_at.map_or(Duration::MAX, until)
    }

    fn repeats(&self, now: Instant) -> bool {
        self.repeat_at.is_some_and(|at| at <= now)
    }

    /// `new` if it says something that the images before did not, which a
    /// keyframe also does. `encoded` is `None` if the encoder skipped it.
    fn encoded(&mut self, now: Instant, new: bool, encoded: Option<&Encoded>, bitrate_bps: u32) {
        let before = self.encoded_at.replace(now).unwrap_or(now);
        if new {
            self.left = self.left.max(INSIST_FOR * u32::from(encoded.is_none()));
        } else {
            self.left = self.left.saturating_sub(now - before);
        }
        let new = new || self.unsent;
        self.unsent = new && encoded.is_none();
        let mut pause = IMAGE_TIME;
        if let Some(encoded) = encoded.filter(|_| new) {
            let bytes = encoded.frame.annex_b.len();
            self.left = self.left.max(time_to_sharpen(bytes, bitrate_bps));
            pause = STILL_AFTER;
        }
        if encoded.is_some_and(|encoded| encoded.sharp) {
            // What is left was for this image, and not for what comes later.
            self.left = Duration::ZERO;
        }
        self.repeat_at = (!self.left.is_zero()).then(|| now + pause);
    }
}

/// How long a change of so many bytes may be repeated.
fn time_to_sharpen(bytes: usize, bitrate_bps: u32) -> Duration {
    let bits = (bytes as f64 * 8.0 * TIMES_THE_CHANGE).min(ENOUGH_BITS);
    Duration::from_secs_f64(bits / f64::from(bitrate_bps)).min(LONGEST_REPEATING)
}

/// Decides what to tell the technician besides the images, and when.
#[derive(Default)]
struct Reporter {
    /// The last position, if it has not been told.
    position: Option<ControlMessage>,
    position_told_at: Option<Instant>,
    protected: bool,
    protected_told: Option<bool>,
    /// Since when the images are counted.
    since: Option<Instant>,
    images: u32,
}

impl Reporter {
    fn patience(&self, now: Instant) -> Duration {
        let position = self.position.as_ref().and(self.position_told_at);
        let position = position.map(|at| at + CURSOR_TIME);
        let stats = self.since.map(|at| at + STATS_TIME);
        let next = [position, stats].into_iter().flatten().min();
        next.map_or(Duration::MAX, |at| at.saturating_duration_since(now))
    }

    /// A shape is told at once. Of the positions, which may come much more often
    /// than the images, only the last one matters.
    fn pointer(&mut self, message: ControlMessage, line: &impl Line) {
        match message {
            ControlMessage::Cursor { .. } => self.position = Some(message),
            shape => line.tell(shape),
        }
    }

    /// Tells what is due. `with_image` if there is an image about to leave.
    fn report(&mut self, now: Instant, with_image: bool, hardware: bool, line: &impl Line) {
        if self.protected_told != Some(self.protected) {
            self.protected_told = Some(self.protected);
            line.tell(ControlMessage::ScreenProtected(self.protected));
        }
        // The next chance comes after the image has left. But if one has just
        // been told, there would be two for the same image.
        let wait = if with_image {
            CURSOR_TIME / 2
        } else {
            CURSOR_TIME
        };
        if self.position_told_at.is_none_or(|at| at + wait <= now)
            && let Some(position) = self.position.take()
        {
            self.position_told_at = Some(now);
            line.tell(position);
        }
        let elapsed = now - *self.since.get_or_insert(now);
        if elapsed >= STATS_TIME {
            let fps = f64::from(self.images) / elapsed.as_secs_f64();
            line.tell(ControlMessage::Stats {
                fps: fps.round() as u8,
                hardware,
                relayed: line.relayed(),
            });
            self.since = Some(now);
            self.images = 0;
        }
    }
}

#[cfg(test)]
mod tests;
