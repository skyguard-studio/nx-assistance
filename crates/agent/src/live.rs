//! A session that the person accepted: the direct connection to the technician,
//! the screen, and the mouse and keyboard.

use std::future::pending;
use std::pin::pin;
use std::sync::Arc;

use futures_util::FutureExt;
use nx_protocol::{
    Answer, ControlMessage, EndReason, FromServer, IceServer, Permissions, decode_channel, encode,
};
use nx_transport::{Channel, Ending, HostEvent, HostPeer, TransportError};
use nx_trust::{Kind, SecureChannel};
use tokio::task::yield_now;
use tokio::time::{Instant, sleep_until, timeout};
use tracing::{info, warn};

use crate::hands::{Grip, GripNews, Hands};
use crate::limits::*;
use crate::session::{App, Request};
use crate::signal::Signal;
use crate::turns::Turns;
use crate::video::Video;
use crate::{AgentEvent, Net, VideoSource};

/// Everything is closed when it returns, and nothing stays pressed even if it
/// is dropped before.
pub(crate) async fn run(
    app: &mut App,
    source: Arc<dyn VideoSource>,
    hands: &mut Hands,
    net: Net,
    signal: Signal,
    request: Request,
    permissions: Permissions,
) -> EndReason {
    let Request {
        technician,
        ice,
        channel,
        offer,
    } = request;
    let mut detour = Detour {
        signal: Some(signal),
        channel,
    };
    let reason = match prepare(app, hands, &mut detour, &offer, &ice, net, permissions).await {
        Ok((grip, peer)) => {
            let session = Session {
                app,
                grip,
                video: Video::start(source, peer.video_sender()),
                video_works: true,
                no_room_until: None,
                peer,
                detour,
                technician,
                permissions,
                connected: false,
            };
            session.run().await
        }
        Err(reason) => {
            detour.say_goodbye(reason);
            reason
        }
    };
    hands.released().await;
    reason
}

