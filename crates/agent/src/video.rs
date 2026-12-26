//! Where the image of the screen comes from.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread;

use nx_media::{EncodedFrame, MediaError};
use nx_protocol::ControlMessage;
use nx_transport::VideoSender;
use tokio::sync::mpsc;
use tracing::warn;

use crate::limits::MAX_VIDEO_MESSAGES;

/// Captures and encodes the screen.
pub trait VideoSource: Send + Sync + 'static {
    /// Sends images until [`VideoLink::wait_ready`] returns `false`, and then
    /// returns at once.
    ///
    /// Each session calls it once, on a thread for it alone, and only after the
    /// person has accepted. So it can create, use and drop here what belongs to
    /// a single thread. It starts before the connection is ready, to get ready
    /// meanwhile.
    ///
    /// Returning before that, with an error or without it, or a panic, ends the
    /// session with `EndReason::ScreenUnavailable`. The error is logged, so it
    /// must not tell what is on the screen.
    fn run(&self, link: &VideoLink) -> Result<(), MediaError>;
}

/// What a source sees of its session. Only [`wait_ready`](Self::wait_ready) and
/// [`tell`](Self::tell) may block.
pub struct VideoLink {
    sender: VideoSender,
    requests: Arc<Requests>,
    messages: mpsc::Sender<ControlMessage>,
}

/// What the session asks of the source.
#[derive(Default)]
struct Requests {
    keyframe: AtomicBool,
    /// The last estimate, or zero if there is no new one.
    bandwidth: AtomicU32,
    /// The session is ending, although the connection may still be open.
    stopped: AtomicBool,
    /// The source was told that there is nothing more to do.
    told: AtomicBool,
}

impl VideoLink {
    /// Blocks until a frame encoded now would be sent at once, and returns
    /// `false` if the session is over instead. Capture and encode only then.
    pub fn wait_ready(&self) -> bool {
        let ready = self.sender.wait_ready() && !self.requests.stopped.load(Ordering::Acquire);
        if !ready {
            self.requests.told.store(true, Ordering::Release);
        }
        ready
    }

    /// Sends a frame. The first one must be a keyframe, and they all come in
    /// order from this thread.
    pub fn send(&self, frame: EncodedFrame) {
        self.sender.send(frame);
    }

    /// Tells the technician something about the screen, such as the cursor.
    /// It waits if there are too many messages before it. Say nothing before the
    /// first `true` of `wait_ready`: with nobody there yet, too many are lost.
    pub fn tell(&self, message: ControlMessage) {
        // It fails if the session is over, which `wait_ready` will tell.
        let _ = self.messages.blocking_send(message);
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
}

/// The session's end of a source at work.
pub(crate) struct Video {
    requests: Arc<Requests>,
    /// What the source tells the technician. It ends when the source returns,
    /// or panics.
    pub messages: mpsc::Receiver<ControlMessage>,
}

impl Video {
    pub fn start(source: Arc<dyn VideoSource>, sender: VideoSender) -> Self {
        let requests = Arc::new(Requests::default());
        let (messages_tx, messages) = mpsc::channel(MAX_VIDEO_MESSAGES);
        let link = VideoLink {
            sender,
            requests: requests.clone(),
            messages: messages_tx,
        };
        let started = thread::Builder::new()
            .name("nx-video".into())
            .spawn(move || {
                if let Err(error) = source.run(&link) {
                    warn!(%error, "the screen failed");
                }
            });
        // Then `messages` ends too, as the closure was dropped.
        if started.is_err() {
            warn!("the thread of the screen could not start");
        }
        Self { requests, messages }
    }

    /// Resolves when the source has returned. It loses what it still says.
    pub async fn ended(&mut self) {
        while self.messages.recv().await.is_some() {}
    }

    pub fn want_keyframe(&self) {
        self.requests.keyframe.store(true, Ordering::Relaxed);
    }

    pub fn set_bandwidth(&self, bps: u32) {
        self.requests.bandwidth.store(bps, Ordering::Relaxed);
    }

    /// No more images, from now on.
    pub fn stop(&self) {
        self.requests.stopped.store(true, Ordering::Release);
    }

    /// Whether the source ended because it was told so, and not by itself.
    pub fn was_told(&self) -> bool {
        self.requests.told.load(Ordering::Acquire)
    }
}
