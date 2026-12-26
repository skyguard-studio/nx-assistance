//! The client PC's side: the screen of the product, timed, and what paints the
//! clicks.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use nx_agent::{Screen, Timer, Video, VideoLink, VideoSource};
use nx_media::{EncodedFrame, EncoderKind, MediaError};
use nx_protocol::InputEvent;
use nx_transport::{Channel, HostEvent, HostPeer};
use tokio::sync::oneshot;

use crate::profile::{Profile, Rgb, colour_after};
use crate::window::{Moving, Target};

/// The targets are for 1080p, whatever the monitor has.
const SIZE: (u32, u32) = (1920, 1080);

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
    video: VideoNotes,
}

/// What is noted down of the video, on its own thread.
#[derive(Clone, Default)]
struct VideoNotes(Arc<Mutex<VideoRecord>>);

#[derive(Default)]
struct VideoRecord {
    converted_at: Option<Instant>,
    encoder: Option<EncoderKind>,
    frames: Vec<FrameTimes>,
    result: Option<Result<(), MediaError>>,
}

impl VideoNotes {
    fn record(&self) -> MutexGuard<'_, VideoRecord> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Timer for VideoNotes {
    fn encoding(&self) {
        self.record().converted_at = Some(Instant::now());
    }

    fn encoded(&self, frame: &EncodedFrame, by: EncoderKind) {
        let encoded_at = Instant::now();
        let mut record = self.record();
        record.encoder = Some(by);
        let times = FrameTimes {
            captured_at: frame.captured_at,
            converted_at: record.converted_at.unwrap_or(encoded_at),
            encoded_at,
            bytes: frame.annex_b.len(),
            keyframe: frame.keyframe,
        };
        record.frames.push(times);
    }
}

/// The screen of the product, of which it is also known how it ends.
struct Measured {
    screen: Screen<VideoNotes>,
    notes: VideoNotes,
}

impl VideoSource for Measured {
    fn run(&self, link: &VideoLink) -> Result<(), MediaError> {
        let result = self.screen.run(link);
        self.notes.record().result = Some(result.clone());
        result
    }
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
        let (stop, stopped) = oneshot::channel();
        let notes = VideoNotes::default();
        let source = Measured {
            screen: Screen::measured(SIZE, profile.encoder, notes.clone()),
            notes: notes.clone(),
        };
        let video = Video::start(Arc::new(source), peer.video_sender());
        let session = tauri::async_runtime::spawn(attend(peer, video, target.clone(), stopped));
        let host = Self {
            target,
            moving: profile.moving.then(Moving::open),
            stop,
            session,
            video: notes,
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
        let video = std::mem::take(&mut *self.video.record());
        let result = video.result.ok_or("the video thread panicked")?;
        result.map_err(|e| e.to_string())?;
        drop(self.moving);
        let target = Arc::into_inner(self.target).ok_or("the window is still in use")?;
        Ok(Record {
            encoder: video.encoder.ok_or("no image was encoded")?,
            frames: video.frames,
            clicks: notes.clicks.into_iter().zip(target.close()).collect(),
            bandwidth: notes.bandwidth,
        })
    }
}

/// Reacts to what comes from the viewer until told to stop. Everything is closed
/// when it returns.
async fn attend(
    mut peer: HostPeer,
    video: Video,
    target: Arc<Target>,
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
            Some(HostEvent::KeyframeRequested) => video.want_keyframe(),
            Some(HostEvent::Bandwidth(bps)) => {
                let [lowest, highest, _] = notes.bandwidth.unwrap_or([bps; 3]);
                notes.bandwidth = Some([lowest.min(bps), highest.max(bps), bps]);
                video.set_bandwidth(bps);
            }
            Some(_) => {}
            None => break,
        }
    }
    peer.close().await;
    // It ends by itself, now that the connection is closed.
    video.ended().await;
    notes
}
