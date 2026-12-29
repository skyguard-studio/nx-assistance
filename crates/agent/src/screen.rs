//! The real screen: the primary monitor of this PC.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use nx_media::{
    CaptureEvent, Capturer, Converter, EncodedFrame, Encoder, EncoderConfig, EncoderKind, Frame,
    Gpu, MediaError, Places,
};
use nx_protocol::ControlMessage;
use tracing::warn;

use crate::director::{self, Encoded, Line, Sight, Works};
use crate::video::{VideoLink, VideoSource};

/// The largest image, lying down. A larger monitor is reduced to it.
const LARGEST: (u32, u32) = (1920, 1080);
/// Images per second that the encoder is set up for.
const FPS: u32 = 60;

/// How many times it may start again after a failure, within that time. With
/// more, it is not going to work.
const NEW_STARTS: usize = 3;
const NEW_STARTS_WITHIN: Duration = Duration::from_secs(60);
/// For Windows to have the graphics card back.
const REST: Duration = Duration::from_secs(1);
/// Between two looks at whether the session is over meanwhile.
const REST_STEP: Duration = Duration::from_millis(50);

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
        let show = |software_only| self.show(link, software_only);
        persist(link.software_only(), show, || {
            let end = Instant::now() + REST;
            while Instant::now() < end && !link.is_stopped() {
                thread::sleep(REST_STEP);
            }
            link.wait_ready().then(Instant::now)
        })
    }
}

/// Why the screen is not shown any more.
struct Failure {
    error: MediaError,
    during: During,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum During {
    /// Before there was anything to show.
    Start,
    Work,
    /// The graphics card was encoding, or was asked to.
    HardwareEncoding,
}

/// Shows the screen, and starts again after what may be solved by it: an encoder
/// of the graphics card that fails, which is not used again, or a graphics card
/// that Windows takes away. `rest` waits a little and says what time it is, or
/// `None` if the session is over.
fn persist(
    software_only: &AtomicBool,
    mut show: impl FnMut(bool) -> Result<(), Failure>,
    mut rest: impl FnMut() -> Option<Instant>,
) -> Result<(), MediaError> {
    // The last new starts.
    let mut starts = VecDeque::<Instant>::new();
    // Until Windows has it back, a new start may fail in any way.
    let mut card_is_lost = false;
    loop {
        let Err(Failure { error, during }) = show(software_only.load(Ordering::Relaxed)) else {
            return Ok(());
        };
        let may_work = match (&error, during) {
            (MediaError::RotationUnsupported, _) => false,
            (MediaError::DeviceLost, _) => {
                card_is_lost = true;
                true
            }
            (_, During::HardwareEncoding) => {
                software_only.store(true, Ordering::Relaxed);
                true
            }
            (_, During::Start) => card_is_lost,
            (_, During::Work) => false,
        };
        if !may_work {
            return Err(error);
        }
        warn!(%error, "the screen failed, and starts again");
        let Some(now) = rest() else {
            return Ok(());
        };
        starts.retain(|&start| now - start < NEW_STARTS_WITHIN);
        if starts.len() == NEW_STARTS {
            return Err(error);
        }
        starts.push_back(now);
    }
}

impl<T: Timer> Screen<T> {
    fn show(&self, link: &VideoLink, software_only: bool) -> Result<(), Failure> {
        let start = |error| Failure {
            error,
            during: During::Start,
        };
        let gpu = Gpu::primary().map_err(start)?;
        let mut capturer = Capturer::new(&gpu).map_err(start)?;
        let first_size = self.size_of(gpu.monitor_size().map_err(start)?, 1.0);
        let mut studio = Studio {
            look: |patience| capturer.next(patience),
            converter: Converter::new(&gpu).map_err(start)?,
            size: first_size,
            encoder: None,
            prefer: match software_only {
                true => EncoderKind::Software,
                false => self.prefer,
            },
            hardware_failed: false,
            refusal_told: false,
            gpu: &gpu,
            screen: self,
        };
        director::show(link, &mut studio, first_size).map_err(|error| Failure {
            error,
            during: match studio.hardware_failed {
                true => During::HardwareEncoding,
                false => During::Work,
            },
        })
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
    prefer: EncoderKind,
    /// What went wrong was the encoder of the graphics card.
    hardware_failed: bool,
    /// The log already says that there is no encoder of the graphics card. Each
    /// new one asks for it again.
    refusal_told: bool,
    gpu: &'a Gpu,
    screen: &'a Screen<T>,
}

impl<L, T> Studio<'_, L, T> {
    /// What the encoder answered.
    fn of_encoder<R>(
        &mut self,
        kind: EncoderKind,
        result: Result<R, MediaError>,
    ) -> Result<R, MediaError> {
        self.hardware_failed |= result.is_err() && kind == EncoderKind::Hardware;
        result
    }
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
        let encoder = Encoder::new(self.gpu, config, self.prefer);
        let encoder = self.of_encoder(self.prefer, encoder)?;
        if let Some(error) = encoder.why_software()
            && !std::mem::replace(&mut self.refusal_told, true)
        {
            warn!(%error, "the graphics card does not encode, so it is done by software");
        }
        self.encoder = Some(encoder);
        Ok(())
    }

