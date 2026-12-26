//! The whole loop with the real encoders and images painted here, as fast as a
//! connection of 12.5 Mbps lets them leave. They need a real GPU.

use std::cell::RefCell;
use std::thread;

use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use super::*;
use common::Decoder;

#[path = "../../../media/tests/common/mod.rs"]
mod common;

const SIZE: (u32, u32) = (1920, 1080);
/// What the connection can carry. The images take 80 % of it: 10 Mbps.
const CAPACITY_BPS: u32 = 12_500_000;
const MS: Duration = Duration::from_millis(1);

/// A technician who only looks, until it is time to go.
struct Audience {
    until: Instant,
    sent: RefCell<Vec<(Instant, EncodedFrame)>>,
    /// When the last image will have left.
    free_at: RefCell<Instant>,
    bandwidth: RefCell<Option<u32>>,
}

impl Line for Audience {
    fn wait_ready(&self) -> bool {
        // As the transport does: up to 40 ms may wait to leave.
        let ready_at = *self.free_at.borrow() - 40 * MS;
        thread::sleep(ready_at.saturating_duration_since(Instant::now()));
        Instant::now() < self.until
    }

    fn send(&self, frame: EncodedFrame) {
        let now = Instant::now();
        let bits = frame.annex_b.len() as f64 * 8.0;
        let takes = Duration::from_secs_f64(bits / f64::from(CAPACITY_BPS));
        self.free_at.replace_with(|at| (*at).max(now) + takes);
        self.sent.borrow_mut().push((now, frame));
    }

    fn tell(&self, _: ControlMessage) {}

    fn keyframe_wanted(&self) -> bool {
        false
    }

    fn take_keyframe_request(&self) -> bool {
        false
    }

    fn take_bandwidth(&self) -> Option<u32> {
        self.bandwidth.take()
    }

    fn relayed(&self) -> bool {
        false
    }
}

/// What is seen of a screen that changes at those times, during so long. Also
/// when it began.
fn watch(
    gpu: &Gpu,
    kind: EncoderKind,
    changes: &[(Duration, &Frame)],
    time: Duration,
) -> (Instant, Vec<(Instant, EncodedFrame)>) {
    let screen = Screen {
        size: None,
        prefer: kind,
        timer: (),
    };
    let mut changes = changes.iter().peekable();
    let began = RefCell::new(None);
    let look = |patience: Duration| {
        // The encoder is ready by now, and that takes a while.
        let start = *began.borrow_mut().get_or_insert_with(Instant::now);
        let next = changes.peek().map(|(at, _)| start + *at);
        let left = next.map(|at| at.saturating_duration_since(Instant::now()));
        thread::sleep(left.unwrap_or(patience).min(patience));
        Ok(match changes.next_if(|(at, _)| start.elapsed() >= *at) {
            Some((_, frame)) => CaptureEvent::Frame(common::at(frame, Instant::now())),
            None => CaptureEvent::Idle,
        })
    };
    let mut studio = Studio {
        look,
        converter: Converter::new(gpu).unwrap(),
        encoder: None,
        gpu,
        screen: &screen,
    };
    let now = Instant::now();
    let audience = Audience {
        until: now + time,
        sent: RefCell::default(),
        free_at: RefCell::new(now),
        bandwidth: RefCell::new(Some(CAPACITY_BPS)),
    };
    director::show(&audience, &mut studio, SIZE).unwrap();
    assert_eq!(studio.encoder.as_ref().map(Encoder::kind), Some(kind));
    drop(studio);
    let began = began.borrow().expect("nobody looked at the screen");
    (began, audience.sent.into_inner())
}

/// The same text, with those pixels painted black.
fn text(gpu: &Gpu, black: impl Fn(u32, u32) -> bool) -> (Frame, Vec<u8>) {
    let mut pixels = common::text(SIZE.0, SIZE.1);
    for (i, pixel) in (0..).zip(&mut pixels) {
        if black(i % SIZE.0, i / SIZE.0) {
            *pixel = [0; 4];
        }
    }
    let bytes = pixels.as_flattened();
    let frame = common::texture(gpu, SIZE.0, SIZE.1, DXGI_FORMAT_B8G8R8A8_UNORM, bytes);
    (frame, common::brightness(&pixels))
}

