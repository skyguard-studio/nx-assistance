//! The whole loop with the real encoders, images painted here and a simulated
//! line. They need a real GPU.

use std::cell::{Cell, RefCell};
use std::thread;

use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use super::*;
use common::{Decoder, Shown};

#[path = "../../../media/tests/common/mod.rs"]
mod common;

const SIZE: (u32, u32) = (1920, 1080);
const MS: Duration = Duration::from_millis(1);
const KINDS: [EncoderKind; 2] = [EncoderKind::Hardware, EncoderKind::Software];
/// With this, the images are encoded at 10 Mbps.
const FAST: u32 = 12_500_000;
/// Nothing else comes after so long without images.
const QUIET: Duration = Duration::from_secs(3);
/// Whatever happens, it ends.
const LONGEST: Duration = Duration::from_secs(90);

/// The capacity of the line from each moment on, in bits per second.
type Capacity<'a> = &'a [(Duration, u32)];

/// A technician who only looks, until nothing else comes.
struct Audience<'a> {
    start: Instant,
    capacity: Capacity<'a>,
    /// How many of those it has told.
    estimates: Cell<usize>,
    /// When nothing else will change.
    calm_at: Instant,
    /// When the last image will have left.
    free_at: Cell<Instant>,
    sent: RefCell<Vec<(Duration, EncodedFrame)>>,
}

impl Audience<'_> {
    /// How many of the capacities have come.
    fn so_far(&self) -> usize {
        let elapsed = self.start.elapsed();
        self.capacity
            .iter()
            .filter(|(at, _)| *at <= elapsed)
            .count()
    }
}

impl Line for Audience<'_> {
    fn wait_ready(&self) -> bool {
        // As the transport does: up to 40 ms may wait to leave.
        let ready_at = self.free_at.get() - 40 * MS;
        thread::sleep(ready_at.saturating_duration_since(Instant::now()));
        let last = self.calm_at.max(self.free_at.get());
        last.elapsed() < QUIET && self.start.elapsed() < LONGEST
    }

    fn send(&self, frame: EncodedFrame) {
        let now = Instant::now();
        let takes = time_of(&frame, self.capacity[self.so_far() - 1].1);
        self.free_at.set(self.free_at.get().max(now) + takes);
        self.sent.borrow_mut().push((now - self.start, frame));
    }

    fn tell(&self, _: ControlMessage) -> Option<ControlMessage> {
        None
    }

    fn keyframe_wanted(&self) -> bool {
        false
    }

    fn take_keyframe_request(&self) -> bool {
        false
    }

    fn take_bandwidth(&self) -> Option<u32> {
        let so_far = self.so_far();
        (self.estimates.replace(so_far) < so_far).then(|| self.capacity[so_far - 1].1)
    }

    fn relayed(&self) -> bool {
        false
    }
}

/// What it takes to leave. As in the transport, 85 % of the capacity is for the
/// images.
fn time_of(frame: &EncodedFrame, capacity: u32) -> Duration {
    let bits = frame.annex_b.len() as f64 * 8.0;
    Duration::from_secs_f64(bits / (f64::from(capacity) * 0.85))
}

/// An encoder: when it was asked for, what it took, and its size.
#[derive(Debug)]
struct Opened {
    at: Duration,
    took: Duration,
    size: (u32, u32),
}

/// Keeps which encoders there have been.
struct Noting<W> {
    works: W,
    start: Instant,
    opened: Vec<Opened>,
}

impl<W: Works> Works for Noting<W> {
    type Image = W::Image;

    fn now(&self) -> Instant {
        self.works.now()
    }

    fn look(&mut self, patience: Duration) -> Result<Sight<W::Image>, MediaError> {
        self.works.look(patience)
    }

    fn changed(&self, image: &W::Image) -> Places {
        self.works.changed(image)
    }

    fn size(&self, image: &W::Image, scale: f64) -> (u32, u32) {
        self.works.size(image, scale)
    }

    fn open(&mut self, size: (u32, u32), bitrate_bps: u32) -> Result<(), MediaError> {
        let at = self.start.elapsed();
        self.works.open(size, bitrate_bps)?;
        let took = self.start.elapsed() - at;
        self.opened.push(Opened { at, took, size });
        Ok(())
    }

    fn set_bitrate(&mut self, bps: u32) -> Result<(), MediaError> {
        self.works.set_bitrate(bps)
    }

