//! Captures the primary monitor and encodes it, on the GPU if possible.
//!
//! Captured pixels are never logged, and they leave video memory only for the
//! software encoder.

mod capture;
mod convert;
mod cursor;
mod encode;
mod gpu;
mod places;
mod quality;
mod rate;
mod slice;
mod slot;

use std::fmt;

use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
};
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    GetThreadDpiAwarenessContext, SetProcessDpiAwarenessContext,
};

pub use capture::{CaptureEvent, Capturer};
pub use convert::Converter;
pub use encode::{EncodedFrame, Encoder, EncoderConfig, EncoderKind};
pub use gpu::{Frame, Gpu, Rotation};
pub use places::Places;
pub use quality::{FIRST_ESTIMATE, QualityController, StreamParams};
pub use slot::LatestSlot;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaError {
    NoPrimaryMonitor,
    /// The graphics driver restarted or the primary monitor moved to another
    /// adapter. Start again from `Gpu::primary`.
    DeviceLost,
    InvalidSize,
    /// The monitor is rotated and this GPU cannot turn the image upright.
    RotationUnsupported,
    /// The frame rate or the bitrate is zero.
    InvalidEncoderConfig,
    /// The frame is not upright NV12 of the size the encoder was created for.
    WrongFrame,
    /// The encoder did not answer in time.
    EncoderStalled,
    /// The encoder produced something that breaks what `encode` promises.
    BadEncoderOutput,
    Windows(windows::core::Error),
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPrimaryMonitor => f.write_str("no primary monitor"),
            Self::DeviceLost => f.write_str("graphics device lost"),
            Self::InvalidSize => f.write_str("invalid image size"),
            Self::RotationUnsupported => f.write_str("the GPU cannot rotate the image"),
            Self::InvalidEncoderConfig => f.write_str("invalid encoder configuration"),
            Self::WrongFrame => f.write_str("the frame does not match the encoder"),
            Self::EncoderStalled => f.write_str("the encoder does not respond"),
            Self::BadEncoderOutput => f.write_str("unusable output from the encoder"),
            Self::Windows(e) => write!(f, "Windows error: {e}"),
        }
    }
}

impl std::error::Error for MediaError {}

impl From<windows::core::Error> for MediaError {
    fn from(e: windows::core::Error) -> Self {
        match e.code() {
            DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET | DXGI_ERROR_DEVICE_HUNG => {
                Self::DeviceLost
            }
            _ => Self::Windows(e),
        }
    }
}

/// Declares the process Per-Monitor DPI Aware V2, so that every size and
/// position is in physical pixels. Call it first thing, before any window.
///
/// It also succeeds if the process already has that mode, from its manifest or
/// from a UI framework.
pub fn declare_dpi_awareness() -> Result<(), MediaError> {
    let wanted = DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2;
    // SAFETY: these calls take and return plain values.
    unsafe {
        match SetProcessDpiAwarenessContext(wanted) {
            Err(e)
                if e.code() == E_ACCESSDENIED
                    && AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), wanted)
                        .as_bool() =>
            {
                Ok(())
            }
            result => Ok(result?),
        }
    }
}
