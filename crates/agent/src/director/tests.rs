use std::cell::RefCell;
use std::collections::VecDeque;
use std::num::NonZeroU16;
use std::ops::Range;

use futures_util::FutureExt;
use nx_transport::TransportError;

use super::*;
use crate::board::Board;

const MS: Duration = Duration::from_millis(1);
const SMALL: (u32, u32) = (1280, 720);
/// What the encoder takes for each image.
const ENCODING: Duration = Duration::from_millis(8);
/// What it takes until the quality controller hears of a network of 12.5 Mbps.
const TEN_MBPS: u32 = 12_500_000;

/// An image of the fake screen: its number, and how coarse it comes out at first.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Picture {
    id: u32,
    size: (u32, u32),
    /// How many times it has to be repeated until it is sharp. `None` for ever.
    repeats: Option<u32>,
    /// The bytes that those repetitions have to take, besides.
    needs: usize,
    bytes: usize,
    /// It takes them at any size, as with an encoder that uses up the bitrate.
    fills: bool,
    /// How much of the screen it changes.
    part: f64,
}

/// A new screen: the encoder needs a while.
fn screen(id: u32) -> Picture {
    Picture {
        id,
        size: SMALL,
        repeats: Some(60),
        needs: 0,
        bytes: 150_000,
        fills: false,
        part: 1.0,
    }
}

/// A new screen full of text, with what the hardware needs for a real one. How
/// long that is depends on the bitrate.
fn page(id: u32) -> Picture {
    Picture {
        repeats: Some(0),
        needs: 1_600_000,
        ..screen(id)
    }
}

/// Something small on a screen that was already sharp.
fn caret(id: u32) -> Picture {
    Picture {
        repeats: Some(0),
        bytes: 100,
        part: 0.001,
        ..screen(id)
    }
}

fn shape(slot: u8) -> ControlMessage {
    ControlMessage::CursorShape {
        slot,
        w: 1,
        h: 1,
        hot_x: 0,
        hot_y: 0,
        rgba: vec![0; 4],
    }
}

/// One of the largest, of 9 KB.
fn large_shape(slot: u8) -> ControlMessage {
    ControlMessage::CursorShape {
        slot,
        w: 48,
        h: 48,
        hot_x: 0,
        hot_y: 0,
        rgba: vec![0; LARGE_SHAPE],
    }
}

const LARGE_SHAPE: usize = 48 * 48 * 4;

fn position(slot: u8, x: u16) -> ControlMessage {
    ControlMessage::Cursor {
        x,
        y: 0,
        visible: true,
        slot,
        screen_w: NonZeroU16::MIN,
    }
}

enum Event {
    Shows(Picture),
    Points(ControlMessage),
    Protects(bool),
    WantsKeyframe,
    Estimates(u32),
    /// Nothing leaves for so long.
    Stalls(Duration),
}

/// Everything that the loop does, in order.
#[derive(Debug, Clone, PartialEq)]
enum Did {
    /// It heard that an image would leave at once.
    Ready,
    Looked,
    Opened((u32, u32), u32),
    SetBitrate(u32),
    Encoded {
        id: u32,
        again: bool,
        keyframe: bool,
        /// How old the time that it carries is.
        age: Duration,
    },
    /// With so many bytes.
    Sent(usize),
    Told(ControlMessage),
}

/// What takes the messages to the technician, when there is room for them.
#[derive(Default)]
struct Session {
    board: Board,
    /// From when to when there is none.
    full: Vec<Range<Duration>>,
    arrived: Vec<ControlMessage>,
}

impl Session {
    fn pass_on(&mut self, elapsed: Duration) {
        let full = self.full.iter().any(|time| time.contains(&elapsed));
        while let Some(message) = self.board.next().now_or_never().flatten() {
            let way = |message: &ControlMessage| {
                if full {
                    return Err(TransportError::QueueFull);
                }
                self.arrived.push(message.clone());
                Ok(())
            };
            if !self.board.send(message, way) {
                break;
            }
        }
    }
}

/// A screen, an encoder and a line of which the test writes the story.
struct Stage {
    start: Instant,
    now: Instant,
    /// Until when the line works.
    end: Instant,
    events: VecDeque<(Duration, Event)>,
    /// What each image takes to leave, or what the line carries in bits per
    /// second. And when the last one will have left.
    leaving: Duration,
    capacity: Option<u32>,
    free_at: Instant,
    /// What the encoder takes for each image.
    encoding: Duration,
    /// What it takes to have another encoder, and the size of the images of this
    /// one. A smaller image takes fewer bytes.
    opening: Duration,
    size: (u32, u32),
    /// It is another one, and its first image is of the whole screen.
    starts: bool,
    stalled_until: Instant,
    keyframe: bool,
    bandwidth: Option<u32>,
    bitrate: u32,
    /// The bytes of each repeated image, if not its share of the bitrate.
    repetition: Option<usize>,
    relayed: bool,
    hardware: bool,
    /// How many of the next images the encoder skips.
    skips: u32,
    /// When it skips twelve.
    skips_at: Option<Duration>,
    /// After a large image it saves on so many of the next ones, as the hardware
    /// at times. And on how many it still has to.
    saves: u32,
    saving: u32,
    /// Once they are smaller, each image takes what there is for one of 60 per
    /// second, as those of the hardware when they are cheap for it.
    fits: bool,
    /// Which image fails, counting them all.
    fails_at: Option<usize>,
    /// The image being repeated, how many times are left, and the bytes.
    current: Option<(u32, Option<u32>, usize)>,
    /// If the test looks at what arrives.
    session: Option<Session>,
    log: Vec<(Duration, Did)>,
}

struct Set(RefCell<Stage>);
/// The same one, for the side that captures and encodes.
struct Crew<'a>(&'a Set);

impl Stage {
    fn did(&mut self, did: Did) {
        assert!(self.log.len() < 500_000, "it never stops");
        self.log.push((self.now - self.start, did));
    }

    /// What happens without anybody looking.
    fn pass(&mut self, time: Duration) {
        self.now += time;
        let elapsed = self.now - self.start;
        self.events.retain(|(at, event)| {
            match event {
                Event::WantsKeyframe if *at <= elapsed => self.keyframe = true,
                Event::Estimates(bps) if *at <= elapsed => self.bandwidth = Some(*bps),
                Event::Stalls(time) if *at <= elapsed => {
                    self.stalled_until = self.start + *at + *time;
                }
                _ => return true,
            }
            false
        });
        if let Some(session) = &mut self.session {
            session.pass_on(elapsed);
        }
    }
}

impl Line for Set {
    fn wait_ready(&self) -> bool {
        let mut stage = self.0.borrow_mut();
        let ready_at = stage.free_at.max(stage.stalled_until).min(stage.end);
        let wait = ready_at.saturating_duration_since(stage.now);
        stage.pass(wait);
        let ready = stage.now < stage.end;
        if ready {
            stage.did(Did::Ready);
        }
        ready
    }

    fn send(&self, frame: EncodedFrame) {
        let mut stage = self.0.borrow_mut();
        assert!(!frame.annex_b.is_empty());
        assert!(stage.free_at <= stage.now, "another image is waiting");
        let bits = frame.annex_b.len() as f64 * 8.0;
        let takes = |bps| Duration::from_secs_f64(bits / f64::from(bps));
        stage.free_at = stage.now + stage.capacity.map_or(stage.leaving, takes);
        stage.did(Did::Sent(frame.annex_b.len()));
    }

    fn tell(&self, message: ControlMessage) -> Option<ControlMessage> {
        let mut stage = self.0.borrow_mut();
        stage.did(Did::Told(message.clone()));
        stage.session.as_ref()?.board.put(message)
    }

    fn keyframe_wanted(&self) -> bool {
        self.0.borrow().keyframe
    }

    fn take_keyframe_request(&self) -> bool {
        std::mem::take(&mut self.0.borrow_mut().keyframe)
    }

    fn take_bandwidth(&self) -> Option<u32> {
        self.0.borrow_mut().bandwidth.take()
    }

    fn relayed(&self) -> bool {
        self.0.borrow().relayed
    }
}

