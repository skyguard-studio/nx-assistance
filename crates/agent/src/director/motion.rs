//! When what moves is encoded smaller, and when it goes back to full size.

use std::collections::VecDeque;
use std::ops::{BitOr, Range};
use std::time::{Duration, Instant};

use nx_media::Places;

use super::STILL_AFTER;

/// An image that takes longer than this to leave, divided by the scale that they
/// would have, is too much for the line if it is part of a movement. The smaller
/// they would be, the more there has to be to gain: at 0.75 there are fewer than 15
/// per second, and at 0.5 fewer than 10, which is less than somebody who types
/// needs on the slowest network.
const TOO_MUCH: Duration = Duration::from_millis(50);
/// The same for one that is already smaller. The same change takes up to four
/// times less in it, and an encoder that manages to keep a movement within the
/// bitrate makes images of 17 ms, 60 per second. It must not go back to full size
/// for that. This is for one with everything that moves, and one that has only a
/// part of that may take that part.
const STILL_TOO_MUCH: Duration = Duration::from_millis(10);
/// How long something has to move for the images to get smaller: more than what a
/// step of the wheel takes. And how long it has to be still to go back. What moves
/// is all that changes in that time. Each image has only what changed since the one
/// before, which of several things that move may be one or all of them.
const MOVES_FOR: Duration = Duration::from_millis(300);
/// Between two times that they get smaller. Going back to full size takes another
/// encoder and a whole new image, so there is one change every 5 s at most, on
/// average, however often something starts and stops.
const REDUCE_AGAIN: Duration = Duration::from_secs(10);
/// How many of the places that a movement changed have to change for it to go on.
/// A page that goes by is drawn whole each time, and a film in it is only a part.
const SAME_MOVEMENT: f64 = 0.9;
/// What goes on is tried at full size this long after the images got smaller, since
/// only that tells whether it fits. If it does not, there are few images for one or
/// two seconds. So from the second time on it is twice as long, up to eight times.
const TRY_AFTER: Duration = Duration::from_secs(30);
const MOST_DOUBLED: u32 = 3;
/// How long it takes to know: that no image, or all of them, are too much.
const TRY_FOR: Duration = Duration::from_secs(1);

/// Whether as many places change as before, more or less.
fn is_as_much(places: u32, before: u32) -> bool {
    f64::from(places) >= f64::from(before) * SAME_MOVEMENT
}

/// Something new on the screen.
struct Change {
    /// When it was seen.
    at: Instant,
    places: Places,
    /// The images before it were not too much, for the size that they had.
    is_light: bool,
}

/// Decides when the images are smaller: while something moves without stopping
/// and it is so much that the line cannot keep up. At full size it would look
/// like a slide show, and nobody can read it anyway.
///
/// What somebody reads or writes is always at full size. So is a film that fits:
/// there would be no more images of it, and the text around it would suffer.
///
/// While they are small it is not known whether what goes on would fit: encoders
/// use up the bitrate, so what the images take does not say it. If it changes less
/// of the screen, it is taken for what was there besides the movement, which ended.
/// And also if they take nearly nothing, since some programs draw everything again
/// for something small. Either may be wrong, and then they get smaller again as soon
/// as that is known, and nothing is taken for the end until `TRY_AFTER`, unless
/// nothing moves. And what seems to be the same is tried now and then, so that
/// nothing that fits is blurred for good.
#[derive(Default)]
pub(super) struct Motion {
    /// What has changed in the last `MOVES_FOR`.
    changes: VecDeque<Change>,
    /// When there was the last new image.
    encoded_at: Option<Instant>,
    /// When the line was free after it, until there is another.
    free_at: Option<Instant>,
    /// Since when the new images have been too much, one after another and without
    /// a rest between them.
    since: Option<Instant>,
    /// The longest that one of those has taken. It halves with each that is too
    /// much and takes less than half of it.
    longest: Duration,
    /// Since when they are not.
    light_since: Option<Instant>,
    /// How many places were changing at the last one that was too much.
    changing: u32,
    /// It has moved for long enough. Since when to look whether it goes on, and
    /// until when the line is busy, so that nothing waits for that.
    in_doubt: Option<Range<Instant>>,
    /// The scale, if they are smaller.
    reduced: Option<f64>,
    reduced_at: Option<Instant>,
    /// The fewest places that are known to be too much.
    moving: u32,
    /// They are at full size again while something moves, and it is not known yet
    /// whether it fits. How many places were changing when they came back.
    on_trial: Option<u32>,
    /// How many times in a row it did not.
    mistakes: u32,
}

impl Motion {
    /// How long the line is still busy, if meanwhile it has to be seen whether the
    /// movement goes on.
    pub(super) fn in_doubt_for(&self, now: Instant) -> Option<Duration> {
        let in_doubt = self.in_doubt.as_ref()?;
        let left = in_doubt.end.saturating_duration_since(now);
        (!left.is_zero()).then_some(left)
    }

    pub(super) fn line_is_free(&mut self, now: Instant) {
        self.free_at.get_or_insert(now);
    }