    fn encode(
        &mut self,
        image: &mut W::Image,
        again: Option<Instant>,
        keyframe: bool,
    ) -> Result<Option<Encoded>, MediaError> {
        self.works.encode(image, again, keyframe)
    }

    fn is_hardware(&self) -> bool {
        self.works.is_hardware()
    }
}

/// The images that leave, and when, of a screen that changes at those times.
fn watch(
    gpu: &Gpu,
    kind: EncoderKind,
    changes: &[(Duration, &Frame)],
    capacity: Capacity,
) -> Vec<(Duration, EncodedFrame)> {
    let (sent, opened) = watch_sizes(gpu, kind, changes, capacity);
    assert_eq!(opened.len(), 1, "it changed its size");
    sent
}

/// And the encoders that there have been.
fn watch_sizes(
    gpu: &Gpu,
    kind: EncoderKind,
    changes: &[(Duration, &Frame)],
    capacity: Capacity,
) -> (Vec<(Duration, EncodedFrame)>, Vec<Opened>) {
    let screen = Screen {
        size: None,
        prefer: kind,
        timer: (),
    };
    let start = Instant::now();
    let last = |at: Option<Duration>| start + at.unwrap_or_default();
    let calm_at = last(changes.last().map(|c| c.0)).max(last(capacity.last().map(|c| c.0)));
    let mut changes = changes.iter().peekable();
    let look = |patience: Duration| {
        let next = changes.peek().map(|(at, _)| start + *at);
        let left = next.map(|at| at.saturating_duration_since(Instant::now()));
        thread::sleep(left.unwrap_or(patience).min(patience));
        // As Windows does, it gives only the last one.
        let mut newest = None;
        while let Some((_, frame)) = changes.next_if(|(at, _)| start.elapsed() >= *at) {
            newest = Some(frame);
        }
        Ok(
            newest.map_or(CaptureEvent::Idle, |frame| CaptureEvent::Frame {
                frame: common::at(frame, Instant::now()),
                // As a program that always draws everything again.
                changed: Places::ALL,
            }),
        )
    };
    let studio = Studio {
        look,
        converter: Converter::new(gpu).unwrap(),
        size: SIZE,
        encoder: None,
        prefer: screen.prefer,
        hardware_failed: false,
        refusal_told: false,
        gpu,
        screen: &screen,
    };
    let audience = Audience {
        start,
        capacity,
        estimates: Cell::new(0),
        calm_at,
        free_at: Cell::new(start),
        sent: RefCell::default(),
    };
    let mut noting = Noting {
        works: studio,
        start,
        opened: Vec::new(),
    };
    director::show(&audience, &mut noting, SIZE).unwrap();
    let encoder = noting.works.encoder.as_ref();
    assert_eq!(encoder.map(Encoder::kind), Some(kind));
    (audience.sent.into_inner(), noting.opened)
}

fn painted(gpu: &Gpu, pixels: &[[u8; 4]]) -> (Frame, Vec<u8>) {
    let bytes = pixels.as_flattened();
    let frame = common::texture(gpu, SIZE.0, SIZE.1, DXGI_FORMAT_B8G8R8A8_UNORM, bytes);
    (frame, common::brightness(pixels))
}

/// A screen full of text, with those pixels painted black.
fn text(gpu: &Gpu, black: impl Fn(u32, u32) -> bool) -> (Frame, Vec<u8>) {
    let mut pixels = common::text(SIZE.0, SIZE.1);
    for (i, pixel) in (0..).zip(&mut pixels) {
        if black(i % SIZE.0, i / SIZE.0) {
            *pixel = [0; 4];
        }
    }
    painted(gpu, &pixels)
}

/// The same text once these rows have gone by.
fn scrolled(gpu: &Gpu, rows: u32) -> (Frame, Vec<u8>) {
    let pixels = common::text(SIZE.0, SIZE.1 + rows);
    painted(gpu, &pixels[(SIZE.0 * rows) as usize..])
}

fn decoder() -> Decoder {
    Decoder::new(EncoderConfig {
        width: SIZE.0,
        height: SIZE.1,
        fps: FPS,
        bitrate_bps: 0,
    })
}

/// The last thing that the technician sees.
fn shown_last(decoder: &Decoder, sent: &[(Duration, EncodedFrame)]) -> Shown {
    // Each image needs those before it.
    let shown = sent
        .iter()
        .fold(None, |_, (_, frame)| Some(decoder.show(frame)));
    shown.expect("nothing was sent")
}

