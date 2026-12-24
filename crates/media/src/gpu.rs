use std::time::Instant;

use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_FLAG, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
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
    adapter: LUID,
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
    pub width: u32,
    pub height: u32,
    pub captured_at: Instant,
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
