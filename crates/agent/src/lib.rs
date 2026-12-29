//! The client's session: it shows a code, lets in the technician who knows it
//! if the person accepts, and joins the screen and the keyboard to the
//! connection.
//!
//! Neither the server nor the technician is trusted. What protects the person:
//!
//! 1. Each code has 8 digits that never leave this PC, except on its screen.
//!    `nx-trust` proves with them who sends each message of the negotiation.
//! 2. Until the first message of a technician opens, any failure is a wrong
//!    code: it costs one of its three attempts. Any failure after that ends
//!    everything with `EndReason::Security`.
//! 3. Nothing is captured, and no connection is opened, until the person
//!    accepts that very request.
//! 4. Every ending, and every cut, lifts the keys that are still down before
//!    anything else, and waits for it for a moment.
//! 5. After a cut only an offer that opens with the same key brings the session
//!    back, only within 30 s, and only with what the person had allowed. After
//!    the end nothing does.
//!
//! Every wait has a limit: the server may hide, delay, repeat, reorder or make
//! up any message.
//!
//! # Logs
//!
//! Events of this crate never hold the code, the SDP, what is typed, an image
//! or the technician's name. Some of its libraries do write such things, so
//! applications must use [`log_filter`].

mod board;
mod director;
mod hands;
mod limits;
mod live;
mod recovery;
mod screen;
mod session;
mod turns;
mod video;

use std::fmt;
use std::sync::Arc;

use nx_input::InputSink;
use nx_protocol::EndReason;
use nx_signal::Server;
#[cfg(feature = "test-net")]
use nx_transport::TestNet;
use tokio::sync::mpsc;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;

pub use nx_protocol::Permissions;
pub use nx_signal::{AddressError, ServerAddress};
pub use screen::{Screen, Timer};
#[cfg(feature = "test-net")]
pub use video::Video;
pub use video::{VideoLink, VideoSource};

/// What the person asks for. Whatever makes no sense at that moment is ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentCommand {
    /// Shows another code. The one before no longer serves.
    NewCode,
    /// Lets in the technician of that request. `view: false` is a rejection.
    Accept {
        request: u32,
        permissions: Permissions,
    },
    Reject {
        request: u32,
    },
    /// Ends the session.
    Finish,
}

#[derive(Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// A code to dictate, secret included. There is no event when its time is
    /// over.
    Code { display: String, expires_in_s: u32 },
    /// A technician who knows the code asks to connect. The number tells this
    /// request from any other. The name comes from the server, which nobody
    /// has verified, and may be empty.
    ConsentRequested { request: u32, technician: String },
    /// The technician is connected and may be seeing the screen. It is said again
    /// each time that it comes back after a cut.
    Started {
        technician: String,
        permissions: Permissions,
    },
    /// The connection was lost. For 30 s the same technician may come back without
    /// asking, with the same permissions, and then there is another `Started`.
    /// Meanwhile nothing is captured and nothing is down.
    Reconnecting,
    /// The request or the session is over, and everything is closed. Nothing
    /// that the technician pressed is still down, unless the mouse and the
    /// keyboard are stuck.
    Ended(EndReason),
    /// Three attempts with that code failed, and it no longer serves.
    CodeInvalidated,
    /// The code shown no longer serves. There will be another one as soon as
    /// the server answers.
    ServerUnreachable,
}

// Written by hand so that neither the code nor the name reaches a log.
impl fmt::Debug for AgentEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code {
                display: _,
                expires_in_s,
            } => f
                .debug_struct("Code")
                .field("display", &"***")
                .field("expires_in_s", expires_in_s)
                .finish(),
            Self::ConsentRequested {
                request,
                technician: _,
            } => f
                .debug_struct("ConsentRequested")
                .field("request", request)
                .field("technician", &"***")
                .finish(),
            Self::Started {
                technician: _,
                permissions,
            } => f
                .debug_struct("Started")
                .field("technician", &"***")
                .field("permissions", permissions)
                .finish(),
            Self::Reconnecting => f.write_str("Reconnecting"),
            Self::Ended(reason) => f.debug_tuple("Ended").field(reason).finish(),
            Self::CodeInvalidated => f.write_str("CodeInvalidated"),
            Self::ServerUnreachable => f.write_str("ServerUnreachable"),
        }
    }
}

pub struct AgentConfig {
    server: ServerAddress,
    video: Arc<dyn VideoSource>,
    input: Box<dyn InputSink>,
    net: Net,
}

/// How it introduces itself to the server: this crate is the client's program
/// without its window.
const PROGRAM: &str = concat!("nx-client/", env!("CARGO_PKG_VERSION"));

/// The network of the tests, if any.
#[derive(Clone, Copy, Default)]
struct Net {
    #[cfg(feature = "test-net")]
    simulated: Option<TestNet>,
}

impl Net {
    fn server(self, address: ServerAddress) -> Server {
        let server = Server::new(address, PROGRAM);
        #[cfg(feature = "test-net")]
        let server = server.vouched_by(self.simulated.and_then(|net| net.relay_ca));
        server
    }
}

impl AgentConfig {
    pub fn new(
        server: ServerAddress,
        video: Arc<dyn VideoSource>,
        input: Box<dyn InputSink>,
    ) -> Self {
        Self {
            server,
            video,
            input,
            net: Net::default(),
        }
    }

    /// Connects to the technician through a simulated network. Its
    /// `relay_ca` may vouch for the server too.
    #[cfg(feature = "test-net")]
    pub fn simulated(mut self, net: TestNet) -> Self {
        self.net.simulated = Some(net);
        self
    }
}

/// Starts working in the background. It connects to nobody until the first
/// `NewCode`.
///
/// Dropping either end of the channels finishes the session, if there is one,
/// and everything else. The app should read the events as they come: with too
/// many unread, the session waits.
///
/// **Before the process exits** during a session, the app has to send `Finish`
/// and wait for `Ended`, which takes a few seconds at most. Exiting runs no
/// destructors, so nobody would lift the keys that the technician has down.
///
/// # Panics
///
/// Outside of a Tokio runtime.
pub fn spawn(cfg: AgentConfig) -> (mpsc::Sender<AgentCommand>, mpsc::Receiver<AgentEvent>) {
    let (commands_tx, commands) = mpsc::channel(limits::MAX_APP_QUEUE);
    let (events, events_rx) = mpsc::channel(limits::MAX_APP_QUEUE);
    tokio::spawn(session::run(cfg, commands, events));
    (commands_tx, events_rx)
}

/// The only logs that an application with this crate may write from it and
/// from its libraries: the WebSocket one writes whole messages, and those of
/// the connection to the technician, details of the session.
pub fn log_filter(level: LevelFilter) -> Targets {
    let libraries = level.min(LevelFilter::WARN);
    Targets::new()
        .with_target(env!("CARGO_CRATE_NAME"), level)
        .with_target("nx_signal", level)
        .with_target("str0m", libraries)
        .with_target("stun", libraries)
        .with_target("turn", libraries)
}