impl Works for Crew<'_> {
    type Image = (Picture, Instant);

    fn now(&self) -> Instant {
        self.0.0.borrow().now
    }

    fn look(&mut self, patience: Duration) -> Result<Sight<Self::Image>, MediaError> {
        let mut stage = self.0.0.borrow_mut();
        stage.did(Did::Looked);
        // Looking takes some time, even if there is something.
        stage.pass(Duration::from_micros(10));
        let until = stage.now + patience;
        let is_seen = |event: &Event| {
            matches!(
                event,
                Event::Shows(_) | Event::Points(_) | Event::Protects(_)
            )
        };
        let next = stage.events.iter().position(|(_, event)| is_seen(event));
        let at = next.map(|i| stage.start + stage.events[i].0);
        let wait = at.unwrap_or(until).min(until);
        let wait = wait.saturating_duration_since(stage.now);
        stage.pass(wait);
        if at.is_none_or(|at| at > stage.now) {
            return Ok(Sight::Nothing);
        }
        // Of several images, Windows gives the last one, and of positions too. It
        // tells what has changed since the one that it gave before.
        let now = stage.now;
        let elapsed = now - stage.start;
        let is_position = |event: Option<&(Duration, Event)>| {
            event.is_some_and(|(at, event)| {
                let position = matches!(event, Event::Points(ControlMessage::Cursor { .. }));
                *at <= elapsed && position
            })
        };
        while is_position(stage.events.front()) && is_position(stage.events.get(1)) {
            stage.events.pop_front();
        }
        let is_image =
            |(at, event): &(Duration, Event)| *at <= elapsed && matches!(event, Event::Shows(_));
        let last = stage.events.iter().rposition(is_image);
        let parts = stage.events.iter().filter(|event| is_image(event));
        let parts = parts.filter_map(|(_, event)| match event {
            Event::Shows(picture) => Some(picture.part),
            _ => None,
        });
        let part = parts.fold(0.0, f64::max);
        let mut i = 0;
        stage.events.retain(|event| {
            i += 1;
            !is_image(event) || Some(i - 1) == last
        });
        let next = stage.events.iter().position(|(_, event)| is_seen(event));
        Ok(match stage.events.remove(next.unwrap()).unwrap().1 {
            Event::Shows(picture) => Sight::Image((Picture { part, ..picture }, now)),
            Event::Points(message) => Sight::Pointer(message),
            Event::Protects(protected) => Sight::Protected(protected),
            _ => unreachable!(),
        })
    }

    fn changed(&self, image: &Self::Image) -> f64 {
        image.0.part
    }

    fn size(&self, image: &Self::Image, scale: f64) -> (u32, u32) {
        let scaled = |side: u32| (f64::from(side) * scale) as u32;
        (scaled(image.0.size.0), scaled(image.0.size.1))
    }

    fn open(&mut self, size: (u32, u32), bitrate_bps: u32) -> Result<(), MediaError> {
        let mut stage = self.0.0.borrow_mut();
        stage.did(Did::Opened(size, bitrate_bps));
        let opening = stage.opening;
        stage.pass(opening);
        stage.starts = stage.log.iter().any(|(_, did)| is_image(did));
        stage.size = size;
        stage.bitrate = bitrate_bps;
        // It knows nothing of what the one before did.
        stage.current = None;
        Ok(())
    }

    fn set_bitrate(&mut self, bps: u32) -> Result<(), MediaError> {
        let mut stage = self.0.0.borrow_mut();
        stage.did(Did::SetBitrate(bps));
        stage.bitrate = bps;
        Ok(())
    }

    fn encode(
        &mut self,
        (picture, captured_at): &mut Self::Image,
        again: Option<Instant>,
        keyframe: bool,
    ) -> Result<Option<Encoded>, MediaError> {
        let mut stage = self.0.0.borrow_mut();
        *captured_at = again.unwrap_or(*captured_at);
        let did = Did::Encoded {
            id: picture.id,
            again: again.is_some(),
            keyframe,
            age: stage.now - *captured_at,
        };
        stage.did(did);
        if let Some(nth) = stage.fails_at {
            let count = stage.log.iter().filter(|(_, did)| is_image(did)).count();
            if count == nth {
                return Err(MediaError::EncoderStalled);
            }
        }
        let encoding = stage.encoding;
        stage.pass(encoding);
        let elapsed = stage.now - stage.start;
        if stage.skips_at.take_if(|at| *at <= elapsed).is_some() {
            stage.skips = 12;
        }
        if stage.skips > 0 {
            stage.skips -= 1;
            return Ok(None);
        }
        let same = stage
            .current
            .filter(|(id, ..)| *id == picture.id && !keyframe);
        let area = |(w, h): (u32, u32)| f64::from(w * h);
        let scale = area(stage.size) / area(picture.size);
        let takes = if picture.fills { 1.0 } else { scale };
        let mut bytes = (picture.bytes as f64 * takes) as usize;
        if std::mem::take(&mut stage.starts) {
            bytes = bytes.max((50_000.0 * scale) as usize);
        }
        let picture = Picture { bytes, ..*picture };
        let share = stage.bitrate as usize / 8 / 60;
        let repetition = stage.repetition.unwrap_or(share);
        let (bytes, left, needs) = match same {
            Some((_, left, needs)) => (
                repetition,
                left.map(|left| left.saturating_sub(1)),
                needs.saturating_sub(repetition),
            ),
            None if keyframe => (picture.bytes, screen(0).repeats, 0),
            None => (picture.bytes, picture.repeats, picture.needs),
        };
        let bytes = match () {
            () if stage.saving > 0 => bytes.min(1_500),
            () if stage.fits && scale < 1.0 => bytes.min(share),
            () => bytes,
        };
        stage.saving = match bytes > 10_000 {
            true => stage.saves,
            false => stage.saving.saturating_sub(1),
        };
        stage.current = Some((picture.id, left, needs));
        Ok(Some(Encoded {
            frame: EncodedFrame {
                annex_b: vec![0; bytes],
                keyframe,
                captured_at: *captured_at,
            },
            sharp: left == Some(0) && needs == 0,
        }))
    }

    fn is_hardware(&self) -> bool {
        self.0.0.borrow().hardware
    }
}

fn is_image(did: &Did) -> bool {
    matches!(did, Did::Encoded { .. })
}

fn stage(events: impl IntoIterator<Item = (Duration, Event)>) -> Stage {
    let start = Instant::now();
    let mut events: Vec<_> = events.into_iter().collect();
    events.sort_by_key(|(at, _)| *at);
    Stage {
        start,
        now: start,
        end: start + 10 * SECOND,
        events: events.into(),
        leaving: 5 * MS,
        capacity: None,
        free_at: start,
        encoding: ENCODING,
        opening: Duration::ZERO,
        size: SMALL,
        starts: false,
        stalled_until: start,
        keyframe: false,
        bandwidth: None,
        bitrate: 0,
        repetition: None,
        relayed: false,
        hardware: true,
        skips: 0,
        skips_at: None,
        saves: 0,
        saving: 0,
        fits: false,
        fails_at: None,
        current: None,
        session: None,
        log: Vec::new(),
    }
}

/// What happened, and how it ended.
struct Story {
    log: Vec<(Duration, Did)>,
    arrived: Vec<ControlMessage>,
    result: Result<(), MediaError>,
}

impl Stage {
    fn play(self) -> Story {
        let set = Set(RefCell::new(self));
        let result = show(&set, &mut Crew(&set), SMALL);
        let stage = set.0.into_inner();
        Story {
            log: stage.log,
            arrived: stage.session.unwrap_or_default().arrived,
            result,
        }
    }
}

impl Story {
    /// When each image was encoded, its number and whether it was repeated.
    fn images(&self) -> Vec<(Duration, u32, bool)> {
        let image = |(at, did): &(Duration, Did)| match did {
            Did::Encoded { id, again, .. } => Some((*at, *id, *again)),
            _ => None,
        };
        self.log.iter().filter_map(image).collect()
    }

    /// The bytes of the repeated images that left.
    fn repeated(&self) -> usize {
        let mut repeated = false;
        let mut bytes = 0;
        for (_, did) in &self.log {
            match did {
                Did::Encoded { again, .. } => repeated = *again,
                Did::Sent(size) if repeated => bytes += size,
                _ => {}
            }
        }
        bytes
    }

    fn told(&self) -> Vec<(Duration, ControlMessage)> {
        let told = |(at, did): &(Duration, Did)| match did {
            Did::Told(message) => Some((*at, message.clone())),
            _ => None,
        };
        self.log.iter().filter_map(told).collect()
    }

    /// Except the statistics.
    fn news(&self) -> Vec<ControlMessage> {
        let told = self.told().into_iter().map(|(_, message)| message);
        told.filter(|m| !matches!(m, ControlMessage::Stats { .. }))
            .collect()
    }

    /// The positions, and when each one was told.
    fn positions(&self) -> Vec<(Duration, u16)> {
        let position = |(at, message)| match message {
            ControlMessage::Cursor { x, .. } => Some((at, x)),
            _ => None,
        };
        self.told().into_iter().filter_map(position).collect()
    }

    fn count(&self, from: Duration, wanted: fn(&Did) -> bool) -> usize {
        let is_it = |(at, did): &&(Duration, Did)| *at >= from && wanted(did);
        self.log.iter().filter(is_it).count()
    }
}

/// 60 different images per second.
fn film(from: Duration, images: u32) -> impl Iterator<Item = (Duration, Event)> {
    (0..images).map(move |i| (from + IMAGE_TIME * i, Event::Shows(screen(1_000 + i))))
}

fn moves(from: Duration, count: u16) -> impl Iterator<Item = (Duration, Event)> {
    (0..count).map(move |x| (from + MS * u32::from(x), Event::Points(position(1, x))))
}

// --- Images ----------------------------------------------------------------

#[test]
fn there_is_one_image_for_each_time_that_the_line_is_ready() {
    let mut stage = stage(film(MS, 300));
    stage.leaving = 40 * MS;
    let story = stage.play();
    let mut ready = false;
    for (at, did) in &story.log {
        match did {
            Did::Ready => ready = true,
            // `send` also checks that no other one is waiting.
            did if is_image(did) => assert!(std::mem::take(&mut ready), "at {at:?}"),
            _ => {}
        }
    }
    let images = story.images();
    assert!(images.len() > 90, "{}", images.len());
}

#[test]
fn nothing_is_captured_nor_told_before_the_line_is_ready() {
    let mut stage = stage([(MS, Event::Shows(screen(1)))]);
    stage.free_at += 3 * SECOND;
    let story = stage.play();
    let before: Vec<_> = story
        .log
        .iter()
        .take_while(|(at, _)| *at < 3 * SECOND)
        .collect();
    assert!(
        matches!(before[..], [(_, Did::Opened(SMALL, _))]),
        "{before:?}"
    );
}

#[test]
fn a_new_image_keeps_its_time_and_a_repeated_one_has_that_of_now() {
    let story = stage([(MS, Event::Shows(screen(1)))]).play();
    let mut repeated = 0;
    for (_, did) in &story.log {
        if let Did::Encoded { again, age, .. } = did {
            assert!(*age < MS, "{age:?}");
            repeated += usize::from(*again);
        }
    }
    assert!(repeated > 10);
}

