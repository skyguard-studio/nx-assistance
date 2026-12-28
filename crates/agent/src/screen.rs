//! The real screen: the primary monitor of this PC.

use std::time::{Duration, Instant};

use nx_media::{
    CaptureEvent, Capturer, Converter, EncodedFrame, Encoder, EncoderConfig, EncoderKind, Frame,
    Gpu, MediaError, Places,
};
use nx_protocol::ControlMessage;

use crate::director::{self, Encoded, Line, Sight, Works};
use crate::video::{VideoLink, VideoSource};

/// The largest image, lying down. A larger monitor is reduced to it.
const LARGEST: (u32, u32) = (1920, 1080);
/// Images per second that the encoder is set up for.
const FPS: u32 = 60;

/// Shows the primary monitor, encoded by the graphics card if it can.
///
/// The process has to be aware of the scale of the monitor, which is what
/// `nx_media::declare_dpi_awareness` is for.
pub struct Screen<T = ()> {
    /// The size of the screen in the images. `None` for its own, if it fits.
    size: Option<(u32, u32)>,
    prefer: EncoderKind,
    timer: T,
}

/// Hears when each image goes through each stage, to measure it. In the product
/// it is `()`, which does nothing and costs nothing.
pub trait Timer: Send + Sync + 'static {
    /// The next image is ready to be encoded.
    fn encoding(&self) {}
    /// It is ready to be sent.
    fn encoded(&self, _frame: &EncodedFrame, _by: EncoderKind) {}
}

impl Timer for () {}

impl Default for Screen {
    fn default() -> Self {
        Self {
            size: None,
            prefer: EncoderKind::Hardware,
            timer: (),
        }
    }
}

#[cfg(feature = "test-net")]
impl<T: Timer> Screen<T> {
    /// To measure it, always in the same conditions.
    pub fn measured(size: (u32, u32), prefer: EncoderKind, timer: T) -> Self {
        Self {
            size: Some(size),
            prefer,
            timer,
        }
    }
}

impl<T: Timer> VideoSource for Screen<T> {
    fn run(&self, link: &VideoLink) -> Result<(), MediaError> {
        let gpu = Gpu::primary()?;
        let mut capturer = Capturer::new(&gpu)?;
        let first_size = self.size_of(gpu.monitor_size()?, 1.0);
        let mut studio = Studio {
            look: |patience| capturer.next(patience),
            converter: Converter::new(&gpu)?,
            size: first_size,
            encoder: None,
            gpu: &gpu,
            screen: self,
        };
        director::show(link, &mut studio, first_size)
    }
}

impl<T> Screen<T> {
    /// That of the images of a monitor with this one, at that scale.
    fn size_of(&self, monitor: (u32, u32), scale: f64) -> (u32, u32) {
        let (width, height) = self.size.unwrap_or_else(|| fitting(monitor));
        let scaled = |side: u32| even((f64::from(side) * scale) as u32);
        (scaled(width), scaled(height))
    }
}

/// The size of a monitor, reduced if it is too large.
fn fitting((width, height): (u32, u32)) -> (u32, u32) {
    let (long, short) = LARGEST;
    let (max_width, max_height) = if height > width {
        (short, long)
    } else {
        (long, short)
    };
    let scaled =
        |side: u32, by: u32, of: u32| (u64::from(side) * u64::from(by) / u64::from(of)) as u32;
    let size = if width <= max_width && height <= max_height {
        (width, height)
    } else if u64::from(width) * u64::from(max_height) > u64::from(height) * u64::from(max_width) {
        (max_width, scaled(height, max_width, width))
    } else {
        (scaled(width, max_height, height), max_height)
    };
    (even(size.0), even(size.1))
}

/// The encoder needs both sides to be even.
fn even(side: u32) -> u32 {
    (side & !1).max(2)
}

/// An image of the screen.
struct Picture {
    captured: Frame,
    changed: Places,
    /// Ready to be encoded at the last size that it was asked for.
    converted: Option<Frame>,
}

/// What captures and encodes, on the thread of the video.
struct Studio<'a, L, T> {
    /// Waits for a change on the screen.
    look: L,
    converter: Converter,
    /// That of the images for the encoder.
    size: (u32, u32),
    encoder: Option<Encoder>,
    gpu: &'a Gpu,
    screen: &'a Screen<T>,
}

