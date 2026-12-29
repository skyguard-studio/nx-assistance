//! The WebSocket of each PC: its deadlines, and what each message does.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Extension;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocketUpgrade, close_code};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use nx_protocol::{
    ErrorCode, FromServer, IceServer, MAX_SIGNAL_BYTES, PROTOCOL_VERSION, ToServer, decode_signal,
    encode,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::{spawn_blocking, yield_now};
use tokio::time::{Instant, sleep_until, timeout};
use tracing::info;
use tungstenite::error::ProtocolError;

use crate::config::{Account, Config};
use crate::ice::Source;
use crate::limits::*;
use crate::rooms::{Link, Rooms};

/// What all the connections share.
pub struct Hub {
    accounts: Arc<[Account]>,
    relay: Source,
    trust_forwarded_for: bool,
    ping_every: Duration,
    slots: Slots,
    rooms: Mutex<Rooms>,
    rates: Mutex<Rates>,
    hashes: Arc<Semaphore>,
    next_link: AtomicU64,
    /// Why PCs were refused or closed since the last summary.
    reasons: Mutex<BTreeMap<&'static str, u32>>,
    /// Closed when the server stops: the sockets are not tasks of `serve`.
    running: watch::Receiver<()>,
}

struct Rates {
    joins_by_ip: Rate<IpAddr>,
    joins_by_technician: Rate<usize>,
    registrations: Rate<IpAddr>,
    resumes: Rate<IpAddr>,
}

/// A TCP connection that was let in. Its places are free again when the last
/// clone is dropped.
#[derive(Clone)]
pub struct Admission {
    peer: IpAddr,
    slot: Option<Arc<Slot>>,
    _total: Arc<OwnedSemaphorePermit>,
}

impl Hub {
    pub fn new(config: Config, relay: Source, running: watch::Receiver<()>) -> Self {
        Self {
            accounts: config.accounts.into(),
            relay,
            trust_forwarded_for: config.trust_forwarded_for,
            ping_every: config.limits.ping_every,
            slots: Slots::new(config.limits.sockets_per_ip),
            rooms: Mutex::default(),
            rates: Mutex::new(Rates {
                joins_by_ip: Rate::new(JOINS_PER_IP),
                joins_by_technician: Rate::new(JOINS_PER_TECHNICIAN),
                registrations: Rate::new(REGISTRATIONS_PER_IP),
                resumes: Rate::new(RESUMES_PER_IP),
            }),
            hashes: Arc::new(Semaphore::new(MAX_HASHES)),
            next_link: AtomicU64::new(0),
            reasons: Mutex::default(),
            running,
        }
    }

    /// Counts a new TCP connection. That of the proxy counts for its client
    /// later, when the headers say who it is.
    pub fn admit(&self, peer: IpAddr, total: OwnedSemaphorePermit) -> Option<Admission> {
        let slot = if self.is_proxy(peer) {
            None
        } else {
            Some(Arc::new(self.slots.take(peer)?))
        };
        Some(Admission {
            peer,
            slot,
            _total: Arc::new(total),
        })
    }

    pub fn count(&self, reason: &'static str) {
        *self.reasons.lock().unwrap().entry(reason).or_default() += 1;
    }

    pub fn every_second(&self) {
        self.rooms.lock().unwrap().expire(Instant::now());
    }

    pub fn every_minute(&self, sockets: usize) {
        let now = Instant::now();
        {
            let mut rates = self.rates.lock().unwrap();
            rates.joins_by_ip.forget_old(now);
            rates.joins_by_technician.forget_old(now);
            rates.registrations.forget_old(now);
            rates.resumes.forget_old(now);
        }
        let rooms = self.rooms.lock().unwrap().len();
        let reasons = std::mem::take(&mut *self.reasons.lock().unwrap());
        if sockets > 0 || !reasons.is_empty() {
            info!(sockets, rooms, ?reasons, "last minute");
        }
    }

    fn is_proxy(&self, peer: IpAddr) -> bool {
        self.trust_forwarded_for && peer.to_canonical().is_loopback()
    }

    fn allows(&self, rate: impl FnOnce(&mut Rates, Instant) -> bool) -> Result<(), ErrorCode> {
        if rate(&mut self.rates.lock().unwrap(), Instant::now()) {
            Ok(())
        } else {
            Err(ErrorCode::RateLimited)
        }
    }

