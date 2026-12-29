//! The connection itself: one network thread, and the handle to it.

use std::collections::VecDeque;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use nx_media::{EncodedFrame, FIRST_ESTIMATE};
use nx_protocol::{IceServer, MAX_CHANNEL_BYTES};
use str0m::bwe::{Bitrate, BweKind};
use str0m::change::SdpOffer;
use str0m::channel::{ChannelData, ChannelId};
use str0m::format::{Codec, PayloadParams};
use str0m::media::Direction;
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, CandidateKind, Event, IceConnectionState, Input, Output, Rtc, RtcError};
use tokio::sync::{Notify, oneshot};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};

use crate::socket::{Arrival, Sockets};
use crate::video::{VideoQueue, VideoSender, VideoTrack};
use crate::{Channel, Ending, HostEvent, TransportError};

/// Where the estimate starts, until the first measurements.
const INITIAL_BITRATE: Bitrate = Bitrate::bps(FIRST_ESTIMATE as u64);
/// Capacity worth looking for in the end: 20 Mbps of video, which should not
/// take up more than 85 % of what there is.
const HIGHEST_GOAL: Bitrate = Bitrate::mbps(24);
/// Never look for less than this, however slow the network.
const LOWEST_GOAL: Bitrate = Bitrate::mbps(1);
/// Time for the technician to receive the answer and connect. It is ample even
/// for a slow network, and an offer that nobody uses must not stay open.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest silence of a connected technician. Both sides check the path every
/// 3 s at most, and ICE by itself would take over 15 s to notice.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(5);
/// Messages that may wait in each direction: on each channel towards the
/// technician, and in all from it. More than a person makes in seconds, and at
/// most 4 MiB. If the application leaves more of them unread the connection
/// ends, as losing the release of a key would be worse.
const MAX_WAITING_MESSAGES: usize = 256;

/// Up to here the thread stays awake instead of using a timer. These waits are
/// few: they took 1.6 % of the time of a connection with little to send.
const SHORT_WAIT: Duration = Duration::from_millis(2);

/// A connection to a technician. Dropping it ends it.
pub struct HostPeer {
    shared: Arc<Shared>,
    /// Resolves when the thread has released everything.
    finished: oneshot::Receiver<()>,
}

impl HostPeer {
    /// Answers the technician's offer and starts connecting.
    ///
    /// The answer already has all the candidates. The other side is accepted
    /// only if it holds the key announced in the offer, so the caller must have
    /// verified where the offer comes from.
    ///
    /// `ice` are the relays, for when there is no direct path. If they do not
    /// answer the session goes on without them, after 2 s at most.
    pub async fn accept(
        offer_sdp: &str,
        ice: &[IceServer],
    ) -> Result<(Self, String), TransportError> {
        let ice = ice.to_owned();
        Self::start(offer_sdp, async move { Sockets::open(&ice).await }).await
    }

    /// Like `accept`, through a simulated network.
    #[cfg(feature = "test-net")]
    pub async fn accept_with(
        offer_sdp: &str,
        ice: &[IceServer],
        net: crate::TestNet,
    ) -> Result<(Self, String), TransportError> {
        let ice = ice.to_owned();
        Self::start(offer_sdp, async move {
            Sockets::open_simulated(&ice, net).await
        })
        .await
    }

    async fn start(
        offer_sdp: &str,
        open_sockets: impl Future<Output = Result<Sockets, TransportError>> + Send + 'static,
    ) -> Result<(Self, String), TransportError> {
        let offer_sdp = offer_sdp.to_owned();
        let shared = Arc::new(Shared::new());
        let (answer_tx, answer) = oneshot::channel();
        let (finished_tx, finished) = oneshot::channel();
        // Made before waiting: if the caller gives up, it stops the thread.
        let peer = Self {
            shared: shared.clone(),
            finished,
        };
        thread::Builder::new()
            .name("nx-transport".into())
            .spawn(move || {
                let _finished: oneshot::Sender<()> = finished_tx;
                network_thread(&shared, &offer_sdp, open_sockets, answer_tx);
            })
            .map_err(|_| TransportError::ThreadFailed)?;
        let answer = answer.await.map_err(|_| TransportError::ThreadFailed)??;
        Ok((peer, answer))
    }

