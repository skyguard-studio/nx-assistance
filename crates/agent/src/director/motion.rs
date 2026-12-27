//! When what moves is encoded smaller, and when it goes back to full size.

use std::time::{Duration, Instant};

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
/// for that.
const STILL_TOO_MUCH: Duration = Duration::from_millis(10);
/// How long something has to move for the images to get smaller: more than what a
/// step of the wheel takes. And how long it has to be still to go back.
const MOVES_FOR: Duration = Duration::from_millis(300);
/// Between two times that they get smaller. Going back to full size takes another
/// encoder and a whole new image, so there is one change every 5 s at most, on
/// average, however often something starts and stops.
const REDUCE_AGAIN: Duration = Duration::from_secs(10);
/// How much of what a movement changed has to change for it to go on. A page that
/// goes by is drawn whole each time, and a film in it is only a part.
const SAME_MOVEMENT: f64 = 0.9;

/// Decides when the images are smaller: while something moves without stopping
/// and it is so much that the line cannot keep up. At full size it would look
/// like a slide show, and nobody can read it anyway.
///
/// What somebody reads or writes is always at full size. So is a film that fits:
/// there would be no more images of it, and the text around it would suffer.
///
/// What goes on after a movement does not make it last if it changes less of the
/// screen, however long its images take: encoders use up the bitrate, so that does
/// not say whether it would fit at full size. If it does not, it gets smaller by
/// itself. Some programs draw everything again for something small, and then it is
/// the images that say it: they take nearly nothing.
#[derive(Default)]
pub(super) struct Motion {
    /// When the line was free after the last new image, until there is another.
    free_at: Option<Instant>,
    /// Since when the new images have been too much, one after another and without
    /// a rest between them.
    since: Option<Instant>,
    /// The longest that one has taken. It halves with each that is too much and
    /// takes less than half of it.
    longest: Duration,
    /// Since when they are not.
    light_since: Option<Instant>,
    /// It has moved for long enough. Until when to look whether it goes on.
    in_doubt_until: Option<Instant>,
    /// The scale, if they are smaller.
    reduced: Option<f64>,
    reduced_at: Option<Instant>,
    /// When it was last known to go on.
    moved_at: Option<Instant>,
    /// How much of the screen the last image changed.
    changed: f64,
    /// And the last one that was too much.
    moving: f64,
}

impl Motion {
    pub(super) fn is_in_doubt(&self, now: Instant) -> bool {
        self.in_doubt_until.is_some_and(|until| now < until)
    }

    pub(super) fn line_is_free(&mut self, now: Instant) {
        self.in_doubt_until = None;
        self.free_at.get_or_insert(now);
    }

    /// There is a new image, which changes that part of the screen.
    pub(super) fn changed(&mut self, now: Instant, part: f64) {
        self.changed = part;
        let rested = |free_at: Instant| free_at + STILL_AFTER < now;
        if self.free_at.take().is_some_and(rested) {
            self.since = None;
        }
        if self.since.is_none() || part < self.moving * SAME_MOVEMENT {
            return;
        }
        self.moved_at = Some(now);
        if self.in_doubt_until.take().is_some() {
            self.reduced = Some(1.0);
            self.reduced_at = Some(now);
        }
    }

    /// Whether they are smaller and nothing moves any more.
    pub(super) fn is_over(&self, now: Instant) -> bool {
        let moved_at = self.reduced.and(self.moved_at);
        moved_at.is_some_and(|at| at + MOVES_FOR <= now)
    }

    /// The scale of the next image. `wanted` is that of what moves too much.
    pub(super) fn scale(&mut self, now: Instant, wanted: f64) -> f64 {
        // It gets even smaller at once, but not larger: that is for the end.
        if self.reduced.is_some() && (wanted == 1.0 || self.is_over(now)) {
            self.reduced = None;
            // What comes next is something else.
            self.since = None;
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
        let limit = match is_reduced {
            true => STILL_TOO_MUCH,
            false => TOO_MUCH.div_f64(wanted),
        };
        if takes <= limit {
            let light_since = *self.light_since.get_or_insert(now);
            if is_reduced && was_light || light_since + STILL_AFTER < now {
                self.since = None;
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
        let since = *self.since.get_or_insert(now);
        // Those after a large change, such as a new page, make it sharper, and each
        // takes less. Those of a movement take more or less the same, except some.
        let is_less = takes < self.longest / 2;
        self.longest = match is_less {
            true => self.longest / 2,
            false => self.longest.max(takes),
        };
        let is_same = self.changed >= self.moving * SAME_MOVEMENT;
        self.moving = self.changed;
        let long_enough = since + MOVES_FOR <= now;
        let may_again = self.reduced_at.is_none_or(|at| at + REDUCE_AGAIN <= now);
        if wanted < 1.0 && is_same && !is_less && long_enough && may_again {
            self.in_doubt_until = Some(now + STILL_AFTER);
        }
    }
}