#[test]
fn a_keyframe_is_given_on_a_still_screen() {
    let at = 5 * SECOND;
    let story = stage([(MS, Event::Shows(screen(1))), (at, Event::WantsKeyframe)]).play();
    let keyframes: Vec<_> = story
        .log
        .iter()
        .filter(|(_, did)| matches!(did, Did::Encoded { keyframe: true, .. }))
        .collect();
    let [(given_at, did)] = keyframes[..] else {
        panic!("{keyframes:?}")
    };
    assert!(*given_at - at < 60 * MS, "{given_at:?}");
    assert!(matches!(
        did,
        Did::Encoded {
            id: 1,
            again: true,
            ..
        }
    ));
    // It is as coarse as any other keyframe, and gets sharp too.
    let after = story
        .images()
        .iter()
        .filter(|(when, ..)| *when > at)
        .count();
    assert_eq!(after, 61);
}

#[test]
fn a_still_screen_gets_sharp_and_then_nothing_else_is_done() {
    let story = stage([(MS, Event::Shows(screen(1)))]).play();
    let images = story.images();
    assert_eq!(images.len(), 61);
    let last = images[60].0;
    assert!(last < 1_200 * MS, "{last:?}");
    // One image, and the same one again until it is sharp.
    let mut again = images.iter().map(|(_, id, again)| (*id, *again));
    assert_eq!(again.next(), Some((1, false)));
    assert!(again.all(|image| image == (1, true)));
    // Then it only looks for changes, 20 times per second, and not all the time.
    let looks = story.count(2 * SECOND, |did| *did == Did::Looked);
    assert!((150..200).contains(&looks), "{looks} looks in 8 s");
    assert_eq!(story.result, Ok(()));
}

