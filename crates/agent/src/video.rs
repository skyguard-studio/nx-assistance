//! Where the image of the screen comes from.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread;

use nx_media::{EncodedFrame, MediaError};
use nx_protocol::ControlMessage;
use nx_transport::{TransportError, VideoSender};
use tracing::warn;

use crate::board::Board;

/// Captures and encodes the screen.
pub trait VideoSource: Send + Sync + 'static {
    /// Sends images until [`VideoLink::wait_ready`] returns `false`, and then
    /// returns at once.
    ///
    /// Each session calls it once, and once more each time that the technician
    /// comes back after a cut, on a thread for it alone, and only after the person
    /// has accepted. So it can create, use and drop here what belongs to
    /// a single thread. It starts before the connection is ready, to get ready
    /// meanwhile.
    ///
    /// Returning before that, with an error or without it, or a panic, ends the
    /// session with `EndReason::ScreenUnavailable`. The error is logged, so it
    /// must not tell what is on the screen.
    fn run(&self, link: &VideoLink) -> Result<(), MediaError>;
}

/// What a source sees of its session. Only [`wait_ready`](Self::wait_ready) may
/// block.
pub struct VideoLink {
    sender: VideoSender,
    requests: Arc<Requests>,
    board: Arc<Board>,
    software_only: Arc<AtomicBool>,
}

/// What the session asks of the source.
#[derive(Default)]
struct Requests {
    keyframe: AtomicBool,
    /// The last estimate, or zero if there is no new one.
    bandwidth: AtomicU32,
    /// The connection goes through a relay.
    relayed: AtomicBool,
    /// The session is ending, although the connection may still be open.
    stopped: AtomicBool,
    /// The source was told that there is nothing more to do.
    told: AtomicBool,
}

impl VideoLink {
    /// Blocks until a frame encoded now would be sent at once, and returns
    /// `false` if the session is over instead. Capture and encode only then.
    pub fn wait_ready(&self) -> bool {
        let ready = self.sender.wait_ready() && !self.is_stopped();
        if !ready {
            self.requests.told.store(true, Ordering::Release);
        }
        ready
    }

    /// Sends a frame. The first one must be a keyframe, and they all come in
    /// order from this thread.
    pub fn send(&self, frame: EncodedFrame) {
        // It may be of something that changed after the end, while the source
        // waited for that. The connection is still open for the goodbye.
        if !self.is_stopped() {
            self.sender.send(frame);
        }
    }

    /// Whether the encoder of the graphics card has failed in this session, also
    /// before a cut.
    pub(crate) fn software_only(&self) -> &AtomicBool {
        &self.software_only
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.requests.stopped.load(Ordering::Acquire)
    }

    /// Tells the technician something about the screen, such as the cursor.
    ///
    /// Only the last message of each kind matters: if there was another one that
    /// has not left yet, this one takes its place. A shape of the cursor leaves
    /// before any position, so tell it before the first one that uses it. Say
    /// nothing before the first `true` of `wait_ready`: nobody is there yet.
    ///
    /// It returns the shape that had that place, if there was one: it will not
    /// leave. Any other shape reaches the technician before what is told later.
    pub fn tell(&self, message: ControlMessage) -> Option<ControlMessage> {
        self.board.put(message)
    }

    /// Whether the technician needs a keyframe. On a still screen, that means
    /// the last image again.
    pub fn keyframe_wanted(&self) -> bool {
        self.requests.keyframe.load(Ordering::Relaxed)
    }

    /// The same, and it counts as attended to: for just before encoding.
    pub fn take_keyframe_request(&self) -> bool {
        self.requests.keyframe.swap(false, Ordering::Relaxed)
    }

    /// The capacity of the network in bits per second, if there is a new
    /// estimate since the last call.
    pub fn take_bandwidth(&self) -> Option<u32> {
        match self.requests.bandwidth.swap(0, Ordering::Relaxed) {
            0 => None,
            bps => Some(bps),
        }
    }

    /// Whether the connection goes through a relay.
    pub fn relayed(&self) -> bool {
        self.requests.relayed.load(Ordering::Relaxed)
    }
}

/// Also after a panic of the source.
impl Drop for VideoLink {
    fn drop(&mut self) {
        self.board.finish();
    }
}

/// The session's end of a source at work.
///
/// Outside of this crate only the latency probe may have one: whoever starts it
/// shows the screen, and in the product the person has to accept that first.
pub struct Video {
    requests: Arc<Requests>,
    board: Arc<Board>,
}

impl Video {
    #[cfg(feature = "test-net")]
    pub fn start(source: Arc<dyn VideoSource>, sender: VideoSender) -> Self {
        Self::start_again(source, sender, Arc::default())
    }

    /// With what the session already knows of the encoder.
    pub(crate) fn start_again(
        source: Arc<dyn VideoSource>,
        sender: VideoSender,
        software_only: Arc<AtomicBool>,
    ) -> Self {
        let requests = Arc::new(Requests::default());
        let board = Arc::new(Board::default());
        let link = VideoLink {
            sender,
            requests: requests.clone(),
            board: board.clone(),
            software_only,
        };
        let started = thread::Builder::new()
            .name("nx-video".into())
            .spawn(move || {
                if let Err(error) = source.run(&link) {
                    warn!(%error, "the screen failed");
                }
            });
        // Then the board is finished too, as the closure was dropped.
        if started.is_err() {
            warn!("the thread of the screen could not start");
        }
        Self { requests, board }
    }

    /// What there is to tell the technician. `None` once it has returned, or
    /// panicked.
    pub async fn message(&self) -> Option<ControlMessage> {
        self.board.next().await
    }

    /// Leaves something else for the technician among what the source tells.
    pub(crate) fn tell(&self, message: ControlMessage) {
        self.board.put(message);
    }

    /// Sends one of those messages. `false` if there was no room for it: it will
    /// be the next one again, unless there is a newer one.
    pub(crate) fn pass_on(
        &self,
        message: ControlMessage,
        way: impl FnOnce(&ControlMessage) -> Result<(), TransportError>,
    ) -> bool {
        self.board.send(message, way)
    }

    /// Resolves when the source has returned. It loses what it still says.
    pub async fn ended(&self) {
        self.board.finished().await;
    }

    pub fn want_keyframe(&self) {
        self.requests.keyframe.store(true, Ordering::Relaxed);
    }

    pub fn set_bandwidth(&self, bps: u32) {
        self.requests.bandwidth.store(bps, Ordering::Relaxed);
    }

    pub fn set_relayed(&self, relayed: bool) {
        self.requests.relayed.store(relayed, Ordering::Relaxed);
    }

    /// No more images from now on, wherever the source is. What it still tells
    /// stays on the board.
    pub fn stop(&self) {
        self.requests.stopped.store(true, Ordering::Release);
    }

    /// Whether the source ended because it was told so, and not by itself.
    pub fn was_told(&self) -> bool {
        self.requests.told.load(Ordering::Acquire)
    }
}
