//! Turns what Windows says about the pointer into protocol messages.

use std::num::NonZeroU16;

use nx_protocol::{CURSOR_SLOTS, ControlMessage, MAX_CURSOR_SIDE};
use windows::Win32::Graphics::Dxgi::{
    DXGI_OUTDUPL_POINTER_SHAPE_INFO, DXGI_OUTDUPL_POINTER_SHAPE_TYPE,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME,
};

/// Turns the pointer state that Windows reports into protocol messages.
#[derive(Default)]
pub(crate) struct CursorTracker {
    /// The last shapes, each with its slot. The one in use is the last.
    shapes: Vec<(u8, Shape)>,
    /// In real pixels, even if the shape sent was scaled down.
    hot_spot: (i32, i32),
    /// Top left corner of the shape on the screen.
    corner: (i32, i32),
    visible: bool,
}

impl CursorTracker {
    /// `None` when the pointer is hidden or on another monitor.
    pub(crate) fn moved(&mut self, corner: Option<(i32, i32)>) {
        self.visible = corner.is_some();
        self.corner = corner.unwrap_or(self.corner);
    }

    /// `None` if a slot already has that shape: an animated cursor shows the
    /// same few again and again.
    pub(crate) fn reshaped(
        &mut self,
        hot_spot: (i32, i32),
        shape: Shape,
    ) -> Option<ControlMessage> {
        self.hot_spot = hot_spot;
        if let Some(i) = self.shapes.iter().position(|(_, known)| *known == shape) {
            let known = self.shapes.remove(i);
            self.shapes.push(known);
            return None;
        }
        let count = self.shapes.len() as u8;
        let slot = if count < CURSOR_SLOTS {
            count
        } else {
            // That of the one that has gone unused the longest.
            self.shapes.remove(0).0
        };
        let message = ControlMessage::CursorShape {
            slot,
            w: shape.w,
            h: shape.h,
            hot_x: shape.hot_x,
            hot_y: shape.hot_y,
            rgba: shape.rgba.clone(),
        };
        self.shapes.push((slot, shape));
        Some(message)
    }

    pub(crate) fn position(&self, screen: (u32, u32)) -> ControlMessage {
        // The last pixel is 65535, as in Windows' absolute mouse input.
        let over = |at: i32, side: u32| {
            let last = i64::from(side.max(2)) - 1;
            let at = i64::from(at).clamp(0, last);
            ((at * 65535 + last / 2) / last) as u16
        };
        ControlMessage::Cursor {
            x: over(self.corner.0 + self.hot_spot.0, screen.0),
            y: over(self.corner.1 + self.hot_spot.1, screen.1),
            visible: self.visible,
            slot: self.shapes.last().map_or(0, |(slot, _)| *slot),
            screen_w: u16::try_from(screen.0).map_or(NonZeroU16::MAX, |w| {
                NonZeroU16::new(w).unwrap_or(NonZeroU16::MIN)
            }),
        }
    }
}

const CLEAR: [u8; 4] = [0, 0, 0, 0];
const BLACK: [u8; 4] = [0, 0, 0, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

/// A pointer image within the protocol's limits.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Shape {
    w: u16,
    h: u16,
    hot_x: u16,
    hot_y: u16,
    rgba: Vec<u8>,
}

