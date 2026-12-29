//! A session that the person accepted: the direct connection to the technician,
//! the screen, and the mouse and keyboard.

use std::future::pending;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use futures_util::FutureExt;
use nx_protocol::{
    Answer, ControlMessage, EndReason, FromServer, IceServer, Permissions, decode_channel, encode,
};
use nx_signal::Signal;
use nx_transport::{Channel, Ending, HostEvent, HostPeer, TransportError};
use nx_trust::{Kind, SecureChannel};
use tokio::task::{JoinSet, yield_now};
use tokio::time::{Instant, sleep_until, timeout};
use tracing::{info, warn};

use crate::hands::{Grip, GripNews, Hands};
use crate::limits::*;
use crate::session::{App, Request};
use crate::turns::Turns;
use crate::video::Video;
use crate::{AgentEvent, Net, VideoSource};

/// The offer of a technician, out of a message that opened.
pub(crate) struct Offer {
    pub sdp: String,
    /// The sequence of that message, which the answer has to say.
    pub number: u64,
}

impl Offer {
    /// Right after opening it.
    pub fn new(sdp: Vec<u8>, channel: &SecureChannel) -> Option<Self> {
        Some(Self {
            sdp: String::from_utf8(sdp).ok()?,
            number: channel.last_opened(),
        })
    }
}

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
    let session = Session {
        app,
        detour: Detour {
            signal: Some(signal),
            channel,
        },
        technician,
        permissions,
        ice,
        net,
        source,
        software_only: Arc::default(),
        given_up: JoinSet::new(),
    };
    let reason = session.run(hands, offer).await;
    hands.released().await;
    reason
}

/// What stays the same whatever happens to the connection.
pub(crate) struct Session<'a> {
    pub app: &'a mut App,
    pub detour: Detour,
    technician: String,
    permissions: Permissions,
    /// The relays, which serve for longer than any session.
    ice: Vec<IceServer>,
    net: Net,
    source: Arc<dyn VideoSource>,
    /// The encoder of the graphics card has failed.
    software_only: Arc<AtomicBool>,
    /// Connections that are closing without having been used. Nobody waits for
    /// them until the end of the session.
    pub given_up: JoinSet<()>,
}

/// How a connection ends.
enum Over {
    /// And the session with it. The technician knows why, if it can.
    Ended(EndReason),
    Lost(Cut),
}

/// The connection was lost, but not the session.
pub(crate) struct Cut {
    /// The technician may come back until then.
    pub until: Instant,
    /// The technician noticed it first, and this is its offer.
    pub offer: Option<Offer>,
}

impl Session<'_> {
    async fn run(mut self, hands: &mut Hands, offer: Offer) -> EndReason {
        let reason = self.connections(hands, offer).await;
        let closed = async { while self.given_up.join_next().await.is_some() {} };
        if timeout(CLOSE_WITHIN, closed).await.is_err() {
            warn!("a connection that was not used has not closed");
        }
        reason
    }

    /// One after another, until the session is over.
    async fn connections(&mut self, hands: &mut Hands, offer: Offer) -> EndReason {
        let (grip, peer) = match self.prepare(hands, offer).await {
            Ok(ready) => ready,
            Err(reason) => return self.leave(reason),
        };
        let mut over = self.connection(grip, peer).run(None).await;
        loop {
            let cut = match over {
                Over::Ended(reason) => return reason,
                Over::Lost(cut) => cut,
            };
            // Before the person hears of the cut.
            hands.released().await;
            let (peer, relayed) = match self.recover(cut).await {
                Ok(back) => back,
                Err(reason) => return self.leave(reason),
            };
            let grip = match self.grab(hands) {
                Ok(grip) => grip,
                Err(reason) => {
                    self.given_up.spawn(peer.close());
                    return self.leave(reason);
                }
            };
            over = self.connection(grip, peer).run(Some(relayed)).await;
        }
    }

    /// Answers the technician for the first time. It gives the mouse and the
    /// keyboard, if they are allowed, and this side of the connection.
    async fn prepare<'h>(
        &mut self,
        hands: &'h mut Hands,
        offer: Offer,
    ) -> Result<(Option<Grip<'h>>, HostPeer), EndReason> {
        let grip = self.grab(hands)?;
        let number = offer.number;
        let mut accepting = self.accept(offer);
        let (peer, sdp) = tokio::select! {
            accepted = &mut accepting => accepted?,
            () = self.app.finished() => {
                self.given_up.spawn(async {
                    if let Ok((peer, _)) = accepting.await {
                        peer.close().await;
                    }
                });
                return Err(EndReason::ClientFinished);
            }
        };
        self.answer(number, sdp)?;
        Ok((grip, peer))
    }

    /// `None` if the technician may only look.
    fn grab<'h>(&self, hands: &'h mut Hands) -> Result<Option<Grip<'h>>, EndReason> {
        self.permissions.control.then(|| hands.grab()).transpose()
    }

    /// Prepares this side of a connection. If it fails with `Security` the offer
    /// is not one that our technician makes.
    pub fn accept(&self, offer: Offer) -> Accepting {
        let (ice, net) = (self.ice.clone(), self.net);
        Box::pin(async move {
            match timeout(ACCEPT_WITHIN, accept(&offer.sdp, &ice, net)).await {
                Ok(Ok(accepted)) => Ok(accepted),
                Ok(Err(error)) => {
                    warn!(%error, "the technician cannot be accepted");
                    Err(blame(error))
                }
                Err(_) => Err(EndReason::ConnectionLost),
            }
        })
    }

    /// Always with what the person allowed at the beginning.
    pub fn answer(&mut self, offer: u64, sdp: String) -> Result<(), EndReason> {
        let answer = Answer {
            offer,
            sdp,
            permissions: self.permissions,
        };
        self.detour.send(Kind::Answer, &encode(&answer))
    }

    fn connection<'c>(&'c mut self, grip: Option<Grip<'c>>, peer: HostPeer) -> Connection<'c> {
        Connection {
            app: self.app,
            grip,
            video: Video::start_again(
                self.source.clone(),
                peer.video_sender(),
                self.software_only.clone(),
            ),
            video_works: true,
            no_room_until: None,
            peer,
            detour: &mut self.detour,
            technician: &self.technician,
            permissions: self.permissions,
            connected: false,
        }
    }

    /// Ends the session while there is no direct way to the technician.
    fn leave(&mut self, reason: EndReason) -> EndReason {
        self.detour.say_goodbye(reason);
        reason
    }
}

