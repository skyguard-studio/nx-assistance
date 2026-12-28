use std::fmt;
use std::ops::{BitOr, Range};

const ACROSS: u32 = 16;
const DOWN: u32 = 8;

/// Some places of the screen, which is divided in 16 across and 8 down.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Places(u128);

impl Places {
    pub const ALL: Self = Self(u128::MAX);

    /// Those that an area touches, on a screen of that size.
    pub fn touched(x: Range<u32>, y: Range<u32>, screen: (u32, u32)) -> Self {
        let parts = |of: Range<u32>, side: u32, count: u32| {
            of.start * count / side..(of.end * count).div_ceil(side).min(count)
        };
        let across = parts(x, screen.0, ACROSS);
        let rows = parts(y, screen.1, DOWN);
        let places = rows.flat_map(|row| across.clone().map(move |column| row * ACROSS + column));
        Self(places.fold(0, |all, place| all | 1 << place))
    }

    pub fn count(self) -> u32 {
        self.0.count_ones()
    }
}

impl BitOr for Places {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// How many, and not which.
impl fmt::Debug for Places {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Places({})", self.count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: (u32, u32) = (1920, 1080);

    #[test]
    fn an_area_is_in_every_place_that_it_touches() {
        let of = |x, y| Places::touched(x, y, SCREEN);
        assert!(of(0..1920, 0..1080) == Places::ALL);
        assert_eq!(Places::ALL.count(), 128);
        // Each one is of 120 by 135 pixels.
        for (x, y, count) in [
            (0..1, 0..1, 1),
            (1919..1920, 1079..1080, 1),
            (120..240, 135..270, 1),
            (119..240, 135..270, 2),
            (120..241, 134..271, 6),
            (0..1920, 540..541, 16),
            (0..0, 0..0, 0),
        ] {
            assert_eq!(of(x.clone(), y.clone()).count(), count, "{x:?}, {y:?}");
        }
    }

    #[test]
    fn places_join_without_counting_any_twice() {
        let of = |x| Places::touched(x, 0..135, SCREEN);
        assert_eq!((of(0..240) | of(120..360)).count(), 3);
        assert_eq!((of(0..120) | of(1800..1920)).count(), 2);
        assert_eq!((Places::default() | of(0..120)).count(), 1);
    }
}
