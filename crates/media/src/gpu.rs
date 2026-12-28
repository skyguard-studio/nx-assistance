use std::time::Instant;

use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_FLAG, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_ROTATE90, DXGI_MODE_ROTATION_ROTATE180,
    DXGI_MODE_ROTATION_ROTATE270, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput,
};
use windows::core::Interface;

use crate::MediaError;

/// The D3D11 device of the adapter that drives the primary monitor.
#[derive(Clone)]
pub struct Gpu {
    pub(crate) device: ID3D11Device,
    pub(crate) context: ID3D11DeviceContext,
    pub(crate) adapter: LUID,
}

impl Gpu {
    pub fn primary() -> Result<Gpu, MediaError> {
        let (adapter, _) = primary_output()?;
        let (mut device, mut context) = (None, None);
        // SAFETY: the out parameters outlive the calls.
        unsafe {
            let adapter_id = adapter.GetDesc1()?.AdapterLuid;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device = device.expect("set on success");
            let context = context.expect("set on success");
            // Capture, conversion and encoding share the immediate context from
            // several threads, and D3D11 does not lock it unless asked to.
            // Every use of this device relies on it.
            let _ = context
                .cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true);
            Ok(Gpu {
                device,
                context,
                adapter: adapter_id,
            })
        }
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// Width and height of the primary monitor, as someone at it sees it. The
    /// images of a `Capturer` will have it, unless it changes meanwhile.
    pub fn monitor_size(&self) -> Result<(u32, u32), MediaError> {
        // SAFETY: it only returns a plain structure.
        let area = unsafe { self.output()?.GetDesc() }?.DesktopCoordinates;
        let length = |from: i32, to: i32| (to - from).unsigned_abs();
        Ok((length(area.left, area.right), length(area.top, area.bottom)))
    }

    /// Finds the primary monitor again, since a resolution change invalidates
    /// what was known about it.
    pub(crate) fn output(&self) -> Result<IDXGIOutput, MediaError> {
        let (adapter, output) = primary_output()?;
        // SAFETY: no pointers involved.
        if unsafe { adapter.GetDesc1() }?.AdapterLuid != self.adapter {
            return Err(MediaError::DeviceLost);
        }
        Ok(output)
    }

    /// What went wrong while using it. A lost device shows up in many ways, an
    /// encoder that says nothing included.
    pub(crate) fn blame(&self, error: MediaError) -> MediaError {
        // SAFETY: no pointers involved.
        match unsafe { self.device.GetDeviceRemovedReason() } {
            Ok(()) => error,
            Err(_) => MediaError::DeviceLost,
        }
    }

    pub(crate) fn texture(
        &self,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
        bind: D3D11_BIND_FLAG,
    ) -> Result<ID3D11Texture2D, MediaError> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        // SAFETY: `desc` and `texture` outlive the call.
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture)) }?;
        Ok(texture.expect("set on success"))
    }
}

/// An image in video memory. It owns its texture, which nothing else writes.
///
/// It is `Send` without any `unsafe` here: the `windows` crate marks D3D11
/// interfaces as free-threaded, and `Gpu` enables the context lock that makes
/// it true for drawing as well.
#[derive(Debug)]
pub struct Frame {
    pub texture: ID3D11Texture2D,
    /// Size of the upright image, as someone at the monitor sees it. For a
    /// quarter turn, the texture has width and height the other way round.
    pub width: u32,
    pub height: u32,
    /// Turn the texture still needs. Converted frames are always upright.
    pub rotation: Rotation,
    pub captured_at: Instant,
}

/// Clockwise turn that makes an image upright.
///
/// On a rotated monitor Windows gives the image as the panel shows it, lying on
/// its side. The pointer is different: Windows already reports its position and
/// shape for the upright desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rotation {
    #[default]
    None,
    Clockwise90,
    Clockwise180,
    Clockwise270,
}

impl Rotation {
    /// Size after the turn; applied to that size, it gives the original back.
    pub(crate) fn turn(self, (width, height): (u32, u32)) -> (u32, u32) {
        match self {
            Self::None | Self::Clockwise180 => (width, height),
            Self::Clockwise90 | Self::Clockwise270 => (height, width),
        }
    }
}

impl From<DXGI_MODE_ROTATION> for Rotation {
    fn from(mode: DXGI_MODE_ROTATION) -> Self {
        match mode {
            DXGI_MODE_ROTATION_ROTATE90 => Self::Clockwise90,
            DXGI_MODE_ROTATION_ROTATE180 => Self::Clockwise180,
            DXGI_MODE_ROTATION_ROTATE270 => Self::Clockwise270,
            _ => Self::None,
        }
    }
}

/// The primary monitor is by definition the one at the desktop's origin.
fn primary_output() -> Result<(IDXGIAdapter1, IDXGIOutput), MediaError> {
    // SAFETY: enumeration only returns owned interfaces and plain structures.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for a in 0.. {
            let Some(adapter) = found(factory.EnumAdapters1(a))? else {
                break;
            };
            for o in 0.. {
                let Some(output) = found(adapter.EnumOutputs(o))? else {
                    break;
                };
                let desc = output.GetDesc()?;
                let area = desc.DesktopCoordinates;
                if desc.AttachedToDesktop.as_bool() && area.left == 0 && area.top == 0 {
                    return Ok((adapter, output));
                }
            }
        }
    }
    Err(MediaError::NoPrimaryMonitor)
}

fn found<T>(result: windows::core::Result<T>) -> Result<Option<T>, MediaError> {
    match result {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED,
    };

    use super::*;

    #[test]
    fn rotated_monitors_have_their_size_as_seen() {
        let panel = (1920, 1080);
        for (mode, rotation, seen) in [
            (DXGI_MODE_ROTATION_UNSPECIFIED, Rotation::None, panel),
            (DXGI_MODE_ROTATION_IDENTITY, Rotation::None, panel),
            (
                DXGI_MODE_ROTATION_ROTATE90,
                Rotation::Clockwise90,
                (1080, 1920),
            ),
            (DXGI_MODE_ROTATION_ROTATE180, Rotation::Clockwise180, panel),
            (
                DXGI_MODE_ROTATION_ROTATE270,
                Rotation::Clockwise270,
                (1080, 1920),
            ),
        ] {
            assert_eq!(Rotation::from(mode), rotation);
            assert_eq!(rotation.turn(panel), seen);
            assert_eq!(rotation.turn(seen), panel);
        }
    }
}
