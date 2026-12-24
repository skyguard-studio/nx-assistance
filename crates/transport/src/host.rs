//! The connection itself: one network thread, and the handle to it.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use nx_media::{EncodedFrame, LatestSlot};
use nx_protocol::{IceServer, MAX_CHANNEL_BYTES};
use str0m::bwe::{Bitrate, BweKind};
use str0m::change::SdpOffer;
use str0m::channel::{ChannelData, ChannelId};
use str0m::format::{Codec, PayloadParams};
use str0m::media::{Direction, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcError};
use tokio::sync::{Notify, oneshot};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};

use crate::socket::{Datagram, Sockets};
use crate::{Channel, HostEvent, TransportError};

/// Where the estimate starts, until the first measurements.
const INITIAL_BITRATE: Bitrate = Bitrate::mbps(4);
/// Capacity worth looking for: 20 Mbps of video, which should not take up more
/// than 85 % of what there is.
const DESIRED_BITRATE: Bitrate = Bitrate::mbps(24);
/// Share of the estimate that video may take when there is too much of it. The
/// rest lets the queues of the network empty, which are full after any excess.
const VIDEO_SHARE: f64 = 0.85;
/// How far ahead of that share a frame may go, since their sizes vary.
const VIDEO_SLACK: Duration = Duration::from_millis(40);
/// Time for the technician to receive the answer and connect.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest silence of a connected technician. Both sides check the path every
/// 3 s at most, and ICE by itself would take over 15 s to notice.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(5);
/// Least time between two requests for a keyframe, as they are expensive and
/// the technician can cause them.
const KEYFRAME_REQUEST_SPACING: Duration = Duration::from_millis(100);
/// Messages that may wait in each direction: on each channel towards the
/// technician, and in all from it. 4 MiB of the largest ones.
const MAX_WAITING_MESSAGES: usize = 256;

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
    /// The relay is not implemented yet, so `ice` has no effect.
    pub async fn accept(
        offer_sdp: &str,
        _ice: &[IceServer],
    ) -> Result<(Self, String), TransportError> {
        Self::start(offer_sdp, Sockets::open()).await
    }

    /// Like `accept`, through a simulated network.
    #[cfg(feature = "test-net")]
    pub async fn accept_with(
        offer_sdp: &str,
        _ice: &[IceServer],
        net: crate::TestNet,
    ) -> Result<(Self, String), TransportError> {
        Self::start(offer_sdp, Sockets::open_simulated(net)).await
    }

    async fn start(
        offer_sdp: &str,
        open_sockets: impl Future<Output = Result<Sockets, TransportError>> + Send + 'static,
    ) -> Result<(Self, String), TransportError> {
        let offer_sdp = offer_sdp.to_owned();
        let shared = Arc::new(Shared::default());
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
    /// discarded until a keyframe, asked for with `KeyframeRequested`. Frames
    /// must come from a single thread, in order.
    pub fn send_video(&self, f: EncodedFrame) {
        let number = self.shared.next_frame.fetch_add(1, Ordering::Relaxed);
        self.shared.video.put((number, f));
        self.shared.wake.notify_one();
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
#[derive(Default)]
struct Shared {
    /// The only frame that may wait, with its number.
    video: LatestSlot<(u64, EncodedFrame)>,
    next_frame: AtomicU64,
    outbox: Mutex<Outbox>,
    events: Mutex<Events>,
    event_added: Notify,
    /// Tells the network thread to look at the rest again.
    wake: Notify,
    stopping: AtomicBool,
}

impl Shared {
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

/// Keeps video within its share of the estimated capacity.
///
/// `str0m` sends at the estimate or a little faster, so when the encoder makes
/// more than that the network's queues would stay as full as they got.
struct VideoBudget {
    /// In bits per second.
    rate: f64,
    /// When all that was sent fits in the share.
    paid_at: Option<Instant>,
}

impl VideoBudget {
    fn new(estimate: Bitrate) -> Self {
        Self {
            rate: Self::share_of(estimate),
            paid_at: None,
        }
    }

    fn share_of(estimate: Bitrate) -> f64 {
        // Never zero, or nothing would be sent again.
        estimate.as_f64().max(10_000.0) * VIDEO_SHARE
    }

    fn set_estimate(&mut self, now: Instant, estimate: Bitrate) {
        let rate = Self::share_of(estimate);
        // What is still owed takes more or less time from now on.
        if let Some(owed) = self.paid_at.and_then(|at| at.checked_duration_since(now)) {
            self.paid_at = Some(now + owed.mul_f64(self.rate / rate));
        }
        self.rate = rate;
    }

    /// When the next frame may go. It is in the past if it already can.
    fn open_at(&self) -> Option<Instant> {
        self.paid_at.map(|at| at - VIDEO_SLACK)
    }

    fn spend(&mut self, now: Instant, bytes: usize) {
        let time = Duration::from_secs_f64(bytes as f64 * 8.0 / self.rate);
        self.paid_at = Some(self.paid_at.map_or(now, |at| at.max(now)) + time);
    }
}

/// Decides which frames the technician could decode, and when to ask for a
/// keyframe.
#[derive(Default)]
struct VideoGate {
    last_sent: Option<u64>,
    keyframe_wanted: bool,
    last_request: Option<Instant>,
}

impl VideoGate {
    fn admit(&mut self, number: u64, keyframe: bool) -> bool {
        if keyframe {
            self.keyframe_wanted = false;
        } else if self.last_sent.is_none_or(|last| number != last + 1) {
            self.keyframe_wanted = true;
            return false;
        }
        self.last_sent = Some(number);
        true
    }

    /// When to ask for a keyframe, if one is needed.
    fn request_at(&self, now: Instant) -> Option<Instant> {
        self.keyframe_wanted.then(|| {
            self.last_request
                .map_or(now, |last| last + KEYFRAME_REQUEST_SPACING)
        })
    }

    fn requested(&mut self, now: Instant) {
        self.keyframe_wanted = false;
        self.last_request = Some(now);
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
        for channel in Channel::ALL {
            self.0.outbox().close(channel);
        }
        let mut events = self.0.events();
        events.queue.push_back(HostEvent::Disconnected);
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
        let prepare = async {
            let offer = parse_offer(offer_sdp)?;
            Connection::prepare(shared, offer, open_sockets.await?)
        };
        match prepare.await {
            Ok((connection, answer)) => {
                if answer_tx.send(Ok(answer)).is_ok() {
                    connection.run().await;
                }
            }
            Err(e) => {
                let _ = answer_tx.send(Err(e));
            }
        }
    });
}

/// Why the loop ends. Nothing in it can be repaired: a new offer is needed.
struct Finished;

impl From<RtcError> for Finished {
    fn from(_: RtcError) -> Self {
        Self
    }
}

impl From<Overflow> for Finished {
    fn from(_: Overflow) -> Self {
        Self
    }
}

/// The state of the network thread.
struct Connection<'a> {
    shared: &'a Shared,
    rtc: Rtc,
    sockets: Sockets,
    mid: Mid,
    pt: Pt,
    channels: [Option<ChannelId>; Channel::ALL.len()],
    gate: VideoGate,
    budget: VideoBudget,
    /// Time zero of the video clock.
    started_at: Instant,
    last_media_time: u64,
    connected: bool,
    /// The last sign of life, or the start.
    heard_at: Instant,
}

impl<'a> Connection<'a> {
    fn prepare(
        shared: &'a Shared,
        offer: SdpOffer,
        sockets: Sockets,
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
        let answer = rtc
            .sdp_api()
            .accept_offer(offer)
            .map_err(|_| TransportError::MalformedOffer)?;
        rtc.bwe().set_bitrate(Bitrate::ZERO, DESIRED_BITRATE);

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
            mid,
            pt,
            channels: [None; Channel::ALL.len()],
            gate: VideoGate::default(),
            budget: VideoBudget::new(INITIAL_BITRATE),
            started_at: now,
            last_media_time: 0,
            connected: false,
            heard_at: now,
        };
        Ok((connection, answer.to_sdp_string()))
    }

    async fn run(mut self) {
        while !self.shared.stopping.load(Ordering::Acquire) {
            if self.step().await.is_err() {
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
        let rtc_deadline = self.drain()?;
        let now = Instant::now();
        // If `rtc` has something due it is still working on the last change.
        if rtc_deadline > now && self.send_waiting()? {
            return Ok(());
        }
        if self.gate.request_at(now).is_some_and(|at| at <= now) {
            self.gate.requested(now);
            self.emit(HostEvent::KeyframeRequested)?;
        }
        let patience = if self.connected {
            SILENCE_TIMEOUT
        } else {
            CONNECT_TIMEOUT
        };
        let give_up_at = self.heard_at + patience;
        if now >= give_up_at {
            return Err(Finished);
        }
        let video_at = self.budget.open_at().filter(|at| *at > now);
        let deadline = [Some(give_up_at), self.gate.request_at(now), video_at]
            .into_iter()
            .flatten()
            .fold(rtc_deadline, Instant::min);

        tokio::select! {
            biased;
            packet = self.sockets.receive() => self.receive(packet.ok_or(Finished)?),
            () = self.shared.wake.notified() => Ok(()),
            () = tokio::time::sleep_until(deadline.into()) => {
                Ok(self.rtc.handle_input(Input::Timeout(Instant::now()))?)
            }
        }
    }

    /// Sends and reports everything ready, and returns when there will be more.
    fn drain(&mut self) -> Result<Instant, Finished> {
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(at) => return Ok(at),
                Output::Transmit(t) => self.sockets.send(t.source, t.destination, &t.contents),
                Output::Event(event) => self.handle(event)?,
            }
        }
    }

    fn receive(&mut self, packet: Datagram) -> Result<(), Finished> {
        let now = Instant::now();
        // Anybody can send to these sockets: ignore what makes no sense. Time
        // passes for `rtc` all the same, or a flood of it could stop its timers.
        let ignored = Input::Timeout(now);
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
        }
        // A bad packet does not end the connection. If it did any harm, the
        // next `poll_output` will tell.
        let _ = self.rtc.handle_input(input);
        Ok(())
    }

    fn handle(&mut self, event: Event) -> Result<(), Finished> {
        match event {
            Event::Connected => {
                self.connected = true;
                self.heard_at = Instant::now();
                self.emit(HostEvent::Connected { relayed: false })
            }
            Event::Closed => Err(Finished),
            // Before connecting it only means that no pair works yet.
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) if self.connected => {
                Err(Finished)
            }
            Event::EgressBitrateEstimate(BweKind::Twcc { estimate, .. }) => {
                self.budget.set_estimate(Instant::now(), estimate);
                let bps = u32::try_from(estimate.as_u64()).unwrap_or(u32::MAX);
                self.emit(HostEvent::Bandwidth(bps))
            }
            Event::KeyframeRequest(_) => {
                self.gate.keyframe_wanted = true;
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
    fn send_waiting(&mut self) -> Result<bool, Finished> {
        if !self.connected {
            return Ok(false);
        }
        Ok(self.send_message() || self.send_frame()?)
    }

    fn send_message(&mut self) -> bool {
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

    fn send_frame(&mut self) -> Result<bool, Finished> {
        let now = Instant::now();
        if self.budget.open_at().is_some_and(|at| at > now) {
            return Ok(false);
        }
        // `rtc` sends at the estimated rate, and what does not fit waits inside
        // it, where it cannot be replaced by something newer. So a frame goes
        // in only when all of the previous one is out.
        let mut api = self.rtc.direct_api();
        let queue = api.stream_tx_by_mid(self.mid, None);
        let busy = queue
            .and_then(|stream| stream.queue_info())
            .is_some_and(|info| info.first_unsent().is_some());
        if busy {
            return Ok(false);
        }
        let Some((number, frame)) = self.shared.video.take(Duration::ZERO) else {
            return Ok(false);
        };
        if !self.gate.admit(number, frame.keyframe) {
            return Ok(false);
        }
        let media_time = self.media_time(frame.captured_at);
        let Some(writer) = self.rtc.writer(self.mid) else {
            return Ok(false);
        };
        self.budget.spend(now, frame.annex_b.len());
        writer.write(self.pt, frame.captured_at, media_time, frame.annex_b)?;
        Ok(true)
    }

    /// Different for each frame, since that is what tells them apart.
    fn media_time(&mut self, captured_at: Instant) -> MediaTime {
        let elapsed = captured_at.saturating_duration_since(self.started_at);
        let ticks = (elapsed.as_micros() * 9 / 100) as u64;
        self.last_media_time = ticks.max(self.last_media_time + 1);
        MediaTime::from_90khz(self.last_media_time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn data(channel: Channel, byte: u8) -> HostEvent {
        HostEvent::Data(channel, vec![byte])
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

    #[test]
    fn gate_holds_back_until_a_keyframe() {
        let mut gate = VideoGate::default();
        let now = Instant::now();
        assert!(!gate.admit(0, false));
        assert_eq!(gate.request_at(now), Some(now));
        assert!(gate.admit(1, true));
        assert_eq!(gate.request_at(now), None);
        assert!(gate.admit(2, false));
        // 3 was replaced while it waited.
        assert!(!gate.admit(4, false));
        assert!(!gate.admit(5, false));
        assert!(gate.admit(6, true));
        assert!(gate.admit(7, false));
    }

    #[test]
    fn gate_insists_but_not_too_often() {
        let mut gate = VideoGate::default();
        let now = Instant::now();
        gate.admit(0, false);
        gate.requested(now);
        assert_eq!(gate.request_at(now), None);
        // The keyframe did not come.
        gate.admit(1, false);
        assert_eq!(gate.request_at(now), Some(now + KEYFRAME_REQUEST_SPACING));
    }

    #[test]
    fn budget_leaves_room_for_the_network_to_recover() {
        let mut budget = VideoBudget::new(Bitrate::mbps(1));
        let start = Instant::now();
        assert_eq!(budget.open_at(), None);
        // 100 ms at 85 % of 1 Mbps.
        budget.spend(start, 10_625);
        assert_eq!(budget.open_at(), Some(start + 100 * MS - VIDEO_SLACK));
        budget.spend(start + 60 * MS, 10_625);
        assert_eq!(budget.open_at(), Some(start + 200 * MS - VIDEO_SLACK));
        // Time without video is not saved up.
        budget.spend(start + 1000 * MS, 10_625);
        assert_eq!(budget.open_at(), Some(start + 1100 * MS - VIDEO_SLACK));
    }

    #[test]
    fn budget_follows_the_estimate() {
        let mut budget = VideoBudget::new(Bitrate::mbps(1));
        let start = Instant::now();
        // 1 s at 85 % of 1 Mbps, which is a tenth of that at 10 Mbps.
        budget.spend(start, 106_250);
        budget.set_estimate(start, Bitrate::mbps(10));
        let open_at = budget.open_at().unwrap();
        assert!(open_at <= start + 101 * MS - VIDEO_SLACK);
        assert!(open_at >= start + 99 * MS - VIDEO_SLACK);
    }
}
