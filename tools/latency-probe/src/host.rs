//! The client PC's side: captures, encodes and sends, and paints the clicks.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nx_media::{
    CaptureEvent, Capturer, Converter, Encoder, EncoderConfig, EncoderKind, Frame, Gpu, MediaError,
};
use nx_protocol::InputEvent;
use nx_transport::{Channel, HostEvent, HostPeer, VideoSender};
use tokio::sync::oneshot;

use crate::profile::{Profile, Rgb, colour_after};
use crate::window::{Moving, Target};

/// The targets are for 1080p, whatever the monitor has.
const SIZE: (u32, u32) = (1920, 1080);
/// Half of the most that the quality control will use.
const BITRATE: u32 = 10_000_000;
/// How long a request for a keyframe may wait on a still screen.
const PATIENCE: Duration = Duration::from_millis(50);

/// When a frame went through each stage.
pub struct FrameTimes {
    pub captured_at: Instant,
    pub converted_at: Instant,
    pub encoded_at: Instant,
    pub bytes: usize,
    pub keyframe: bool,
}

/// What the host noted down during a session.
pub struct Record {
    pub encoder: EncoderKind,
    pub frames: Vec<FrameTimes>,
    /// When each click arrived, and when its colour was painted.
    pub clicks: Vec<(Instant, Instant)>,
    /// Lowest, highest and last estimate of the capacity of the network.
    pub bandwidth: Option<[u32; 3]>,
}

pub struct Host {
    target: Arc<Target>,
    moving: Option<Moving>,
    stop: oneshot::Sender<()>,
    session: tauri::async_runtime::JoinHandle<SessionNotes>,
    video: JoinHandle<Result<(EncoderKind, Vec<FrameTimes>), MediaError>>,
}

#[derive(Default)]
struct SessionNotes {
    clicks: Vec<Instant>,
    bandwidth: Option<[u32; 3]>,
}

impl Host {
    /// Answers the offer of the viewer and starts working.
    pub async fn start(profile: &Profile, offer: &str) -> Result<(Self, String), String> {
        let (peer, answer) = HostPeer::accept_with(offer, &[], profile.net())
            .await
            .map_err(|e| e.to_string())?;
        let target = Arc::new(Target::open(colour_after(0)));
        let keyframe = Arc::new(AtomicBool::new(false));
        let (stop, stopped) = oneshot::channel();
        let video = thread::spawn({
            let (sender, keyframe, prefer) =
                (peer.video_sender(), keyframe.clone(), profile.encoder);
            move || stream(&sender, &keyframe, prefer)
        });
        let session = tauri::async_runtime::spawn(attend(peer, target.clone(), keyframe, stopped));
        let host = Self {
            target,
            moving: profile.moving.then(Moving::open),
            stop,
            session,
            video,
        };
        Ok((host, answer))
    }

    pub fn paint(&self, colour: Rgb) {
        self.target.paint(colour);
    }

    /// Ends the session and closes the windows.
    pub async fn finish(self) -> Result<Record, String> {
        let _ = self.stop.send(());
        let notes = self.session.await.map_err(|e| e.to_string())?;
        // It ends by itself, now that the connection is closed.
        let video = self.video.join().map_err(|_| "the video thread panicked")?;
        let (encoder, frames) = video.map_err(|e| e.to_string())?;
        drop(self.moving);
        let target = Arc::into_inner(self.target).ok_or("the window is still in use")?;
        Ok(Record {
            encoder,
            frames,
            clicks: notes.clicks.into_iter().zip(target.close()).collect(),
            bandwidth: notes.bandwidth,
        })
    }
}

/// Reacts to what comes from the viewer until told to stop.
async fn attend(
    mut peer: HostPeer,
    target: Arc<Target>,
    keyframe: Arc<AtomicBool>,
    mut stopped: oneshot::Receiver<()>,
) -> SessionNotes {
    let mut notes = SessionNotes::default();
    loop {
        let event = tokio::select! {
            event = peer.next_event() => event,
            _ = &mut stopped => break,
        };
        match event {
            Some(HostEvent::Data(Channel::Input, data)) => {
                let now = Instant::now();
                let click = serde_json::from_slice::<InputEvent>(&data);
                if let Ok(InputEvent::MouseButton {
                    button: 0,
                    down: true,
                }) = click
                {
                    notes.clicks.push(now);
                    target.paint(colour_after(notes.clicks.len()));
                }
            }
            Some(HostEvent::KeyframeRequested) => keyframe.store(true, Ordering::Relaxed),
            Some(HostEvent::Bandwidth(bps)) => {
                let [lowest, highest, _] = notes.bandwidth.unwrap_or([bps; 3]);
                notes.bandwidth = Some([lowest.min(bps), highest.max(bps), bps]);
            }
            Some(_) => {}
            None => break,
        }
    }
    peer.close().await;
    notes
}

/// Captures and encodes only what can leave at once, until the connection ends.
fn stream(
    sender: &VideoSender,
    keyframe: &AtomicBool,
    prefer: EncoderKind,
) -> Result<(EncoderKind, Vec<FrameTimes>), MediaError> {
    let gpu = Gpu::primary()?;
    let mut capturer = Capturer::new(&gpu)?;
    let mut converter = Converter::new(&gpu)?;
    let config = EncoderConfig {
        width: SIZE.0,
        height: SIZE.1,
        fps: 60,
        bitrate_bps: BITRATE,
    };
    let mut encoder = Encoder::new(&gpu, config, prefer)?;
    let mut last: Option<Frame> = None;
    let mut frames = Vec::new();
    while sender.wait_ready() {
        match capturer.next(PATIENCE)? {
            CaptureEvent::Frame(frame) => {
                last = Some(converter.convert(&frame, SIZE.0, SIZE.1)?);
            }
            // On a still screen nothing new comes, but the viewer needs it.
            CaptureEvent::Idle if keyframe.load(Ordering::Relaxed) => {
                if let Some(last) = &mut last {
                    // An old time would look like a very late image.
                    last.captured_at = Instant::now();
                }
            }
            _ => continue,
        }
        let Some(image) = &last else { continue };
        let converted_at = Instant::now();
        let forced = keyframe.swap(false, Ordering::Relaxed);
        let Some(encoded) = encoder.encode(image, forced)? else {
            continue;
        };
        frames.push(FrameTimes {
            captured_at: encoded.captured_at,
            converted_at,
            encoded_at: Instant::now(),
            bytes: encoded.annex_b.len(),
            keyframe: encoded.keyframe,
        });
        sender.send(encoded);
    }
    Ok((encoder.kind(), frames))
}
