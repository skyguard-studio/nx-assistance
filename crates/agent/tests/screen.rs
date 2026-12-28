//! Whole sessions with the real screen. They need a real monitor, unlocked, and
//! GPU. For some seconds they cover it with a window of their own, which never
//! takes the focus: what is on the screen has to be known, and still. Images
//! stay in memory.

mod common;

use std::os::windows::io::AsRawHandle;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use common::webrtc::{ReceivedFrame, Seen};
use common::*;
use images::Decoder;
use nx_agent::*;
use nx_media::{EncodedFrame, EncoderConfig, Gpu, MediaError, declare_dpi_awareness};
use nx_protocol::*;
use windows::Win32::Foundation::{FILETIME, HANDLE, HWND};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

#[path = "../../media/tests/common/mod.rs"]
mod images;

/// Longer than anything that may keep the images coming once all is sharp.
const STILL: Duration = Duration::from_secs(2);

type Pixels = Vec<[u8; 4]>;

/// A window over the whole primary monitor, with those images one after another.
struct Poster {
    _stop: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Poster {
    fn show(size: (u32, u32), images: Vec<Pixels>, period: Duration) -> Self {
        let (stop, stopped) = mpsc::channel::<()>();
        let (shown, is_shown) = mpsc::channel();
        let thread = thread::spawn(move || {
            let window = Window::open(size);
            for image in images.iter().cycle() {
                window.paint(size, image);
                let _ = shown.send(());
                if stopped.recv_timeout(period) != Err(RecvTimeoutError::Timeout) {
                    return;
                }
            }
        });
        is_shown
            .recv_timeout(Duration::from_secs(5))
            .expect("the window does not open");
        // For it to reach the monitor.
        thread::sleep(Duration::from_millis(500));
        Self {
            _stop: stop,
            thread: Some(thread),
        }
    }

    fn thread(&self) -> &JoinHandle<()> {
        self.thread.as_ref().expect("until dropped")
    }
}

impl Drop for Poster {
    fn drop(&mut self) {
        self._stop = mpsc::channel().0;
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

struct Window(HWND);

impl Window {
    fn open((width, height): (u32, u32)) -> Self {
        // SAFETY: "STATIC" is a system class and every argument outlives the call.
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("NX Assistance test"),
                WS_POPUP,
                0,
                0,
                width as i32,
                height as i32,
                None,
                None,
                Some(GetModuleHandleW(None).unwrap().into()),
                None,
            )
            .unwrap();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            Self(hwnd)
        }
    }