/// Answers the technician. It gives the mouse and the keyboard, if they are
/// allowed, and this side of the connection.
async fn prepare<'a>(
    app: &mut App,
    hands: &'a mut Hands,
    detour: &mut Detour,
    offer: &str,
    ice: &[IceServer],
    net: Net,
    permissions: Permissions,
) -> Result<(Option<Grip<'a>>, HostPeer), EndReason> {
    let grip = match permissions.control {
        true => Some(hands.grab()?),
        false => None,
    };
    let accepted = tokio::select! {
        accepted = timeout(ACCEPT_WITHIN, accept(offer, ice, net)) => accepted,
        () = app.finished() => return Err(EndReason::ClientFinished),
    };
    let (peer, sdp) = match accepted {
        Ok(Ok(accepted)) => accepted,
        Ok(Err(error)) => {
            warn!(%error, "the technician cannot be accepted");
            return Err(blame(error));
        }
        Err(_) => return Err(EndReason::ConnectionLost),
    };
    detour.send(Kind::Answer, &encode(&Answer { sdp, permissions }))?;
    Ok((grip, peer))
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

/// Whether it is of any use to the technician.
fn is_told(reason: EndReason) -> bool {
    matches!(
        reason,
        EndReason::ClientFinished | EndReason::ScreenUnavailable | EndReason::InputUnavailable
    )
}

/// The way to the technician through the server.
struct Detour {
    /// `None` once this session has no place in the server any more. It goes on
    /// without it.
    signal: Option<Signal>,
    /// Kept for as long as the session: it is what tells its technician from
    /// anybody else.
    channel: SecureChannel,
}

impl Detour {
    fn send(&mut self, kind: Kind, body: &[u8]) -> Result<(), EndReason> {
        if let Some(signal) = &self.signal {
            let sealed = self.channel.seal(kind, body);
            signal.relay(sealed.map_err(|_| EndReason::Security)?);
        }
        Ok(())
    }

    /// For when there is no direct way.
    fn say_goodbye(&mut self, reason: EndReason) {
        if is_told(reason) {
            // It fails if the channel is of no use any more.
            let _ = self.send(Kind::End, &encode(&reason));
        }
    }

    async fn next(&mut self) -> Option<FromServer> {
        match &mut self.signal {
            Some(signal) => signal.next().await,
            None => pending().await,
        }
    }

    /// Something that came through the server, or that it says.
    fn hear(&mut self, message: Option<FromServer>) -> Result<(), EndReason> {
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

struct Session<'a> {
    app: &'a mut App,
    /// `None` if the technician may only look.
    grip: Option<Grip<'a>>,
    video: Video,
    video_works: bool,
    /// Until when the messages of the screen wait, as there was no room for one.
    no_room_until: Option<Instant>,
    peer: HostPeer,
    detour: Detour,
    technician: String,
    permissions: Permissions,
    connected: bool,
}

/// Everything that a session listens to.
enum News {
    Finish,
    Direct(Option<HostEvent>),
    Detour(Option<FromServer>),
    Screen(Option<ControlMessage>),
    Input(GripNews),
}

impl Session<'_> {
    /// Until everything is closed, except for what was pressed.
    async fn run(mut self) -> EndReason {
        let mut turns = Turns::default();
        let reason = loop {
            let news = self.news(&mut turns).await;
            if let Err(reason) = self.hear(news).await {
                break reason;
            }
        };
        // First of all, as the rest takes time.
        drop(self.grip.take());
        self.video.stop();
        self.say_goodbye(reason).await;
        let Self {
            video,
            peer,
            detour,
            ..
        } = self;
        drop(detour);
        if timeout(CLOSE_WITHIN, peer.close()).await.is_err() {
            warn!("the connection has not closed");
        }
        if timeout(SOURCE_STOPS_WITHIN, video.ended()).await.is_err() {
            warn!("the screen source has not stopped");
        }
        reason
    }

    /// None is lost, and none can keep the others waiting: the technician and
    /// the server may send without end.
    async fn news(&mut self, turns: &mut Turns) -> News {
        let Self {
            app,
            grip,
            video,
            video_works,
            no_room_until,
            peer,
            detour,
            ..
        } = self;
        let finish = async {
            app.finished().await;
            News::Finish
        };
        let direct = async { News::Direct(peer.next_event().await) };
        let detour = async { News::Detour(detour.next().await) };
        let screen = async {
            if !*video_works {
                pending::<()>().await;
            }
            if let Some(until) = *no_room_until {
                sleep_until(until).await;
            }
            News::Screen(video.message().await)
        };
        let input = async {
            News::Input(match grip {
                Some(grip) => grip.news().await,
                None => pending().await,
            })
        };
        turns
            .first([
                pin!(finish),
                pin!(direct),
                pin!(detour),
                pin!(screen),
                pin!(input),
            ])
            .await
    }

    async fn hear(&mut self, news: News) -> Result<(), EndReason> {
        match news {
            News::Finish => Err(EndReason::ClientFinished),
            News::Direct(event) => self.hear_directly(event).await,
            News::Detour(message) => self.detour.hear(message),
            News::Screen(Some(message)) => {
                let way = |message: &_| self.peer.send(Channel::Control, encode(message));
                let sent = self.video.pass_on(message, way);
                self.no_room_until = (!sent).then(|| Instant::now() + ROOM_AFTER);
                Ok(())
            }
            // The connection is over, and says so right after.
            News::Screen(None) if self.video.was_told() => {
                self.video_works = false;
                Ok(())
            }
            News::Screen(None) => {
                // If it failed right after connecting, the news of that may
                // still be waiting. The person must know that somebody was
                // there, or that somebody else tried to be.
                while !self.connected
                    && let Some(Some(event)) = self.peer.next_event().now_or_never()
                {
                    match event {
                        HostEvent::Connected { relayed } => self.start(relayed).await?,
                        HostEvent::Disconnected(Ending::WrongKey) => {
                            return Err(EndReason::Security);
                        }
                        _ => {}
                    }
                }
                Err(EndReason::ScreenUnavailable)
            }
            News::Input(GripNews::Failed) => Err(EndReason::InputUnavailable),
            News::Input(GripNews::Refused(refused)) => {
                self.video.tell(ControlMessage::InputRefused { refused });
                Ok(())
            }
        }
    }

    async fn hear_directly(&mut self, event: Option<HostEvent>) -> Result<(), EndReason> {
        match event {
            Some(HostEvent::Connected { relayed }) => self.start(relayed).await,
            Some(HostEvent::Data(channel, data)) => self.obey(channel, &data),
            Some(HostEvent::KeyframeRequested) => {
                self.video.want_keyframe();
                Ok(())
            }
            Some(HostEvent::Bandwidth(bps)) => {
                self.video.set_bandwidth(bps);
                Ok(())
            }
            // Somebody else answered in the technician's place.
            Some(HostEvent::Disconnected(Ending::WrongKey)) => Err(EndReason::Security),
            Some(HostEvent::Disconnected(Ending::Lost)) | None => Err(EndReason::ConnectionLost),
        }
    }

    async fn start(&mut self, relayed: bool) -> Result<(), EndReason> {
        info!(control = self.permissions.control, "started");
        self.video.set_relayed(relayed);
        self.connected = true;
        // Whoever has just connected knows nothing. Only later changes are news.
        if let Some(grip) = &self.grip {
            let refused = grip.is_refused();
            self.video.tell(ControlMessage::InputRefused { refused });
        }
        let started = AgentEvent::Started {
            technician: self.technician.clone(),
            permissions: self.permissions,
        };
        self.app.tell_or_finish(started).await
    }

    /// Something that the technician sent directly.
    fn obey(&mut self, channel: Channel, data: &[u8]) -> Result<(), EndReason> {
        match channel {
            Channel::Pointer | Channel::Input => {
                let event = decode_channel(data).map_err(|_| EndReason::Security)?;
                match &mut self.grip {
                    Some(grip) => grip.apply(event),
                    None => Ok(()),
                }
            }
            Channel::Control => match decode_channel(data) {
                Ok(ControlMessage::End { .. }) => Err(EndReason::TechnicianFinished),
                // The others are for this side to say.
                _ => Err(EndReason::Security),
            },
        }
    }

    /// Tells the technician why, if there is a way.
    async fn say_goodbye(&mut self, reason: EndReason) {
        if !self.connected {
            self.detour.say_goodbye(reason);
        } else if is_told(reason) {
            let end = encode(&ControlMessage::End { reason });
            if self.peer.send(Channel::Control, end).is_ok() {
                // It closes when it hears that, so this is usually short. It
                // may also go on sending without end.
                let closed = async {
                    while self.peer.next_event().await.is_some() {
                        yield_now().await;
                    }
                };
                let _ = timeout(FAREWELL_WITHIN, closed).await;
            }
        }
    }
}
