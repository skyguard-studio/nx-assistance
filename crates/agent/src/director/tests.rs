use std::cell::RefCell;
use std::collections::VecDeque;

use super::*;

const MS: Duration = Duration::from_millis(1);
const SECOND: Duration = Duration::from_secs(1);
const SMALL: (u32, u32) = (1280, 720);
/// What the encoder takes for each image.
const ENCODING: Duration = Duration::from_millis(8);
/// What it takes until the quality controller hears of a network of 12.5 Mbps.
const TEN_MBPS: u32 = 12_500_000;

/// An image of the fake screen: its number, and how coarse it comes out at first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Picture {
    id: u32,
    size: (u32, u32),
    /// How many times it has to be repeated until it is sharp. `None` for ever.
    repeats: Option<u32>,
    bytes: usize,
}

/// A new screen: the encoder needs a while.
fn screen(id: u32) -> Picture {
    Picture {
        id,
        size: SMALL,
        repeats: Some(60),
        bytes: 150_000,
    }
}

/// Something small on a screen that was already sharp.
fn caret(id: u32) -> Picture {
    Picture {
        repeats: Some(0),
        bytes: 100,
        ..screen(id)
    }
}

fn shape(id: u32) -> ControlMessage {
    ControlMessage::CursorShape {
        id,
        w: 1,
        h: 1,
        hot_x: 0,
        hot_y: 0,
        rgba: vec![0; 4],
    }
}

fn position(shape_id: u32, x: u16) -> ControlMessage {
    ControlMessage::Cursor {
        x,
        y: 0,
        visible: true,
        shape_id,
    }
}

enum Event {
    Shows(Picture),
    Points(ControlMessage),
    Protects(bool),
    WantsKeyframe,
    Estimates(u32),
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
    Sent,
    Told(ControlMessage),
}

/// A screen, an encoder and a line of which the test writes the story.
struct Stage {
    start: Instant,
    now: Instant,
    /// Until when the line works.
    end: Instant,
    events: VecDeque<(Duration, Event)>,
    /// What each image takes to leave, and when the last one will have left.
    leaving: Duration,
    free_at: Instant,
    keyframe: bool,
    bandwidth: Option<u32>,
    relayed: bool,
    hardware: bool,
    /// How many of the next images the encoder skips.
    skips: u32,
    /// Which image fails, counting them all.
    fails_at: Option<usize>,
    /// The image being repeated, and how many times are left.
    current: Option<(u32, Option<u32>)>,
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
                _ => return true,
            }
            false
        });
    }
}

impl Line for Set {
    fn wait_ready(&self) -> bool {
        let mut stage = self.0.borrow_mut();
        let ready_at = stage.free_at.min(stage.end);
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
        stage.free_at = stage.now + stage.leaving;
        stage.did(Did::Sent);
    }

    fn tell(&self, message: ControlMessage) {
        self.0.borrow_mut().did(Did::Told(message));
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
        let is_seen = |event: &Event| !matches!(event, Event::WantsKeyframe | Event::Estimates(_));
        let next = stage.events.iter().position(|(_, event)| is_seen(event));
        let at = next.map(|i| stage.start + stage.events[i].0);
        let wait = at.unwrap_or(until).min(until);
        let wait = wait.saturating_duration_since(stage.now);
        stage.pass(wait);
        if at.is_none_or(|at| at > stage.now) {
            return Ok(Sight::Nothing);
        }
        // Of several positions, Windows gives the last one.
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
        let next = stage.events.iter().position(|(_, event)| is_seen(event));
        Ok(match stage.events.remove(next.unwrap()).unwrap().1 {
            Event::Shows(picture) => Sight::Image((picture, now)),
            Event::Points(message) => Sight::Pointer(message),
            Event::Protects(protected) => Sight::Protected(protected),
            _ => unreachable!(),
        })
    }

    fn size(image: &Self::Image) -> (u32, u32) {
        image.0.size
    }

    fn open(&mut self, size: (u32, u32), bitrate_bps: u32) -> Result<(), MediaError> {
        self.0.0.borrow_mut().did(Did::Opened(size, bitrate_bps));
        Ok(())
    }