    /// Sends the frame as soon as the previous one has left. If another one
    /// comes first, it takes its place.
    ///
    /// Frames depend on the ones before: after skipping any, the rest are
    /// discarded until a keyframe, asked for with `KeyframeRequested`. To avoid
    /// it, encode only when `ready_for_video`. Frames must come from a single
    /// thread, in order.
    pub fn send_video(&self, f: EncodedFrame) {
        self.video_sender().send(f);
    }

    /// Whether a frame encoded now would be sent at once, without waiting for
    /// another one to leave. It is `false` until connected and once it is over.
    pub fn ready_for_video(&self) -> bool {
        self.video_sender().is_ready()
    }

    /// For the thread that captures and encodes, which can also wait with it
    /// until `ready_for_video`.
    pub fn video_sender(&self) -> VideoSender {
        VideoSender(self.shared.video.clone())
    }

    /// Queues a message. It waits if the channel is not open yet.
    pub fn send(&self, ch: Channel, data: Vec<u8>) -> Result<(), TransportError> {
        if data.len() > MAX_CHANNEL_BYTES {
            return Err(TransportError::MessageTooLarge);
        }
        self.shared.outbox().push(ch, data)?;
        self.shared.wake.notify_one();
        Ok(())
    }

    /// The next event, or `None` after `Disconnected`.
    pub async fn next_event(&mut self) -> Option<HostEvent> {
        loop {
            {
                let mut events = self.shared.events();
                if let Some(event) = events.queue.pop_front() {
                    return Some(event);
                }
                if events.finished {
                    return None;
                }
            }
            self.shared.event_added.notified().await;
        }
    }

    /// How long ago the technician gave its last sign of life. `None` if it never
    /// connected.
    ///
    /// It is over after 5 s of it, but nobody notices anything while the PC is
    /// suspended, and this counts that time.
    pub fn silent_for(&self) -> Option<Duration> {
        self.shared.silent_for()
    }

    /// Ends the connection and waits until its thread and sockets are gone.
    pub async fn close(mut self) {
        self.shared.stop();
        // An error means the same: the thread dropped its end.
        let _ = (&mut self.finished).await;
    }
}

impl Drop for HostPeer {
    fn drop(&mut self) {
        self.shared.stop();
    }
}

/// What the handle and the network thread share. Its locks are held only to
/// move values in and out.
struct Shared {
    video: Arc<VideoQueue>,
    outbox: Mutex<Outbox>,
    events: Mutex<Events>,
    event_added: Notify,
    /// Tells the network thread to look at the rest again.
    wake: Arc<Notify>,
    stopping: AtomicBool,
    created_at: Instant,
    /// When the technician gave its last sign of life, in milliseconds since
    /// then. Zero if it has not connected.
    heard_at_ms: AtomicU64,
}

impl Shared {
    fn new() -> Self {
        let wake = Arc::new(Notify::new());
        Self {
            video: Arc::new(VideoQueue::new(wake.clone())),
            outbox: Mutex::default(),
            events: Mutex::default(),
            event_added: Notify::new(),
            wake,
            stopping: AtomicBool::new(false),
            created_at: Instant::now(),
            heard_at_ms: AtomicU64::new(0),
        }
    }

    fn heard(&self) {
        let ms = self.created_at.elapsed().as_millis() as u64;
        self.heard_at_ms.store(ms.max(1), Ordering::Relaxed);
    }

    fn silent_for(&self) -> Option<Duration> {
        let ms = self.heard_at_ms.load(Ordering::Relaxed);
        let heard_at = Duration::from_millis(ms);
        (ms != 0).then(|| self.created_at.elapsed().saturating_sub(heard_at))
    }

    fn outbox(&self) -> MutexGuard<'_, Outbox> {
        self.outbox.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn events(&self) -> MutexGuard<'_, Events> {
        self.events.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        self.wake.notify_one();
    }
}

