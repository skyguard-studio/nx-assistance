//! What to do with the screen at each moment: which image to encode, when to
//! repeat a still one, and what to tell the technician.
//!
//! Nothing here touches Windows or the network, so it is tested without them.

use std::collections::BTreeMap;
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

/// How much sooner than its turn may an image leave, since they never come at
/// regular times, and how much later may one that waits, in case there is a newer
/// one by then.
const LEEWAY: Duration = Duration::from_millis(5);

/// An image that takes to leave this many times its turn is too much for the line
/// if it is part of a movement: there are far fewer than there could be.
const TOO_MUCH: f64 = 2.0;
/// The same for one that is already smaller. The same change takes up to four
/// times less in it, and it must not go back to full size for that.
const STILL_TOO_MUCH: f64 = 0.5;
/// How long something has to move for the images to get smaller: more than what a
/// step of the wheel takes. And how long it has to be still to go back.
const MOVES_FOR: Duration = Duration::from_millis(300);
/// Between two times that they get smaller. Going back to full size takes another
/// encoder and a whole new image, so there is one change every 5 s at most, on
/// average, however often something starts and stops.
const REDUCE_AGAIN: Duration = Duration::from_secs(10);

/// The most that repeating an image may take. A screen full of small text needs
/// from 6 to 13 Mbit to get sharp, the most by hardware and with little bitrate,
/// and this leaves room for a denser one.
const ENOUGH_BITS: f64 = 20_000_000.0;
/// How many times what a change took may be spent on making it sharp: the
/// smaller it is, the less there is to gain. That screen needs some 20 times its
/// first image, when that one is as coarse as it can be.
const TIMES_THE_CHANGE: f64 = 30.0;
/// The most that it may last since the last change, for an encoder or a network
/// that give almost nothing. That screen needs a little more than a minute at
/// the lowest bitrate. A smaller change has its part of this.
const LONGEST_REPEATING: Duration = Duration::from_secs(300);
/// How long to insist on an image that the encoder skips.
const INSIST_FOR: Duration = Duration::from_secs(1);

/// Between two positions of the cursor, if there are no images.
const CURSOR_TIME: Duration = Duration::from_millis(16);
/// How much of the bitrate the shapes of the cursor may use. They leave before
/// the images, and an animated one never ends.
const SHAPES_SHARE: f64 = 0.1;
const SECOND: Duration = Duration::from_secs(1);
const STATS_TIME: Duration = SECOND;