    fn set_bitrate(&mut self, bps: u32) -> Result<(), MediaError> {
        self.0.0.borrow_mut().did(Did::SetBitrate(bps));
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
        let count = stage.log.iter().filter(|(_, did)| is_image(did)).count();
        if stage.fails_at == Some(count) {
            return Err(MediaError::EncoderStalled);
        }
        stage.pass(ENCODING);
        if stage.skips > 0 {
            stage.skips -= 1;
            return Ok(None);
        }
        let same = stage
            .current
            .filter(|(id, _)| *id == picture.id && !keyframe);
        let left = match same {
            Some((_, left)) => left.map(|left| left.saturating_sub(1)),
            None if keyframe => screen(0).repeats,
            None => picture.repeats,
        };
        stage.current = Some((picture.id, left));
        let bytes = if same.is_some() { 1_000 } else { picture.bytes };
        Ok(Some(Encoded {
            frame: EncodedFrame {
                annex_b: vec![0; bytes],
                keyframe,
                captured_at: *captured_at,
            },
            sharp: left == Some(0),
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
        free_at: start,
        keyframe: false,
        bandwidth: None,
        relayed: false,
        hardware: true,
        skips: 0,
        fails_at: None,
        current: None,
        log: Vec::new(),
    }
}

/// What happened, and how it ended.
struct Story {
    log: Vec<(Duration, Did)>,
    result: Result<(), MediaError>,
}

impl Stage {
    fn play(self) -> Story {
        let set = Set(RefCell::new(self));
        let result = show(&set, &mut Crew(&set), SMALL);
        let stage = set.0.into_inner();
        Story {
            log: stage.log,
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

#[test]
fn repeating_has_a_limit_with_an_encoder_that_never_says_sharp() {
    let endless = Picture {
        repeats: None,
        ..screen(1)
    };
    // The estimate, the bytes of the image, and until when it may be repeated.
    for (estimate, bytes, limit) in [
        (TEN_MBPS, 300_000, 2_100 * MS),
        (TEN_MBPS, 30_000_000, 2_100 * MS),
        (TEN_MBPS, 100, 100 * MS),
        (1_250_000, 30_000, 5 * SECOND),
        (0, 30_000_000, 31 * SECOND),
    ] {
        let picture = Picture { bytes, ..endless };
        let events = [
            (MS, Event::Estimates(estimate)),
            (2 * MS, Event::Shows(picture)),
        ];
        let mut stage = stage(events);
        stage.end = stage.start + 60 * SECOND;
        let images = stage.play().images();
        let last = images.last().unwrap().0;
        assert!(
            images.len() > 1 && last < limit,
            "{estimate} {bytes}: {last:?}"
        );
    }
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
fn many_small_changes_are_not_repeated_for_longer_than_one() {
    // Each one takes 2 KB, and may be repeated for 100 ms.
    let typed = |i| Picture {
        repeats: None,
        bytes: 2_000,
        ..caret(i)
    };
    let events = (0..100).map(|i| (38 * MS * i, Event::Shows(typed(i))));
    let images = stage(events).play().images();
    let last_change = images.iter().rfind(|(_, _, again)| !again).unwrap().0;
    let last = images.last().unwrap().0;
    assert!(last - last_change < 200 * MS, "{:?}", last - last_change);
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
        assert_eq!(story.count(MS, |did| *did == Did::Sent), 1);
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
    let news = (0..10_000).map(|i| (2 * MS + MS / 100 * i, Event::Points(shape(i))));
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
    let alone = images.filter(|(at, ..)| positions.iter().all(|(told_at, _)| told_at != at));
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
    let changes = (0..200u32).flat_map(|i| {
        let at = 100 * MS + 7 * MS * i;
        let message = position(i, i as u16);
        [(at, Event::Points(shape(i))), (at, Event::Points(message))]
    });
    let story = stage(changes).play();
    let mut present = None;
    let mut shapes = 0;
    for message in story.news() {
        match message {
            ControlMessage::CursorShape { id, .. } => {
                assert_eq!(id, shapes);
                present = Some(id);
                shapes += 1;
            }
            ControlMessage::Cursor { shape_id, .. } => assert_eq!(Some(shape_id), present),
            _ => {}
        }
    }
    assert_eq!(shapes, 200);
    assert_eq!(story.positions().last().unwrap().1, 199);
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
