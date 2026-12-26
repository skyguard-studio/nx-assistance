//! The WebSocket of each PC: its deadlines, and what each message does.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Extension;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use nx_protocol::{
    ErrorCode, FromServer, MAX_SIGNAL_BYTES, PROTOCOL_VERSION, ToServer, decode_signal, encode,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::task::{spawn_blocking, yield_now};
use tokio::time::{Instant, sleep_until, timeout};
use tracing::info;
use tungstenite::error::ProtocolError;

use crate::config::{Account, Config, Relay};
use crate::ice;
use crate::limits::*;
use crate::rooms::{Link, Rooms};

/// What all the connections share.
pub struct Hub {
    accounts: Arc<[Account]>,
    relay: Option<Relay>,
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
    pub fn new(config: Config, running: watch::Receiver<()>) -> Self {
        Self {
            accounts: config.accounts.into(),
            relay: config.relay,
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
        let account = self
            .find_account(token)
            .await
            .ok_or(ErrorCode::Unauthorized)?;
        self.allows(|rates, now| rates.joins_by_technician.allow(account, now))?;
        let ice = [self.ice(), self.ice()];
        let name = self.accounts[account].name();
        self.rooms
            .lock()
            .unwrap()
            .join(link, session_id, name, ice, Instant::now())
    }

    async fn resume(&self, link: &Link, client: IpAddr, token: &str) -> Result<(), ErrorCode> {
        self.allows(|rates, now| rates.resumes.allow(client, now))?;
        let ice = self.ice();
        self.rooms
            .lock()
            .unwrap()
            .resume(link, token, ice, Instant::now())
    }

    fn ice(&self) -> Vec<nx_protocol::IceServer> {
        ice::servers(self.relay.as_ref())
    }

    /// The account of this token. It always tries them all, so that the time
    /// does not tell which one it was.
    async fn find_account(&self, token: String) -> Option<usize> {
        let permit = self.hashes.clone().acquire_owned().await.ok()?;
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
        .ok()?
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
                () = Session::run(&hub, client_key(client), socket) => {}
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
    /// The rooms already gave it up.
    Cut,
}

struct Session<'a> {
    hub: &'a Hub,
    client: IpAddr,
    socket: WebSocket,
    link: Link,
    outgoing: mpsc::Receiver<FromServer>,
    /// Whether it has tried to register, join or resume.
    started: bool,
    frames: u32,
    frames_since: Instant,
}

impl<'a> Session<'a> {
    async fn run(hub: &'a Hub, client: IpAddr, socket: WebSocket) {
        let (link, outgoing) = Link::new(hub.next_link.fetch_add(1, Ordering::Relaxed));
        let mut session = Self {
            hub,
            client,
            socket,
            link,
            outgoing,
            started: false,
            frames: 0,
            frames_since: Instant::now(),
        };
        let end = session.talk().await;

        // Before saying goodbye, which may take long.
        let link = session.link.id;
        let now = Instant::now();
        let close = match end {
            End::Lost(reason) => {
                hub.count(reason);
                hub.rooms.lock().unwrap().disconnected(link, now);
                close_code::NORMAL
            }
            End::Expelled(code) => {
                hub.count(name(code));
                hub.rooms.lock().unwrap().leave(link, now);
                if session
                    .write(text(&FromServer::Error { code }))
                    .await
                    .is_err()
                {
                    return;
                }
                close_code::POLICY
            }
            End::Cut => {
                hub.count("cut");
                close_code::NORMAL
            }
        };
        let goodbye = CloseFrame {
            code: close,
            reason: "".into(),
        };
        let _ = session.write(Message::Close(Some(goodbye))).await;
    }

    async fn talk(&mut self) -> End {
        let start_by = Instant::now() + FIRST_MESSAGE_WITHIN;
        let mut next_ping = Instant::now() + self.hub.ping_every;
        let mut pong_by: Option<Instant> = None;
        loop {
            let mut wake = next_ping;
            if !self.started {
                wake = wake.min(start_by);
            }
            if let Some(pong_by) = pong_by {
                wake = wake.min(pong_by);
            }
            tokio::select! {
                () = self.link.is_cut() => return End::Cut,
                () = sleep_until(wake) => {
                    let now = Instant::now();
                    if !self.started && start_by <= now {
                        return End::Lost("silent");
                    }
                    if pong_by.is_some_and(|by| by <= now) {
                        return End::Lost("no pong");
                    }
                    if next_ping <= now {
                        if let Err(end) = self.write(Message::Ping("".into())).await {
                            return end;
                        }
                        pong_by.get_or_insert(now + PONG_WITHIN);
                        next_ping = now + self.hub.ping_every;
                    }
                }
                Some(message) = self.outgoing.recv() => {
                    if let Err(end) = self.write(text(&message)).await {
                        return end;
                    }
                }
                frame = self.socket.recv() => {
                    // Whatever arrives shows that it is alive.
                    pong_by = None;
                    if let Err(end) = self.read(frame).await {
                        return end;
                    }
                }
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