/// The way to the technician.
pub(crate) trait Line {
    /// Whether an image encoded now would leave at once. It waits until then,
    /// and `false` is the end.
    fn wait_ready(&self) -> bool;
    fn send(&self, frame: EncodedFrame);
    /// It returns the shape of the cursor whose place this one takes, if that one
    /// had not left yet and now will not.
    fn tell(&self, message: ControlMessage) -> Option<ControlMessage>;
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
    /// The one that it has to be encoded with, at that scale.
    fn size(&self, image: &Self::Image, scale: f64) -> (u32, u32);
    /// Starts to encode at that size, the first one as a keyframe.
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
    works.open(size, quality.params().bitrate_bps)?;
    let mut estimate = None;
    // What is on the screen, if it is known and may be seen.
    let mut last: Option<W::Image> = None;
    // It has not been encoded yet.
    let mut new = false;
    let mut turns = Turns::default();
    let mut motion = Motion::default();
    let mut still = Still::default();
    let mut reporter = Reporter::default();
    loop {
        // While the line is busy with a large image there is time to see whether
        // the movement goes on, and to open another encoder.
        let busy = motion.is_in_doubt(works.now());
        if !busy && !line.wait_ready() {
            break;
        }
        let now = works.now();
        if !busy && !new {
            motion.line_is_free(now);
        }
        let image = match new {
            true => turns.patience(now),
            false => still.patience(now),
        };
        let patience = LOOK.min(image).min(reporter.patience(now));
        let mut sight = works.look(patience)?;
        // A new image may come right after the pointer. The last one must not
        // go before it.
        for _ in 0..2 {
            let Sight::Pointer(message) = sight else {
                break;
            };
            reporter.pointer(message);
            sight = works.look(Duration::ZERO)?;
        }
        let just_came = matches!(sight, Sight::Image(_));
        match sight {
            Sight::Image(image) => {
                motion.changed(works.now());
                last = Some(image);
                new = true;
            }
            Sight::Pointer(message) => reporter.pointer(message),
            Sight::Protected(protected) => {
                reporter.protected = protected;
                last = None;
                new = false;
                still = Still::default();
            }
            Sight::Nothing => {}
        }
        let now = works.now();
        let due = match new {
            true => turns.lets(now, just_came),
            false => still.repeats(now) || motion.is_over(now),
        };
        let wanted = match busy {
            true => new,
            false => due || line.keyframe_wanted(),
        };
        let image = last.as_mut().filter(|_| wanted);
        // It drops the position that waits on the board, so it goes first.
        reporter.tell_shape(now, quality.params().bitrate_bps, line);
        reporter.report(now, image.is_some(), works.is_hardware(), line);
        let Some(image) = image else { continue };

        let before = quality.params();
        estimate = line.take_bandwidth().or(estimate);
        if let Some(bps) = estimate {
            quality.on_bandwidth(bps, now);
        }
        let params = quality.params();
        let size_before = std::mem::replace(
            &mut size,
            works.size(image, motion.scale(now, params.scale)),
        );
        if size != size_before {
            works.open(size, params.bitrate_bps)?;
        } else if params.bitrate_bps != before.bitrate_bps {
            works.set_bitrate(params.bitrate_bps)?;
        }
        if busy {
            continue;
        }
        let keyframe = line.take_keyframe_request();
        let encoded = works.encode(image, (!new).then_some(now), keyframe)?;
        let says_more = new || keyframe || size != size_before;
        still.encoded(now, says_more, encoded.as_ref());
        if std::mem::take(&mut new) {
            let turn = SECOND / params.fps;
            turns.took(now, turn);
            if let Some(encoded) = &encoded {
                let bits = encoded.frame.annex_b.len() as f64 * 8.0;
                let takes = bits / f64::from(params.bitrate_bps);
                motion.encoded(now, takes / turn.as_secs_f64(), params.scale);
            }
        }
        if let Some(encoded) = encoded {
            reporter.images += 1;
            line.send(encoded.frame);
        }
    }
    Ok(())
}

/// Spaces the images of something that moves.
///
/// What counts is how many there are on average, and one turn can be saved. So
/// what changes after a quiet while leaves at once, and so does what comes right
/// after it, as when a click presses a button and then opens a menu.
#[derive(Default)]
struct Turns {
    next_at: Option<Instant>,
}

impl Turns {
    fn patience(&self, now: Instant) -> Duration {
        let until = |at: Instant| (at + LEEWAY).saturating_duration_since(now);
        self.next_at.map_or(Duration::ZERO, until)
    }

    /// Whether a new image may leave now.
    fn lets(&self, now: Instant, just_came: bool) -> bool {
        let on_time = |at: Instant| match just_came {
            true => at <= now + LEEWAY,
            false => at + LEEWAY <= now,
        };
        self.next_at.is_none_or(on_time)
    }

    /// `time` is that of each turn.
    fn took(&mut self, now: Instant, time: Duration) {
        self.next_at = Some(self.next_at.map_or(now, |at| (at + time).max(now)));
    }
}

/// Decides when the images are smaller: while something moves without stopping
/// and it is so much that the line cannot keep up. At full size it would look
/// like a slide show, and nobody can read it anyway.
///
/// What somebody reads or writes is always at full size. So is a film that fits:
/// there would be no more images of it, and the text around it would suffer.
#[derive(Default)]
struct Motion {
    /// When the line was free after the last new image, until there is another.
    free_at: Option<Instant>,
    /// Since when the new images have been too much, one after another and without
    /// a rest between them.
    since: Option<Instant>,
    /// Since when they are not. Only one says nothing: encoders save after those
    /// that took too much.
    light_since: Option<Instant>,
    /// It has moved for long enough. Until when to look whether it goes on.
    in_doubt_until: Option<Instant>,
    /// The scale, if they are smaller.
    reduced: Option<f64>,
    reduced_at: Option<Instant>,
    /// When it was last known to go on.
    moved_at: Option<Instant>,
}