/// Messages waiting to be sent. A closed channel accepts none.
#[derive(Default)]
struct Outbox {
    queues: [ChannelQueue; Channel::ALL.len()],
}

#[derive(Default)]
struct ChannelQueue {
    messages: VecDeque<Vec<u8>>,
    closed: bool,
}

impl Outbox {
    fn push(&mut self, channel: Channel, data: Vec<u8>) -> Result<(), TransportError> {
        let queue = &mut self.queues[channel as usize];
        if queue.closed {
            return Err(TransportError::ChannelClosed);
        }
        if queue.messages.len() >= MAX_WAITING_MESSAGES {
            return Err(TransportError::QueueFull);
        }
        queue.messages.push_back(data);
        Ok(())
    }

    fn close(&mut self, channel: Channel) {
        self.queues[channel as usize] = ChannelQueue {
            messages: VecDeque::new(),
            closed: true,
        };
    }
}

/// Events waiting for the application.
#[derive(Default)]
struct Events {
    queue: VecDeque<HostEvent>,
    finished: bool,
    /// What `Disconnected` will say.
    ending: Ending,
}

/// The application does not keep up with messages that must not be lost.
#[derive(Debug, PartialEq, Eq)]
struct Overflow;

impl Events {
    /// Adds an event, replacing those that it makes useless.
    fn push(&mut self, event: HostEvent) -> Result<(), Overflow> {
        let full = self.queue.len() >= MAX_WAITING_MESSAGES;
        match &event {
            HostEvent::KeyframeRequested if self.queue.contains(&event) => return Ok(()),
            HostEvent::Bandwidth(_) => {
                self.queue.retain(|e| !matches!(e, HostEvent::Bandwidth(_)));
            }
            HostEvent::Data(Channel::Pointer, _) => {
                // Only the last position matters, but not across a click.
                if let Some(HostEvent::Data(Channel::Pointer, _)) = self.queue.back() {
                    self.queue.pop_back();
                } else if full {
                    return Ok(());
                }
            }
            HostEvent::Data(..) if full => return Err(Overflow),
            _ => {}
        }
        self.queue.push_back(event);
        Ok(())
    }
}

/// Checks what `str0m` would accept but this application must not.
fn parse_offer(sdp: &str) -> Result<SdpOffer, TransportError> {
    let offer = SdpOffer::from_sdp_string(sdp).map_err(|_| TransportError::MalformedOffer)?;
    if offer.media_lines.is_empty() {
        return Err(TransportError::MalformedOffer);
    }
    let session = offer.session.fingerprint();
    let sections = offer.media_lines.iter().map(|m| m.fingerprint());
    let mut fingerprints = sections.chain([session]).flatten().peekable();
    if fingerprints.peek().is_none()
        || fingerprints.any(|f| !f.hash_func.eq_ignore_ascii_case("sha-256"))
    {
        return Err(TransportError::MissingFingerprint);
    }

    let mut media = offer.media_lines.iter().filter(|m| !m.typ.is_channel());
    let (Some(video), None) = (media.next(), media.next()) else {
        return Err(TransportError::UnexpectedMedia);
    };
    if video.disabled || video.direction() != Direction::RecvOnly {
        return Err(TransportError::UnexpectedMedia);
    }
    if !video.rtp_params().iter().any(is_usable_h264) {
        return Err(TransportError::H264NotOffered);
    }
    Ok(offer)
}

/// Mode 1 allows splitting a frame into several packets.
fn is_usable_h264(params: &PayloadParams) -> bool {
    let spec = params.spec();
    spec.codec == Codec::H264 && spec.format.packetization_mode == Some(1)
}

/// How close the profile is to Constrained Baseline, which is what is sent. Any
/// decoder of the others handles it too.
fn profile_rank(params: &PayloadParams) -> u8 {
    match params.spec().format.profile_level_id.map(|id| id >> 8) {
        Some(0x42e0) => 2,
        Some(id) if id >> 8 == 0x42 => 1,
        _ => 0,
    }
}