pub(crate) type Accepting =
    Pin<Box<dyn Future<Output = Result<(HostPeer, String), EndReason>> + Send>>;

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

/// Why the technician says that it ends. The person only has to know whether it
/// was the connection: the rest is not for the technician to say, and whatever it
/// says, or this side does not understand, it has finished.
fn ending(said: Option<EndReason>) -> EndReason {
    match said {
        Some(EndReason::ConnectionLost) => EndReason::ConnectionLost,
        _ => EndReason::TechnicianFinished,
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
pub(crate) struct Detour {
    /// `None` once this session has no place in the server any more. It goes on
    /// without it, but only until a cut.
    pub signal: Option<Signal>,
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

    /// None is lost if the future is dropped.
    pub async fn next(&mut self) -> Option<FromServer> {
        match &mut self.signal {
            Some(signal) => signal.next().await,
            None => pending().await,
        }
    }

    /// Something that came through the server, or that it says. All that the
    /// technician may send there is another offer, or that it finishes.
    pub fn hear(&mut self, message: Option<FromServer>) -> Result<Option<Offer>, EndReason> {
        match message {
            Some(FromServer::Relay { payload }) => match self.channel.open(&payload) {
                Ok((Kind::Offer, sdp)) => {
                    let offer = Offer::new(sdp, &self.channel);
                    offer.ok_or(EndReason::Security).map(Some)
                }
                Ok((Kind::End, reason)) => Err(ending(decode_channel(&reason).ok())),
                _ => Err(EndReason::Security),
            },
            // From now on it could only bring messages of others, who can do
            // nothing with this code.
            None | Some(FromServer::PeerLeft | FromServer::PeerJoined { .. }) => {
                self.signal = None;
                Ok(None)
            }
            Some(_) => Ok(None),
        }
    }
}

/// What stops a connection.
enum Stop {
    End(EndReason),
    /// If the technician noticed first, with its offer.
    Lost(Option<Offer>),
}

impl From<EndReason> for Stop {
    fn from(reason: EndReason) -> Self {
        Self::End(reason)
    }
}

/// The direct connection, with the screen, the mouse and the keyboard.
struct Connection<'a> {
    app: &'a mut App,
    /// `None` if the technician may only look.
    grip: Option<Grip<'a>>,
    video: Video,
    video_works: bool,
    /// Until when the messages of the screen wait, as there was no room for one.
    no_room_until: Option<Instant>,
    peer: HostPeer,
    detour: &'a mut Detour,
    technician: &'a str,
    permissions: Permissions,
    connected: bool,
}

/// Everything that a connection listens to.
enum News {
    Finish,
    Direct(Option<HostEvent>),
    Detour(Option<FromServer>),
    Screen(Option<ControlMessage>),
    Input(GripNews),
}

impl Connection<'_> {
    /// Until everything is closed, except for what was pressed. If the technician
    /// is already connected, `back` says whether through a relay.
    async fn run(mut self, back: Option<bool>) -> Over {
        let stop = self.work(back).await;
        // First of all, as the rest takes time.
        drop(self.grip.take());
        self.video.stop();
        if let (Stop::Lost(_), Some(signal)) = (&stop, &self.detour.signal) {
            // Whatever cut the connection may have cut this one too.
            signal.check();
        }
        let over = match stop {
            // Without the server there is no way back.
            Stop::Lost(_) if self.detour.signal.is_none() => Over::Ended(EndReason::ConnectionLost),
            Stop::Lost(offer) => {
                warn!("the connection was lost");
                let left = time_left(self.peer.silent_for().unwrap_or_default());
                let until = Instant::now() + left;
                Over::Lost(Cut { until, offer })
            }
            Stop::End(reason) => {
                self.say_goodbye(reason).await;
                // The place in the server is of no use any more.
                self.detour.signal = None;
                Over::Ended(reason)
            }
        };
        if timeout(CLOSE_WITHIN, self.peer.close()).await.is_err() {
            warn!("the connection has not closed");
        }
        if timeout(SOURCE_STOPS_WITHIN, self.video.ended())
            .await
            .is_err()
        {
            warn!("the screen source has not stopped");
        }
        over
    }

    async fn work(&mut self, back: Option<bool>) -> Stop {
        if let Some(relayed) = back
            && let Err(reason) = self.start(relayed).await
        {
            return Stop::End(reason);
        }
        let mut turns = Turns::default();
        loop {
            let news = self.news(&mut turns).await;
            if let Err(stop) = self.hear(news).await {
                return stop;
            }
        }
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

    async fn hear(&mut self, news: News) -> Result<(), Stop> {
        match news {
            News::Finish => Err(EndReason::ClientFinished.into()),
            News::Direct(event) => self.hear_directly(event).await,
            News::Detour(message) => match self.detour.hear(message)? {
                None => Ok(()),
                Some(offer) if self.connected => Err(Stop::Lost(Some(offer))),
                // The technician connected and lost it before this side did. There
                // is nothing to come back to yet.
                Some(_) => Err(EndReason::ConnectionLost.into()),
            },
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
                            return Err(EndReason::Security.into());
                        }
                        _ => {}
                    }
                }
                Err(EndReason::ScreenUnavailable.into())
            }
            News::Input(GripNews::Failed) => Err(EndReason::InputUnavailable.into()),
            News::Input(GripNews::Refused(refused)) => {
                self.video.tell(ControlMessage::InputRefused { refused });
                Ok(())
            }
        }
    }

    async fn hear_directly(&mut self, event: Option<HostEvent>) -> Result<(), Stop> {
        match event {
            Some(HostEvent::Connected { relayed }) => Ok(self.start(relayed).await?),
            Some(HostEvent::Data(channel, data)) => Ok(self.obey(channel, &data)?),
            Some(HostEvent::KeyframeRequested) => {
                self.video.want_keyframe();
                Ok(())
            }
            Some(HostEvent::Bandwidth(bps)) => {
                self.video.set_bandwidth(bps);
                Ok(())
            }
            // Somebody else answered in the technician's place.
            Some(HostEvent::Disconnected(Ending::WrongKey)) => Err(EndReason::Security.into()),
            Some(HostEvent::Disconnected(Ending::Lost)) | None if self.connected => {
                Err(Stop::Lost(None))
            }
            Some(HostEvent::Disconnected(Ending::Lost)) | None => {
                Err(EndReason::ConnectionLost.into())
            }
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
            technician: self.technician.to_owned(),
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
                Ok(ControlMessage::End { reason }) => Err(ending(Some(reason))),
                // The others are for this side to say.
                _ => Err(EndReason::Security),
            },
        }
    }

    /// Tells the technician why, if there is a way.
    async fn say_goodbye(&mut self, reason: EndReason) {
        if !is_told(reason) {
            return;
        }
        let end = encode(&ControlMessage::End { reason });
        if self.connected && self.peer.send(Channel::Control, end).is_ok() {
            // It closes when it hears that, so this is usually short. It may also
            // go on sending without end.
            let closed = async {
                while self.peer.next_event().await.is_some() {
                    yield_now().await;
                }
            };
            if timeout(FAREWELL_WITHIN, closed).await.is_ok() {
                return;
            }
        }
        // There may have been a cut that nobody has noticed.
        self.detour.say_goodbye(reason);
    }
}

/// How long the technician may take to come back, after that silence. If nobody
/// noticed the cut in its time, as with the PC suspended, all of it is gone.
fn time_left(silence: Duration) -> Duration {
    if silence <= CUT_NOTICED_WITHIN {
        RECOVER_WITHIN
    } else {
        RECOVER_WITHIN.saturating_sub(silence)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_that_the_pc_was_suspended_counts() {
        let seconds = Duration::from_secs;
        assert_eq!(time_left(seconds(0)), seconds(30));
        assert_eq!(time_left(seconds(5)), seconds(30));
        assert_eq!(time_left(seconds(16)), seconds(14));
        for all_of_it in [30, 33, 60] {
            assert_eq!(time_left(seconds(all_of_it)), seconds(0));
        }
    }
}