impl Motion {
    fn is_in_doubt(&self, now: Instant) -> bool {
        self.in_doubt_until.is_some_and(|until| now < until)
    }

    fn line_is_free(&mut self, now: Instant) {
        self.in_doubt_until = None;
        self.free_at.get_or_insert(now);
    }

    /// There is a new image.
    fn changed(&mut self, now: Instant) {
        let rested = |free_at: Instant| free_at + STILL_AFTER < now;
        if self.free_at.take().is_some_and(rested) {
            self.since = None;
        }
        if self.since.is_some() {
            self.moved_at = Some(now);
        }
        if self.in_doubt_until.take().is_some() {
            self.reduced = Some(1.0);
            self.reduced_at = Some(now);
        }
    }

    /// Whether they are smaller and nothing moves any more.
    fn is_over(&self, now: Instant) -> bool {
        let moved_at = self.reduced.and(self.moved_at);
        moved_at.is_some_and(|at| at + MOVES_FOR <= now)
    }

    /// The scale of the next image. `wanted` is that of what moves too much.
    fn scale(&mut self, now: Instant, wanted: f64) -> f64 {
        // It gets even smaller at once, but not larger: that is for the end.
        let goes_on = wanted < 1.0 && !self.is_over(now);
        self.reduced = self.reduced.filter(|_| goes_on).map(|s| s.min(wanted));
        self.reduced.unwrap_or(1.0)
    }

    /// A new image takes this many turns to leave.
    fn encoded(&mut self, now: Instant, turns: f64, wanted: f64) {
        let is_reduced = self.reduced.is_some();
        let limit = if is_reduced { STILL_TOO_MUCH } else { TOO_MUCH };
        if turns <= limit {
            if *self.light_since.get_or_insert(now) + STILL_AFTER < now {
                self.since = None;
            }
            return;
        }
        self.light_since = None;
        let long_enough = *self.since.get_or_insert(now) + MOVES_FOR <= now;
        let may_again = self.reduced_at.is_none_or(|at| at + REDUCE_AGAIN <= now);
        if wanted < 1.0 && long_enough && may_again && !is_reduced {
            self.in_doubt_until = Some(now + STILL_AFTER);
        }
    }
}

/// Decides when to encode again an image that has not changed.
///
/// A large change comes out coarse, so that it leaves soon, and each repetition
/// makes it sharper. It goes on until the encoder says that there is little to
/// gain, or until what each change may take has been sent. That is counted in
/// bits, so a slower network only takes longer. There is a limit of time too, of
/// minutes for a whole screen but short for a small change, 3.6 s for one of
/// 1 KB: if the network stops for that long, that change stays as it came out.
#[derive(Default)]
struct Still {
    /// When to encode it again. `None` if there is nothing to gain.
    repeat_at: Option<Instant>,
    /// What its repetitions may still take. Each change adds to it, since it
    /// does not make sharp what was not, and only a sharp image ends it.
    bits_left: f64,
    /// Until when, whatever they take.
    until: Option<Instant>,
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
    fn encoded(&mut self, now: Instant, new: bool, encoded: Option<&Encoded>) {
        let bits = encoded.map_or(0.0, |encoded| encoded.frame.annex_b.len() as f64 * 8.0);
        let first = new || self.unsent;
        self.unsent = first && encoded.is_none();
        let mut pause = IMAGE_TIME;
        if first && encoded.is_some() {
            let more = (bits * TIMES_THE_CHANGE).min(ENOUGH_BITS);
            self.bits_left = (self.bits_left + more).min(ENOUGH_BITS);
            let time = LONGEST_REPEATING.mul_f64(more / ENOUGH_BITS);
            self.until = self.until.max(Some(now + time));
            pause = STILL_AFTER;
        } else if new {
            self.until = self.until.max(Some(now + INSIST_FOR));
        } else {
            self.bits_left = (self.bits_left - bits).max(0.0);
        }
        if encoded.is_some_and(|encoded| encoded.sharp) {
            // What is left was for this image, and not for what comes later.
            self.bits_left = 0.0;
            self.until = None;
        }
        let may = self.unsent || self.bits_left > 0.0;
        let in_time = self.until.is_some_and(|until| now < until);
        self.repeat_at = (may && in_time).then(|| now + pause);
    }
}

