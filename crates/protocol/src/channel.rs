//! Messages sent directly between the two PCs over WebRTC data channels.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

use crate::base64_bytes;

/// Largest cursor width or height; keeps a shape within `MAX_CHANNEL_BYTES`.
pub const MAX_CURSOR_SIDE: u16 = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EndReason {
    ClientFinished,
    TechnicianFinished,
    Rejected,
    ConnectionLost,
    Security,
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