/// What happens to the line while a page gets sharp.
fn troubles() -> [(&'static str, Vec<(Duration, Event)>); 5] {
    let estimates = |ms, bps| (ms * MS, Event::Estimates(bps));
    [
        ("nothing", vec![]),
        ("it was slower", vec![estimates(800, 1_000_000)]),
        (
            "it falls",
            vec![estimates(1, TEN_MBPS), estimates(600, 2_000_000)],
        ),
        (
            "it falls for a while",
            vec![
                estimates(1, TEN_MBPS),
                estimates(100, 400_000),
                estimates(2_600, TEN_MBPS),
            ],
        ),
        (
            "it stalls",
            vec![
                estimates(1, TEN_MBPS),
                (300 * MS, Event::Stalls(20 * SECOND)),
            ],
        ),
    ]
}

#[test]
fn a_page_gets_sharp_whatever_happens_to_the_line() {
    for (what, mut events) in troubles() {
        events.push((MS, Event::Shows(page(1))));
        let mut stage = stage(events);
        stage.end = stage.start + 90 * SECOND;
        let story = stage.play();
        let bytes = story.repeated();
        // The last one may be larger than what was missing.
        let enough = page(1).needs..page(1).needs + 22_000;
        assert!(enough.contains(&bytes), "{what}: {bytes} bytes");
    }
}

#[test]
fn repeating_has_a_limit_with_an_encoder_that_never_says_sharp() {
    const MOST: usize = ENOUGH_BITS as usize / 8;
    // The first bytes of the image, and those of all its repetitions.
    for (first, most) in [
        (100, 3_000),
        (30_000, 900_000),
        (150_000, MOST),
        (30_000_000, MOST),
    ] {
        for (what, mut events) in troubles() {
            let endless = Picture {
                repeats: None,
                bytes: first,
                ..screen(1)
            };
            events.push((2 * MS, Event::Shows(endless)));
            let mut stage = stage(events);
            stage.end = stage.start + 200 * SECOND;
            let bytes = stage.play().repeated();
            assert!(
                (most..most + 22_000).contains(&bytes),
                "{what}, {first} bytes: {bytes} more"
            );
        }
    }
}

#[test]
fn many_large_changes_are_repeated_as_much_as_one() {
    let endless = |i| Picture {
        repeats: None,
        ..screen(i)
    };
    let changes = (0..60).map(|i| (16 * MS * i, Event::Shows(endless(i))));
    let mut stage = stage(changes);
    stage.end = stage.start + 60 * SECOND;
    let bytes = stage.play().repeated();
    assert!((2_500_000..2_510_000).contains(&bytes), "{bytes} bytes");
}

#[test]
fn a_small_change_has_little_time_also_after_a_large_one() {
    let blink = Picture {
        repeats: None,
        ..caret(2)
    };
    let events = [
        (MS, Event::Shows(screen(1))),
        (4 * SECOND, Event::Shows(blink)),
    ];
    let mut stage = stage(events);
    // It never says that it is sharp, and gives nothing.
    stage.repetition = Some(18);
    let last = stage.play().images().last().unwrap().0;
    assert!(last < 4_500 * MS, "{last:?}");
}

#[test]
fn repeating_has_a_limit_with_an_encoder_that_gives_nothing() {
    // The bytes of the image, and until when it may be repeated.
    for (bytes, limit) in [
        (100, SECOND),
        (15_000, 55 * SECOND),
        (30_000_000, 301 * SECOND),
    ] {
        let endless = Picture {
            repeats: None,
            bytes,
            ..screen(1)
        };
        let mut stage = stage([(MS, Event::Shows(endless))]);
        stage.repetition = Some(18);
        stage.end = stage.start + 400 * SECOND;
        let images = stage.play().images();
        let last = images.last().unwrap().0;
        assert!(images.len() > 1 && last < limit, "{bytes}: {last:?}");
    }
}

#[test]
fn repeating_has_a_limit_with_a_line_that_gives_almost_nothing() {
    let mut stage = stage([(MS, Event::Shows(page(1)))]);
    stage.leaving = 5 * SECOND;
    stage.end = stage.start + 1_000 * SECOND;
    let last = stage.play().images().last().unwrap().0;
    let limit = LONGEST_REPEATING..LONGEST_REPEATING + 6 * SECOND;
    assert!(limit.contains(&last), "{last:?}");
}

#[test]
fn a_small_change_does_not_leave_a_page_blurred() {
    // A caret while the page is still coarse.
    let blink = |i| Picture {
        needs: page(1).needs - 100_000 * i as usize,
        ..caret(10 + i)
    };
    let blinks = (1..=4).map(|i| (200 * MS * i, Event::Shows(blink(i))));
    let story = stage(blinks.chain([(MS, Event::Shows(page(1)))])).play();
    let after = page(1).needs - 400_000;
    assert!(story.repeated() > after, "{} bytes", story.repeated());
}

#[test]
fn what_a_scroll_leaves_gets_sharp() {
    // The bitrate does not let any of its images be large.
    let scrolled = |i| Picture {
        bytes: 10_000,
        ..page(10 + i)
    };
    let events = (0..30).map(|i| (4 * SECOND + 33 * MS * i, Event::Shows(scrolled(i))));
    let events = events.chain([(MS, Event::Shows(screen(1)))]);
    let story = stage(events).play();
    let sharp = story.count(5 * SECOND, |did| {
        matches!(did, Did::Encoded { again: true, .. })
    });
    let share = 3_200_000 / 8 / 60;
    assert_eq!(sharp, page(1).needs.div_ceil(share));
}

#[test]
fn a_change_goes_before_what_was_being_repeated() {
    for at in (100..160).map(|ms| ms * MS) {
        let story = stage([(MS, Event::Shows(screen(1))), (at, Event::Shows(screen(2)))]).play();
        let images = story.images();
        let first = images.iter().position(|(_, id, _)| *id == 2).unwrap();
        assert!(images[..first].iter().all(|(_, id, _)| *id == 1));
        assert!(images[first..].iter().all(|(_, id, _)| *id == 2));
        // The one being encoded and what it takes to leave.
        let late = images[first].0 - at;
        assert!(late <= ENCODING + 6 * MS, "{late:?}");
        assert!(!images[first].2);
        // It gets sharp as if there had been nothing before.
        assert_eq!(images.len() - first, 61);
    }
}

#[test]
fn the_pointer_does_not_let_an_old_image_go_first() {
    // Windows gives the pointer before the image that changed with it.
    for at in (100..160).map(|ms| ms * MS) {
        let mut stage = stage([
            (MS, Event::Shows(screen(1))),
            (at, Event::Points(shape(2))),
            (at, Event::Points(position(2, 7))),
            (at, Event::Shows(screen(2))),
        ]);
        // So that it is always time to repeat the old one.
        stage.leaving = 12 * MS;
        let story = stage.play();
        let images = story.images();
        let first = images.iter().position(|(_, id, _)| *id == 2).unwrap();
        let old = images[..first]
            .iter()
            .filter(|(when, ..)| *when > at)
            .count();
        assert_eq!(old, 0);
    }
}

#[test]
fn a_screen_in_motion_is_not_repeated() {
    // 26 changes per second, none of them sharp.
    let events = (0..100).map(|i| (38 * MS * i, Event::Shows(screen(i))));
    let images = stage(events).play().images();
    assert!(images[..100].iter().all(|(_, _, again)| !again));
    assert_eq!(images.len(), 100 + 60);
}

#[test]
fn small_changes_that_never_end_are_repeated_little() {
    // With an encoder that never says sharp, and so for as long as it may.
    let typed = |i| Picture {
        repeats: None,
        bytes: 1_000,
        ..caret(i)
    };
    let events = (0..60).map(|i| (100 * MS * i, Event::Shows(typed(i))));
    let mut stage = stage(events);
    stage.end = stage.start + 60 * SECOND;
    // 30 KB for each one, and the image that goes past it.
    let bytes = stage.play().repeated();
    assert!((1_800_000..1_810_000).contains(&bytes), "{bytes} bytes");
}

#[test]
fn a_caret_does_not_cost_a_series_of_images() {
    for repeats in [Some(0), Some(1), None] {
        let blink = |i| Picture {
            repeats,
            ..caret(100 + i)
        };
        let blinks = (0..10).map(|i| (4 * SECOND + 500 * MS * i, Event::Shows(blink(i))));
        let mut events = vec![(MS, Event::Shows(screen(1)))];
        events.extend(blinks);
        let story = stage(events).play();
        let after = story.count(4 * SECOND, is_image);
        // It may be sharp at once, or need to be repeated once to know.
        let expected = if repeats == Some(0) { 10 } else { 20 };
        assert_eq!(after, expected, "{repeats:?}");
    }
}

#[test]
fn an_image_that_the_encoder_skips_is_not_lost() {
    for skips in [1, 5] {
        let mut stage = stage([(MS, Event::Shows(caret(1)))]);
        stage.skips = skips;
        let story = stage.play();
        assert_eq!(story.images().len() as u32, skips + 1);
        assert_eq!(story.count(MS, |did| matches!(did, Did::Sent(_))), 1);
    }
    // It gets as sharp as if it had not been skipped.
    let picture = Picture {
        repeats: Some(100),
        ..screen(1)
    };
    let mut large = stage([(MS, Event::Shows(picture))]);
    large.skips = 1;
    assert_eq!(large.play().images().len(), 102);
    // But not for ever.
    let mut stage = stage([(MS, Event::Shows(screen(1)))]);
    stage.skips = u32::MAX;
    let images = stage.play().images();
    assert!(images.last().unwrap().0 < 1_100 * MS, "it goes on for ever");
}

#[test]
fn a_pointer_that_always_has_news_does_not_hold_the_images() {
    let news = (0..10_000).map(|i| (2 * MS + MS / 100 * i, Event::Points(shape(i as u8))));
    let events = [
        (MS, Event::Shows(caret(1))),
        (10 * MS, Event::WantsKeyframe),
    ];
    let images = stage(news.chain(events)).play().images();
    assert!(images[1].0 < 30 * MS, "{:?}", images[1].0);
}

#[test]
fn a_mouse_that_never_stops_does_not_hold_the_images() {
    let events = [
        (MS, Event::Shows(screen(1))),
        (5 * SECOND, Event::WantsKeyframe),
    ];
    let story = stage(moves(2 * MS, 9_000).chain(events)).play();
    let sharp = story
        .images()
        .iter()
        .filter(|(at, ..)| *at < 5 * SECOND)
        .count();
    assert_eq!(sharp, 61);
    let keyframe = story.images()[61].0;
    assert!(keyframe - 5 * SECOND < 60 * MS, "{keyframe:?}");
}

// --- Size and bitrate --------------------------------------------------------

#[test]
fn another_size_needs_another_encoder() {
    let large = Picture {
        size: (1920, 1080),
        ..screen(2)
    };
    let events = [
        (MS, Event::Shows(screen(1))),
        (500 * MS, Event::Estimates(TEN_MBPS)),
        (500 * MS, Event::Shows(large)),
        (5 * SECOND, Event::Shows(caret(3))),
    ];
    let story = stage(events).play();
    let is_opened = |(_, did): &&(Duration, Did)| matches!(did, Did::Opened(..));
    let opened: Vec<_> = story.log.iter().filter(is_opened).map(|o| &o.1).collect();
    // With the bitrate of that moment. The last image goes back.
    let [first, second, third] = [
        (SMALL, 3_200_000),
        ((1920, 1080), 10_000_000),
        (SMALL, 10_000_000),
    ];
    let expected = [first, second, third].map(|(size, bitrate)| Did::Opened(size, bitrate));
    assert_eq!(opened, expected.iter().collect::<Vec<_>>());
    // Each one right before the first image of its size.
    for id in [2, 3] {
        let at = |(_, did): &(Duration, Did)| matches!(did, Did::Encoded { id: i, .. } if *i == id);
        let first = story.log.iter().position(at).unwrap();
        assert!(matches!(story.log[first - 1].1, Did::Opened(..)));
    }
}

#[test]
fn the_bitrate_changes_before_the_next_image() {
    let events = [
        (MS, Event::Shows(screen(1))),
        (300 * MS, Event::Estimates(TEN_MBPS)),
        // Too small a change to be worth it.
        (400 * MS, Event::Estimates(TEN_MBPS + 100_000)),
        (500 * MS, Event::Estimates(1_250_000)),
        // With nothing to encode it waits.
        (5 * SECOND, Event::Estimates(2_500_000)),
        (6 * SECOND, Event::Shows(caret(2))),
    ];
    let story = stage(events).play();
    let is_set = |(_, did): &&(Duration, Did)| matches!(did, Did::SetBitrate(_));
    let set: Vec<_> = story.log.iter().filter(is_set).collect();
    let expected = [
        (300 * MS, 10_000_000),
        (500 * MS, 1_000_000),
        (6 * SECOND, 2_000_000),
    ];
    assert_eq!(set.len(), expected.len(), "{set:?}");
    for ((at, did), (wanted_at, bps)) in set.into_iter().zip(expected) {
        assert_eq!(*did, Did::SetBitrate(bps));
        assert!(*at >= wanted_at && *at - wanted_at < 30 * MS, "{at:?}");
        let next = story.log.iter().position(|(_, d)| d == did).unwrap() + 1;
        assert!(is_image(&story.log[next].1), "{:?}", story.log[next]);
    }
}

/// Whatever the estimate, on monitors of 60 and 144 and with a film of 24.
#[test]
fn what_fits_has_all_its_images_on_any_network() {
    for estimate in [TEN_MBPS, 4_000_000, 1_000_000] {
        for per_second in [60, 144, 24] {
            let film = changes(MS..9 * SECOND, per_second, |id| Picture {
                bytes: 400,
                ..caret(id)
            });
            let count = 9 * per_second as usize;
            let mut stage = stage(film.chain([(MS, Event::Estimates(estimate))]));
            stage.leaving = MS;
            stage.encoding = 3 * MS;
            let images = stage.play().images();
            let shown = images.iter().filter(|(.., again)| !again).count();
            assert!(
                shown.abs_diff(count) <= 1,
                "{shown} of {count} at {estimate}"
            );
        }
    }
}

// --- Size --------------------------------------------------------------------

/// A page that goes by, with what the hardware needs for each image of a real one
/// at full size.
fn scrolled(id: u32) -> Picture {
    Picture {
        bytes: 50_000,
        ..page(id)
    }
}

fn letter(id: u32) -> Picture {
    Picture {
        bytes: 3_000,
        part: 0.001,
        ..screen(id)
    }
}

/// All of it is new, but there is nearly nothing to encode.
fn empty_screen(id: u32) -> Picture {
    Picture {
        part: 1.0,
        ..caret(id)
    }
}

/// An image of a film in a part of a page, that takes so long to leave at that
/// line. Encoders use up the bitrate, so it is no less if it is smaller.
fn film_in_a_page(bps: u32, takes: Duration, part: f64) -> impl Fn(u32) -> Picture + Copy {
    let bits = f64::from(bps) * 0.85 * takes.as_secs_f64();
    move |id| Picture {
        bytes: (bits / 8.0) as usize,
        fills: true,
        part,
        ..page(id)
    }
}

const SCALED: [(u32, (u32, u32)); 2] = [(2_500_000, (960, 540)), (1_000_000, (640, 360))];

/// Changes from one moment to another, so many per second.
fn changes(
    time: Range<Duration>,
    per_second: u32,
    picture: impl Fn(u32) -> Picture,
) -> impl Iterator<Item = (Duration, Event)> {
    let first = time.start.as_millis() as u32;
    let at = move |i| time.start + SECOND / per_second * i;
    let times = (0..).map(at).take_while(move |at| *at < time.end);
    (first..)
        .zip(times)
        .map(move |(id, at)| (at, Event::Shows(picture(id))))
}

/// With a line like this one, which is known from the start.
fn on_a_line(bps: u32, events: impl IntoIterator<Item = (Duration, Event)>) -> Stage {
    let known = [
        (MS, Event::Estimates(bps)),
        (2 * MS, Event::Shows(caret(0))),
    ];
    let mut stage = stage(known.into_iter().chain(events));
    // As the transport does: 85 % of it is for the images.
    stage.capacity = Some(bps / 100 * 85);
    stage.opening = 240 * MS;
    stage
}

impl Story {
    /// The changes of size, after the first one.
    fn resized(&self) -> Vec<(Duration, (u32, u32))> {
        let opened = self.log.iter().filter_map(|(at, did)| match did {
            Did::Opened(size, _) => Some((*at, *size)),
            _ => None,
        });
        opened.skip(1).collect()
    }
}

#[test]
fn what_moves_too_much_for_the_line_is_smaller_until_it_stops() {
    let scroll = SECOND..5 * SECOND;
    for (bps, smaller) in SCALED {
        // Monitors, and films of 24 and 30 images per second.
        for per_second in [60, 144, 24, 30] {
            let moving = changes(scroll.clone(), per_second, scrolled);
            // With the mouse, which moves all the time.
            let story = on_a_line(bps, moving.chain(moves(SECOND, 4_000))).play();
            let [(small_at, small), (back_at, back)] = story.resized()[..] else {
                panic!("{:?}", story.resized());
            };
            assert_eq!((small, back), (smaller, SMALL));
            let images = story.images();
            let next = images.iter().find(|(at, ..)| *at > small_at).unwrap().0;
            assert!(next < scroll.start + SECOND, "{next:?} at {bps}");
            assert!(back_at > scroll.end + 200 * MS, "{back_at:?} at {bps}");
            assert!(back_at < scroll.end + 500 * MS, "{back_at:?} at {bps}");
            // From there on, it gets as sharp as always.
            let (_, last, again) = images.last().unwrap();
            assert!(*again && *last > 0);
        }
    }
}

/// An encoder does not manage to make all the images of a movement as large.
#[test]
fn a_movement_of_uneven_images_is_as_much_a_movement() {
    for (bps, smaller) in SCALED {
        let scroll = changes(SECOND..5 * SECOND, 60, |id| Picture {
            bytes: 90_000 - 10_000 * (id % 5) as usize,
            ..scrolled(id)
        });
        let resized = on_a_line(bps, scroll).play().resized();
        let (at, size) = resized[0];
        assert_eq!((resized.len(), size), (2, smaller), "{resized:?}");
        assert!(at < 2_300 * MS, "{at:?} at {bps}");
    }
}

/// By hardware, the one after the first may take much less than the rest.
#[test]
fn an_image_that_takes_less_does_not_begin_a_movement_again() {
    for (bps, within) in [(2_500_000, 1_600 * MS), (1_000_000, 1_900 * MS)] {
        let takes = Duration::from_secs_f64(50_000.0 * 8.0 / (f64::from(bps) * 0.85));
        let second = SECOND + takes / 2..SECOND + takes + 30 * MS;
        let less = |id| Picture {
            bytes: 21_000,
            ..scrolled(id)
        };
        let scroll = changes(SECOND..second.start, 60, scrolled)
            .chain(changes(second.clone(), 60, less))
            .chain(changes(second.end..5 * SECOND, 60, scrolled));
        let resized = on_a_line(bps, scroll).play().resized();
        assert_eq!(resized.len(), 2, "{resized:?}");
        assert!(resized[0].0 < within, "{resized:?} at {bps}");
    }
}

#[test]
fn images_that_are_skipped_or_take_little_do_not_end_a_movement() {
    let uneven = |id: u32| match id % 3 {
        0 => empty_screen(id),
        _ => scrolled(id),
    };
    for (bps, smaller) in SCALED {
        let of =
            |picture: fn(u32) -> Picture| on_a_line(bps, changes(SECOND..8 * SECOND, 60, picture));
        // Many in a row, as after one that took too much.
        let mut skips = of(scrolled);
        skips.skips_at = Some(4 * SECOND);
        let mut saves = of(scrolled);
        saves.saves = 1;
        let mut fits = of(scrolled);
        fits.fits = true;
        // The end of a chapter goes by.
        let blank = 4 * SECOND..4_150 * MS;
        let blank = changes(SECOND..blank.start, 60, scrolled)
            .chain(changes(blank.clone(), 60, empty_screen))
            .chain(changes(blank.end..8 * SECOND, 60, scrolled));
        for (name, stage) in [
            ("blank", on_a_line(bps, blank)),
            ("uneven", of(uneven)),
            ("skips", skips),
            ("saves", saves),
            ("fits", fits),
        ] {
            let story = stage.play();
            let [(small_at, small), (back_at, back)] = story.resized()[..] else {
                panic!("{:?}, {name} at {bps}", story.resized());
            };
            assert_eq!((small, back), (smaller, SMALL), "{name} at {bps}");
            assert!(small_at < 2 * SECOND, "{small_at:?}, {name} at {bps}");
            assert!(back_at > 8 * SECOND, "{back_at:?}, {name} at {bps}");
        }
        // To get smaller, not even two in a row matter.
        let mut saves = of(scrolled);
        saves.saves = 2;
        let resized = saves.play().resized();
        assert!(resized[0].0 < 2 * SECOND, "{resized:?} at {bps}");
    }
}

#[test]
fn a_movement_that_ends_sharp_goes_back_to_full_size_and_gets_sharp_there() {
    let simple = |id| Picture {
        repeats: Some(3),
        needs: 0,
        ..scrolled(id)
    };
    for (bps, _) in SCALED {
        let story = on_a_line(bps, changes(SECOND..5 * SECOND, 60, simple)).play();
        let resized = story.resized();
        let back_at = resized.last().unwrap().0;
        assert_eq!(resized.len(), 2);
        assert!(back_at < 5_500 * MS, "{back_at:?} at {bps}");
        // The whole of it, and what it needs.
        assert_eq!(story.count(back_at, is_image), 4, "at {bps}");
    }
}

#[test]
fn a_long_movement_keeps_its_size_and_does_not_hold_the_next_one() {
    let long = changes(SECOND..14 * SECOND, 60, scrolled);
    let next = changes(16 * SECOND..18 * SECOND, 60, scrolled);
    // There is a little more, but it does not change in the middle.
    let more = (4 * SECOND, Event::Estimates(2_000_000));
    let mut stage = on_a_line(1_000_000, long.chain(next).chain([more]));
    stage.end = stage.start + 20 * SECOND;
    let resized = stage.play().resized();
    let sizes: Vec<_> = resized.iter().map(|(_, size)| *size).collect();
    let expected = [(640, 360), SMALL, (960, 540), SMALL];
    assert_eq!(sizes, expected, "{resized:?}");
    assert!(resized[2].0 < 17 * SECOND, "{resized:?}");
}

#[test]
fn opening_another_encoder_makes_nobody_wait_while_something_moves() {
    for (bps, _) in SCALED {
        let story = on_a_line(bps, changes(SECOND..5 * SECOND, 60, scrolled)).play();
        let mut free_at = None;
        for (at, did) in &story.log {
            match did {
                Did::Ready => {
                    free_at.get_or_insert(*at);
                }
                Did::Encoded { .. } => {
                    let waited = *at - free_at.take().unwrap_or(*at);
                    let moves = (SECOND..5 * SECOND).contains(at);
                    // At first the line was free.
                    let is_first = *at < SECOND + 10 * MS;
                    assert!(
                        !moves || is_first || waited < 100 * MS,
                        "{waited:?} at {at:?}"
                    );
                }
                _ => {}
            }
        }
    }
}

#[test]
fn what_is_read_or_written_is_always_at_full_size() {
    let all = 10 * MS..10 * SECOND;
    for bps in [2_500_000, 1_000_000, 300_000] {
        let blinks = || changes(all.clone(), 2, caret);
        // Once there is an encoder. What comes later does not take its place.
        let new_page = || [(SECOND, Event::Shows(page(1)))];
        let later = 1_100 * MS..10 * SECOND;
        let steps = (0..5).flat_map(|i| {
            // One step of the wheel moves the page for 200 ms.
            let at = SECOND + 2 * SECOND * i;
            changes(at..at + 200 * MS, 60, scrolled)
        });
        let light = |id| Picture {
            bytes: 1_200,
            ..caret(id)
        };
        for (name, events) in [
            ("caret", blinks().collect::<Vec<_>>()),
            ("letters", changes(all.clone(), 8, letter).collect()),
            (
                "letters on a new page",
                new_page()
                    .into_iter()
                    .chain(changes(later.clone(), 8, letter))
                    .collect(),
            ),
            // Something turns while it loads.
            (
                "an animation on a new page",
                new_page()
                    .into_iter()
                    .chain(changes(later.clone(), 60, caret))
                    .collect(),
            ),
            // Something always turns, and there is a new page now and then.
            (
                "pages with an animation",
                changes(all.clone(), 60, caret)
                    .chain([1, 4, 7].map(|at| (at * SECOND, Event::Shows(page(at)))))
                    .collect(),
            ),
            ("pages", changes(all.clone(), 1, scrolled).collect()),
            ("steps", steps.collect()),
            ("a light film", changes(all.clone(), 30, light).collect()),
        ] {
            if (name, bps) == ("pages", 300_000) {
                // There are more than the line can take.
                continue;
            }
            let story = on_a_line(bps, events).play();
            assert_eq!(story.resized(), [], "{name} at {bps}");
        }
    }
}

/// They are large too, but nothing moves: somebody types, and the technician
/// lost something.
#[test]
fn keyframes_are_not_a_movement() {
    for (bps, _) in SCALED {
        for i in 0..80 {
            let events = [
                (SECOND, Event::Shows(page(1))),
                (4 * SECOND, Event::WantsKeyframe),
                (4_400 * MS, Event::WantsKeyframe),
                (4 * SECOND + 20 * MS * i, Event::Shows(letter(2))),
            ];
            let resized = on_a_line(bps, events).play().resized();
            assert_eq!(resized, [], "{i} at {bps}");
        }
    }
}

/// Also the last one, after which nothing else comes. If everything stopped while
/// the images were getting smaller, it does wait for the encoder of the full size.
#[test]
fn an_image_that_waited_for_the_line_leaves_as_soon_as_it_is_free() {
    for (bps, _) in SCALED {
        for i in 0..60 {
            let end = SECOND + SECOND / 60 * i + MS;
            let story = on_a_line(bps, changes(SECOND..end, 60, scrolled)).play();
            let mut ready_at = Duration::ZERO;
            for (at, did) in &story.log {
                match did {
                    Did::Ready => ready_at = *at,
                    Did::Opened(..) => ready_at = *at + 240 * MS,
                    Did::Encoded {
                        again: false, age, ..
                    } => {
                        let waited = *at - ready_at.max(*at - *age);
                        assert!(waited < 5 * MS, "{waited:?} at {at:?}, {i} at {bps}");
                    }
                    _ => {}
                }
            }
        }
    }
}

#[test]
fn something_small_that_goes_on_does_not_keep_the_images_small() {
    // An encoder by software sharpens the rest of the page with an image that takes
    // much, now and then.
    let sharpens = |id: u32| match id % 10 {
        0 => Picture {
            part: 0.001,
            ..scrolled(id)
        },
        _ => caret(id),
    };
    let sharpens_all = |id: u32| match id % 10 {
        0 => scrolled(id),
        _ => empty_screen(id),
    };
    for (bps, smaller) in SCALED {
        // Somebody types right after, or there is an animation on the page.
        for (per_second, picture) in [
            (8, letter as fn(u32) -> Picture),
            (60, caret),
            (2, caret),
            (60, sharpens),
            (30, sharpens),
            // There are programs that always draw everything again.
            (60, empty_screen),
            (30, empty_screen),
            (60, sharpens_all),
            (30, sharpens_all),
        ] {
            let scroll = changes(SECOND..3 * SECOND, 60, scrolled);
            let then = changes(3 * SECOND..9 * SECOND, per_second, picture);
            let resized = on_a_line(bps, scroll.chain(then)).play().resized();
            let [(_, small), (back_at, back)] = resized[..] else {
                panic!("{resized:?}, {per_second} at {bps}");
            };
            assert_eq!((small, back), (smaller, SMALL));
            assert!(back_at < 3_700 * MS, "{back_at:?}, {per_second} at {bps}");
        }
    }
}

/// Also if its images take as long at any size.
#[test]
fn a_film_that_fits_does_not_keep_the_images_small() {
    let of_a_page = |id| Picture {
        part: 0.9,
        ..scrolled(id)
    };
    for (bps, smaller) in SCALED {
        for (per_second, takes) in [(30, 16 * MS), (30, 30 * MS), (24, 38 * MS), (60, 15 * MS)] {
            for part in [0.05, 0.25, 0.44, 0.75] {
                let of = format!("{takes:?}, {per_second} in {part} at {bps}");
                let film = film_in_a_page(bps, takes, part);
                let alone = on_a_line(bps, changes(SECOND..20 * SECOND, per_second, film));
                assert_eq!(alone.play().resized(), [], "{of}");
                // Short, and so long that the next one may already come. Opening
                // another encoder by hardware, and by software.
                for (end, opening) in [(3, 240), (14, 240), (14, 10)] {
                    let (end, opening) = (end * SECOND, opening * MS);
                    let scroll = changes(SECOND..end, 60, of_a_page);
                    let film = changes(end..end + 57 * SECOND, per_second, film);
                    let mut stage = on_a_line(bps, scroll.chain(film));
                    stage.opening = opening;
                    stage.end = stage.start + end + 60 * SECOND;
                    let resized = stage.play().resized();
                    let [(_, small), (back_at, back)] = resized[..] else {
                        panic!("{resized:?}, {of}");
                    };
                    assert_eq!((small, back), (smaller, SMALL));
                    assert!(back_at < end + 700 * MS, "{back_at:?}, {of}");
                }
            }
        }
    }
}

/// The scroll may stop just when it is about to be too long, and the first image
/// of the film alone makes the page sharper.
#[test]
fn a_film_that_fits_does_not_make_the_images_small() {
    let mut smaller = 0;
    for (bps, _) in SCALED {
        for i in 0..100 {
            let end = SECOND + 10 * MS * i;
            let scroll = changes(SECOND..end, 60, scrolled);
            let film = |takes| film_in_a_page(bps, takes, 0.5);
            let of_scroll = Duration::from_secs_f64(50_000.0 * 8.0 / (f64::from(bps) * 0.85));
            let first = end + 12 * MS..end + of_scroll;
            let rest = first.end..9 * SECOND;
            let first = changes(first, 60, film(of_scroll.mul_f64(0.6)));
            let rest = changes(rest, 60, film(15 * MS));
            let resized = on_a_line(bps, scroll.chain(first).chain(rest));
            let resized = resized.play().resized();
            if let Some((at, _)) = resized.first() {
                // It was the scroll, seen as soon as the image before was encoded.
                assert!(*at < end + 10 * MS, "{at:?} after {end:?} at {bps}");
                smaller += 1;
            }
        }
    }
    assert!(smaller > 50, "{smaller}");
}

/// Nor if the page has just opened, or the film itself on the whole screen. The
/// encoder makes it sharper with the next images, each of which takes less.
#[test]
fn a_film_on_a_new_page_does_not_make_the_images_small() {
    let stories = [
        (24, 0.25, &[0.33][..]),
        (30, 0.25, &[0.33]),
        (60, 0.25, &[0.33]),
        (30, 1.0, &[0.33]),
        (60, 1.0, &[0.33]),
        (30, 0.25, &[0.65, 0.45]),
        (30, 1.0, &[0.33, 0.17]),
    ];
    for (bps, _) in SCALED {
        for (per_second, part, sharper) in stories {
            let film = |takes| film_in_a_page(bps, takes, part);
            // What was clicked changes a little before.
            let click = film_in_a_page(bps, 110 * MS, 0.01)(2);
            let mut events = vec![
                (970 * MS, Event::Shows(click)),
                (SECOND, Event::Shows(page(1))),
            ];
            let bytes_per_second = f64::from(bps) * 0.85 / 8.0;
            let opens = Duration::from_secs_f64(page(1).bytes as f64 / bytes_per_second);
            // Each one waits until the one before has left.
            let mut from = SECOND + 120 * MS;
            let mut until = SECOND + opens + 160 * MS;
            for part_of_it in sharper {
                let takes = opens.mul_f64(*part_of_it);
                events.extend(changes(from..until, per_second, film(takes)));
                (from, until) = (until, until + takes);
            }
            events.extend(changes(from..9 * SECOND, per_second, film(14 * MS)));
            let resized = on_a_line(bps, events).play().resized();
            let of = format!("{per_second} in {part} at {bps}, {sharper:?}");
            assert_eq!(resized, [], "{of}");
        }
    }
}

/// How long something moved does not count for what comes after it.
#[test]
fn a_film_after_a_long_movement_does_not_make_the_images_small_again() {
    let film = |takes| film_in_a_page(2_500_000, takes, 0.5);
    // Until the page is whole again, and one more.
    let sharp = 14_670 * MS;
    let events = changes(SECOND..14 * SECOND, 60, scrolled)
        .chain(changes(14 * SECOND..sharp, 60, film(110 * MS)))
        .chain(changes(sharp..20 * SECOND, 60, film(15 * MS)));
    let mut stage = on_a_line(2_500_000, events);
    stage.opening = 10 * MS;
    stage.end = stage.start + 20 * SECOND;
    let resized = stage.play().resized();
    let sizes: Vec<_> = resized.iter().map(|(_, size)| *size).collect();
    assert_eq!(sizes, [(960, 540), SMALL], "{resized:?}");
}

#[test]
fn what_does_not_fit_keeps_the_smaller_size_as_long_as_it_goes_on() {
    for (bps, smaller) in SCALED {
        // More than the line can take, at any size.
        for part in [0.25, 1.0] {
            let film = film_in_a_page(bps, 130 * MS, part);
            let long = changes(SECOND..58 * SECOND, 30, film);
            // With something else around it, now and then.
            let around = changes(SECOND + 7 * MS..58 * SECOND, 3, caret);
            let mut all: Vec<_> = long.chain(around).collect();
            all.sort_by_key(|(at, _)| *at);
            let mut stage = on_a_line(bps, all);
            stage.end = stage.start + 61 * SECOND;
            let resized = stage.play().resized();
            let [(small_at, small), (back_at, back)] = resized[..] else {
                panic!("{resized:?}, {part} at {bps}");
            };
            assert_eq!((small, back), (smaller, SMALL));
            assert!(
                small_at < 2 * SECOND && back_at > 58 * SECOND,
                "{resized:?}"
            );
        }
        // After a scroll of the whole page, it is seen once at full size.
        let scroll = changes(SECOND..3 * SECOND, 60, scrolled);
        let film = changes(
            3 * SECOND..58 * SECOND,
            30,
            film_in_a_page(bps, 130 * MS, 0.25),
        );
        let mut stage = on_a_line(bps, scroll.chain(film));
        stage.end = stage.start + 61 * SECOND;
        let resized = stage.play().resized();
        assert_eq!(resized.len(), 4, "{resized:?} at {bps}");
        assert!(resized[2].0 < 13 * SECOND, "{resized:?} at {bps}");
    }
}

#[test]
fn what_starts_and_stops_changes_the_size_once_every_five_seconds_at_most() {
    for (bps, _) in SCALED {
        for (moving, rest) in [(1_000, 400), (700, 700), (3_000, 500), (600, 3_000)] {
            let period = MS * (moving + rest);
            let bursts = (0..60_000 / (moving + rest))
                .flat_map(|i| changes(period * i..period * i + MS * moving, 60, scrolled));
            let mut stage = on_a_line(bps, bursts);
            stage.end = stage.start + 60 * SECOND;
            let resized = stage.play().resized();
            assert!(resized.len() >= 6, "{resized:?}");
            // Two in ten seconds: it gets smaller, and it goes back.
            for three in resized.windows(3) {
                assert!(three[2].0 - three[0].0 >= 9 * SECOND, "{three:?}");
            }
        }
    }
}

#[test]
fn a_faster_network_has_everything_at_full_size() {
    for bps in [3_000_000, TEN_MBPS] {
        let story = on_a_line(bps, changes(SECOND..9 * SECOND, 60, screen)).play();
        assert_eq!(story.resized(), []);
    }
    // It turns out to be slower, and then so fast that everything fits.
    let simple = |id| Picture {
        bytes: 30_000,
        ..scrolled(id)
    };
    let moving = changes(SECOND..25 * SECOND, 60, simple);
    let estimates = [
        (5 * SECOND, 2_000_000),
        (8 * SECOND, 1_000_000),
        (12 * SECOND, 8_000_000),
    ];
    let estimates = estimates.map(|(at, bps)| (at, Event::Estimates(bps)));
    let mut stage = on_a_line(4_000_000, moving.chain(estimates));
    stage.capacity = Some(1_000_000);
    stage.end = stage.start + 30 * SECOND;
    let resized = stage.play().resized();
    let sizes: Vec<_> = resized.iter().map(|(_, size)| *size).collect();
    assert_eq!(sizes, [(960, 540), (640, 360), SMALL], "{resized:?}");
    let expected = [5_000, 8_000, 12_000];
    for ((at, _), expected) in resized.iter().zip(expected) {
        assert!(
            (MS * expected..MS * expected + SECOND).contains(at),
            "{resized:?}"
        );
    }
    // Or fast enough for the full size, although not everything fits. It counts
    // after five seconds.
    let dense = |id| Picture {
        bytes: 80_000,
        ..page(id)
    };
    let moving = changes(SECOND..14 * SECOND, 60, dense);
    let faster = (5 * SECOND, Event::Estimates(4_000_000));
    let mut stage = on_a_line(1_000_000, moving.chain([faster]));
    stage.capacity = Some(3_400_000);
    stage.end = stage.start + 12 * SECOND;
    let resized = stage.play().resized();
    let [_, (at, SMALL)] = resized[..] else {
        panic!("{resized:?}");
    };
    assert!((10 * SECOND..11 * SECOND).contains(&at), "{resized:?}");
}

// --- What is told --------------------------------------------------------------

#[test]
fn whoever_connects_knows_how_everything_is() {
    let events = [
        (MS, Event::Points(shape(1))),
        (MS, Event::Points(position(1, 5))),
        (MS, Event::Shows(screen(1))),
    ];
    let story = stage(events).play();
    let mut news = story.news();
    news.sort_by_key(|m| matches!(m, ControlMessage::ScreenProtected(_)));
    let expected = [
        shape(1),
        position(1, 5),
        ControlMessage::ScreenProtected(false),
    ];
    assert_eq!(news, expected);
    // Before the first image.
    let is_position = |did: &Did| matches!(did, Did::Told(ControlMessage::Cursor { .. }));
    let told = story
        .log
        .iter()
        .position(|(_, did)| is_position(did))
        .unwrap();
    let image = story.log.iter().position(|(_, did)| is_image(did)).unwrap();
    assert!(told < image);
    // If it is protected, there is no doubt.
    let story = stage([(MS, Event::Protects(true))]).play();
    assert_eq!(story.news(), [ControlMessage::ScreenProtected(true)]);
}

#[test]
fn positions_are_grouped() {
    // A mouse that moves 1000 times per second, with the screen still and with
    // a film.
    for images in [0, 180] {
        let events = moves(100 * MS, 3_000).chain(film(100 * MS, images));
        let story = stage(events).play();
        let positions = story.positions();
        let count = positions.len();
        assert!((150..=190).contains(&count), "{count} with {images} images");
        // Each one is of that very moment, except for the last one.
        for (at, x) in &positions[..count - 1] {
            let late = at.saturating_sub(100 * MS + MS * u32::from(*x));
            assert!(late <= 3 * MS, "{late:?} late with {images} images");
        }
        // The last one is never left out.
        let (at, x) = positions[count - 1];
        assert_eq!(x, 2_999);
        assert!(at < 3_100 * MS + 2 * CURSOR_TIME, "{at:?}");
    }
}

#[test]
fn each_image_goes_with_its_position_also_on_a_fast_monitor() {
    // 144 changes per second. Each image takes 13 ms, less than CURSOR_TIME.
    let film = (0..300).map(|i| (100 * MS + 7 * MS * i, Event::Shows(screen(i))));
    let story = stage(moves(100 * MS, 2_100).chain(film)).play();
    let (images, positions) = (story.images(), story.positions());
    let moving = 200 * MS..2_000 * MS;
    let images = images.iter().filter(|(at, ..)| moving.contains(at));
    // Unless there has just been one.
    let goes_with = |at: Duration| at - CURSOR_TIME / 2..=at;
    let alone = images.filter(|(at, ..)| {
        let with = goes_with(*at);
        positions.iter().all(|(told_at, _)| !with.contains(told_at))
    });
    assert_eq!(alone.count(), 0);
}

#[test]
fn a_position_does_not_wait_for_the_image_that_goes_with_it() {
    // Each image takes long to leave.
    let mut stage = stage(moves(100 * MS, 3_000).chain(film(100 * MS, 180)));
    stage.leaving = 100 * MS;
    let story = stage.play();
    let mut position = None;
    for (at, did) in &story.log {
        match did {
            Did::Told(ControlMessage::Cursor { .. }) => position = Some(*at),
            // Some two images after the mouse starts.
            did if is_image(did) && *at > 400 * MS && *at < 3 * SECOND => {
                assert!(*at - position.unwrap() < MS, "at {at:?}");
            }
            _ => {}
        }
    }
}

#[test]
fn a_shape_is_told_at_once_and_before_its_positions() {
    let changes = (0..200u8).flat_map(|i| {
        let at = 100 * MS + 7 * MS * u32::from(i);
        let message = position(i, i.into());
        [(at, Event::Points(shape(i))), (at, Event::Points(message))]
    });
    let story = stage(changes).play();
    let mut present = None;
    let mut shapes = 0;
    for message in story.news() {
        match message {
            ControlMessage::CursorShape { slot, .. } => {
                assert_eq!(slot, shapes);
                present = Some(slot);
                shapes += 1;
            }
            ControlMessage::Cursor { slot, .. } => assert_eq!(Some(slot), present),
            _ => {}
        }
    }
    assert_eq!(shapes, 200);
    assert_eq!(story.positions().last().unwrap().1, 199);
}

/// Such as that of Windows while it is busy: another shape every 50 ms for 5 s,
/// from 1 to 100, while the mouse moves to 4999.
fn animation() -> impl Iterator<Item = (Duration, Event)> {
    (0..5_000u16).flat_map(|ms| {
        let (at, slot) = (SECOND + MS * u32::from(ms), 1 + (ms / 50) as u8);
        let shape = (ms % 50 == 0).then(|| (at, Event::Points(large_shape(slot))));
        let position = [(at, Event::Points(position(slot, ms)))];
        shape.into_iter().chain(position)
    })
}

#[test]
fn an_animated_cursor_leaves_the_bitrate_to_the_images() {
    for (estimate, bitrate) in [(1_000_000, 800_000), (TEN_MBPS, 10_000_000)] {
        let events = [(MS, Event::Estimates(estimate))];
        let events = animation().chain(film(MS, 600)).chain(events);
        let mut shapes = Vec::new();
        let mut positions = Vec::new();
        for (at, message) in stage(events).play().told() {
            match message {
                ControlMessage::CursorShape { slot, .. } => shapes.push((at, slot)),
                ControlMessage::Cursor { x, slot, .. } => {
                    // The technician has it.
                    assert_eq!(slot, shapes.last().unwrap().1, "at {at:?}");
                    positions.push((at, x, slot));
                }
                _ => {}
            }
        }
        // The first one does not wait, and the others fill their tenth.
        assert_eq!(shapes[0].1, 1);
        assert!(shapes[0].0 < SECOND + 20 * MS, "{:?}", shapes[0]);
        let (last_at, last_slot) = *shapes.last().unwrap();
        let time = (last_at - shapes[0].0).as_secs_f64();
        // As they travel, in base64.
        let bits = (shapes.len() - 1) * LARGE_SHAPE / 3 * 4 * 8;
        let share = bits as f64 / time / f64::from(bitrate);
        assert!((0.08..=0.1).contains(&share), "{share} of {bitrate}");
        // The positions do not wait for them.
        assert!(
            (270..=315).contains(&positions.len()),
            "{}",
            positions.len()
        );
        for (at, x, _) in &positions[..positions.len() - 2] {
            let late = at.saturating_sub(SECOND + MS * u32::from(*x));
            assert!(late <= 20 * MS, "{late:?} late");
        }
        // And it ends as it is on the screen.
        assert_eq!(last_slot, 100);
        assert!(matches!(positions.last(), Some((_, 4_999, 100))));
    }
}

/// The board drops the position that waits there when a shape comes.
#[test]
fn an_animated_cursor_goes_on_moving_through_the_board() {
    let board = Board::default();
    let mut told = stage(animation()).play().told().into_iter().peekable();
    let (mut shape, mut positions) = (None, Vec::new());
    // The session is slower than the screen, but not much.
    for at in (0..1_000).map(|i| 10 * MS * i) {
        while let Some((_, message)) = told.next_if(|(told_at, _)| *told_at <= at) {
            board.put(message);
        }
        match board.next().now_or_never().flatten() {
            Some(ControlMessage::CursorShape { slot, .. }) => shape = Some(slot),
            Some(ControlMessage::Cursor { x, slot, .. }) => {
                assert_eq!(Some(slot), shape, "at {at:?}");
                positions.push((at, x));
            }
            _ => {}
        }
    }
    let late = |(at, x): &(Duration, u16)| at.saturating_sub(SECOND + MS * u32::from(*x));
    // Where it stays is told again with its last shape.
    let moving = positions.iter().filter(|(_, x)| *x < 4_999);
    let longest = moving.map(late).max().unwrap();
    assert!(longest < 60 * MS, "{longest:?} late");
    assert!(positions.len() > 250, "{}", positions.len());
    assert_eq!((shape, positions.last().unwrap().1), (Some(100), 4_999));
}

#[test]
fn only_the_last_of_the_shapes_that_wait_is_told() {
    // Three together, and another one much later. With 3.2 Mbps, each of them
    // takes 307 ms of its share. Nothing else happens on the screen.
    let changes = [(1_000, 1), (1_050, 2), (1_100, 3), (2_000, 4)];
    let events = changes.into_iter().flat_map(|(ms, slot)| {
        let points = |message| (ms * MS, Event::Points(message));
        [
            points(large_shape(slot)),
            points(position(slot, slot.into())),
        ]
    });
    let told = stage(events).play().told();
    let news = told.into_iter().filter_map(|(at, message)| match message {
        ControlMessage::CursorShape { slot, .. } => Some((at, slot, None)),
        ControlMessage::Cursor { x, slot, .. } => Some((at, slot, Some(x))),
        _ => None,
    });
    let news: Vec<_> = news.collect();
    let expected = [
        (1_000, 1, None),
        (1_000, 1, Some(1)),
        // They move with the shape that the technician has.
        (1_050, 1, Some(2)),
        (1_100, 1, Some(3)),
        (1_307, 3, None),
        (1_307, 3, Some(3)),
        (2_000, 4, None),
        (2_000, 4, Some(4)),
    ];
    assert_eq!(news.len(), expected.len(), "{news:?}");
    for ((at, slot, x), (ms, expected_slot, expected_x)) in news.iter().zip(expected) {
        assert_eq!((*slot, *x), (expected_slot, expected_x), "{news:?}");
        let late = at.checked_sub(ms * MS);
        assert!(late.is_some_and(|late| late < 2 * MS), "{news:?}");
    }
}

/// With slots for three shapes, as `CursorTracker` does it with more: the
/// events of a screen that shows these, and which one each position has.
fn pointing(shown: impl IntoIterator<Item = (Duration, u8)>) -> Vec<(Duration, Event)> {
    let mut slots: Vec<(u8, u8)> = Vec::new();
    let mut events = Vec::new();
    for (x, (at, tint)) in (0..).zip(shown) {
        let known = slots.iter().position(|(_, known)| *known == tint);
        let slot = match known {
            Some(i) => slots.remove(i).0,
            None if slots.len() < 3 => slots.len() as u8,
            None => slots.remove(0).0,
        };
        slots.push((slot, tint));
        if known.is_none() {
            let mut shape = large_shape(slot);
            if let ControlMessage::CursorShape { rgba, .. } = &mut shape {
                rgba.fill(tint);
            }
            events.push((at, Event::Points(shape)));
        }
        events.push((at, Event::Points(position(slot, x))));
    }
    events
}

/// The shape with which the technician sees each position.
fn seen_shapes(arrived: &[ControlMessage]) -> Vec<(u16, Option<u8>)> {
    let mut slots = [None; 3];
    let mut seen = Vec::new();
    for message in arrived {
        match message {
            ControlMessage::CursorShape { slot, rgba, .. } => {
                slots[usize::from(*slot)] = Some(rgba[0]);
            }
            ControlMessage::Cursor { x, slot, .. } => seen.push((*x, slots[usize::from(*slot)])),
            _ => {}
        }
    }
    seen
}

#[test]
fn a_shape_that_the_technician_has_is_not_told_again() {
    // Three that take turns every 50 ms for 8 s. At this bitrate each of them
    // needs 1.2 s of its share.
    let shown = (0..160).map(|i| (SECOND + 50 * MS * i, (i % 3) as u8));
    let shown: Vec<_> = shown.collect();
    let mut events = pointing(shown.iter().copied());
    events.push((MS, Event::Estimates(1_000_000)));
    let mut stage = stage(events.into_iter().chain(film(2 * MS, 600)));
    stage.session = Some(Session::default());
    let arrived = stage.play().arrived;
    let is_shape = |m: &&ControlMessage| matches!(m, ControlMessage::CursorShape { .. });
    assert_eq!(arrived.iter().filter(is_shape).count(), 3);
    // Once it has them all, each position comes with the one on the screen.
    let seen = seen_shapes(&arrived);
    let late = &seen[seen.len() - 60..];
    for (x, tint) in late {
        assert_eq!(*tint, Some(shown[usize::from(*x)].1), "position {x}");
    }
}

/// Whatever the order in which the shapes come, and although there is no room
/// for them at times, so that some are never sent.
#[test]
fn the_technician_never_sees_a_shape_that_was_not_there() {
    for seed in 0..300u32 {
        // Good enough to mix them up.
        let mut state = seed.wrapping_mul(0x9e37_79b9) | 1;
        let mut random = |below: u32| {
            state = state.wrapping_mul(0x915f_77f5).wrapping_add(0x3c6e_f35f);
            (state >> 8) % below
        };
        let mut at = 100 * MS;
        let mut shown = Vec::new();
        let mut full = Vec::new();
        while at < 7 * SECOND {
            shown.push((at, random(6) as u8));
            at += MS * [1, 20, 100, 400][random(4) as usize];
            if random(6) == 0 {
                full.push(at..at + MS * (1 + random(700)));
            }
        }
        let mut events = pointing(shown.iter().copied());
        events.push((MS, Event::Estimates(TEN_MBPS)));
        let mut stage = stage(events);
        stage.session = Some(Session {
            full,
            ..Session::default()
        });
        let seen = seen_shapes(&stage.play().arrived);
        let mut before = (0, None);
        for (x, tint) in &seen {
            // While that of the screen waits, the last one that did not goes on.
            let since = &shown[usize::from(before.0)..=usize::from(*x)];
            let was_there = since.iter().any(|(_, shown)| Some(*shown) == *tint);
            assert!(was_there || *tint == before.1, "{seed}: position {x}");
            before = (*x, *tint);
        }
        let last = (shown.len() as u16 - 1, Some(shown.last().unwrap().1));
        assert_eq!(seen.last(), Some(&last), "{seed}");
    }
}

#[test]
fn a_protected_screen_shows_nothing_until_it_ends() {
    let events = [
        (MS, Event::Shows(screen(1))),
        // In the middle of getting sharp.
        (300 * MS, Event::Protects(true)),
        // The old image is not what is on the screen now.
        (SECOND, Event::WantsKeyframe),
        (3 * SECOND, Event::Protects(false)),
        (4 * SECOND, Event::Shows(screen(2))),
    ];
    let story = stage(events).play();
    let between = story.images();
    let between = between
        .iter()
        .filter(|(at, ..)| *at >= 300 * MS && *at < 4 * SECOND);
    assert_eq!(between.count(), 0);
    let of_2 = |did: &Did| matches!(did, Did::Encoded { id: 2, .. });
    let first = story.log.iter().find(|(_, did)| of_2(did)).unwrap();
    // The request had been waiting.
    assert!(matches!(
        first.1,
        Did::Encoded {
            again: false,
            keyframe: true,
            ..
        }
    ));
    assert!(first.0 - 4 * SECOND < MS);
    let news = [false, true, false].map(ControlMessage::ScreenProtected);
    assert_eq!(story.news(), news);
}

#[test]
fn a_protected_screen_forgets_the_image_that_waited_for_the_line() {
    for i in 0..60 {
        // The line is still busy when it starts, with one more image or without.
        let end = SECOND + SECOND / 60 * i + MS;
        let scroll = changes(SECOND..end, 60, scrolled);
        let protects = (end + 100 * MS, Event::Protects(true));
        let story = on_a_line(1_000_000, scroll.chain([protects])).play();
        // It only looks for changes, 20 times per second, and not all the time.
        let looks = story.count(7 * SECOND, |did| *did == Did::Looked);
        assert!((50..80).contains(&looks), "{looks} looks in 3 s, {i}");
    }
}

#[test]
fn statistics_come_once_a_second() {
    let mut stage = stage(film(MS, 180));
    stage.end = stage.start + 9_500 * MS;
    stage.relayed = true;
    let story = stage.play();
    let stats: Vec<_> = story
        .told()
        .into_iter()
        .filter_map(|(at, message)| match message {
            ControlMessage::Stats {
                fps,
                hardware: true,
                relayed: true,
            } => Some((at, fps)),
            _ => None,
        })
        .collect();
    assert_eq!(stats.len(), 9, "{stats:?}");
    for (i, (at, _)) in stats.iter().enumerate() {
        let wanted = SECOND * (i as u32 + 1);
        assert!(*at >= wanted && *at - wanted < 60 * MS, "{at:?}");
    }
    assert!(
        stats[..3].iter().all(|(_, fps)| (57..=61).contains(fps)),
        "{stats:?}"
    );
    assert!(stats[5..].iter().all(|(_, fps)| *fps == 0), "{stats:?}");
}

#[test]
fn statistics_are_per_second_although_they_come_late() {
    // The line holds each image for 0.7 s, so they come every 1.4 s.
    let mut stage = stage(film(MS, 600));
    stage.leaving = 700 * MS;
    let story = stage.play();
    let told = story.told();
    let fps = told.iter().filter_map(|(_, message)| match message {
        ControlMessage::Stats { fps, .. } => Some(*fps),
        _ => None,
    });
    let fps: Vec<_> = fps.collect();
    assert!(fps.len() >= 5 && fps.iter().all(|fps| *fps == 1), "{fps:?}");
}

#[test]
fn statistics_are_of_the_images_that_leave_and_their_encoder() {
    let mut stage = stage(film(MS, 60));
    stage.skips = 30;
    stage.hardware = false;
    let told = stage.play().told();
    let stats = told.iter().find_map(|(_, message)| match message {
        ControlMessage::Stats { fps, hardware, .. } => Some((*fps, *hardware)),
        _ => None,
    });
    let (fps, hardware) = stats.unwrap();
    assert!((28..=31).contains(&fps) && !hardware, "{fps} {hardware}");
}

// --- The end -------------------------------------------------------------------

#[test]
fn it_ends_whatever_it_was_doing() {
    // Moving, getting sharp, still, protected, and with the mouse.
    for end in (0..6_000).step_by(37).map(|ms| ms * MS) {
        let events = film(MS, 60)
            .chain(moves(3 * SECOND, 500))
            .chain([(4 * SECOND, Event::Protects(true))]);
        let mut stage = stage(events);
        stage.end = stage.start + end;
        let story = stage.play();
        assert_eq!(story.result, Ok(()));
        let last = story.log.last().unwrap().0;
        assert!(last < end + SECOND / 10, "{last:?} after {end:?}");
    }
}

#[test]
fn an_error_ends_it() {
    // A new image, a repeated one.
    for fails_at in [1, 10] {
        let mut stage = stage([(MS, Event::Shows(screen(1)))]);
        stage.fails_at = Some(fails_at);
        let story = stage.play();
        assert_eq!(story.result, Err(MediaError::EncoderStalled));
        assert_eq!(story.images().len(), fails_at);
    }
}