fn decoder() -> Decoder {
    Decoder::new(EncoderConfig {
        width: SIZE.0,
        height: SIZE.1,
        fps: FPS,
        bitrate_bps: 0,
    })
}

#[test]
#[ignore = "hardware"]
fn a_still_text_gets_sharp_and_then_nothing_is_sent() {
    let gpu = Gpu::primary().unwrap();
    let (page, original) = text(&gpu, |_, _| false);
    for (kind, sharp) in [(EncoderKind::Hardware, 38.0), (EncoderKind::Software, 34.0)] {
        let changes = [(Duration::ZERO, &page)];
        let (began, sent) = watch(&gpu, kind, &changes, 6000 * MS);
        let decoder = decoder();
        let seen: Vec<_> = sent
            .iter()
            .map(|(at, frame)| {
                let likeness = decoder.likeness(&decoder.show(frame), &original);
                (*at - began, likeness, frame.annex_b.len())
            })
            .collect();
        let (first, last) = (seen[0], *seen.last().unwrap());
        let bytes: usize = seen.iter().map(|(.., bytes)| bytes).sum();
        let sharp_at = seen.iter().find(|(_, db, _)| *db >= sharp).map(|s| s.0);
        println!(
            "{kind:?}: {} images, {} KB; first {:.0} dB, {} KB; {sharp} dB at {sharp_at:?}; \
             last {:.0} dB at {:?}",
            seen.len(),
            bytes / 1000,
            first.1,
            first.2 / 1000,
            last.1,
            last.0,
        );
        assert!(
            sent[0].1.keyframe && first.1 < 30.0,
            "not a coarse keyframe"
        );
        assert!(sharp_at.is_some_and(|at| at <= 1500 * MS), "{sharp_at:?}");
        assert!(last.1 >= sharp && last.0 < 3000 * MS, "{last:?}");
    }
}

#[test]
#[ignore = "hardware"]
fn a_caret_costs_little() {
    let gpu = Gpu::primary().unwrap();
    let (without, _) = text(&gpu, |_, _| false);
    let (with, original) = text(&gpu, |x, y| {
        (900..902).contains(&x) && (510..526).contains(&y)
    });
    for (kind, sharp) in [(EncoderKind::Hardware, 38.0), (EncoderKind::Software, 34.0)] {
        // It is sharp by then, and blinks twice a second for 10 s.
        let blinks = (0..40).map(|i| (3000 * MS + i * 250 * MS, [&with, &without][i as usize % 2]));
        let changes: Vec<_> = [(Duration::ZERO, &without)]
            .into_iter()
            .chain(blinks)
            .collect();
        let (began, sent) = watch(&gpu, kind, &changes[..40], 13_000 * MS);
        let blinking = sent.iter().filter(|(at, _)| *at - began >= 2990 * MS);
        let sizes: Vec<_> = blinking.map(|(_, frame)| frame.annex_b.len()).collect();
        let bytes: usize = sizes.iter().sum();
        println!(
            "{kind:?}: {:.1} images/s, {:.0} kbps; largest {} bytes",
            sizes.len() as f64 / 9.75,
            bytes as f64 * 8.0 / 9750.0,
            sizes.iter().max().unwrap(),
        );
        let decoder = decoder();
        // Each image needs those before it.
        let shown = sent
            .iter()
            .fold(None, |_, (_, frame)| Some(decoder.show(frame)));
        let likeness = decoder.likeness(&shown.unwrap(), &original);
        assert!(likeness >= sharp, "{likeness:.0} dB");
        // 39 changes, and up to three images for each.
        assert!((39..=117).contains(&sizes.len()), "{} images", sizes.len());
    }
}
