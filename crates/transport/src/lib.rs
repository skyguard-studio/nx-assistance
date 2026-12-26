//! The client PC's side of the WebRTC connection.
//!
//! It sends video and exchanges messages over three data channels. Everything
//! that arrives comes from an untrusted peer: this crate limits its size and
//! amount and does not look inside.
//!
//! The tests that connect need the simulated network:
//! `cargo test -p nx-transport --features test-net`.
//!
//! Nothing here logs. `str0m` does, through `tracing`: below the `warn` level
//! it includes session details, so no application may record that level for it.
//! The same goes for `turn` and `stun`, through `log`.

mod host;
#[cfg(feature = "test-net")]
mod impair;
mod relay;
mod socket;
mod video;

use std::fmt;

pub use host::HostPeer;
#[cfg(feature = "test-net")]
pub use impair::TestNet;
pub use relay::allocate;
pub use video::VideoSender;

/// The data channels, which the technician opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// Mouse movement: unordered and never sent again.
    Pointer,
    /// Keys, buttons and wheel: reliable and ordered.
    Input,
    /// Everything else: reliable and ordered.
    Control,
}

impl Channel {
    const ALL: [Self; 3] = [Self::Pointer, Self::Input, Self::Control];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Pointer => "pointer",
            Self::Input => "input",
            Self::Control => "control",
        }
    }

    fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|ch| ch.label() == label)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum HostEvent {
    /// The peer proved that it holds the key announced in its offer.
    ///
    /// `relayed` says whether the packets went through a relay at that moment,
    /// this side's or one that the offer lists. This side cannot know of a
    /// relay that the offer does not list, nor by which path the technician
    /// answers, and there is no other event if the path changes later. The
    /// offer is not checked: it is only for information.
    Connected {
        relayed: bool,
    },
    /// The connection is over, or was never made. It is the last event.
    Disconnected(Ending),
    /// The next frame must be a keyframe: the others are being discarded.
    KeyframeRequested,
    /// Estimated capacity towards the technician, in bits per second.
    Bandwidth(u32),
    Data(Channel, Vec<u8>),
}

// Written by hand so that keys and clipboards never reach a log.
impl fmt::Debug for HostEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connected { relayed } => f
                .debug_struct("Connected")
                .field("relayed", relayed)
                .finish(),
            Self::Disconnected(ending) => f.debug_tuple("Disconnected").field(ending).finish(),
            Self::KeyframeRequested => f.write_str("KeyframeRequested"),
            Self::Bandwidth(bps) => f.debug_tuple("Bandwidth").field(bps).finish(),
            Self::Data(channel, data) => f
                .debug_tuple("Data")
                .field(channel)
                .field(&format_args!("{} bytes", data.len()))
                .finish(),
        }
    }
}

/// Why a connection ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Ending {
    /// Whoever answered does not hold the key announced in the offer: somebody
    /// is in the way. It is noticed before anything is sent or received.
    WrongKey,
    /// Anything else: nobody answered, the network was lost, one of the sides
    /// closed, or something failed.
    #[default]
    Lost,
}

/// Why something failed. It never quotes the SDP nor what was being sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportError {
    /// The offer is not valid SDP, or its parts contradict each other.
    MalformedOffer,
    /// The offer does not announce a SHA-256 key fingerprint.
    MissingFingerprint,
    /// The offer must have one media section, for receiving video only.
    UnexpectedMedia,
    /// The offer does not accept H.264 in fragments (packetization mode 1).
    H264NotOffered,
    /// No network interface can be used.
    NoNetwork,
    /// The message is larger than `MAX_CHANNEL_BYTES`.
    MessageTooLarge,
    /// Too many messages are waiting to be sent.
    QueueFull,
    /// The connection is over or the technician closed that channel.
    ChannelClosed,
    /// The network thread could not start.
    ThreadFailed,
    /// None of the addresses of the relay is of a kind that can be used.
    RelayUnsupported,
    /// The relay did not answer in time, or its name is not known.
    RelayUnreachable,
    /// The relay did not prove who it is. It got no credentials.
    RelayUntrusted,
    /// The relay answered, but does not give the service: usually because the
    /// credentials are wrong or have expired.
    RelayRefused,
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MalformedOffer => "malformed offer",
            Self::MissingFingerprint => "the offer has no SHA-256 fingerprint",
            Self::UnexpectedMedia => "the offer must have a single receive-only video section",
            Self::H264NotOffered => "the offer does not accept H.264",
            Self::NoNetwork => "no usable network interface",
            Self::MessageTooLarge => "message too large",
            Self::QueueFull => "too many messages waiting to be sent",
            Self::ChannelClosed => "channel closed",
            Self::ThreadFailed => "the network thread could not start",
            Self::RelayUnsupported => "no relay address of a supported kind",
            Self::RelayUnreachable => "the relay does not answer",
            Self::RelayUntrusted => "the relay has no valid certificate",
            Self::RelayRefused => "the relay refused the service",
        })
    }
}

impl std::error::Error for TransportError {}

/// Cargo skips the files in `tests` without a word, so this says it.
#[cfg(all(test, not(feature = "test-net")))]
#[test]
#[ignore = "the connection tests did not run: they need --features test-net"]
fn connection_tests() {}