/// The addresses in relays that the technician says to have.
fn relays_in(offer: &SdpOffer) -> Vec<SocketAddr> {
    let sections = offer.media_lines.iter().flat_map(|m| m.ice_candidates());
    offer
        .session
        .ice_candidates()
        .chain(sections)
        .filter(|candidate| candidate.kind() == CandidateKind::Relayed)
        .map(Candidate::addr)
        .collect()
}

/// Whether it goes by the chosen path. Those that look for paths are STUN, and
/// go by all of them. RFC 7983 tells them apart by their first byte.
fn has_contents(packet: &[u8]) -> bool {
    packet.first().is_some_and(|first| *first >= 20)
}

/// Makes Windows' timers precise to 1 ms, not 15.6 ms, while it exists.
struct PreciseTimers;

impl PreciseTimers {
    fn new() -> Self {
        // SAFETY: it takes a plain value. If it fails, timers stay as they were.
        unsafe { timeBeginPeriod(1) };
        Self
    }
}

impl Drop for PreciseTimers {
    fn drop(&mut self) {
        // SAFETY: it takes a plain value, the same as in `new`.
        unsafe { timeEndPeriod(1) };
    }
}

/// Tells the application that the connection is over, even after a panic.
struct Farewell<'a>(&'a Shared);

impl Drop for Farewell<'_> {
    fn drop(&mut self) {
        self.0.video.close();
        for channel in Channel::ALL {
            self.0.outbox().close(channel);
        }
        let mut events = self.0.events();
        let ending = events.ending;
        events.queue.push_back(HostEvent::Disconnected(ending));
        events.finished = true;
        drop(events);
        self.0.event_added.notify_one();
    }
}

/// Everything that reads what the technician sent happens here, the offer too,
/// so that not even a panic in it gets out of this thread.
fn network_thread(
    shared: &Shared,
    offer_sdp: &str,
    open_sockets: impl Future<Output = Result<Sockets, TransportError>>,
    answer_tx: oneshot::Sender<Result<String, TransportError>>,
) {
    let _farewell = Farewell(shared);
    let _timers = PreciseTimers::new();
    // SAFETY: the handle is a constant that means this thread. It works without
    // the priority too, only less smoothly on a busy PC.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        let _ = answer_tx.send(Err(TransportError::ThreadFailed));
        return;
    };
    runtime.block_on(async {
        let open = async {
            let offer = parse_offer(offer_sdp)?;
            Ok((offer, open_sockets.await?))
        };
        let (offer, mut sockets) = match open.await {
            Ok(opened) => opened,
            Err(e) => {
                let _ = answer_tx.send(Err(e));
                return;
            }
        };
        match Connection::prepare(shared, offer, &mut sockets) {
            Ok((connection, answer)) => {
                if answer_tx.send(Ok(answer)).is_ok() {
                    connection.run().await;
                }
            }
            Err(e) => {
                let _ = answer_tx.send(Err(e));
            }
        }
        sockets.close().await;
    });
    // Do not wait for what Windows may still be looking up for a relay.
    runtime.shutdown_background();
}

/// Why the loop ends. Nothing in it can be repaired: a new offer is needed.
struct Finished(Ending);

const LOST: Finished = Finished(Ending::Lost);

impl From<RtcError> for Finished {
    fn from(error: RtcError) -> Self {
        match error {
            // Once the offer is accepted, this only means that the certificate
            // of whoever answered is not the one announced in it.
            RtcError::RemoteSdp(_) => Self(Ending::WrongKey),
            _ => LOST,
        }
    }
}

impl From<Overflow> for Finished {
    fn from(_: Overflow) -> Self {
        LOST
    }
}

/// The state of the network thread.
struct Connection<'a> {
    shared: &'a Shared,
    rtc: Rtc,
    sockets: &'a mut Sockets,
    /// Addresses in relays: this side's, and those that the offer says that
    /// the technician has.
    relays: Vec<SocketAddr>,
    /// Between which addresses the last packet with contents went.
    path: Option<(SocketAddr, SocketAddr)>,
    video: VideoTrack,
    /// Capacity that `rtc` looks for. It tries out up to twice as much.
    goal: Bitrate,
    /// There has been an estimate that is not the one it started with.
    measured: bool,
    channels: [Option<ChannelId>; Channel::ALL.len()],
    connected: bool,
    /// The last sign of life, or the start.
    heard_at: Instant,
}