    async fn register(&self, link: &Link, client: IpAddr) -> Result<(), ErrorCode> {
        self.allows(|rates, now| rates.registrations.allow(client, now))?;
        self.rooms.lock().unwrap().register(link, Instant::now())
    }

    /// Nothing about the room is looked at until the token is known to be good.
    async fn join(
        &self,
        link: &Link,
        client: IpAddr,
        token: String,
        session_id: &str,
    ) -> Result<(), ErrorCode> {
        self.allows(|rates, now| rates.joins_by_ip.allow(client, now))?;
        let account = self.find_account(token).await?;
        self.allows(|rates, now| rates.joins_by_technician.allow(account, now))?;
        let ice = tokio::join!(self.ice(), self.ice()).into();
        let name = self.accounts[account].name();
        self.rooms
            .lock()
            .unwrap()
            .join(link, session_id, name, ice, Instant::now())
    }

    async fn resume(&self, link: &Link, client: IpAddr, token: &str) -> Result<(), ErrorCode> {
        self.allows(|rates, now| rates.resumes.allow(client, now))?;
        // Nobody else gets any, so whoever makes tokens up cannot keep the relay
        // busy.
        let is_technician = self.rooms.lock().unwrap().is_technician(token);
        let ice = if is_technician {
            self.ice().await
        } else {
            Vec::new()
        };
        self.rooms
            .lock()
            .unwrap()
            .resume(link, token, ice, Instant::now())
    }

    /// Without a relay a session is still possible, between PCs that can reach
    /// each other.
    async fn ice(&self) -> Vec<IceServer> {
        self.relay.servers().await.unwrap_or_else(|reason| {
            self.count(reason);
            Vec::new()
        })
    }

    /// The account of this token. It always tries them all, so that the time
    /// does not tell which one it was.
    async fn find_account(&self, token: String) -> Result<usize, ErrorCode> {
        let Ok(Ok(permit)) = timeout(HASH_WITHIN, self.hashes.clone().acquire_owned()).await else {
            return Err(ErrorCode::RateLimited);
        };
        let accounts = self.accounts.clone();
        spawn_blocking(move || {
            // Held by the work itself, which goes on if the client leaves.
            let _permit = permit;
            let mut found = None;
            for (n, account) in accounts.iter().enumerate() {
                if account.accepts(&token) {
                    found = Some(n);
                }
            }
            found
        })
        .await
        .ok()
        .flatten()
        .ok_or(ErrorCode::Unauthorized)
    }
}

/// `GET /ws`.
pub async fn upgrade(
    State(hub): State<Arc<Hub>>,
    Extension(admission): Extension<Admission>,
    headers: HeaderMap,
    request: WebSocketUpgrade,
) -> Response {
    let (client, slot) = match &admission.slot {
        Some(_) => (admission.peer, None),
        None => {
            let client = forwarded_for(&headers).unwrap_or(admission.peer);
            let Some(slot) = hub.slots.take(client) else {
                hub.count("too many sockets of one client");
                return StatusCode::TOO_MANY_REQUESTS.into_response();
            };
            (client, Some(slot))
        }
    };
    request
        // One buffer per socket; signalling is small.
        .read_buffer_size(8 * 1024)
        .max_message_size(MAX_SIGNAL_BYTES)
        .max_frame_size(MAX_SIGNAL_BYTES)
        .on_upgrade(move |socket| async move {
            let mut running = hub.running.clone();
            tokio::select! {
                _ = running.changed() => {}
                () = Session::new(&hub, client_key(client), socket).run() => {}
            }
            drop((admission, slot));
        })
}

/// The last entry is the one that the proxy wrote; the client may have sent
/// the others.
fn forwarded_for(headers: &HeaderMap) -> Option<IpAddr> {
    let last = headers.get_all("x-forwarded-for").iter().next_back()?;
    last.to_str().ok()?.rsplit(',').next()?.trim().parse().ok()
}