impl<L, T: Timer> Works for Studio<'_, L, T>
where
    L: FnMut(Duration) -> Result<CaptureEvent, MediaError>,
{
    type Image = Picture;

    fn now(&self) -> Instant {
        Instant::now()
    }

    fn look(&mut self, patience: Duration) -> Result<Sight<Picture>, MediaError> {
        Ok(match (self.look)(patience)? {
            CaptureEvent::Frame { frame, changed } => Sight::Image(Picture {
                captured: frame,
                changed,
                converted: None,
            }),
            CaptureEvent::Cursor(message) => Sight::Pointer(message),
            CaptureEvent::Protected(protected) => Sight::Protected(protected),
            // The next image tells its size too.
            CaptureEvent::Resized { .. } | CaptureEvent::Idle => Sight::Nothing,
        })
    }

    fn changed(&self, image: &Picture) -> Places {
        image.changed
    }

    fn size(&self, image: &Picture, scale: f64) -> (u32, u32) {
        let monitor = (image.captured.width, image.captured.height);
        self.screen.size_of(monitor, scale)
    }

    fn open(&mut self, size: (u32, u32), bitrate_bps: u32) -> Result<(), MediaError> {
        // Graphics cards limit how many exist, so let go of the old one first.
        self.encoder = None;
        self.size = size;
        let (width, height) = size;
        let config = EncoderConfig {
            width,
            height,
            fps: FPS,
            bitrate_bps,
        };
        let encoder = Encoder::new(self.gpu, config, self.screen.prefer)?;
        self.encoder = Some(encoder);
        Ok(())
    }

    fn set_bitrate(&mut self, bps: u32) -> Result<(), MediaError> {
        self.encoder
            .as_mut()
            .map_or(Ok(()), |encoder| encoder.set_bitrate(bps))
    }

    fn encode(
        &mut self,
        image: &mut Picture,
        again: Option<Instant>,
        keyframe: bool,
    ) -> Result<Option<Encoded>, MediaError> {
        let Some(encoder) = &mut self.encoder else {
            return Ok(None);
        };
        let is_ready = |frame: &Frame| (frame.width, frame.height) == self.size;
        let mut ready = match image.converted.take().filter(is_ready) {
            Some(frame) => frame,
            None => {
                let (width, height) = self.size;
                self.converter.convert(&image.captured, width, height)?
            }
        };
        if let Some(now) = again {
            // With its old time it would look like a very late image.
            ready.captured_at = now;
        }
        let ready = image.converted.insert(ready);
        self.screen.timer.encoding();
        let Some(frame) = encoder.encode(ready, keyframe)? else {
            return Ok(None);
        };
        self.screen.timer.encoded(&frame, encoder.kind());
        let sharp = encoder.is_sharp();
        Ok(Some(Encoded { frame, sharp }))
    }

    fn is_hardware(&self) -> bool {
        let kind = self.encoder.as_ref().map(Encoder::kind);
        kind == Some(EncoderKind::Hardware)
    }
}

impl Line for VideoLink {
    fn wait_ready(&self) -> bool {
        self.wait_ready()
    }

    fn send(&self, frame: EncodedFrame) {
        self.send(frame);
    }

    fn tell(&self, message: ControlMessage) -> Option<ControlMessage> {
        self.tell(message)
    }

    fn keyframe_wanted(&self) -> bool {
        self.keyframe_wanted()
    }

    fn take_keyframe_request(&self) -> bool {
        self.take_keyframe_request()
    }

    fn take_bandwidth(&self) -> Option<u32> {
        self.take_bandwidth()
    }

    fn relayed(&self) -> bool {
        self.relayed()
    }
}

#[cfg(test)]
mod hardware;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_monitors_are_reduced_to_fit() {
        for (monitor, images) in [
            ((1280, 720), (1280, 720)),
            ((1920, 1080), (1920, 1080)),
            ((1080, 1920), (1080, 1920)),
            // Never enlarged, but always even.
            ((800, 600), (800, 600)),
            ((1367, 769), (1366, 768)),
            ((1, 1), (2, 2)),
            // Reduced with its proportions.
            ((3840, 2160), (1920, 1080)),
            ((2160, 3840), (1080, 1920)),
            ((2560, 1600), (1728, 1080)),
            ((1920, 1200), (1728, 1080)),
            ((1600, 2560), (1080, 1728)),
            ((3440, 1440), (1920, 802)),
            ((1920, 1920), (1080, 1080)),
            ((16384, 16384), (1080, 1080)),
        ] {
            assert_eq!(fitting(monitor), images, "{monitor:?}");
        }
    }

    #[test]
    fn the_probe_keeps_its_size() {
        let screen = Screen {
            size: Some((1920, 1080)),
            prefer: EncoderKind::Software,
            timer: (),
        };
        assert_eq!(screen.size_of((1280, 720), 1.0), (1920, 1080));
        assert_eq!(Screen::default().size_of((1280, 720), 1.0), (1280, 720));
    }

    #[test]
    fn what_moves_a_lot_may_be_smaller() {
        for (monitor, three_quarters, half) in [
            ((1920, 1080), (1440, 810), (960, 540)),
            // Already reduced.
            ((3840, 2160), (1440, 810), (960, 540)),
            ((1080, 1920), (810, 1440), (540, 960)),
            ((1366, 768), (1024, 576), (682, 384)),
            ((2, 2), (2, 2), (2, 2)),
        ] {
            let screen = Screen::default();
            assert_eq!(screen.size_of(monitor, 0.75), three_quarters);
            assert_eq!(screen.size_of(monitor, 0.5), half);
        }
    }
}
