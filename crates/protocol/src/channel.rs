//! Messages sent directly between the two PCs over WebRTC data channels.

use std::fmt;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

use crate::base64_bytes;

/// Largest cursor width or height; keeps a shape within `MAX_CHANNEL_BYTES`.
pub const MAX_CURSOR_SIDE: u16 = 48;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum InputEvent {
    /// Position over the monitor, `0..=65535` on each axis.
    MouseMove {
        x: u16,
        y: u16,
    },
    /// 0 left, 1 middle, 2 right, 3 and 4 side buttons.
    MouseButton {
        button: u8,
        down: bool,
    },
    Wheel {
        dx: i16,
        dy: i16,
    },
    Key {
        scancode: u16,
        extended: bool,
        down: bool,
    },
    ReleaseAll,
}

// Written by hand so that which key was pressed never reaches a log.
impl fmt::Debug for InputEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MouseMove { x, y } => f
                .debug_struct("MouseMove")
                .field("x", x)
                .field("y", y)
                .finish(),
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
    Cursor {
        x: u16,
        y: u16,
        visible: bool,
        shape_id: u32,
    },
    /// RGBA pixels, at most `MAX_CURSOR_SIDE` on each side. Decoding rejects
    /// any other size.
    #[serde(deserialize_with = "cursor_shape")]
    CursorShape {
        id: u32,
        w: u16,
        h: u16,
        hot_x: u16,
        hot_y: u16,
        #[serde(with = "base64_bytes")]
        rgba: Vec<u8>,
    },
    // A bare bool has nowhere to sit next to the `type` tag, so it gets a name.
    ScreenProtected(#[serde(with = "protected_field")] bool),
    Stats {
        fps: u8,
        hardware: bool,
        relayed: bool,
    },
    End {
        reason: EndReason,
    },
}

// Written by hand so that screen pixels never reach a log.
impl fmt::Debug for ControlMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cursor {
                x,
                y,
                visible,
                shape_id,
            } => f
                .debug_struct("Cursor")
                .field("x", x)
                .field("y", y)
                .field("visible", visible)
                .field("shape_id", shape_id)
                .finish(),
            Self::CursorShape {
                id,
                w,
                h,
                hot_x,
                hot_y,
                rgba,
            } => f
                .debug_struct("CursorShape")
                .field("id", id)
                .field("w", w)
                .field("h", h)
                .field("hot_x", hot_x)
                .field("hot_y", hot_y)
                .field("rgba", &format_args!("{} bytes", rgba.len()))
                .finish(),
            Self::ScreenProtected(protected) => {
                f.debug_tuple("ScreenProtected").field(protected).finish()
            }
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

type CursorShapeFields = (u32, u16, u16, u16, u16, Vec<u8>);

fn cursor_shape<'de, D: Deserializer<'de>>(d: D) -> Result<CursorShapeFields, D::Error> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Shape {
        id: u32,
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
    if s.rgba.len() != usize::from(s.w) * usize::from(s.h) * 4 {
        return Err(D::Error::custom("cursor pixels do not match its size"));
    }
    Ok((s.id, s.w, s.h, s.hot_x, s.hot_y, s.rgba))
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