/// Why a socket is closed.
enum End {
    /// The connection was lost, so it may come back.
    Lost(&'static str),
    /// It broke the rules, so it may not.
    Expelled(ErrorCode),
    /// Another connection took its place, or it did not read.
    Cut,
}

enum Event {
    Wake,
    Say(FromServer),
    Hear(Option<Result<Message, axum::Error>>),
}

/// `S` is always a `WebSocket`, except in the tests that need to decide what
/// happens first.
struct Session<'a, S> {
    hub: &'a Hub,
    client: IpAddr,
    socket: S,
    link: Link,
    /// Whether it has tried to register, join or resume.
    started: bool,
    frames: u32,
    frames_since: Instant,
}

impl<'a, S> Session<'a, S>
where
    S: Stream<Item = Result<Message, axum::Error>> + Sink<Message, Error = axum::Error> + Unpin,
{
    fn new(hub: &'a Hub, client: IpAddr, socket: S) -> Self {
        Self {
            hub,
            client,
            socket,
            link: Link::new(hub.next_link.fetch_add(1, Ordering::Relaxed)),
            started: false,
            frames: 0,
            frames_since: Instant::now(),
        }
    }

    async fn run(mut self) {
        let end = self.talk().await;
        // Before saying goodbye, which may take long.
        self.finish(&end);
        let close = match end {
            End::Lost(reason) => {
                self.hub.count(reason);
                close_code::NORMAL
            }
            End::Expelled(code) => {
                self.hub.count(name(code));
                let error = text(&FromServer::Error { code });
                if self.write(error).await.is_err() {
                    return;
                }
                close_code::POLICY
            }
            End::Cut => {
                self.hub.count("cut");
                close_code::NORMAL
            }
        };
        let goodbye = CloseFrame {
            code: close,
            reason: "".into(),
        };
        let _ = self.write(Message::Close(Some(goodbye))).await;
    }

    /// Releases the seat, if there is one. A socket that was cut may also have
    /// one: what it was doing at that moment could have given it another.
    fn finish(&self, end: &End) {
        let mut rooms = self.hub.rooms.lock().unwrap();
        match end {
            End::Lost(_) => rooms.disconnected(self.link.id, Instant::now()),
            End::Expelled(_) | End::Cut => rooms.leave(self.link.id, Instant::now()),
        }
    }

    async fn talk(&mut self) -> End {
        let start_by = Instant::now() + FIRST_MESSAGE_WITHIN;
        let mut next_ping = Instant::now() + self.hub.ping_every;
        let mut pong_by: Option<Instant> = None;
        loop {
            let room_by = match self.link.without_room_since() {
                Some(since) => since + WITHOUT_ROOM,
                // The room may end meanwhile, so it has to look again.
                None => Instant::now() + WITHOUT_ROOM,
            };
            let mut wake = next_ping.min(room_by);
            if !self.started {
                wake = wake.min(start_by);
            }
            if let Some(pong_by) = pong_by {
                wake = wake.min(pong_by);
            }

            let (link, socket) = (&self.link, &mut self.socket);
            // Among these none goes first, so none can keep the others waiting.
            let event = async {
                tokio::select! {
                    () = sleep_until(wake) => Event::Wake,
                    Some(message) = link.next() => Event::Say(message),
                    frame = socket.next() => Event::Hear(frame),
                }
            };
            let event = tokio::select! {
                // A socket that was cut starts nothing new.
                biased;
                () = link.is_cut() => return End::Cut,
                event = event => event,
            };
            let done = match event {
                Event::Wake => {
                    let now = Instant::now();
                    if !self.started && start_by <= now {
                        return End::Lost("silent");
                    }
                    if pong_by.is_some_and(|by| by <= now) {
                        return End::Lost("no pong");
                    }
                    let without_room = self.link.without_room_since();
                    if without_room.is_some_and(|since| since + WITHOUT_ROOM <= now) {
                        return End::Lost("no room");
                    }
                    if now < next_ping {
                        continue;
                    }
                    pong_by.get_or_insert(now + PONG_WITHIN);
                    next_ping = now + self.hub.ping_every;
                    self.write(Message::Ping("".into())).await
                }
                Event::Say(message) => self.write(text(&message)).await,
                Event::Hear(frame) => {
                    // Whatever arrives shows that it is alive.
                    pong_by = None;
                    self.read(frame).await
                }
            };
            if let Err(end) = done {
                return end;
            }
        }
    }

    async fn read(&mut self, frame: Option<Result<Message, axum::Error>>) -> Result<(), End> {
        let now = Instant::now();
        if now.duration_since(self.frames_since) >= FRAMES_WINDOW {
            self.frames_since = now;
            self.frames = 0;
        }
        self.frames += 1;
        if self.frames > MAX_FRAMES {
            return Err(End::Expelled(ErrorCode::RateLimited));
        }

        match frame {
            Some(Ok(Message::Text(text))) => match decode_signal(text.as_bytes()) {
                Ok(message) => self.obey(message).await,
                Err(_) => Err(End::Expelled(ErrorCode::Malformed)),
            },
            Some(Ok(Message::Binary(_))) => Err(End::Expelled(ErrorCode::Malformed)),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => Ok(()),
            Some(Err(error)) if breaks_the_rules(&error) => {
                Err(End::Expelled(ErrorCode::Malformed))
            }
            Some(Ok(Message::Close(_)) | Err(_)) | None => Err(End::Lost("disconnected")),
        }
    }

    async fn obey(&mut self, message: ToServer) -> Result<(), End> {
        let link = self.link.id;
        let answer = match message {
            ToServer::Relay { payload } => {
                let relayed = self.hub.rooms.lock().unwrap().relay(link, payload);
                relayed.map_err(|_| End::Expelled(ErrorCode::RateLimited))?;
                // Lets the other socket write, or a burst could fill its queue
                // although its PC reads well.
                yield_now().await;
                return Ok(());
            }
            ToServer::Leave => {
                self.leave();
                return Ok(());
            }
            ToServer::HostRegister { version } | ToServer::TechJoin { version, .. }
                if version != PROTOCOL_VERSION =>
            {
                return Err(End::Expelled(ErrorCode::Version));
            }
            // These three start again, whatever the socket was doing.
            ToServer::HostRegister { .. } => {
                self.leave();
                self.hub.register(&self.link, self.client).await
            }
            ToServer::TechJoin {
                token, session_id, ..
            } => {
                self.leave();
                self.hub
                    .join(&self.link, self.client, token, &session_id)
                    .await
            }
            ToServer::Resume { resume_token } => {
                self.leave();
                self.hub
                    .resume(&self.link, self.client, &resume_token)
                    .await
            }
        };
        self.started = true;
        if let Err(code) = answer {
            self.hub.count(name(code));
            self.link.has_no_room();
            // Through the queue, after whatever it already holds.
            self.link
                .send(FromServer::Error { code })
                .map_err(|_| End::Cut)?;
        }
        Ok(())
    }

    fn leave(&self) {
        self.hub
            .rooms
            .lock()
            .unwrap()
            .leave(self.link.id, Instant::now());
    }

    async fn write(&mut self, message: Message) -> Result<(), End> {
        match timeout(WRITE_WITHIN, self.socket.send(message)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(End::Lost("disconnected")),
            Err(_) => Err(End::Lost("does not read")),
        }
    }
}