    fn set_bitrate(&mut self, bps: u32) -> Result<(), MediaError> {
        let Some(encoder) = &mut self.encoder else {
            return Ok(());
        };
        let (kind, set) = (encoder.kind(), encoder.set_bitrate(bps));
        self.of_encoder(kind, set)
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
        let encoded = encoder.encode(ready, keyframe);
        let (kind, sharp) = (encoder.kind(), encoder.is_sharp());
        let Some(frame) = self.of_encoder(kind, encoded)? else {
            return Ok(None);
        };
        self.screen.timer.encoded(&frame, kind);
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

    /// Shows it with what each start has to say, 5 s after the one before. It
    /// gives whether each one was with software only, and how it all ended.
    fn shown(
        mut failures: impl FnMut(usize, bool) -> Option<(MediaError, During)>,
    ) -> (Vec<bool>, Result<(), MediaError>) {
        let (mut starts, mut now) = (Vec::new(), Instant::now());
        let show = |software_only| {
            starts.push(software_only);
            match failures(starts.len(), software_only) {
                Some((error, during)) => Err(Failure { error, during }),
                None => Ok(()),
            }
        };
        let ended = persist(&AtomicBool::default(), show, || {
            now += Duration::from_secs(5);
            Some(now)
        });
        (starts, ended)
    }

    #[test]
    fn encoder_failure_switches_to_software() {
        for error in [MediaError::EncoderStalled, MediaError::BadEncoderOutput] {
            let (starts, ended) = shown(|_, software_only| {
                (!software_only).then(|| (error.clone(), During::HardwareEncoding))
            });
            assert_eq!((starts, ended), (vec![false, true], Ok(())));
        }
        // There is no other one after that.
        let (starts, ended) = shown(|_, software_only| {
            let during = match software_only {
                true => During::Work,
                false => During::HardwareEncoding,
            };
            Some((MediaError::EncoderStalled, during))
        });
        assert_eq!(starts, [false, true]);
        assert_eq!(ended, Err(MediaError::EncoderStalled));
    }

    #[test]
    fn a_later_connection_does_not_go_back_to_the_encoder_that_failed() {
        let software_only = AtomicBool::default();
        let show = |software_only: bool| match software_only {
            true => Ok(()),
            false => Err(Failure {
                error: MediaError::EncoderStalled,
                during: During::HardwareEncoding,
            }),
        };
        persist(&software_only, show, || Some(Instant::now())).unwrap();
        assert!(software_only.load(Ordering::Relaxed));
    }

    #[test]
    fn a_lost_graphics_card_is_waited_for_but_not_for_ever() {
        let lost = Some((MediaError::DeviceLost, During::Work));
        // It is the card, and not its encoder.
        let encoding = Some((MediaError::DeviceLost, During::HardwareEncoding));
        for failure in [&lost, &encoding] {
            let (starts, ended) = shown(|start, _| failure.clone().filter(|_| start <= 3));
            assert_eq!((starts, ended), (vec![false; 4], Ok(())));
            let (starts, ended) = shown(|_, _| failure.clone());
            assert_eq!(starts.len(), 4);
            assert_eq!(ended, Err(MediaError::DeviceLost));
        }
        // Until Windows has it back there may be no monitor either.
        let (starts, ended) = shown(|start, _| match start {
            1 => lost.clone(),
            2 => Some((MediaError::NoPrimaryMonitor, During::Start)),
            _ => None,
        });
        assert_eq!((starts.len(), ended), (3, Ok(())));

        // As many times as it takes, if there is enough time between them.
        let (mut starts, mut now) = (0, Instant::now());
        let ended = persist(
            &AtomicBool::default(),
            |_| {
                starts += 1;
                let error = MediaError::DeviceLost;
                let during = During::Work;
                (starts > 20).then_some(()).ok_or(Failure { error, during })
            },
            || {
                now += Duration::from_secs(21);
                Some(now)
            },
        );
        assert_eq!((starts, ended), (21, Ok(())));
    }

    #[test]
    fn what_a_new_start_does_not_solve_is_the_end() {
        for (error, during) in [
            (MediaError::NoPrimaryMonitor, During::Start),
            (MediaError::RotationUnsupported, During::Work),
            (MediaError::EncoderStalled, During::Work),
        ] {
            let (starts, ended) = shown(|_, _| Some((error.clone(), during)));
            assert_eq!((starts.len(), ended), (1, Err(error)));
        }
        let (starts, ended) = shown(|start, _| match start {
            1 => Some((MediaError::DeviceLost, During::Work)),
            _ => Some((MediaError::RotationUnsupported, During::Start)),
        });
        assert_eq!(starts.len(), 2);
        assert_eq!(ended, Err(MediaError::RotationUnsupported));
    }

    #[test]
    fn a_session_that_is_over_does_not_start_again() {
        let mut starts = 0;
        let show = |_| {
            starts += 1;
            Err(Failure {
                error: MediaError::DeviceLost,
                during: During::Work,
            })
        };
        let ended = persist(&AtomicBool::default(), show, || None);
        assert_eq!((starts, ended), (1, Ok(())));
    }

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