/// The same as `Decoder::likeness`, but only in a square around that pixel.
fn likeness_near(shown: &Shown, original: &[u8], (x, y): (usize, usize)) -> f64 {
    const HALF: usize = 16;
    let row = |bytes: &[u8], width: usize, y: usize| {
        let start = y * width + x - HALF;
        bytes[start..start + 2 * HALF].to_vec()
    };
    let error: f64 = (y - HALF..y + HALF)
        .flat_map(|y| {
            let shown = row(&shown.bytes, shown.pitch, y);
            shown.into_iter().zip(row(original, SIZE.0 as usize, y))
        })
        .map(|(a, b)| f64::from(a.abs_diff(b)).powi(2))
        .sum();
    10.0 * (255.0 * 255.0 / (error / (4 * HALF * HALF) as f64)).log10()
}

#[test]
#[ignore = "hardware"]
fn a_still_text_gets_sharp_soon_and_then_nothing_is_sent() {
    let gpu = Gpu::primary().unwrap();
    let (page, original) = text(&gpu, |_, _| false);
    for (kind, sharp) in [(EncoderKind::Hardware, 38.0), (EncoderKind::Software, 34.0)] {
        let sent = watch(&gpu, kind, &[(300 * MS, &page)], &[(Duration::ZERO, FAST)]);
        let decoder = decoder();
        // Since it could be seen.
        let start = sent[0].0;
        let seen: Vec<_> = sent
            .iter()
            .map(|(at, frame)| {
                let likeness = decoder.likeness(&decoder.show(frame), &original);
                (*at - start, likeness, frame.annex_b.len())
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

/// Watches it with both encoders. However long it takes, the screen has to end
/// sharp, and nothing else be sent.
fn ends_sharp(
    gpu: &Gpu,
    name: &str,
    changes: &[(Duration, &Frame)],
    capacity: Capacity,
    original: &[u8],
) {
    for kind in KINDS {
        let sent = watch(gpu, kind, changes, capacity);
        let decoder = decoder();
        let likeness = decoder.likeness(&shown_last(&decoder, &sent), original);
        let changed_at = changes.last().unwrap().0;
        let since = sent.iter().filter(|(at, _)| *at > changed_at);
        let bytes: usize = since.map(|(_, frame)| frame.annex_b.len()).sum();
        let last_at = sent.last().unwrap().0 - changed_at;
        println!(
            "{name}, {kind:?}: {likeness:.1} dB; {} KB in {last_at:.1?} since the last change",
            bytes / 1000,
        );
        assert!(likeness >= 34.0, "{name}, {kind:?}: {likeness:.1} dB");
        assert!(last_at < LONGEST - QUIET, "{name}, {kind:?}: it goes on");
    }
}

#[test]
#[ignore = "hardware"]
fn a_still_text_gets_sharp_on_any_line() {
    let gpu = Gpu::primary().unwrap();
    let (page, original) = text(&gpu, |_, _| false);
    let start = Duration::ZERO;
    for (name, capacity) in [
        ("5 Mbps", &[(start, 5_000_000)][..]),
        ("2 Mbps", &[(start, 2_000_000)]),
        ("1 Mbps", &[(start, 1_000_000)]),
        // What is supposed at first, and what there is.
        ("4 to 1", &[(start, 4_000_000), (800 * MS, 1_000_000)]),
        ("12.5 to 2", &[(start, FAST), (600 * MS, 2_000_000)]),
    ] {
        ends_sharp(&gpu, name, &[(300 * MS, &page)], capacity, &original);
    }
}

#[test]
#[ignore = "hardware"]
fn a_new_page_gets_sharp_although_the_line_stops() {
    let gpu = Gpu::primary().unwrap();
    let (before, _) = scrolled(&gpu, 0);
    let (page, original) = scrolled(&gpu, 603);
    let changes = [(300 * MS, &before), (5000 * MS, &page)];
    let capacity = [
        (Duration::ZERO, FAST),
        (5100 * MS, 400_000),
        (7600 * MS, FAST),
    ];
    ends_sharp(&gpu, "it stops", &changes, &capacity, &original);
}

#[test]
#[ignore = "hardware"]
fn a_text_gets_sharp_after_a_scroll() {
    let gpu = Gpu::primary().unwrap();
    // 30 changes in one second, once it was sharp.
    let pages: Vec<_> = (0..31).map(|i| scrolled(&gpu, i * 34)).collect();
    let at = |i| 300 * MS + (8000 * MS + 33 * MS * i) * u32::from(i > 0);
    let changes: Vec<_> = (0..).map(at).zip(pages.iter().map(|p| &p.0)).collect();
    let capacity = [(Duration::ZERO, 5_000_000)];
    ends_sharp(&gpu, "scroll", &changes, &capacity, &pages[30].1);
}

#[test]
#[ignore = "hardware"]
fn what_moves_too_much_is_smaller_and_then_gets_sharp_at_full_size() {
    let gpu = Gpu::primary().unwrap();
    // Faster than any encoder can follow.
    let pages: Vec<_> = (0..8).map(|i| scrolled(&gpu, i * 211)).collect();
    let moving = 5000 * MS..8000 * MS;
    let at = |i: u32| moving.start + Duration::from_micros(16_667) * i;
    // It takes two whole images to know, which may be more than 1 s at 1 Mbps.
    for (capacity, smaller, within) in [
        (2_500_000, (1440, 810), 1000 * MS),
        (1_000_000, (960, 540), 2000 * MS),
    ] {
        for kind in KINDS {
            let film = (0..180).map(|i| (at(i), &pages[(i as usize + 1) % 8].0));
            let changes: Vec<_> = [(300 * MS, &pages[0].0)].into_iter().chain(film).collect();
            let capacity = [(Duration::ZERO, capacity)];
            let (sent, opened) = watch_sizes(&gpu, kind, &changes, &capacity);
            let [_, small, back] = &opened[..] else {
                panic!("{opened:?}");
            };
            assert_eq!((small.size, back.size), (smaller, SIZE));
            let sent_since = |opened: &Opened| sent.partition_point(|(at, _)| *at < opened.at);
            let (first_small, first_back) = (sent_since(small), sent_since(back));
            // The line has nothing to carry for that long.
            let (at, before) = &sent[first_small - 1];
            let free_at = *at + time_of(before, capacity[0].1);
            let pause = sent[first_small].0.saturating_sub(free_at);
            let decoder = decoder();
            let likeness = decoder.likeness(
                &shown_last(&decoder, &sent[first_back..]),
                &pages[180 % 8].1,
            );
            println!(
                "{capacity:?}, {kind:?}: smaller after {:.2?}, opened in {:.0?} and {:.0?}, \
                 pause {pause:.0?}; back after {:.2?}; {likeness:.1} dB",
                sent[first_small].0 - moving.start,
                small.took,
                back.took,
                sent[first_back].0 - moving.end,
            );
            assert!(sent[first_small].0 < moving.start + within);
            assert!(pause < 300 * MS && back.took < 300 * MS);
            assert!(back.at < moving.end + 600 * MS);
            assert!(likeness >= 34.0, "{likeness:.1} dB");
        }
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
    // The text is sharp by then.
    for (capacity, sharp_at) in [
        (FAST, 4000 * MS),
        (5_000_000, 9000 * MS),
        (2_500_000, 15_000 * MS),
        (1_000_000, 35_000 * MS),
    ] {
        for kind in KINDS {
            // It blinks once a second, for 10 s, and stays.
            let blinks =
                (0..19).map(|i| (sharp_at + i * 500 * MS, [&with, &without][i as usize % 2]));
            let changes: Vec<_> = [(300 * MS, &without)].into_iter().chain(blinks).collect();
            let sent = watch(&gpu, kind, &changes, &[(Duration::ZERO, capacity)]);
            let blinking = sent.partition_point(|(at, _)| *at < sharp_at);
            let sizes: Vec<_> = sent[blinking..].iter().map(|s| s.1.annex_b.len()).collect();
            let before = sharp_at - sent[blinking - 1].0;
            let decoder = decoder();
            let shown = shown_last(&decoder, &sent);
            let likeness = decoder.likeness(&shown, &original);
            let near = likeness_near(&shown, &original, (900, 518));
            println!(
                "{:.1} Mbps, {kind:?}: {} images for 19 changes, {} KB, largest {} bytes; \
                 {likeness:.1} dB, and {near:.1} dB around it",
                f64::from(capacity) / 1e6,
                sizes.len(),
                sizes.iter().sum::<usize>() / 1000,
                sizes.iter().max().unwrap(),
            );
            assert!(before > 1000 * MS, "it was not sharp: {before:?}");
            assert!((19..=57).contains(&sizes.len()), "{} images", sizes.len());
            assert!(likeness >= 34.0 && near >= 34.0, "not sharp");
        }
    }
}