/// However a session ends, also if the server stops or it panics, its seat does
/// not stay behind. After [`Session::finish`] there is nothing left to do.
impl<S> Drop for Session<'_, S> {
    fn drop(&mut self) {
        // If a panic left the lock poisoned, the whole server is about to stop.
        if let Ok(mut rooms) = self.hub.rooms.lock() {
            rooms.disconnected(self.link.id, Instant::now());
        }
    }
}

fn text(message: &FromServer) -> Message {
    let json = String::from_utf8(encode(message)).expect("JSON is UTF-8");
    Message::Text(json.into())
}

fn name(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::BadCode => "bad code",
        ErrorCode::Expired => "expired",
        ErrorCode::Busy => "busy",
        ErrorCode::RateLimited => "rate limited",
        ErrorCode::Unauthorized => "unauthorized",
        ErrorCode::Version => "version",
        ErrorCode::Malformed => "malformed",
    }
}

/// Tells an invalid or oversized message from a connection that broke.
fn breaks_the_rules(error: &axum::Error) -> bool {
    use tungstenite::Error;
    match std::error::Error::source(error).and_then(|source| source.downcast_ref()) {
        Some(Error::Capacity(_) | Error::Utf8(_)) => true,
        Some(Error::Protocol(error)) => *error != ProtocolError::ResetWithoutClosingHandshake,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::pin::Pin;
    use std::task::{Context, Poll, Waker};

    use argon2::password_hash::{PasswordHasher, SaltString};
    use argon2::{Algorithm, Argon2, Params, Version};
    use futures_util::FutureExt;

    use super::*;

    const TOKEN: &str = "token-de-prueba";

    /// A socket whose bytes arrive when the test says.
    #[derive(Default)]
    struct Fake {
        incoming: VecDeque<Message>,
        /// The PC does not read: nothing more can be written.
        stuck: bool,
        panics: bool,
        /// Answers the pings that are written, when it is time to read.
        pongs: bool,
        reader: Option<Waker>,
    }

    impl Stream for Fake {
        type Item = Result<Message, axum::Error>;

        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            assert!(!self.panics, "a panic on purpose");
            match self.incoming.pop_front() {
                Some(message) => Poll::Ready(Some(Ok(message))),
                None => {
                    self.reader = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        }
    }

    impl Sink<Message> for Fake {
        type Error = axum::Error;

        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), axum::Error>> {
            if self.stuck {
                Poll::Pending
            } else {
                Poll::Ready(Ok(()))
            }
        }

        fn start_send(mut self: Pin<&mut Self>, message: Message) -> Result<(), axum::Error> {
            if self.pongs && matches!(message, Message::Ping(_)) {
                self.incoming.push_back(Message::Pong("".into()));
                if let Some(reader) = self.reader.take() {
                    reader.wake();
                }
            }
            Ok(())
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), axum::Error>> {
            Poll::Ready(Ok(()))
        }

        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), axum::Error>> {
            Poll::Ready(Ok(()))
        }
    }

    type Pc = Session<'static, Fake>;

    /// Lives for ever so that sessions can be spawned.
    fn hub() -> &'static Hub {
        hub_with(Source::Nowhere)
    }

    fn hub_with(relay: Source) -> &'static Hub {
        let hash = Argon2::new(
            Algorithm::Argon2id,
            Version::V0x13,
            Params::new(8, 1, 1, None).unwrap(),
        )
        .hash_password(
            TOKEN.as_bytes(),
            &SaltString::encode_b64(b"sal de prueba").unwrap(),
        )
        .unwrap()
        .to_string();
        let (running, watch_running) = watch::channel(());
        std::mem::forget(running);
        Box::leak(Box::new(Hub::new(
            Config {
                accounts: vec![Account::new("Ana".into(), hash).unwrap()],
                ..Config::default()
            },
            relay,
            watch_running,
        )))
    }

    /// Each one from its own address, so that the limits do not get in the way.
    fn pc(hub: &'static Hub) -> Pc {
        let n = hub.next_link.load(Ordering::Relaxed) as u32;
        Session::new(hub, IpAddr::from(n.to_be_bytes()), Fake::default())
    }

    fn register() -> ToServer {
        ToServer::HostRegister {
            version: PROTOCOL_VERSION,
        }
    }

    fn join(session_id: &str) -> ToServer {
        ToServer::TechJoin {
            version: PROTOCOL_VERSION,
            token: TOKEN.into(),
            session_id: session_id.into(),
        }
    }

    fn resume(resume_token: &str) -> ToServer {
        ToServer::Resume {
            resume_token: resume_token.into(),
        }
    }

    fn frame(message: &ToServer) -> Message {
        Message::Text(String::from_utf8(encode(message)).unwrap().into())
    }

    fn relay(n: u8) -> FromServer {
        FromServer::Relay { payload: vec![n] }
    }

    impl Pc {
        async fn does(&mut self, message: ToServer) {
            assert!(self.obey(message).await.is_ok());
        }

        /// What it was told and has not been written yet.
        fn told(&mut self) -> Option<FromServer> {
            self.link.try_next()
        }

        async fn registers(&mut self) -> (String, String) {
            self.does(register()).await;
            self.registered()
        }

        fn registered(&mut self) -> (String, String) {
            match self.told() {
                Some(FromServer::Registered {
                    session_id,
                    resume_token,
                    ..
                }) => (session_id, resume_token),
                other => panic!("expected Registered, got {other:?}"),
            }
        }

        async fn joins(&mut self, id: &str) -> String {
            self.does(join(id)).await;
            match self.told() {
                Some(FromServer::Joined { resume_token, .. }) => resume_token,
                other => panic!("expected Joined, got {other:?}"),
            }
        }

        fn has_seat(&self) -> bool {
            has_seat(self.hub, self.link.id)
        }
    }

    /// Fails after 20 real seconds: the clock of the tests does not move while a
    /// session has something to do, even if that is to go round in circles.
    async fn within<T>(work: impl Future<Output = T>) -> T {
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let (ring, alarm) = tokio::sync::oneshot::channel::<()>();
        std::thread::spawn(move || {
            let _ = wait.recv_timeout(Duration::from_secs(20));
            drop(ring);
        });
        let result = tokio::select! {
            // The other order would let such a session use up every turn.
            biased;
            _ = alarm => panic!("it never ended"),
            result = work => result,
        };
        drop(done);
        result
    }

    fn has_seat(hub: &Hub, link: u64) -> bool {
        hub.rooms.lock().unwrap().has_seat(link)
    }

    /// The seat of a socket is taken over while a message of that socket is
    /// already being handled, which gives it another one.
    #[tokio::test(start_paused = true)]
    async fn a_cut_host_leaves_no_seat_behind() {
        let hub = hub();
        let (mut old, mut new) = (pc(hub), pc(hub));
        let (_, token) = old.registers().await;
        new.does(resume(&token)).await;
        assert!(!old.has_seat() && new.has_seat());
        old.does(register()).await;
        assert!(old.has_seat());

        let link = old.link.id;
        within(old.run()).await;
        assert!(!has_seat(hub, link));
        assert_eq!(hub.rooms.lock().unwrap().len(), 1);
        assert!(new.has_seat());
    }

    #[tokio::test(start_paused = true)]
    async fn a_cut_technician_leaves_no_seat_behind() {
        let hub = hub();
        let (mut host, mut other_host) = (pc(hub), pc(hub));
        let (mut old, mut new) = (pc(hub), pc(hub));
        let (id, _) = host.registers().await;
        let (other_id, _) = other_host.registers().await;
        let token = old.joins(&id).await;
        new.does(resume(&token)).await;
        old.does(join(&other_id)).await;
        assert!(matches!(
            other_host.told(),
            Some(FromServer::PeerJoined { .. })
        ));

        let link = old.link.id;
        within(old.run()).await;
        assert!(!has_seat(hub, link));
        assert_eq!(other_host.told(), Some(FromServer::PeerLeft));
        assert!(new.has_seat());
    }

    /// Several times, because which of two ready things goes first could be a
    /// matter of luck.
    #[tokio::test(start_paused = true)]
    async fn a_cut_socket_starts_nothing_new() {
        let hub = hub();
        for _ in 0..64 {
            let (mut old, mut new) = (pc(hub), pc(hub));
            let (_, token) = old.registers().await;
            new.does(resume(&token)).await;
            old.socket.incoming.push_back(frame(&register()));
            assert!(matches!(within(old.talk()).await, End::Cut));
            assert_eq!(old.socket.incoming.len(), 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn no_seat_outlives_its_session() {
        let hub = hub();
        // Nobody finished it, as when the server stops.
        let mut dropped = pc(hub);
        let (_, token) = dropped.registers().await;
        let link = dropped.link.id;
        let running = tokio::spawn(dropped.run());
        yield_now().await;
        running.abort();
        assert!(running.await.unwrap_err().is_cancelled());
        assert!(!has_seat(hub, link));

        // It counts as a lost connection, so it may come back.
        let mut again = pc(hub);
        again.does(resume(&token)).await;
        again.registered();
        let link = again.link.id;
        again.socket.panics = true;
        assert!(tokio::spawn(again.run()).await.unwrap_err().is_panic());
        assert!(!has_seat(hub, link));

        tokio::time::advance(Duration::from_secs(30)).await;
        hub.every_second();
        assert_eq!(hub.rooms.lock().unwrap().len(), 0);
    }

    /// The PC stops reading with 5 messages on their way. The first is the one
    /// being written when time runs out.
    #[tokio::test(start_paused = true)]
    async fn what_was_not_written_waits_for_the_resume() {
        let hub = hub();
        let (mut host, mut technician) = (pc(hub), pc(hub));
        let (id, token) = host.registers().await;
        technician.joins(&id).await;
        host.told();
        for n in 1..=5 {
            technician.does(ToServer::Relay { payload: vec![n] }).await;
        }
        host.socket.stuck = true;
        let start = Instant::now();
        assert!(matches!(
            within(host.talk()).await,
            End::Lost("does not read")
        ));
        assert_eq!(start.elapsed(), Duration::from_secs(10));
        host.finish(&End::Lost("does not read"));

        technician.does(ToServer::Relay { payload: vec![6] }).await;
        let mut again = pc(hub);
        again.does(resume(&token)).await;
        again.registered();
        for n in 2..=6 {
            assert_eq!(again.told(), Some(relay(n)));
        }
        assert_eq!(again.told(), None);
        assert_eq!(technician.told(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn what_was_not_written_follows_a_seat_that_is_taken_over() {
        let hub = hub();
        let (mut host, mut technician) = (pc(hub), pc(hub));
        let (id, _) = host.registers().await;
        let token = technician.joins(&id).await;
        for n in 1..=5 {
            host.does(ToServer::Relay { payload: vec![n] }).await;
        }
        // The dead socket still managed to write the first one.
        assert_eq!(technician.told(), Some(relay(1)));
        let mut again = pc(hub);
        again.does(resume(&token)).await;
        assert!(matches!(again.told(), Some(FromServer::Joined { .. })));
        for n in 2..=5 {
            assert_eq!(again.told(), Some(relay(n)));
        }
        assert_eq!(technician.told(), None);
    }

    /// Better to say that the session is over than to resume it with gaps.
    #[tokio::test(start_paused = true)]
    async fn a_seat_with_too_much_unwritten_cannot_be_resumed() {
        for taken_over in [false, true] {
            for (count, survives) in [(32, true), (33, false)] {
                let hub = hub();
                let (mut host, mut technician) = (pc(hub), pc(hub));
                let (id, token) = host.registers().await;
                technician.joins(&id).await;
                host.told();
                for n in 0..count {
                    technician.does(ToServer::Relay { payload: vec![n] }).await;
                }
                if !taken_over {
                    host.finish(&End::Lost("disconnected"));
                }
                let mut again = pc(hub);
                again.does(resume(&token)).await;
                if survives {
                    again.registered();
                    assert_eq!(again.told(), Some(relay(0)));
                    assert_eq!(technician.told(), None);
                } else {
                    let code = ErrorCode::Expired;
                    assert_eq!(again.told(), Some(FromServer::Error { code }));
                    assert_eq!(technician.told(), Some(FromServer::PeerLeft));
                    assert_eq!(hub.rooms.lock().unwrap().len(), 0);
                }
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_socket_without_a_room_is_closed_after_60_s() {
        let hub = hub();
        // One useless attempt, and then it only answers pings.
        let mut useless = pc(hub);
        let start = Instant::now();
        useless.does(resume("unknown")).await;
        useless.socket.pongs = true;
        let session =
            tokio::spawn(async move { matches!(useless.talk().await, End::Lost("no room")) });
        assert!(within(session).await.unwrap());
        assert_eq!(start.elapsed(), Duration::from_secs(60));

        // The minute starts when the room ends, however old the socket is.
        let mut host = pc(hub);
        host.registers().await;
        host.socket.pongs = true;
        let start = Instant::now();
        let session =
            tokio::spawn(async move { matches!(host.talk().await, End::Lost("no room")) });
        tokio::time::sleep(Duration::from_secs(600)).await;
        hub.every_second();
        assert!(within(session).await.unwrap());
        assert_eq!(start.elapsed(), Duration::from_secs(660));
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_to_check_a_token_has_a_limit() {
        let hub = hub();
        let (mut host, mut technician) = (pc(hub), pc(hub));
        let (id, _) = host.registers().await;
        let busy = hub.hashes.try_acquire_many(4).unwrap();
        let start = Instant::now();
        within(technician.does(join(&id))).await;
        let code = ErrorCode::RateLimited;
        assert_eq!(technician.told(), Some(FromServer::Error { code }));
        assert_eq!(start.elapsed(), Duration::from_secs(5));
        drop(busy);
        technician.joins(&id).await;
    }

    /// The only thread for blocking work is busy, so no hash ends until the
    /// test wants.
    #[test]
    fn at_most_4_tokens_are_checked_at_once() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let hub = hub();
            let (release, released) = std::sync::mpsc::channel::<()>();
            spawn_blocking(move || released.recv());
            let check = || Box::pin(hub.find_account(TOKEN.into()));
            let mut checks = vec![check(), check(), check(), check()];
            for (n, check) in checks.iter_mut().enumerate() {
                assert_eq!(hub.hashes.available_permits(), 4 - n);
                assert!(check.now_or_never().is_none());
            }
            // A client that leaves does not make room: its hash goes on.
            drop(checks.remove(0));
            assert_eq!(hub.hashes.available_permits(), 0);

            drop(release);
            checks.push(check());
            for check in checks {
                assert!(matches!(within(check).await, Ok(0)));
            }
            // That of the one that left may be the last to end.
            let all = within(hub.hashes.acquire_many(4)).await;
            assert!(all.is_ok());
            drop(all);
            assert_eq!(hub.hashes.available_permits(), 4);
        });
    }

    #[cfg(feature = "cloudflare")]
    mod cloudflare {
        use super::*;
        use crate::cloudflare::tests::{credentials, simulated};

        fn users(ice: &[IceServer]) -> Vec<&str> {
            ice.iter().map(|server| &*server.username).collect()
        }

        #[tokio::test(start_paused = true)]
        async fn each_side_gets_its_own_credentials() {
            let (cloudflare, requests) = simulated(|n| Some(credentials(n)));
            let hub = hub_with(Source::Cloudflare(cloudflare));
            let (mut host, mut technician) = (pc(hub), pc(hub));
            let (id, _) = host.registers().await;
            assert_eq!(requests.lock().unwrap().len(), 0);
            technician.does(join(&id)).await;
            let Some(FromServer::PeerJoined { ice: a, .. }) = host.told() else {
                panic!("expected PeerJoined");
            };
            let Some(FromServer::Joined { ice: b, .. }) = technician.told() else {
                panic!("expected Joined");
            };
            let mut both = [users(&a), users(&b)].concat();
            both.sort();
            assert_eq!(both, ["usuario-1", "usuario-2"]);
            assert!(hub.reasons.lock().unwrap().is_empty());
        }

        #[tokio::test(start_paused = true)]
        async fn a_session_begins_without_cloudflare() {
            let (cloudflare, _) = simulated(|_| None);
            let hub = hub_with(Source::Cloudflare(cloudflare));
            let (mut host, mut technician) = (pc(hub), pc(hub));
            let (id, _) = host.registers().await;
            let start = Instant::now();
            within(technician.does(join(&id))).await;
            // Both were asked for at once.
            assert_eq!(start.elapsed(), Duration::from_secs(3));
            assert!(matches!(
                technician.told(),
                Some(FromServer::Joined { ice, .. }) if ice.is_empty()
            ));
            assert!(matches!(
                host.told(),
                Some(FromServer::PeerJoined { ice, .. }) if ice.is_empty()
            ));
            let reasons = hub.reasons.lock().unwrap();
            assert_eq!(reasons.get("cloudflare does not answer"), Some(&2));
        }

        /// Neither a wrong token of an account nor one made up to come back.
        #[tokio::test(start_paused = true)]
        async fn only_a_technician_makes_it_ask() {
            let (cloudflare, requests) = simulated(|n| Some(credentials(n)));
            let hub = hub_with(Source::Cloudflare(cloudflare));
            let asked = || requests.lock().unwrap().len();
            let (mut host, mut technician) = (pc(hub), pc(hub));
            let (id, host_token) = host.registers().await;
            let mut stranger = pc(hub);
            stranger.does(resume("unknown")).await;
            stranger
                .does(ToServer::TechJoin {
                    version: PROTOCOL_VERSION,
                    token: "otro".into(),
                    session_id: id.clone(),
                })
                .await;
            pc(hub).does(resume(&host_token)).await;
            assert_eq!(asked(), 0);

            let token = technician.joins(&id).await;
            assert_eq!(asked(), 2);
            let mut again = pc(hub);
            again.does(resume(&token)).await;
            assert_eq!(asked(), 3);
            assert!(matches!(
                again.told(),
                Some(FromServer::Joined { ice, .. }) if users(&ice) == ["usuario-3"]
            ));
        }
    }
}