impl Shape {
    /// `None` if the description is unknown or does not match the data.
    pub(crate) fn decode(info: &DXGI_OUTDUPL_POINTER_SHAPE_INFO, data: &[u8]) -> Option<Self> {
        let kind = DXGI_OUTDUPL_POINTER_SHAPE_TYPE(info.Type as i32);
        let monochrome = kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME;
        let (w, pitch) = (info.Width as usize, info.Pitch as usize);
        // A monochrome shape is two masks, one above the other.
        let h = info.Height as usize / if monochrome { 2 } else { 1 };
        let row = if monochrome { w.div_ceil(8) } else { w * 4 };
        if w == 0 || h == 0 || pitch < row || data.len() < pitch * info.Height as usize {
            return None;
        }

        // `None` marks a pixel that inverts the screen behind it.
        let pixel = |x: usize, y: usize| -> Option<[u8; 4]> {
            if monochrome {
                let bit = |y: usize| data[y * pitch + x / 8] & (0x80 >> (x % 8)) != 0;
                return match (bit(y), bit(y + h)) {
                    (false, false) => Some(BLACK),
                    (false, true) => Some(WHITE),
                    (true, false) => Some(CLEAR),
                    (true, true) => None,
                };
            }
            let p = y * pitch + x * 4;
            let [b, g, r, a] = [data[p], data[p + 1], data[p + 2], data[p + 3]];
            if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR {
                return Some([r, g, b, a]);
            }
            // Masked colour: replace the screen, or combine with it by XOR.
            match (a, [r, g, b]) {
                (0, _) => Some([r, g, b, 255]),
                (_, [0, 0, 0]) => Some(CLEAR),
                _ => None,
            }
        };
        if !monochrome
            && kind != DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR
            && kind != DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR
        {
            return None;
        }
        let pixels: Vec<_> = (0..w * h).map(|i| pixel(i % w, i / w)).collect();
        let rgba = outline_inverted(&pixels, w);
        Some(Self::fit(&rgba, w, h, info.HotSpot.x, info.HotSpot.y))
    }

    /// Scales the image down to `MAX_CURSOR_SIDE` if it is larger.
    fn fit(pixels: &[[u8; 4]], w: usize, h: usize, hot_x: i32, hot_y: i32) -> Self {
        let max = usize::from(MAX_CURSOR_SIDE);
        let longest = w.max(h).max(max);
        let (out_w, out_h) = ((w * max / longest).max(1), (h * max / longest).max(1));
        // The source pixels that make up pixel `i` of the output.
        let span = |i: usize, from: usize, to: usize| i * from / to..(i + 1) * from / to;
        let mut rgba = Vec::with_capacity(out_w * out_h * 4);
        for y in 0..out_h {
            for x in 0..out_w {
                // Weighted by alpha, or clear pixels would darken the edges.
                let (mut colour, mut alpha, mut count) = ([0usize; 3], 0, 0);
                for sy in span(y, h, out_h) {
                    for sx in span(x, w, out_w) {
                        let [r, g, b, a] = pixels[sy * w + sx].map(usize::from);
                        for (sum, c) in colour.iter_mut().zip([r, g, b]) {
                            *sum += c * a;
                        }
                        alpha += a;
                        count += 1;
                    }
                }
                rgba.extend(colour.map(|c| c.checked_div(alpha).unwrap_or(0) as u8));
                rgba.push((alpha / count) as u8);
            }
        }
        let hot = |at: i32, from: usize, to: usize| {
            (at.clamp(0, from as i32 - 1) as usize * to / from) as u16
        };
        Self {
            w: out_w as u16,
            h: out_h as u16,
            hot_x: hot(hot_x, w, out_w),
            hot_y: hot(hot_y, h, out_h),
            rgba,
        }
    }
}