/// Decides what to tell the technician besides the images, and when.
#[derive(Default)]
struct Reporter {
    /// The last position.
    position: Option<ControlMessage>,
    /// It has not been told, or not with the shape that it has now.
    position_due: bool,
    position_told_at: Option<Instant>,
    /// The slot of the shape that is on the screen.
    slot: Option<u8>,
    /// The one of the last shape that the technician could show. The positions
    /// go on with it while the one on the screen waits to be told.
    slot_told: Option<u8>,
    /// The shapes that the technician does not have, by slot: those that have
    /// not been told, and those that were and did not leave.
    missing: BTreeMap<u8, ControlMessage>,
    /// When another one fits in what the shapes may use.
    shape_fits_at: Option<Instant>,
    protected: bool,
    protected_told: Option<bool>,
    /// Since when the images are counted.
    since: Option<Instant>,
    images: u32,
}

impl Reporter {
    fn patience(&self, now: Instant) -> Duration {
        let position = self.position_told_at.filter(|_| self.position_due);
        let position = position.map(|at| at + CURSOR_TIME);
        let is_missing = |slot| self.missing.contains_key(&slot);
        let shape = self
            .shape_fits_at
            .filter(|_| self.slot.is_some_and(is_missing));
        let stats = self.since.map(|at| at + STATS_TIME);
        let next = [position, shape, stats].into_iter().flatten().min();
        next.map_or(Duration::MAX, |at| at.saturating_duration_since(now))
    }

    /// Of the positions, which may come much more often than the images, only
    /// the last one matters. Of the shapes, the one on the screen.
    fn pointer(&mut self, message: ControlMessage) {
        match message {
            ControlMessage::Cursor { slot, .. } => {
                self.slot = Some(slot);
                self.position = Some(message);
                self.position_due = true;
            }
            ControlMessage::CursorShape { slot, .. } => {
                self.slot = Some(slot);
                self.missing.insert(slot, message);
            }
            _ => {}
        }
    }

    /// Goes on to the shape that is on the screen: at once if the technician has
    /// it, and otherwise as soon as it fits, which is when it is told.
    fn tell_shape(&mut self, now: Instant, bitrate_bps: u32, line: &impl Line) {
        let Some(slot) = self.slot else { return };
        let fits = self.shape_fits_at.is_none_or(|at| at <= now);
        if !fits && self.missing.contains_key(&slot) {
            return;
        }
        self.slot_told = Some(slot);
        let Some(shape) = self.missing.remove(&slot) else {
            return;
        };
        if let ControlMessage::CursorShape { rgba, .. } = &shape {
            // They travel in base64: four bytes for each three.
            let bits = rgba.len().div_ceil(3) as f64 * 4.0 * 8.0;
            let time = bits / (f64::from(bitrate_bps) * SHAPES_SHARE);
            self.shape_fits_at = Some(now + Duration::from_secs_f64(time));
        }
        if let Some(unsent) = line.tell(shape)
            && let ControlMessage::CursorShape { slot: before, .. } = unsent
            && before != slot
        {
            // Its slot may have another one by now.
            self.missing.entry(before).or_insert(unsent);
        }
        // Those told until now had the shape before.
        self.position_due = self.position.is_some();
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
        if self.position_due
            && self.position_told_at.is_none_or(|at| at + wait <= now)
            && let Some(mut position) = self.position.clone()
        {
            if let (ControlMessage::Cursor { slot, .. }, Some(told)) =
                (&mut position, self.slot_told)
            {
                *slot = told;
            }
            self.position_due = false;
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
