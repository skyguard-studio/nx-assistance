//! A session that the person accepted: the direct connection to the technician,
//! the screen, and the mouse and keyboard.

use std::sync::Arc;

use nx_input::InputSink;
use nx_protocol::{
    Answer, ControlMessage, EndReason, FromServer, IceServer, InputEvent, Permissions,
    decode_channel, encode,
};
use nx_transport::{Channel, Ending, HostEvent, HostPeer, TransportError};
use nx_trust::{Kind, SecureChannel};
use tokio::time::timeout;
use tracing::{info, warn};

use crate::limits::*;
use crate::session::{App, Request};
use crate::signal::Signal;
use crate::video::Video;
use crate::{AgentCommand, AgentEvent, Net, VideoSource};

/// Everything is closed when it returns, and nothing stays pressed even if it
/// is dropped before.
pub(crate) async fn run(
    app: &mut App,
    source: Arc<dyn VideoSource>,
    input: &mut dyn InputSink,
    net: Net,
    signal: Signal,
    request: Request,
    permissions: Permissions,
) -> EndReason {
    let mut hands = Hands {
        sink: input,
        allowed: permissions.control,
        failed: false,
    };
    let Request {
        technician,
        ice,
        mut channel,
        offer,
    } = request;

    let accepted = tokio::select! {
        accepted = timeout(ACCEPT_WITHIN, accept(&offer, &ice, net)) => accepted,
        () = finished(app) => return EndReason::ClientFinished,
    };
    let (mut peer, sdp) = match accepted {
        Ok(Ok(accepted)) => accepted,
        Ok(Err(error)) => {
            warn!(%error, "the technician cannot be accepted");
            return blame(error);
        }
        Err(_) => return EndReason::ConnectionLost,
    };
    let answer = encode(&Answer { sdp, permissions });
    let Ok(answer) = channel.seal(Kind::Answer, &answer) else {
        return EndReason::Security;
    };
    signal.relay(answer);

    let video = Video::start(source, peer.video_sender());
    let mut session = Session {
        app,
        hands: &mut hands,
        peer: &mut peer,
        video,
        signal: Some(signal),
        channel,
        connected: false,
    };
    let reason = session.attend(technician, permissions).await;
    let Session {
        mut video,
        signal,
        channel,
        connected,
        ..
    } = session;
    // First of all, as the rest takes time.
    drop(hands);
    video.stop();
    say_goodbye(reason, connected, &mut peer, signal, channel).await;
    let _ = timeout(CLOSE_WITHIN, peer.close()).await;
    if timeout(SOURCE_STOPS_WITHIN, video.ended()).await.is_err() {
        warn!("the screen source has not stopped");
    }
    reason
}

async fn accept(
    offer: &str,
    ice: &[IceServer],
    #[cfg_attr(not(feature = "test-net"), expect(unused_variables))] net: Net,
) -> Result<(HostPeer, String), TransportError> {
    #[cfg(feature = "test-net")]
    if let Some(net) = net.simulated {
        return HostPeer::accept_with(offer, ice, net).await;
    }
    HostPeer::accept(offer, ice).await
}

/// Resolves when the person, or the app, wants to end.
async fn finished(app: &mut App) {
    while app
        .command()
        .await
        .is_ok_and(|command| command != AgentCommand::Finish)
    {}
}

/// The offer was signed by the technician, so what is wrong with it is not the
/// fault of the network.
fn blame(error: TransportError) -> EndReason {
    match error {
        TransportError::MalformedOffer
        | TransportError::MissingFingerprint
        | TransportError::UnexpectedMedia
        | TransportError::H264NotOffered => EndReason::Security,
        _ => EndReason::ConnectionLost,
    }
}

/// Tells the technician why, if that is of any use and there is a way.
async fn say_goodbye(
    reason: EndReason,
    connected: bool,
    peer: &mut HostPeer,
    signal: Option<Signal>,
    mut channel: SecureChannel,
) {
    if !matches!(
        reason,
        EndReason::ClientFinished | EndReason::ScreenUnavailable
    ) {
        return;
    }
    if connected {
        let end = encode(&ControlMessage::End { reason });
        if peer.send(Channel::Control, end).is_ok() {
            // It closes when it hears that, so this is usually short.
            let closed = async { while peer.next_event().await.is_some() {} };
            let _ = timeout(FAREWELL_WITHIN, closed).await;
        }
    } else if let Some(signal) = signal
        && let Ok(end) = channel.seal(Kind::End, &encode(&reason))
    {
        signal.relay(end);
    }
}

