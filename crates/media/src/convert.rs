use std::mem::ManuallyDrop;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_CAPS,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_FEATURE_CAPS_ROTATION,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_ROTATION_90, D3D11_VIDEO_PROCESSOR_ROTATION_180,
    D3D11_VIDEO_PROCESSOR_ROTATION_270, D3D11_VIDEO_PROCESSOR_ROTATION_IDENTITY,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11VideoContext1, ID3D11VideoDevice, ID3D11VideoProcessor,
    ID3D11VideoProcessorEnumerator,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT_NV12, DXGI_RATIONAL,
};
use windows::core::Interface;

use crate::{Frame, Gpu, MediaError, Rotation};

/// Turns captured BGRA images into NV12 (BT.709, limited range), scaling them
/// if asked and turning them upright, with the GPU's video processor.
pub struct Converter {
    gpu: Gpu,
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    processor: Option<Processor>,
}

/// A video processor only works for the sizes it was created with, and it is
/// set up once for the rotation.
struct Processor {
    input: (u32, u32),
    output: (u32, u32),
    rotation: Rotation,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
}

/// Rotation is optional for drivers, and may only be used if they report it.
fn check_rotation(features: u32, rotation: Rotation) -> Result<(), MediaError> {
    let can_rotate = features & D3D11_VIDEO_PROCESSOR_FEATURE_CAPS_ROTATION.0 as u32 != 0;
    if rotation == Rotation::None || can_rotate {
        Ok(())
    } else {
        Err(MediaError::RotationUnsupported)
    }
}

impl Converter {
    pub fn new(gpu: &Gpu) -> Result<Self, MediaError> {
        Ok(Self {
            device: gpu.device.cast()?,
            context: gpu.context.cast()?,
            gpu: gpu.clone(),
            processor: None,
        })
    }

    /// NV12 needs even sizes, so the requested one is rounded down. The image
    /// is stretched to fill it. `f` must come from the same `Gpu`.
    pub fn convert(&mut self, f: &Frame, out_w: u32, out_h: u32) -> Result<Frame, MediaError> {
        let output = (out_w & !1, out_h & !1);
        if output.0 == 0 || output.1 == 0 {
            return Err(MediaError::InvalidSize);
        }
        // The size of the texture, before turning it.
        let input = f.rotation.turn((f.width, f.height));
        let p = match self.processor.take() {
            Some(p) if (p.input, p.output, p.rotation) == (input, output, f.rotation) => p,
            _ => self.create_processor(input, output, f.rotation)?,
        };
        let p = self.processor.insert(p);
        let texture = self.gpu.texture(
            output.0,
            output.1,
            DXGI_FORMAT_NV12,
            D3D11_BIND_RENDER_TARGET,
        )?;

        let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV::default(),
            },
        };
        let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV::default(),
            },
        };
        let (mut in_view, mut out_view) = (None, None);
        // SAFETY: descriptions and out parameters outlive the calls, and the
        // views stay alive until the blit has been queued.
        unsafe {
            self.device.CreateVideoProcessorInputView(
                &f.texture,
                &p.enumerator,
                &in_desc,
                Some(&mut in_view),
            )?;
            self.device.CreateVideoProcessorOutputView(
                &texture,
                &p.enumerator,
                &out_desc,
                Some(&mut out_view),
            )?;
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(in_view),
                ..Default::default()
            };
            let blit = self.context.VideoProcessorBlt(
                &p.processor,
                out_view.as_ref(),
                0,
                std::slice::from_ref(&stream),
            );
            // The structure does not release the view by itself.
            ManuallyDrop::drop(&mut stream.pInputSurface);
            blit?;
        }
        Ok(Frame {
            texture,
            width: output.0,
            height: output.1,
            rotation: Rotation::None,
            captured_at: f.captured_at,
        })
    }

    fn create_processor(
        &self,
        input: (u32, u32),
        output: (u32, u32),
        rotation: Rotation,
    ) -> Result<Processor, MediaError> {
        // Only a hint for the driver: frames are converted as they come.
        let rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: input.0,
            InputHeight: input.1,
            OutputFrameRate: rate,
            OutputWidth: output.0,
            OutputHeight: output.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        // SAFETY: `desc` outlives the call; the rest are owned interfaces.
        unsafe {
            let enumerator = self.device.CreateVideoProcessorEnumerator(&desc)?;
            let mut caps = D3D11_VIDEO_PROCESSOR_CAPS::default();
            enumerator.GetVideoProcessorCaps(&mut caps)?;
            check_rotation(caps.FeatureCaps, rotation)?;
            let processor = self.device.CreateVideoProcessor(&enumerator, 0)?;
            self.context.VideoProcessorSetStreamRotation(
                &processor,
                0,
                rotation != Rotation::None,
                match rotation {
                    Rotation::None => D3D11_VIDEO_PROCESSOR_ROTATION_IDENTITY,
                    Rotation::Clockwise90 => D3D11_VIDEO_PROCESSOR_ROTATION_90,
                    Rotation::Clockwise180 => D3D11_VIDEO_PROCESSOR_ROTATION_180,
                    Rotation::Clockwise270 => D3D11_VIDEO_PROCESSOR_ROTATION_270,
                },
            );
            // Quarter turns need the destination set, in upright coordinates.
            let whole = RECT {
                left: 0,
                top: 0,
                right: output.0 as i32,
                bottom: output.1 as i32,
            };
            self.context
                .VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&whole));
            // Drivers may otherwise "enhance" the picture.
            self.context
                .VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            self.context.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            self.context.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            Ok(Processor {
                input,
                output,
                rotation,
                enumerator,
                processor,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gpu_that_cannot_rotate_is_a_clear_error() {
        let all = u32::MAX;
        let no_rotation = all & !(D3D11_VIDEO_PROCESSOR_FEATURE_CAPS_ROTATION.0 as u32);
        for rotation in [
            Rotation::Clockwise90,
            Rotation::Clockwise180,
            Rotation::Clockwise270,
        ] {
            assert_eq!(check_rotation(all, rotation), Ok(()));
            assert_eq!(
                check_rotation(no_rotation, rotation),
                Err(MediaError::RotationUnsupported)
            );
        }
        assert_eq!(check_rotation(no_rotation, Rotation::None), Ok(()));
    }
}