impl<'a> Connection<'a> {
    fn prepare(
        shared: &'a Shared,
        offer: SdpOffer,
        sockets: &'a mut Sockets,
    ) -> Result<(Self, String), TransportError> {
        let now = Instant::now();
        let mut rtc = Rtc::builder()
            .clear_codecs()
            .enable_h264(true)
            .enable_bwe(Some(INITIAL_BITRATE))
            // The quality control needs to know at once that there is less.
            .set_bwe_smoothing(false)
            .set_fingerprint_verification(true)
            .build(now);
        for address in sockets.addresses() {
            if let Ok(candidate) = Candidate::host(address, "udp") {
                rtc.add_local_candidate(candidate);
            }
        }
        // The packets leave from its base all the same. It is for the technician,
        // who has to send something there for both routers to let the other in.
        for (address, base) in sockets.public() {
            if let Ok(candidate) = Candidate::server_reflexive(*address, *base, "udp") {
                rtc.add_local_candidate(candidate);
            }
        }
        let mut relays = relays_in(&offer);
        if let Some((address, base)) = sockets.relay()
            && let Ok(candidate) = Candidate::relayed(address, base, "udp")
        {
            rtc.add_local_candidate(candidate);
            relays.push(address);
        }
        let answer = rtc
            .sdp_api()
            .accept_offer(offer)
            .map_err(|_| TransportError::MalformedOffer)?;
        rtc.bwe().set_bitrate(Bitrate::ZERO, INITIAL_BITRATE);

        let video = answer.media_lines.iter().find(|m| m.typ.is_media());
        let mid = video.ok_or(TransportError::UnexpectedMedia)?.mid();
        if !rtc.media(mid).is_some_and(|m| m.kind().is_video()) {
            return Err(TransportError::UnexpectedMedia);
        }
        let pt = rtc
            .writer(mid)
            .and_then(|writer| {
                writer
                    .payload_params()
                    .filter(|p| is_usable_h264(p))
                    .max_by_key(|p| profile_rank(p))
                    .map(|p| p.pt())
            })
            .ok_or(TransportError::H264NotOffered)?;
        let connection = Self {
            shared,
            rtc,
            sockets,
            relays,
            path: None,
            video: VideoTrack::new(now, mid, pt, INITIAL_BITRATE),
            goal: INITIAL_BITRATE,
            measured: false,
            channels: [None; Channel::ALL.len()],
            connected: false,
            heard_at: now,
        };
        Ok((connection, answer.to_sdp_string()))
    }

    async fn run(mut self) {
        while !self.shared.stopping.load(Ordering::Acquire) {
            if let Err(Finished(ending)) = self.step().await {
                // Before anything else, which might fail.
                self.shared.events().ending = ending;
                break;
            }
        }
        // Say goodbye, so that the technician does not have to guess.
        if self.rtc.close().is_ok() {
            while let Ok(output @ (Output::Transmit(_) | Output::Event(_))) = self.rtc.poll_output()
            {
                if let Output::Transmit(t) = output {
                    self.sockets.send(t.source, t.destination, &t.contents);
                }
            }
        }
    }