struct Session<'a, 'b> {
    app: &'a mut App,
    hands: &'a mut Hands<'b>,
    peer: &'a mut HostPeer,
    video: Video,
    /// `None` once this session has no place in the server any more. It goes on
    /// without it.
    signal: Option<Signal>,
    /// Kept for as long as the session: it is what tells its technician from
    /// anybody else.
    channel: SecureChannel,
    connected: bool,
}

impl Session<'_, '_> {
    /// Until something ends it.
    async fn attend(&mut self, technician: String, permissions: Permissions) -> EndReason {
        let mut video_works = true;
        loop {
            tokio::select! {
                // First the person, whom nobody can keep waiting. The screen
                // last: if it fails right after connecting, `Connected` waits
                // before, and the person must know that somebody was there.
                biased;
                () = finished(self.app) => return EndReason::ClientFinished,
                event = self.peer.next_event() => match event {
                    Some(HostEvent::Connected { .. }) => {
                        info!(control = permissions.control, "started");
                        self.connected = true;
                        let started = AgentEvent::Started {
                            technician: technician.clone(),
                            permissions,
                        };
                        if self.app.tell(started).await.is_err() {
                            return EndReason::ClientFinished;
                        }
                    }
                    Some(HostEvent::Data(channel, data)) => {
                        if let Err(reason) = self.hear(channel, &data) {
                            return reason;
                        }
                    }
                    Some(HostEvent::KeyframeRequested) => self.video.want_keyframe(),
                    Some(HostEvent::Bandwidth(bps)) => self.video.set_bandwidth(bps),
                    // Somebody else answered in the technician's place.
                    Some(HostEvent::Disconnected(Ending::WrongKey)) => {
                        return EndReason::Security;
                    }
                    Some(HostEvent::Disconnected(Ending::Lost)) | None => {
                        return EndReason::ConnectionLost;
                    }
                },
                message = next_of(&mut self.signal) => {
                    if let Err(reason) = self.hear_server(message) {
                        return reason;
                    }
                }
                message = self.video.messages.recv(), if video_works => match message {
                    Some(message) => {
                        // It fails with too many waiting, or once the
                        // connection is ending. None is worth ending for.
                        let _ = self.peer.send(Channel::Control, encode(&message));
                    }
                    // The connection is over, and says so right after.
                    None if self.video.was_told() => video_works = false,
                    None => return EndReason::ScreenUnavailable,
                }
            }
        }
    }

    /// Something that the technician sent directly.
    fn hear(&mut self, channel: Channel, data: &[u8]) -> Result<(), EndReason> {
        match channel {
            Channel::Pointer | Channel::Input => {
                let event = decode_channel(data).map_err(|_| EndReason::Security)?;
                self.hands.apply(&event);
                Ok(())
            }
            Channel::Control => match decode_channel(data) {
                Ok(ControlMessage::End { .. }) => Err(EndReason::TechnicianFinished),
                // The others are for this side to say.
                _ => Err(EndReason::Security),
            },
        }
    }

    /// Something that came through the server, or that it says.
    fn hear_server(&mut self, message: Option<FromServer>) -> Result<(), EndReason> {
        match message {
            Some(FromServer::Relay { payload }) => match self.channel.open(&payload) {
                Ok((Kind::End, _)) => Err(EndReason::TechnicianFinished),
                _ => Err(EndReason::Security),
            },
            // From now on it could only bring messages of others, who can do
            // nothing with this code.
            None | Some(FromServer::PeerLeft | FromServer::PeerJoined { .. }) => {
                self.signal = None;
                Ok(())
            }
            Some(_) => Ok(()),
        }
    }
}

async fn next_of(signal: &mut Option<Signal>) -> Option<FromServer> {
    match signal {
        Some(signal) => signal.next().await,
        None => std::future::pending().await,
    }
}

/// The technician's hands on this PC. Dropping it lifts whatever is down.
struct Hands<'a> {
    sink: &'a mut dyn InputSink,
    allowed: bool,
    /// Whether an event had no effect: it is logged once.
    failed: bool,
}

impl Hands<'_> {
    fn apply(&mut self, event: &InputEvent) {
        if !self.allowed {
            return;
        }
        if let Err(error) = self.sink.apply(event)
            && !self.failed
        {
            self.failed = true;
            warn!(%error, "some input has no effect");
        }
    }
}

impl Drop for Hands<'_> {
    fn drop(&mut self) {
        if let Err(error) = self.sink.apply(&InputEvent::ReleaseAll) {
            warn!(%error, "keys may still be down");
        }
    }
}
