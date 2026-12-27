//! Messages sent directly between the two PCs over WebRTC data channels.

use std::fmt;
use std::num::NonZeroU16;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

use crate::base64_bytes;

/// Largest cursor width or height; keeps a shape within `MAX_CHANNEL_BYTES`.
pub const MAX_CURSOR_SIDE: u16 = 48;
/// How many shapes of the cursor the technician keeps, each in its slot, so that
/// those of an animated one travel only once.
pub const CURSOR_SLOTS: u8 = 64;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum InputEvent {
    /// Position over the monitor, `0..=65535` on each axis.
    MouseMove { x: u16, y: u16 },
    /// 0 is the main button, whatever hand each person uses, 1 the middle one,
    /// 2 the other one, and 3 and 4 the side ones.
    MouseButton { button: u8, down: bool },
    /// In the units of Windows, 120 for each notch of a wheel and less for a
    /// finer one. `dy` is positive away from the person, towards the top of a
    /// page, and `dx` to the right. A browser says `deltaY` the other way round.
    Wheel { dx: i16, dy: i16 },
    /// The key at that place of the keyboard, whatever is printed on it: the
    /// one that Windows gives that code in its messages. `extended` too, so
    /// 0x45 is `Pause` without it and `NumLock` with it.
    Key {
        scancode: u16,
        extended: bool,
        down: bool,
    },
    /// Lifts every key and button that is down.
    ReleaseAll,
}

// Written by hand so that neither which key was pressed nor where the pointer
// is ever reaches a log.
impl fmt::Debug for InputEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MouseMove { .. } => f.debug_struct("MouseMove").finish_non_exhaustive(),
            Self::MouseButton { button, down } => f
                .debug_struct("MouseButton")
                .field("button", button)
                .field("down", down)
                .finish(),
            Self::Wheel { dx, dy } => f
                .debug_struct("Wheel")
                .field("dx", dx)
                .field("dy", dy)
                .finish(),
            Self::Key { down, .. } => f
                .debug_struct("Key")
                .field("down", down)
                .finish_non_exhaustive(),
            Self::ReleaseAll => f.write_str("ReleaseAll"),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ControlMessage {
    /// With the last shape that came for that slot.
    Cursor {
        x: u16,
        y: u16,
        visible: bool,
        #[serde(deserialize_with = "slot")]
        slot: u8,
        /// How many pixels like those of the shapes fit across the screen. The
        /// images say nothing of that: they are smaller at times.
        screen_w: NonZeroU16,
    },
    /// What that slot has from now on, whatever it had. RGBA pixels, from 1 to
    /// `MAX_CURSOR_SIDE` on each side, with the hot spot on one of them. Decoding
    /// rejects anything else, and slots from `CURSOR_SLOTS` on.
    #[serde(deserialize_with = "cursor_shape")]
    CursorShape {
        slot: u8,
        w: u16,
        h: u16,
        hot_x: u16,
        hot_y: u16,
        #[serde(with = "base64_bytes")]
        rgba: Vec<u8>,
    },
    // A bare bool has nowhere to sit next to the `type` tag, so it gets a name.
    ScreenProtected(#[serde(with = "protected_field")] bool),
    /// Whether Windows refuses what the technician does, as with a window of an
    /// administrator. It is told when the connection starts, if the technician
    /// has control, and each time it changes.
    InputRefused {
        refused: bool,
    },
    Stats {
        fps: u8,
        hardware: bool,
        relayed: bool,
    },
    End {
        reason: EndReason,
    },
}

// Written by hand so that neither screen pixels nor where the pointer is ever
// reach a log.
impl fmt::Debug for ControlMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cursor { visible, slot, .. } => f
                .debug_struct("Cursor")
                .field("visible", visible)
                .field("slot", slot)
                .finish_non_exhaustive(),
            Self::CursorShape {
                slot,
                w,
                h,
                hot_x,
                hot_y,
                rgba,
            } => f
                .debug_struct("CursorShape")
                .field("slot", slot)
                .field("w", w)
                .field("h", h)
                .field("hot_x", hot_x)
                .field("hot_y", hot_y)
                .field("rgba", &format_args!("{} bytes", rgba.len()))
                .finish(),
            Self::ScreenProtected(protected) => {
                f.debug_tuple("ScreenProtected").field(protected).finish()
            }
            Self::InputRefused { refused } => f
                .debug_struct("InputRefused")
                .field("refused", refused)
                .finish(),
            Self::Stats {
                fps,
                hardware,
                relayed,
            } => f
                .debug_struct("Stats")
                .field("fps", fps)
                .field("hardware", hardware)
                .field("relayed", relayed)
                .finish(),
            Self::End { reason } => f.debug_struct("End").field("reason", reason).finish(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EndReason {
    ClientFinished,
    TechnicianFinished,
    Rejected,
    ConnectionLost,
    Security,
    /// The client's PC cannot show its screen, or no longer can.
    ScreenUnavailable,
    /// The client's PC cannot move its mouse and press its keys, or no longer
    /// can.
    InputUnavailable,
}

fn slot<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    let slot = u8::deserialize(d)?;
    if slot >= CURSOR_SLOTS {
        return Err(D::Error::custom("no such cursor slot"));
    }
    Ok(slot)
}

type CursorShapeFields = (u8, u16, u16, u16, u16, Vec<u8>);

fn cursor_shape<'de, D: Deserializer<'de>>(d: D) -> Result<CursorShapeFields, D::Error> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Shape {
        #[serde(deserialize_with = "slot")]
        slot: u8,
        w: u16,
        h: u16,
        hot_x: u16,
        hot_y: u16,
        #[serde(with = "base64_bytes")]
        rgba: Vec<u8>,
    }

    let s = Shape::deserialize(d)?;
    if s.w > MAX_CURSOR_SIDE || s.h > MAX_CURSOR_SIDE {
        return Err(D::Error::custom("cursor shape too large"));
    }
    // Neither can it be empty.
    if s.hot_x >= s.w || s.hot_y >= s.h {
        return Err(D::Error::custom("cursor hot spot outside of its shape"));
    }
    if s.rgba.len() != usize::from(s.w) * usize::from(s.h) * 4 {
        return Err(D::Error::custom("cursor pixels do not match its size"));
    }
    Ok((s.slot, s.w, s.h, s.hot_x, s.hot_y, s.rgba))
}

mod protected_field {
    use serde::ser::SerializeStruct as _;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(protected: &bool, s: S) -> Result<S::Ok, S::Error> {
        let mut fields = s.serialize_struct("ScreenProtected", 1)?;
        fields.serialize_field("protected", protected)?;
        fields.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
        #[derive(Deserialize)]
        struct Fields {
            protected: bool,
        }
        Fields::deserialize(d).map(|f| f.protected)
    }
}