    /// One turn: sends all that is due, and then makes a single change to
    /// `rtc`, as it requires.
    async fn step(&mut self) -> Result<(), Finished> {
        // Before sending anything: after a long silence, as with the PC suspended,
        // what was waiting to go out must not.
        if Instant::now() >= self.give_up_at() {
            return Err(LOST);
        }
        let rtc_deadline = self.drain()?;
        let now = Instant::now();
        // If `rtc` has something due it is still working on the last change.
        if rtc_deadline > now && self.send_waiting(now)? {
            return Ok(());
        }
        if self.video.take_keyframe_request(now) {
            self.emit(HostEvent::KeyframeRequested)?;
        }
        let deadline = self
            .video
            .deadlines(now)
            .chain([self.give_up_at()])
            .fold(rtc_deadline, Instant::min);

        tokio::select! {
            biased;
            arrival = self.sockets.receive() => self.receive(arrival.ok_or(LOST)?),
            () = self.shared.wake.notified() => Ok(()),
            () = wait_until(deadline) => {
                let now = Instant::now();
                // Told what time it is, `rtc` would let out what it still has.
                if now >= self.give_up_at() {
                    return Err(LOST);
                }
                Ok(self.rtc.handle_input(Input::Timeout(now))?)
            }
        }
    }

    fn give_up_at(&self) -> Instant {
        let patience = if self.connected {
            SILENCE_TIMEOUT
        } else {
            CONNECT_TIMEOUT
        };
        self.heard_at + patience
    }

    /// Sends and reports everything ready, and returns when there will be more.
    fn drain(&mut self) -> Result<Instant, Finished> {
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(at) => return Ok(at),
                Output::Transmit(t) => {
                    if has_contents(&t.contents) {
                        self.path = Some((t.source, t.destination));
                    }
                    self.sockets.send(t.source, t.destination, &t.contents);
                }
                Output::Event(event) => self.handle(event)?,
            }
        }
    }

    fn receive(&mut self, arrival: Arrival) -> Result<(), Finished> {
        let now = Instant::now();
        // With the PC suspended nobody looks at the time, but Windows may keep
        // what arrives. It does not undo so long a silence, nor hide it.
        if now >= self.give_up_at() {
            return Err(LOST);
        }
        // Anybody can send to these sockets: ignore what makes no sense. Time
        // passes for `rtc` all the same, or a flood of it could stop its timers.
        let ignored = Input::Timeout(now);
        let Arrival::Packet(packet) = arrival else {
            return Ok(self.rtc.handle_input(ignored)?);
        };
        let Ok(contents) = packet.contents.as_slice().try_into() else {
            return Ok(self.rtc.handle_input(ignored)?);
        };
        let input = Input::Receive(
            now,
            Receive {
                proto: Protocol::Udp,
                source: packet.source,
                destination: packet.destination,
                contents,
            },
        );
        if !self.rtc.accepts(&input) {
            return Ok(self.rtc.handle_input(ignored)?);
        }
        if self.connected {
            self.heard_at = now;
            self.shared.heard();
        }
        // A bad packet does not end the connection. If it did any harm, the
        // next `poll_output` will tell. But `rtc` skips its timers after one.
        if self.rtc.handle_input(input).is_err() {
            self.rtc.handle_input(ignored)?;
        }
        Ok(())
    }

    fn handle(&mut self, event: Event) -> Result<(), Finished> {
        match event {
            Event::Connected => {
                self.connected = true;
                self.heard_at = Instant::now();
                self.shared.heard();
                let relayed = self.path.is_some_and(|(from, to)| {
                    self.relays.contains(&from) || self.relays.contains(&to)
                });
                self.emit(HostEvent::Connected { relayed })
            }
            Event::Closed => Err(LOST),
            // Before connecting it only means that no pair works yet.
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) if self.connected => {
                Err(LOST)
            }
            // The first one is only what it was told to suppose, and may be far
            // from what fits.
            Event::EgressBitrateEstimate(BweKind::Twcc { estimate, .. })
                if !self.measured && estimate == INITIAL_BITRATE =>
            {
                Ok(())
            }
            Event::EgressBitrateEstimate(BweKind::Twcc { estimate, .. }) => {
                self.measured = true;
                self.video.set_estimate(Instant::now(), estimate);
                self.look_for_more(estimate);
                let bps = u32::try_from(estimate.as_u64()).unwrap_or(u32::MAX);
                self.emit(HostEvent::Bandwidth(bps))
            }
            Event::KeyframeRequest(_) => {
                self.video.want_keyframe();
                Ok(())
            }
            Event::ChannelOpen(id, label) => {
                if let Some(channel) = Channel::from_label(&label) {
                    // A second one with the same name is as unknown as any other.
                    self.channels[channel as usize].get_or_insert(id);
                }
                Ok(())
            }
            Event::ChannelClose(id) => {
                if let Some(channel) = self.channel_of(id) {
                    self.shared.outbox().close(channel);
                }
                Ok(())
            }
            Event::ChannelData(ChannelData { id, data, .. }) => match self.channel_of(id) {
                Some(channel) if data.len() <= MAX_CHANNEL_BYTES => {
                    self.emit(HostEvent::Data(channel, data))
                }
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }

    fn look_for_more(&mut self, estimate: Bitrate) {
        let goal = next_goal(self.goal, estimate);
        if goal != self.goal {
            self.goal = goal;
            self.rtc.bwe().set_bitrate(Bitrate::ZERO, goal);
        }
    }

    fn channel_of(&self, id: ChannelId) -> Option<Channel> {
        Channel::ALL
            .into_iter()
            .find(|ch| self.channels[*ch as usize] == Some(id))
    }

    fn emit(&self, event: HostEvent) -> Result<(), Finished> {
        self.shared.events().push(event)?;
        self.shared.event_added.notify_one();
        Ok(())
    }

    /// Hands one waiting message or frame to `rtc`, if it has room. Messages go
    /// first: they are small, and somebody is waiting for their effect.
    fn send_waiting(&mut self, now: Instant) -> Result<bool, Finished> {
        if !self.connected {
            return Ok(false);
        }
        Ok(self.send_message(now)
            || self
                .video
                .send_waiting(now, &mut self.rtc, &self.shared.video)?)
    }

    fn send_message(&mut self, now: Instant) -> bool {
        for channel in Channel::ALL {
            let Some(id) = self.channels[channel as usize] else {
                continue;
            };
            let mut outbox = self.shared.outbox();
            let messages = &mut outbox.queues[channel as usize].messages;
            let Some(message) = messages.front() else {
                continue;
            };
            let Some(mut writer) = self.rtc.channel(id) else {
                continue;
            };
            match writer.write(true, message) {
                Ok(true) => {
                    self.video.make_room(now, message.len());
                    messages.pop_front();
                    return true;
                }
                // Its buffer is full until the technician acknowledges some.
                Ok(false) => {}
                Err(_) => {
                    outbox.close(channel);
                    return true;
                }
            }
        }
        false
    }
}

