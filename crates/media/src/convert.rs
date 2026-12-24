use std::mem::ManuallyDrop;

use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11VideoContext1, ID3D11VideoDevice, ID3D11VideoProcessor,
    ID3D11VideoProcessorEnumerator,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT_NV12, DXGI_RATIONAL,
};
use windows::core::Interface;

use crate::{Frame, Gpu, MediaError};

/// Turns captured BGRA images into NV12 (BT.709, limited range), scaling them
/// if asked, with the GPU's video processor.
pub struct Converter {
    gpu: Gpu,
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    processor: Option<Processor>,
}

/// A video processor only works for the sizes it was created with.
struct Processor {
    input: (u32, u32),
    output: (u32, u32),
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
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
        let input = (f.width, f.height);
        let p = match self.processor.take() {
            Some(p) if p.input == input && p.output == output => p,
            _ => self.create_processor(input, output)?,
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
            captured_at: f.captured_at,
        })
    }

    fn create_processor(
        &self,
        input: (u32, u32),
        output: (u32, u32),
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
            let processor = self.device.CreateVideoProcessor(&enumerator, 0)?;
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
                enumerator,
                processor,
            })
        }
    }
}