/// Inverting the screen is not possible in a plain image. Those pixels, such as
/// the text pointer's, turn black with a white outline to show on any colour.
fn outline_inverted(pixels: &[Option<[u8; 4]>], w: usize) -> Vec<[u8; 4]> {
    let h = pixels.len() / w;
    let touches_inverted = |x: usize, y: usize| {
        (y.saturating_sub(1)..(y + 2).min(h))
            .any(|y| (x.saturating_sub(1)..(x + 2).min(w)).any(|x| pixels[y * w + x].is_none()))
    };
    pixels
        .iter()
        .enumerate()
        .map(|(i, pixel)| match *pixel {
            None => BLACK,
            Some(CLEAR) if touches_inverted(i % w, i / w) => WHITE,
            Some(colour) => colour,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::POINT;

    use super::*;

    fn info(
        kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE,
        width: u32,
        height: u32,
        pitch: u32,
        hot: (i32, i32),
    ) -> DXGI_OUTDUPL_POINTER_SHAPE_INFO {
        DXGI_OUTDUPL_POINTER_SHAPE_INFO {
            Type: kind.0 as u32,
            Width: width,
            Height: height,
            Pitch: pitch,
            HotSpot: POINT { x: hot.0, y: hot.1 },
        }
    }

    #[test]
    fn colour_shape_becomes_rgba() {
        // Rows are 12 bytes apart, with 4 of padding.
        let data = [
            3, 2, 1, 255, 6, 5, 4, 128, 9, 9, 9, 9, //
            0, 0, 0, 0, 30, 20, 10, 255, 9, 9, 9, 9,
        ];
        let i = info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR, 2, 2, 12, (1, 0));
        let s = Shape::decode(&i, &data).unwrap();
        assert_eq!((s.w, s.h, s.hot_x, s.hot_y), (2, 2, 1, 0));
        assert_eq!(
            s.rgba,
            [1, 2, 3, 255, 4, 5, 6, 128, 0, 0, 0, 0, 10, 20, 30, 255]
        );
    }

    #[test]
    fn masked_colour_shape_replaces_keeps_or_inverts() {
        let data = [
            3, 2, 1, 0, // replaces the screen
            0, 0, 0, 255, // XOR with black: unchanged
            0, 0, 0, 255, // same, next to an inverted pixel
            255, 255, 255, 255, // XOR with white: inverted
        ];
        let i = info(
            DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR,
            4,
            1,
            16,
            (0, 0),
        );
        let s = Shape::decode(&i, &data).unwrap();
        assert_eq!(s.rgba, [[1, 2, 3, 255], CLEAR, WHITE, BLACK].concat());
    }

    #[test]
    fn monochrome_shape_covers_the_four_cases() {
        // 10 x 1 pixels: the AND row, then the XOR row, of 2 bytes each.
        // Pixels: black, white, clear x6, inverted, clear.
        let data = [0b0011_1111, 0b1100_0000, 0b0100_0000, 0b1000_0000];
        let i = info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME, 10, 2, 2, (8, 0));
        let s = Shape::decode(&i, &data).unwrap();
        assert_eq!((s.w, s.h, s.hot_x, s.hot_y), (10, 1, 8, 0));
        let c = CLEAR;
        assert_eq!(
            s.rgba,
            [BLACK, WHITE, c, c, c, c, c, WHITE, BLACK, WHITE].concat()
        );
    }

    #[test]
    fn large_shape_shrinks_with_its_hot_spot() {
        let data = [10, 20, 30, 255].repeat(96 * 64);
        let i = info(
            DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR,
            96,
            64,
            96 * 4,
            (95, 32),
        );
        let s = Shape::decode(&i, &data).unwrap();
        assert_eq!((s.w, s.h, s.hot_x, s.hot_y), (48, 32, 47, 16));
        assert_eq!(s.rgba, [30, 20, 10, 255].repeat(48 * 32));
    }

    #[test]
    fn shrinking_does_not_darken_edges() {
        // Every 2 x 2 block has two opaque white pixels and two clear ones.
        let data = [255, 255, 255, 255, 0, 0, 0, 0].repeat(48 * 96);
        let i = info(
            DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR,
            96,
            96,
            96 * 4,
            (0, 0),
        );
        let s = Shape::decode(&i, &data).unwrap();
        assert_eq!(s.rgba, [255, 255, 255, 127].repeat(48 * 48));
    }

    #[test]
    fn malformed_shapes_are_ignored() {
        let colour = DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR;
        let decode = |i, len| Shape::decode(&i, &vec![0; len]);
        assert_eq!(decode(info(colour, 0, 4, 16, (0, 0)), 64), None);
        assert_eq!(decode(info(colour, 4, 4, 16, (0, 0)), 63), None);
        assert_eq!(decode(info(colour, 4, 4, 8, (0, 0)), 64), None);
        let unknown = DXGI_OUTDUPL_POINTER_SHAPE_TYPE(9);
        assert_eq!(decode(info(unknown, 4, 4, 16, (0, 0)), 64), None);
        let mono = DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME;
        assert_eq!(decode(info(mono, 8, 1, 1, (0, 0)), 8), None);
    }

    fn tiny_shape() -> Shape {
        Shape {
            w: 1,
            h: 1,
            hot_x: 0,
            hot_y: 0,
            rgba: BLACK.to_vec(),
        }
    }

    #[test]
    fn cursor_position_is_the_hot_spot_over_the_screen() {
        let mut c = CursorTracker::default();
        c.reshaped((3, 4), tiny_shape());
        let at = |c: &CursorTracker| match c.position((1920, 1080)) {
            ControlMessage::Cursor { x, y, .. } => (x, y),
            other => panic!("{other:?}"),
        };
        c.moved(Some((-3, -4)));
        assert_eq!(at(&c), (0, 0));
        c.moved(Some((1916, 1075)));
        assert_eq!(at(&c), (65535, 65535));
        // Past the edges, as while changing monitors.
        c.moved(Some((-50, 5000)));
        assert_eq!(at(&c), (0, 65535));
    }

    #[test]
    fn cursor_reaches_every_edge_of_a_portrait_screen() {
        // Windows gives the position over the upright desktop, so on a rotated
        // monitor only the size is different.
        let mut c = CursorTracker::default();
        let mut at = |x, y| {
            c.moved(Some((x, y)));
            match c.position(crate::Rotation::Clockwise90.turn((1920, 1080))) {
                ControlMessage::Cursor { x, y, .. } => (x, y),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(at(0, 0), (0, 0));
        assert_eq!(at(1079, 0), (65535, 0));
        assert_eq!(at(0, 1919), (0, 65535));
        assert_eq!(at(1079, 1919), (65535, 65535));
    }

    #[test]
    fn hidden_cursor_keeps_its_last_position() {
        let mut c = CursorTracker::default();
        c.moved(Some((1919, 0)));
        c.moved(None);
        assert_eq!(
            c.position((1920, 1080)),
            ControlMessage::Cursor {
                x: 65535,
                y: 0,
                visible: false,
                slot: 0,
                screen_w: NonZeroU16::new(1920).unwrap()
            }
        );
    }

    /// Shows that one, and gives the slot of the position and that of the shape,
    /// if it has to be told.
    fn show(c: &mut CursorTracker, shape: Shape) -> (u8, Option<u8>) {
        let told = c.reshaped((0, 0), shape).map(|message| match message {
            ControlMessage::CursorShape { slot, .. } => slot,
            other => panic!("{other:?}"),
        });
        match c.position((10, 10)) {
            ControlMessage::Cursor { slot, .. } => (slot, told),
            other => panic!("{other:?}"),
        }
    }

    fn grey(level: u8) -> Shape {
        Shape {
            rgba: vec![level; 4],
            ..tiny_shape()
        }
    }

    #[test]
    fn a_shape_that_comes_back_keeps_its_slot_and_is_not_told_again() {
        let mut c = CursorTracker::default();
        for round in 0..3 {
            for i in 0..CURSOR_SLOTS {
                let told = (round == 0).then_some(i);
                assert_eq!(show(&mut c, grey(i)), (i, told));
            }
        }
        // The same pixels held by another point are another shape.
        let held_elsewhere = Shape {
            hot_x: 1,
            w: 2,
            rgba: vec![0; 8],
            ..tiny_shape()
        };
        let wide = Shape {
            hot_x: 0,
            rgba: vec![0; 8],
            w: 2,
            ..tiny_shape()
        };
        let (first, told) = show(&mut c, wide);
        assert_eq!(told, Some(first));
        let (second, told) = show(&mut c, held_elsewhere);
        assert_eq!(told, Some(second));
        assert_ne!(first, second);
    }

    #[test]
    fn a_new_shape_takes_the_slot_that_has_gone_unused_the_longest() {
        let mut c = CursorTracker::default();
        for i in 0..CURSOR_SLOTS {
            show(&mut c, grey(i));
        }
        // The first two are used again, so the third one is the oldest.
        show(&mut c, grey(0));
        show(&mut c, grey(1));
        assert_eq!(show(&mut c, grey(100)), (2, Some(2)));
        assert_eq!(show(&mut c, grey(101)), (3, Some(3)));
        // What they had is new again.
        assert_eq!(show(&mut c, grey(2)), (4, Some(4)));
        assert_eq!(show(&mut c, grey(0)), (0, None));
    }
}