/// The capacity to look for after a new estimate: more than there seems to be,
/// but not much more.
///
/// Trying out a rate sends packets at it for 15 ms. At 48 Mbps, twice the
/// highest goal, that leaves 0.7 s of queue on a network of 1 Mbps.
fn next_goal(mut goal: Bitrate, estimate: Bitrate) -> Bitrate {
    while estimate > goal * 0.75 && goal < HIGHEST_GOAL {
        goal = (goal * 2.0).min(HIGHEST_GOAL);
    }
    // Far from the limit above, so that small changes do not move it.
    while estimate < goal * 0.25 && goal > LOWEST_GOAL {
        goal = (goal * 0.5).max(LOWEST_GOAL);
    }
    goal
}

/// Like `sleep_until`, but on time.
///
/// `rtc` hands over one packet at a time and asks for a turn between them, due
/// at once or, while it tries out how much fits, 2 ms later. A timer takes 1 or
/// 2 ms more than asked, even if nothing is left to wait. That let out about
/// 6 Mbps at most, which `rtc` took for the capacity of the network.
async fn wait_until(deadline: Instant) {
    if deadline > Instant::now() + SHORT_WAIT {
        return tokio::time::sleep_until(deadline.into()).await;
    }
    loop {
        // Lets the sockets report what has arrived meanwhile.
        tokio::task::yield_now().await;
        if Instant::now() >= deadline {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use str0m::error::DtlsError;

    use super::*;

    fn data(channel: Channel, byte: u8) -> HostEvent {
        HostEvent::Data(channel, vec![byte])
    }

    #[test]
    fn goal_stays_a_little_above_the_estimate() {
        let next = |goal, estimate| next_goal(Bitrate::kbps(goal), Bitrate::kbps(estimate));
        // Up, as many steps as it takes, but not for ever.
        assert_eq!(next(4_000, 3_100), Bitrate::kbps(8_000));
        assert_eq!(next(4_000, 7_000), Bitrate::kbps(16_000));
        assert_eq!(next(4_000, 90_000), HIGHEST_GOAL);
        // Down too.
        assert_eq!(next(4_000, 900), Bitrate::kbps(2_000));
        assert_eq!(next(24_000, 10), LOWEST_GOAL);
        // Small changes leave it alone.
        for estimate in [1_100, 2_000, 2_900] {
            assert_eq!(next(4_000, estimate), Bitrate::kbps(4_000));
        }
    }

    #[test]
    fn events_keep_only_what_is_useful() {
        let mut events = Events::default();
        let all = [
            HostEvent::Bandwidth(1),
            HostEvent::KeyframeRequested,
            data(Channel::Pointer, 1),
            data(Channel::Pointer, 2),
            data(Channel::Input, 3),
            data(Channel::Pointer, 4),
            HostEvent::KeyframeRequested,
            HostEvent::Bandwidth(2),
        ];
        for event in all {
            events.push(event).unwrap();
        }
        let expected = [
            HostEvent::KeyframeRequested,
            data(Channel::Pointer, 2),
            data(Channel::Input, 3),
            data(Channel::Pointer, 4),
            HostEvent::Bandwidth(2),
        ];
        assert_eq!(events.queue, expected);
    }

    #[test]
    fn the_reason_of_the_ending_survives_a_panic() {
        for ending in [Ending::Lost, Ending::WrongKey] {
            let shared = Arc::new(Shared::new());
            let inside = shared.clone();
            let thread = thread::spawn(move || {
                let _farewell = Farewell(&inside);
                inside.events().ending = ending;
                panic!("on purpose");
            });
            assert!(thread.join().is_err());
            let mut events = shared.events();
            assert!(events.finished);
            let last = events.queue.pop_back();
            assert_eq!(last, Some(HostEvent::Disconnected(ending)));
        }
    }

    #[test]
    fn only_the_check_of_the_key_is_about_the_key() {
        let ending = |error: RtcError| Finished::from(error).0;
        let failure = || std::io::Error::other("on purpose");
        let mismatch = RtcError::RemoteSdp("remote fingerprint no match".into());
        assert_eq!(ending(mismatch), Ending::WrongKey);
        for other in [
            RtcError::Dtls(DtlsError::Io(failure())),
            RtcError::Io(failure()),
            RtcError::WriteWithoutPoll,
        ] {
            assert_eq!(ending(other), Ending::Lost);
        }
        assert_eq!(Finished::from(Overflow).0, Ending::Lost);
    }

    #[test]
    fn events_are_bounded() {
        let mut events = Events::default();
        for _ in 0..MAX_WAITING_MESSAGES {
            events.push(data(Channel::Input, 1)).unwrap();
        }
        assert_eq!(events.push(data(Channel::Pointer, 1)), Ok(()));
        assert_eq!(events.push(data(Channel::Input, 1)), Err(Overflow));
        assert_eq!(events.queue.len(), MAX_WAITING_MESSAGES);
    }

    #[test]
    fn outbox_is_bounded_and_closes_by_channel() {
        let mut outbox = Outbox::default();
        for _ in 0..MAX_WAITING_MESSAGES {
            outbox.push(Channel::Input, vec![1]).unwrap();
        }
        let push = |outbox: &mut Outbox, channel| outbox.push(channel, vec![1]);
        assert_eq!(
            push(&mut outbox, Channel::Input),
            Err(TransportError::QueueFull)
        );
        outbox.close(Channel::Input);
        assert_eq!(
            push(&mut outbox, Channel::Input),
            Err(TransportError::ChannelClosed)
        );
        assert_eq!(push(&mut outbox, Channel::Control), Ok(()));
    }
}