    fn paint(&self, (width, height): (u32, u32), pixels: &Pixels) {
        assert_eq!(pixels.len(), (width * height) as usize);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // Negative: the first row is the one at the top.
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: the window belongs to this thread, the pixels are as many as
        // the header says, and the device context is released before returning.
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            let dc = GetDC(Some(self.0));
            let rows = SetDIBitsToDevice(
                dc,
                0,
                0,
                width,
                height,
                0,
                0,
                0,
                height,
                pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
            );
            assert_eq!(rows, height as i32);
            ReleaseDC(Some(self.0), dc);
            let _ = GdiFlush();
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: created by this thread and destroyed once.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

/// The screen of the product, and how it ended.
#[derive(Default)]
struct Watched {
    screen: Screen,
    result: Arc<Mutex<Option<Result<(), MediaError>>>>,
}

impl VideoSource for Watched {
    fn run(&self, link: &VideoLink) -> Result<(), MediaError> {
        let result = self.screen.run(link);
        *self.result.lock().unwrap() = Some(result.clone());
        result
    }
}

/// What reached the technician until the images stopped for a while.
async fn until_still(media: &mut Media) -> (Vec<ReceivedFrame>, Vec<ControlMessage>) {
    let (mut frames, mut told) = (Vec::<ReceivedFrame>::new(), Vec::new());
    loop {
        let quiet = frames
            .last()
            .map_or(Duration::ZERO, |f| f.received_at.elapsed());
        if quiet >= STILL {
            return (frames, told);
        }
        // The statistics come every second, so this ends.
        match media.next().await.expect("connected") {
            Seen::Frame(frame) => frames.push(frame),
            Seen::Data(label, data) if label == "control" => {
                told.push(decode_channel(&data).unwrap());
            }
            _ => {}
        }
    }
}

/// The size of the primary monitor, which has to fit in an image.
fn monitor() -> (u32, u32) {
    declare_dpi_awareness().unwrap();
    let size = Gpu::primary().unwrap().monitor_size().unwrap();
    assert!(size.0 <= 1920 && size.1 <= 1080, "too large for this test");
    size
}

async fn session() -> Session<Watched> {
    let server = RealServer::start().await;
    let agent = Agent::showing(server.address(), Watched::default(), LOOPBACK, |_| {});
    Session::with(server, agent, false).await
}

#[tokio::test]
#[ignore = "hardware"]
async fn the_real_screen_is_shown_until_the_person_finishes() {
    set_alarm();
    let size = monitor();
    let text = images::text(size.0, size.1);
    let original = images::brightness(&text);
    let poster = Poster::show(size, vec![text], Duration::MAX);
    let mut session = session().await;

    // It gets sharp, and then nothing else is sent.
    let started = Instant::now();
    let (frames, told) = until_still(&mut session.media).await;
    let last_at = frames.last().unwrap().received_at - started;
    let decoder = Decoder::new(EncoderConfig {
        width: size.0,
        height: size.1,
        fps: 60,
        bitrate_bps: 0,
    });
    // Each one needs those before, but only two are compared: without optimizing
    // each takes 0.1 s, and there may be over 150.
    let mut shown = frames.iter().map(|frame| {
        assert!(frame.decodable, "something was lost");
        decoder.show(&EncodedFrame {
            annex_b: frame.annex_b.clone(),
            keyframe: false,
            captured_at: frame.received_at,
        })
    });
    let likeness = |shown| decoder.likeness(&shown, &original);
    let first = shown.next().map(likeness).unwrap();
    let last = shown.reduce(|_, next| next).map_or(first, likeness);
    println!(
        "{} images of {size:?}: {first:.0} dB, {last:.0} dB; the last one {last_at:.1?} \
         after connecting, and none in {STILL:?}",
        frames.len(),
    );
    assert!(last > 33.0, "not what is on the screen, or not sharp");

    // How everything is, without waiting for it to change.
    let protected = |m: &&ControlMessage| matches!(m, ControlMessage::ScreenProtected(_));
    let protected: Vec<_> = told.iter().filter(protected).collect();
    assert_eq!(protected, [&ControlMessage::ScreenProtected(false)]);
    let first = |what: fn(&ControlMessage) -> bool| told.iter().position(what);
    let shape = first(|m| matches!(m, ControlMessage::CursorShape { .. }));
    let position = first(|m| matches!(m, ControlMessage::Cursor { .. }));
    println!("shape {shape:?}, position {position:?}, of {}", told.len());
    assert!(position.is_some() && shape.is_some_and(|shape| Some(shape) < position));
    let stats = |m: &ControlMessage| matches!(m, ControlMessage::Stats { relayed: false, .. });
    assert!(told.iter().any(stats));

    // The last image again.
    session.media.request_keyframe();
    let again = session.media.frame().await;
    let asked = again.annex_b.len();
    println!("asked for again: {} KB", asked / 1000);
    assert!(again.keyframe, "a request on a still screen");

    session.agent.ask(AgentCommand::Finish).await;
    assert_eq!(session.media.farewell().await, EndReason::ClientFinished);
    assert_eq!(session.agent.ended().await, EndReason::ClientFinished);
    let result = session.agent.screen.result.clone();
    until("the capture ends", || result.lock().unwrap().is_some()).await;
    assert!(matches!(*result.lock().unwrap(), Some(Ok(()))));
    drop(poster);
}

/// Processor time that this process has used, without that of those threads.
fn processor_time(without: &[HANDLE]) -> Duration {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    let sum = |a: &FILETIME, b: &FILETIME| {
        let ticks = |t: &FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        Duration::from_nanos(100 * (ticks(a) + ticks(b)))
    };
    // SAFETY: the threads are alive, and the rest are out parameters.
    unsafe {
        GetProcessTimes(GetCurrentProcess(), created, exited, kernel, user).unwrap();
        let mut total = sum(kernel, user);
        for thread in without {
            GetThreadTimes(*thread, created, exited, kernel, user).unwrap();
            total = total.saturating_sub(sum(kernel, user));
        }
        total
    }
}

/// Something like a film: noise that changes everywhere, on a still page.
fn film((width, height): (u32, u32)) -> Vec<Pixels> {
    let page = images::text(width, height);
    let image = |n: u32| {
        let mut pixels = page.clone();
        for (i, pixel) in (0..).zip(&mut pixels) {
            let (x, y) = (i % width, i / width);
            if (width / 6..width * 5 / 6).contains(&x) && (height / 6..height * 5 / 6).contains(&y)
            {
                // Spots of 8 x 8 that move at different speeds.
                let (column, row) = (x / 8 + n * (1 + y / 8 % 3), y / 8);
                let hash = (column ^ row.wrapping_mul(0x9e37_79b9)).wrapping_mul(0x85eb_ca77);
                let [r, g, b, _] = (hash ^ hash >> 15).to_le_bytes();
                *pixel = [64 + b / 2, 64 + g / 2, 64 + r / 2, 0];
            }
        }
        pixels
    };
    (0..16).map(image).collect()
}

/// It only measures: what the client's side takes of a processor, with its
/// session, its connection and the server, but without the technician or what
/// paints the window.
#[tokio::test]
#[ignore = "hardware"]
async fn processor_use() {
    let size = monitor();
    let text = || vec![images::text(size.0, size.1)];
    for (what, images, period) in [
        ("still", text(), Duration::MAX),
        ("film at 30", film(size), Duration::from_micros(33_333)),
        ("film at 60", film(size), Duration::from_micros(16_667)),
        // Whatever there is.
        ("uncovered", vec![], Duration::MAX),
    ] {
        set_alarm();
        let covered = !images.is_empty();
        let poster = covered.then(|| Poster::show(size, images, period));
        let mut session = session().await;
        // For it to be sharp, and the capacity known.
        tokio::time::sleep(Duration::from_secs(5)).await;
        session.media.frames_so_far();
        let painter = poster.as_ref().map(Poster::thread);
        let others = painter.into_iter().chain([&session.media.thread]);
        let others: Vec<_> = others
            .map(|thread| HANDLE(thread.as_raw_handle()))
            .collect();
        let (before, since) = (processor_time(&others), Instant::now());
        tokio::time::sleep(Duration::from_secs(8)).await;
        let used = processor_time(&others) - before;
        let time = since.elapsed();
        let frames = session.media.frames_so_far();
        println!(
            "{what}: {:.1} % of a core, {:.1} images/s, {:.1} Mbps",
            100.0 * used.as_secs_f64() / time.as_secs_f64(),
            frames.len() as f64 / time.as_secs_f64(),
            frames.iter().map(|f| f.annex_b.len()).sum::<usize>() as f64 * 8e-6
                / time.as_secs_f64(),
        );
        session.agent.ask(AgentCommand::Finish).await;
        assert_eq!(session.agent.ended().await, EndReason::ClientFinished);
    }
}