    /// The screen has been looked at, and this is new since the last time.
    pub(super) fn looked(&mut self, now: Instant, changed: Option<Places>) {
        if let Some(places) = changed {
            let is_reduced = self.reduced.is_some();
            let rested = |free_at: Instant| free_at + STILL_AFTER < now;
            if self.free_at.take().is_some_and(rested) && !is_reduced {
                self.since = None;
            }
            self.changes.push_back(Change {
                at: now,
                places,
                is_light: self.since.is_none(),
            });
        }
        self.changes.retain(|change| change.at + MOVES_FOR > now);
        if self.changes.is_empty() {
            self.on_trial = None;
            self.mistakes = 0;
        }
        let Some(in_doubt) = &self.in_doubt else {
            return;
        };
        let goes_on = match self.on_trial {
            Some(_) => changed.is_some(),
            None => {
                let places = self.places(|change| change.at > in_doubt.start);
                is_as_much(places, self.changing)
            }
        };
        if self.since.is_none() || in_doubt.start + MOVES_FOR <= now {
            self.in_doubt = None;
        } else if goes_on {
            self.reduce(now);
        }
    }

    /// How many places those changes touch.
    fn places(&self, which: impl Fn(&Change) -> bool) -> u32 {
        let changes = self.changes.iter().filter(|change| which(change));
        let places = changes.map(|change| change.places);
        places.fold(Places::default(), Places::bitor).count()
    }

    fn reduce(&mut self, now: Instant) {
        self.in_doubt = None;
        self.reduced = Some(1.0);
        self.reduced_at = Some(now);
        self.moving = match self.on_trial.take() {
            Some(before) => {
                self.mistakes += 1;
                self.moving.min(before)
            }
            None => self.changing,
        };
    }

    /// Whether they are smaller and it is time for the full size.
    pub(super) fn is_over(&self, now: Instant) -> bool {
        let Some(reduced_at) = self.reduced.and(self.reduced_at) else {
            return false;
        };
        let is_since = |time: Duration| reduced_at + time <= now;
        // If nothing moves there are none, and no mistakes either.
        let is_less = !is_as_much(self.places(|_| true), self.moving);
        let is_light = self.changes.iter().all(|change| change.is_light);
        let doubled = self.mistakes.saturating_sub(1).min(MOST_DOUBLED);
        self.mistakes == 0 && (is_less || is_light)
            || is_less && is_since(TRY_AFTER)
            || is_since(TRY_AFTER * (1 << doubled))
    }

    /// The scale of the next image. `wanted` is that of what moves too much.
    pub(super) fn scale(&mut self, now: Instant, wanted: f64) -> f64 {
        // It gets even smaller at once, but not larger: that is for the end.
        if self.reduced.is_some() && (wanted == 1.0 || self.is_over(now)) {
            self.reduced = None;
            self.on_trial = Some(self.places(|_| true));
            // What comes next is something else.
            self.since = None;
            self.light_since = None;
        }
        self.reduced = self.reduced.map(|scale| scale.min(wanted));
        self.reduced.unwrap_or(1.0)
    }

    /// A new image takes this long to leave.
    ///
    /// Only one says nothing. Encoders save after those that took too much, and
    /// around something small that goes on they sharpen the rest now and then.
    pub(super) fn encoded(&mut self, now: Instant, takes: Duration, wanted: f64) {
        let is_reduced = self.reduced.is_some();
        let was_light = self.light_since.is_some();
        let before = self.encoded_at.replace(now);
        let is_in_it = |change: &Change| before.is_none_or(|at| change.at > at);
        let is_light = match is_reduced {
            true => takes * self.places(|_| true) <= STILL_TOO_MUCH * self.places(is_in_it),
            false => takes <= TOO_MUCH.div_f64(wanted),
        };
        if is_light {
            let light_since = *self.light_since.get_or_insert(now);
            if is_reduced && was_light || light_since + STILL_AFTER < now {
                self.since = None;
            }
            if !is_reduced && light_since + TRY_FOR <= now {
                self.on_trial = None;
                self.mistakes = 0;
            }
            return;
        }
        self.light_since = None;
        if is_reduced {
            if !was_light {
                self.since.get_or_insert(now);
            }
            return;
        }
        if self.since.is_none() {
            self.longest = Duration::ZERO;
        }
        let since = *self.since.get_or_insert(now);
        // Those after a large change, such as a new page, make it sharper, and each
        // takes less. Those of a movement take more or less the same, except some.
        let is_less = takes < self.longest / 2;
        self.longest = match is_less {
            true => self.longest / 2,
            false => self.longest.max(takes),
        };
        let changing = self.places(|_| true);
        let is_same = is_as_much(changing, self.changing);
        self.changing = changing;
        // If it changes much more than what came back, or that was nothing, something
        // else has begun.
        let on_trial = self.on_trial.filter(|before| changing < 2 * before);
        let is_too_much = match on_trial {
            Some(_) => since + TRY_FOR <= now,
            None => {
                let may_again = self.reduced_at.is_none_or(|at| at + REDUCE_AGAIN <= now);
                is_same && since + MOVES_FOR <= now && may_again
            }
        };
        if wanted < 1.0 && is_too_much && !is_less {
            self.on_trial = on_trial;
            self.in_doubt = Some(now..now + takes);
        }
    }
}
