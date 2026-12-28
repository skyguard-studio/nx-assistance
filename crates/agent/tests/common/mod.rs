//! The agent, a technician, the real server and one that the test plays by
//! hand. The clock only moves when a test says so.

#![allow(dead_code)]

use std::cell::RefCell;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{self as blocking, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use nx_agent::*;
use nx_input::{InputError, InputSink};
use nx_media::MediaError;
use nx_protocol::*;
use nx_server::{Account, Config, Limits, serve};
use nx_transport::TestNet;
use nx_trust::{AccessCode, Handshake, Kind, Role, SecureChannel, TrustError};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{WebSocketStream, accept_async, client_async};

#[path = "../../../transport/tests/common/mod.rs"]
pub mod webrtc;

use webrtc::{ReceivedFrame, Seen};

pub const ANA: &str = "token-de-prueba-de-ana";
pub const BETO: &str = "token-de-prueba-de-beto";
/// Of those tokens, with the weakest parameters of Argon2.
const ANA_HASH: &str =
    "$argon2id$v=19$m=8,t=1,p=1$c2FsIGRlIHBydWViYQ$W61Xbu3oUzzWdoF/7ua7Fu8eJ4Iz1JwbyKMgQBxjO9k";
const BETO_HASH: &str =
    "$argon2id$v=19$m=8,t=1,p=1$c2FsIGRlIHBydWViYQ$lWoTpYOR53uSPENYYaUV3M4zapF21+adC60pjVv6t8c";

pub const LOOPBACK: TestNet = TestNet {
    delay_ms: 0,
    loss_pct: 0.0,
    rate_bps: None,
    loopback_only: true,
    relay_only: false,
    relay_ca: None,
    cut: None,
};

/// Real seconds that a whole test may last.
const PATIENCE: Duration = Duration::from_secs(20);
/// For it to end by itself after that.
const GRACE: Duration = Duration::from_secs(5);
/// Real time after which something that should not happen did not.
const QUIET: Duration = Duration::from_millis(200);

// --- Time ------------------------------------------------------------------

/// Rings when a test lasts too long, from a thread of its own.
struct Alarm {
    ringing: watch::Receiver<()>,
    _until_dropped: blocking::Sender<()>,
}

impl Alarm {
    fn set() -> Self {
        let (ring, ringing) = watch::channel(());
        let (until_dropped, dropped) = blocking::channel::<()>();
        let test = thread::current().name().unwrap_or("a test").to_owned();
        let expires = move |time| dropped.recv_timeout(time) == Err(RecvTimeoutError::Timeout);
        thread::spawn(move || {
            if !expires(PATIENCE) {
                return;
            }
            // Every wait of the test fails.
            drop(ring);
            if expires(GRACE) {
                // Not even that: something blocks its thread, and nothing else
                // can stop it. Not with `eprintln`, which would be captured.
                let _ = writeln!(io::stderr(), "\n*** {test} is blocked: all tests stop ***");
                std::process::exit(101);
            }
        });
        Self {
            ringing,
            _until_dropped: until_dropped,
        }
    }
}

thread_local! {
    /// Each test has its own thread, and so its own alarm. It outlives the
    /// runtime, whose end may block too.
    static ALARM: RefCell<Option<Alarm>> = const { RefCell::new(None) };
}

/// Tokio's paused clock jumps ahead whenever it has nothing to do, also while
/// bytes travel through a socket. A blocking task that does not end prevents
/// it. The clock stays still even if a test hangs: otherwise what should not
/// happen until later would happen then, and the test would pass.
pub struct Frozen(#[allow(dead_code)] blocking::Sender<()>);

pub fn freeze() -> Frozen {
    set_alarm();
    let (hold, held) = blocking::channel::<()>();
    tokio::task::spawn_blocking(move || {
        let _ = held.recv();
    });
    Frozen(hold)
}

/// For the tests where time is real.
pub fn set_alarm() {
    ALARM.set(Some(Alarm::set()));
}

/// Every wait goes through here: 20 real seconds after the start of the test it
/// fails, instead of waiting for ever.
pub async fn within<T>(work: impl Future<Output = T>) -> T {
    let mut alarm = ALARM
        .with_borrow(|alarm| alarm.as_ref().map(|alarm| alarm.ringing.clone()))
        .expect("call freeze first");
    tokio::select! {
        biased;
        _ = alarm.changed() => panic!("nothing arrived"),
        done = work => done,
    }
}

pub async fn advance(seconds: u64) {
    tokio::time::advance(Duration::from_secs(seconds)).await;
}

pub async fn real_pause(time: Duration) {
    tokio::task::spawn_blocking(move || thread::sleep(time))
        .await
        .unwrap();
}

/// Fails if `work` ends in a while of real time.
pub async fn never<T>(what: &str, work: impl Future<Output = T>) {
    tokio::select! {
        biased;
        _ = work => panic!("{what}"),
        () = real_pause(QUIET) => {}
    }
}

/// Waits, in real time, until something is so.
pub async fn until(what: &str, mut so: impl FnMut() -> bool) {
    for _ in 0..500 {
        if so() {
            return;
        }
        real_pause(Duration::from_millis(10)).await;
    }
    panic!("never so: {what}");
}

// --- WebSocket ---------------------------------------------------------------

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<S: AsyncRead + AsyncWrite + Unpin + Send> Stream for S {}

/// Either end of a connection to the server.
pub struct Wire(WebSocketStream<Box<dyn Stream>>);

impl Wire {
    pub async fn accept(stream: impl Stream + 'static) -> Self {
        let stream: Box<dyn Stream> = Box::new(stream);
        Self(within(accept_async(stream)).await.unwrap())
    }

    pub async fn send<T: Serialize>(&mut self, message: &T) {
        self.send_raw(Message::text(String::from_utf8(encode(message)).unwrap()))
            .await;
    }

    /// Straight to the connection, without the WebSocket library.
    pub async fn send_bytes(&mut self, bytes: &[u8]) {
        within(self.0.get_mut().write_all(bytes)).await.unwrap();
    }

    pub async fn send_raw(&mut self, message: Message) {
        within(self.0.send(message)).await.unwrap();
    }

    /// The next message, or `None` if the other end closed.
    pub async fn try_recv<T: DeserializeOwned>(&mut self) -> Option<T> {
        loop {
            match within(self.0.next()).await {
                Some(Ok(Message::Text(text))) => {
                    return Some(decode_signal(text.as_bytes()).unwrap());
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => return None,
            }
        }
    }

    pub async fn recv<T: DeserializeOwned>(&mut self) -> T {
        self.try_recv().await.expect("the other end closed")
    }

    pub async fn silent(&mut self) {
        never("a message arrived", self.0.next()).await;
    }

    pub async fn silent_but_for_pongs(&mut self) {
        let other = async {
            loop {
                let message = self.0.next().await;
                if !matches!(message, Some(Ok(Message::Pong(_)))) {
                    return;
                }
            }
        };
        never("a message arrived, or the connection closed", other).await;
    }

    /// The other end asks whether this one is still there.
    pub async fn asked(&mut self) {
        let message = within(self.0.next()).await;
        assert!(matches!(message, Some(Ok(Message::Ping(_)))), "{message:?}");
    }

    pub async fn closed(&mut self) {
        while within(self.0.next()).await.is_some_and(|m| m.is_ok()) {}
    }

    /// Moves the clock while showing that the server is alive.
    pub async fn stay_alive(&mut self, seconds: u64) {
        for step in (0..seconds).step_by(20) {
            advance((seconds - step).min(20)).await;
            self.send_raw(Message::Ping("".into())).await;
            let pong = within(self.0.next()).await;
            assert!(matches!(pong, Some(Ok(Message::Pong(_)))), "{pong:?}");
        }
    }

    // What a server says to the agent and hears from it.

    pub async fn peer_joined(&mut self, technician: &str) {
        self.send(&FromServer::PeerJoined {
            technician: technician.into(),
            ice: vec![],
        })
        .await;
    }

    pub async fn registered(&mut self, id: &str, token: &str) {
        self.send(&FromServer::Registered {
            session_id: id.into(),
            expires_in_s: 600,
            resume_token: token.into(),
        })
        .await;
    }

    pub async fn relay_to_agent(&mut self, payload: &[u8]) {
        self.send(&FromServer::Relay {
            payload: payload.to_vec(),
        })
        .await;
    }

    pub async fn relayed_by_agent(&mut self) -> Vec<u8> {
        match self.recv().await {
            ToServer::Relay { payload } => payload,
            other => panic!("expected a relayed message, got {other:?}"),
        }
    }

    pub async fn left_by_agent(&mut self) {
        assert_eq!(self.recv::<ToServer>().await, ToServer::Leave);
        self.closed().await;
    }

    /// A technician arrives and exchanges its first message with the agent.
    pub async fn shake(&mut self, code: &str) -> SecureChannel {
        self.shake_with(code, vec![]).await
    }

    /// The same, and the server has these relays.
    pub async fn shake_with(&mut self, code: &str, ice: Vec<IceServer>) -> SecureChannel {
        let technician = "Ana".into();
        self.send(&FromServer::PeerJoined { technician, ice }).await;
        let from_agent = self.relayed_by_agent().await;
        let (handshake, message) = Handshake::start(Role::Technician, &parse(code));
        self.relay_to_agent(&message).await;
        handshake.finish(&from_agent).unwrap()
    }
}

// --- Servers -----------------------------------------------------------------

/// The real server.
pub struct RealServer {
    address: String,
    pub task: JoinHandle<()>,
}

impl RealServer {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let account = |name: &str, hash: &str| Account::new(name.into(), hash.into()).unwrap();
        let config = Config {
            accounts: vec![account("Ana", ANA_HASH), account("Beto", BETO_HASH)],
            limits: Limits {
                // So that a jump of the clock does not look like a dead client.
                ping_every: Duration::from_secs(1_000_000),
                ..Limits::default()
            },
            ..Config::default()
        };
        let task = tokio::spawn(async move { serve(config, listener).await.unwrap() });
        Self { address, task }
    }

    pub fn address(&self) -> ServerAddress {
        ServerAddress::parse(&format!("ws://{}/ws", self.address)).unwrap()
    }

    /// Asks to enter the room of that code, and returns the answer too.
    pub async fn join(&self, token: &str, code: &str) -> (Wire, FromServer) {
        let stream = within(TcpStream::connect(&self.address)).await.unwrap();
        let stream: Box<dyn Stream> = Box::new(stream);
        let url = format!("ws://{}/ws", self.address);
        let (socket, _) = within(client_async(url, stream)).await.unwrap();
        let mut wire = Wire(socket);
        wire.send(&ToServer::TechJoin {
            version: PROTOCOL_VERSION,
            token: token.into(),
            session_id: parse(code).session_id,
        })
        .await;
        let answer = wire.recv().await;
        (wire, answer)
    }
}

/// A server that does whatever the test wants.
pub struct FakeServer(TcpListener);

impl FakeServer {
    pub async fn start() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").await.unwrap())
    }

    pub fn port(&self) -> u16 {
        self.0.local_addr().unwrap().port()
    }

    pub fn address(&self) -> ServerAddress {
        ServerAddress::parse(&format!("ws://127.0.0.1:{}/ws", self.port())).unwrap()
    }

    pub async fn accept_tcp(&self) -> TcpStream {
        within(self.0.accept()).await.unwrap().0
    }

    pub async fn accept(&self) -> Wire {
        Wire::accept(self.accept_tcp().await).await
    }

    pub async fn nobody_comes(&self) {
        never("the agent connected", self.0.accept()).await;
    }

    /// The agent connects and registers.
    pub async fn register(&self, id: &str) -> Wire {
        let mut wire = self.accept().await;
        assert!(matches!(wire.recv().await, ToServer::HostRegister { .. }));
        wire.registered(id, "first").await;
        wire
    }

    /// The agent comes back with that token, and gets another one.
    pub async fn resume(&self, id: &str, token: &str, next: &str) -> Wire {
        let mut wire = self.accept().await;
        let resume = ToServer::Resume {
            resume_token: token.into(),
        };
        assert_eq!(wire.recv::<ToServer>().await, resume);
        wire.registered(id, next).await;
        wire
    }
}

// --- The agent ---------------------------------------------------------------

/// What reached the mouse and the keyboard.
#[derive(Clone, Default)]
pub struct Journal(Arc<Mutex<Vec<InputEvent>>>);

impl Journal {
    pub fn all(&self) -> Vec<InputEvent> {
        self.0.lock().unwrap().clone()
    }
}

impl InputSink for Journal {
    fn apply(&mut self, e: &InputEvent) -> Result<(), InputError> {
        self.0.lock().unwrap().push(*e);
        // As Windows does now and then: the session goes on.
        Err(InputError::Refused)
    }
}

/// A journal that also does something with each event, such as failing.
struct Reacting<F>(Journal, F);

impl<F: FnMut(&InputEvent) + Send> InputSink for Reacting<F> {
    fn apply(&mut self, e: &InputEvent) -> Result<(), InputError> {
        let result = self.0.apply(e);
        self.1(e);
        result
    }
}

/// How the simulated screen behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scene {
    Works,
    FailsAtStart,
    /// It fails once it is broken, although nobody is connected yet.
    FailsWhileWaiting,
    FailsLater,
    StopsByItself,
    Panics,
    /// It loses a frame, and a keyframe comes only if somebody asks.
    LosesAFrame,
    /// For a moment it changes the cursor all the time, and more is told than
    /// can be sent. Then it says how everything stays.
    ChangesTheCursor,
    /// It waits for a change in the middle of its work, as the real one does.
    ChangesLate,
    /// It does not return when the session is over.
    Hangs,
}

pub const LAST_SHAPE: u8 = CURSOR_SLOTS - 1;

/// The largest there is.
fn cursor_shape(slot: u8) -> ControlMessage {
    ControlMessage::CursorShape {
        slot,
        w: 48,
        h: 48,
        hot_x: 0,
        hot_y: 0,
        rgba: vec![slot; 48 * 48 * 4],
    }
}

pub struct FakeScreen {
    scene: Scene,
    pub runs: AtomicUsize,
    pub ended: AtomicUsize,
    pub bandwidth: AtomicU32,
    /// It fails as soon as this is set.
    pub broken: AtomicBool,
    /// It said how the cursor stays.
    pub calm: AtomicBool,
    /// It waits for a change, and that there is one.
    pub waiting: AtomicBool,
    pub changed: AtomicBool,
}

impl FakeScreen {
    fn new(scene: Scene) -> Self {
        Self {
            scene,
            runs: AtomicUsize::new(0),
            ended: AtomicUsize::new(0),
            bandwidth: AtomicU32::new(0),
            broken: AtomicBool::new(false),
            calm: AtomicBool::new(false),
            waiting: AtomicBool::new(false),
            changed: AtomicBool::new(false),
        }
    }

    pub fn runs(&self) -> usize {
        self.runs.load(Ordering::Relaxed)
    }
}

impl VideoSource for FakeScreen {
    fn run(&self, link: &VideoLink) -> Result<(), MediaError> {
        self.runs.fetch_add(1, Ordering::Relaxed);
        let result = self.play(link);
        self.ended.fetch_add(1, Ordering::Relaxed);
        result
    }
}

impl FakeScreen {
    fn play(&self, link: &VideoLink) -> Result<(), MediaError> {
        if self.scene == Scene::FailsAtStart {
            return Err(MediaError::NoPrimaryMonitor);
        }
        if self.scene == Scene::FailsWhileWaiting {
            let since = Instant::now();
            while !self.broken.load(Ordering::Relaxed) && since.elapsed() < PATIENCE {
                thread::sleep(Duration::from_millis(1));
            }
            return Err(MediaError::DeviceLost);
        }
        let mut keyframe = true;
        let mut index = 0;
        while link.wait_ready() {
            if index == 20 && self.scene == Scene::ChangesLate {
                self.waiting.store(true, Ordering::Relaxed);
                let since = Instant::now();
                while !self.changed.load(Ordering::Relaxed) && since.elapsed() < PATIENCE {
                    thread::sleep(Duration::from_millis(1));
                }
                link.tell(cursor_shape(1));
            }
            match self.scene {
                Scene::FailsLater if index == 5 => return Err(MediaError::DeviceLost),
                Scene::StopsByItself if index == 5 => return Ok(()),
                Scene::Panics if index == 5 => panic!("on purpose"),
                _ if self.broken.load(Ordering::Relaxed) => return Err(MediaError::DeviceLost),
                _ => {}
            }
            if index == 0 {
                link.tell(ControlMessage::ScreenProtected(true));
            }
            if index == 20 && self.scene == Scene::ChangesTheCursor {
                let since = Instant::now();
                for slot in (0..LAST_SHAPE).cycle() {
                    link.tell(cursor_shape(slot));
                    if since.elapsed() > Duration::from_millis(1_500) {
                        break;
                    }
                }
                link.tell(cursor_shape(LAST_SHAPE));
                link.tell(ControlMessage::ScreenProtected(false));
                self.calm.store(true, Ordering::Relaxed);
            }
            if index % 20 == 19 {
                link.tell(ControlMessage::Stats {
                    fps: 60,
                    hardware: false,
                    relayed: link.relayed(),
                });
            }
            if index == 10 && self.scene == Scene::LosesAFrame {
                index += 1;
            }
            keyframe |= link.take_keyframe_request();
            if let Some(bps) = link.take_bandwidth() {
                self.bandwidth.store(bps, Ordering::Relaxed);
            }
            link.send(webrtc::frame(index, keyframe, 2_000));
            keyframe = false;
            index += 1;
            thread::sleep(Duration::from_millis(5));
        }
        if self.scene == Scene::Hangs {
            thread::sleep(PATIENCE);
        }
        Ok(())
    }
}

pub struct Agent<S = FakeScreen> {
    pub commands: mpsc::Sender<AgentCommand>,
    pub events: mpsc::Receiver<AgentEvent>,
    pub journal: Journal,
    pub screen: Arc<S>,
}

impl Agent {
    pub fn start(address: ServerAddress) -> Self {
        Self::with(address, Scene::Works, LOOPBACK)
    }

    pub fn with(address: ServerAddress, scene: Scene, net: TestNet) -> Self {
        Self::reacting(address, scene, net, |_| {})
    }

    /// Its mouse and keyboard do that with each event, once it is in the journal.
    pub fn reacting(
        address: ServerAddress,
        scene: Scene,
        net: TestNet,
        react: impl FnMut(&InputEvent) + Send + 'static,
    ) -> Self {
        Self::showing(address, FakeScreen::new(scene), net, react)
    }

    /// With that mouse and keyboard, which write in that journal.
    pub fn using(
        address: ServerAddress,
        journal: Journal,
        input: impl InputSink + 'static,
    ) -> Self {
        let screen = FakeScreen::new(Scene::Works);
        Self::assembled(address, screen, LOOPBACK, journal, Box::new(input))
    }
}

impl<S: VideoSource> Agent<S> {
    /// One with that screen.
    pub fn showing(
        address: ServerAddress,
        screen: S,
        net: TestNet,
        react: impl FnMut(&InputEvent) + Send + 'static,
    ) -> Self {
        let journal = Journal::default();
        let input = Box::new(Reacting(journal.clone(), react));
        Self::assembled(address, screen, net, journal, input)
    }

    fn assembled(
        address: ServerAddress,
        screen: S,
        net: TestNet,
        journal: Journal,
        input: Box<dyn InputSink>,
    ) -> Self {
        let screen = Arc::new(screen);
        let config = AgentConfig::new(address, screen.clone(), input);
        let (commands, events) = spawn(config.simulated(net));
        Self {
            commands,
            events,
            journal,
            screen,
        }
    }

    pub async fn ask(&self, command: AgentCommand) {
        within(self.commands.send(command)).await.unwrap();
    }

    pub async fn event(&mut self) -> AgentEvent {
        within(self.events.recv()).await.expect("the agent stopped")
    }

    pub async fn silent(&mut self) {
        never("the agent said something", self.events.recv()).await;
    }

    pub async fn code_shown(&mut self) -> String {
        match self.event().await {
            AgentEvent::Code {
                display,
                expires_in_s: 600,
            } => display,
            other => panic!("expected a code, got {other:?}"),
        }
    }

    pub async fn new_code(&mut self) -> String {
        self.ask(AgentCommand::NewCode).await;
        self.code_shown().await
    }

    pub async fn request(&mut self) -> u32 {
        match self.event().await {
            AgentEvent::ConsentRequested { request, .. } => request,
            other => panic!("expected a request, got {other:?}"),
        }
    }

    pub async fn accept(&self, request: u32, control: bool) {
        self.ask(AgentCommand::Accept {
            request,
            permissions: Permissions {
                view: true,
                control,
            },
        })
        .await;
    }

    pub async fn ended(&mut self) -> EndReason {
        match self.event().await {
            AgentEvent::Ended(reason) => reason,
            other => panic!("expected the end, got {other:?}"),
        }
    }
}

// --- The technician ----------------------------------------------------------

pub fn parse(code: &str) -> AccessCode {
    AccessCode::parse(code).unwrap()
}

/// The same code with another secret.
pub fn wrong(code: &str) -> String {
    let last = code.chars().last().unwrap();
    let other = if last == '0' { '1' } else { '0' };
    format!("{}{other}", &code[..code.len() - 1])
}

/// A technician in the room of the real server, after both first messages.
pub struct Technician {
    pub wire: Wire,
    pub channel: SecureChannel,
}

impl Technician {
    pub async fn join(server: &RealServer, token: &str, code: &str) -> Self {
        let (mut wire, answer) = server.join(token, code).await;
        assert!(matches!(answer, FromServer::Joined { .. }), "{answer:?}");
        let (handshake, message) = Handshake::start(Role::Technician, &parse(code));
        wire.send(&ToServer::Relay { payload: message }).await;
        let from_agent = relayed(&mut wire).await;
        let channel = handshake.finish(&from_agent).unwrap();
        Self { wire, channel }
    }

    pub async fn send(&mut self, kind: Kind, body: &[u8]) {
        let payload = self.channel.seal(kind, body).unwrap();
        self.wire.send(&ToServer::Relay { payload }).await;
    }

    pub async fn open(&mut self) -> Result<(Kind, Vec<u8>), TrustError> {
        let payload = relayed(&mut self.wire).await;
        self.channel.open(&payload)
    }

    pub async fn answer(&mut self) -> Answer {
        let (kind, body) = self.open().await.unwrap();
        assert_eq!(kind, Kind::Answer);
        decode_signal(&body).unwrap()
    }
}

/// What the server relays to a technician.
pub async fn relayed(wire: &mut Wire) -> Vec<u8> {
    match wire.recv().await {
        FromServer::Relay { payload } => payload,
        other => panic!("expected a relayed message, got {other:?}"),
    }
}

/// The WebRTC of a technician, in a thread where time is real. It vanishes
/// without a word when this is dropped.
pub struct Media {
    /// Where it works.
    pub thread: thread::JoinHandle<()>,
    pub offer: String,
    answer: Option<oneshot::Sender<String>>,
    orders: mpsc::UnboundedSender<(String, Vec<u8>)>,
    seen: mpsc::UnboundedReceiver<Seen>,
}

impl Media {
    pub async fn new() -> Self {
        Self::with(None).await
    }

    /// Somebody who read that offer, but does not hold its key.
    pub async fn impostor(offer: &str) -> Self {
        Self::with(Some(offer.to_owned())).await
    }

    async fn with(stolen: Option<String>) -> Self {
        let (offer_tx, offer) = oneshot::channel();
        let (answer_tx, answer) = oneshot::channel::<String>();
        let (orders, mut orders_rx) = mpsc::unbounded_channel::<(String, Vec<u8>)>();
        let (seen_tx, seen) = mpsc::unbounded_channel();
        let thread = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let (technician, offer) = match stolen {
                    None => webrtc::Technician::new().await,
                    Some(offer) => (webrtc::Technician::impostor(&offer).await, offer),
                };
                offer_tx.send(offer).unwrap();
                let Ok(answer) = answer.await else { return };
                let mut connected = technician.start(&answer);
                loop {
                    tokio::select! {
                        news = connected.seen.recv() => {
                            let Some(news) = news else { return };
                            if seen_tx.send(news).is_err() {
                                return;
                            }
                        }
                        order = orders_rx.recv() => {
                            let Some((label, data)) = order else { return };
                            connected.send(&label, &data);
                        }
                    }
                }
            });
        });
        Self {
            thread,
            offer: within(offer).await.unwrap(),
            answer: Some(answer_tx),
            orders,
            seen,
        }
    }

    pub fn connect(&mut self, answer: &str) {
        self.answer.take().unwrap().send(answer.into()).unwrap();
    }

    /// `None` once the connection is over.
    pub async fn next(&mut self) -> Option<Seen> {
        let seen = within(self.seen.recv()).await;
        seen.filter(|seen| !matches!(seen, Seen::Closed))
    }

    pub async fn closed(&mut self) {
        while self.next().await.is_some() {}
    }

    pub async fn wait_open(&mut self) {
        let mut open = 0;
        while open < 3 {
            if let Seen::Open = self.next().await.expect("connected") {
                open += 1;
            }
        }
    }

    pub fn send_raw(&self, label: &str, data: &[u8]) {
        self.orders.send((label.into(), data.into())).unwrap();
    }

    /// As if this technician could not show an image.
    pub fn request_keyframe(&self) {
        self.send_raw(webrtc::KEYFRAME, &[]);
    }

    pub fn send<T: Serialize>(&self, label: &str, message: &T) {
        self.send_raw(label, &encode(message));
    }

    /// Moves the mouse about 20 times per millisecond, until it is dropped.
    pub fn flood(&self) -> Flood {
        let stop = Arc::new(AtomicBool::new(false));
        let (orders, stopped) = (self.orders.clone(), stop.clone());
        thread::spawn(move || {
            let mut x = 0;
            while !stopped.load(Ordering::Relaxed) {
                for _ in 0..20 {
                    x = u16::wrapping_add(x, 1);
                    let event = encode(&InputEvent::MouseMove { x, y: 0 });
                    let _ = orders.send(("pointer".into(), event));
                }
                thread::sleep(Duration::from_millis(1));
            }
        });
        Flood(stop)
    }

    pub async fn frame(&mut self) -> ReceivedFrame {
        loop {
            if let Seen::Frame(frame) = self.next().await.expect("connected") {
                return frame;
            }
        }
    }

    /// Frames captured from now on, and not some that were on their way.
    pub async fn still_sees(&mut self) {
        while self.seen.try_recv().is_ok() {}
        for _ in 0..20 {
            self.frame().await;
        }
    }

    pub async fn control_message(&mut self) -> ControlMessage {
        loop {
            match self.next().await.expect("connected") {
                Seen::Data(label, data) if label == "control" => {
                    return decode_channel(&data).unwrap();
                }
                _ => {}
            }
        }
    }

    /// Why the client's PC says that it is ending.
    pub async fn farewell(&mut self) -> EndReason {
        loop {
            if let ControlMessage::End { reason } = self.control_message().await {
                return reason;
            }
        }
    }

    /// The same, and lets it end.
    pub async fn told(&mut self) -> EndReason {
        let reason = self.farewell().await;
        // This technician does not close, so the agent gets tired of waiting.
        advance(1).await;
        reason
    }

    /// The images that arrived and nobody has looked at.
    pub fn frames_so_far(&mut self) -> Vec<ReceivedFrame> {
        let seen = std::iter::from_fn(|| self.seen.try_recv().ok());
        seen.filter_map(|seen| match seen {
            Seen::Frame(frame) => Some(frame),
            _ => None,
        })
        .collect()
    }

    /// The same with the messages.
    pub fn told_so_far(&mut self) -> Vec<ControlMessage> {
        let seen = std::iter::from_fn(|| self.seen.try_recv().ok());
        seen.filter_map(|seen| match seen {
            Seen::Data(label, data) if label == "control" => decode_channel(&data).ok(),
            _ => None,
        })
        .collect()
    }

    /// Whether any image or message arrived so far.
    pub fn saw_anything(&mut self) -> bool {
        while let Ok(seen) = self.seen.try_recv() {
            if matches!(seen, Seen::Frame(_) | Seen::Data(..)) {
                return true;
            }
        }
        false
    }
}

pub struct Flood(Arc<AtomicBool>);

impl Drop for Flood {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// A session with the real server, where images already arrive.
pub struct Session<S = FakeScreen> {
    pub server: RealServer,
    pub agent: Agent<S>,
    pub technician: Technician,
    pub media: Media,
}

impl Session {
    pub async fn start(control: bool) -> Self {
        let server = RealServer::start().await;
        let agent = Agent::start(server.address());
        Self::with(server, agent, control).await
    }
}

impl<S: VideoSource> Session<S> {
    pub async fn with(server: RealServer, agent: Agent<S>, control: bool) -> Self {
        let (mut session, answer) = Self::accepted(server, agent, control).await;
        session.media.connect(&answer);
        let started = session.agent.event().await;
        assert!(matches!(started, AgentEvent::Started { .. }), "{started:?}");
        session.media.wait_open().await;
        session
    }

    /// Why the client's PC says that it is ending, and lets it end. Its keys
    /// are lifted in real time, which the clock must not leave behind.
    pub async fn told(&mut self) -> EndReason {
        let reason = self.media.farewell().await;
        let journal = &self.agent.journal;
        let released = || journal.all().last() == Some(&InputEvent::ReleaseAll);
        until("released", released).await;
        advance(1).await;
        reason
    }

    /// The technician vanishes, and the client's PC finds out by itself.
    pub async fn cut(&mut self) {
        // Another one that has not connected yet.
        self.media = Media::new().await;
        assert_eq!(self.agent.event().await, AgentEvent::Reconnecting);
        // For the server to say that it is there, before the clock moves.
        real_pause(QUIET).await;
    }

    /// The technician offers itself with its new connection, and connects.
    pub async fn come_back(&mut self) {
        let answer = self.offer_again().await;
        self.media.connect(&answer.sdp);
        let started = self.agent.event().await;
        assert!(matches!(started, AgentEvent::Started { .. }), "{started:?}");
        self.media.wait_open().await;
    }

    pub async fn offer_again(&mut self) -> Answer {
        let offer = self.media.offer.as_bytes();
        self.technician.send(Kind::Offer, offer).await;
        self.technician.answer().await
    }

    /// Only the technician's side is missing, which needs this answer.
    pub async fn accepted(
        server: RealServer,
        mut agent: Agent<S>,
        control: bool,
    ) -> (Self, String) {
        let code = agent.new_code().await;
        let mut technician = Technician::join(&server, ANA, &code).await;
        let media = Media::new().await;
        technician.send(Kind::Offer, media.offer.as_bytes()).await;
        let request = agent.request().await;
        agent.accept(request, control).await;
        let answer = technician.answer().await;
        let session = Self {
            server,
            agent,
            technician,
            media,
        };
        (session, answer.sdp)
    }
}

/// The same with a server played by the test: its wire, and the technician's
/// channel through it.
pub async fn session_with_fake(server: &FakeServer) -> (Agent, Wire, SecureChannel, Media) {
    session_through(server, vec![], LOOPBACK).await
}

pub async fn session_through(
    server: &FakeServer,
    ice: Vec<IceServer>,
    net: TestNet,
) -> (Agent, Wire, SecureChannel, Media) {
    let (session, _) = session_and_offer(server, ice, net).await;
    session
}

/// The same, and the offer that began it as it was sent.
pub async fn session_and_offer(
    server: &FakeServer,
    ice: Vec<IceServer>,
    net: TestNet,
) -> ((Agent, Wire, SecureChannel, Media), Vec<u8>) {
    let agent = Agent::with(server.address(), Scene::Works, net);
    session_of(agent, server, ice).await
}

/// The same with an agent of that server.
pub async fn session_of(
    mut agent: Agent,
    server: &FakeServer,
    ice: Vec<IceServer>,
) -> ((Agent, Wire, SecureChannel, Media), Vec<u8>) {
    agent.ask(AgentCommand::NewCode).await;
    let mut wire = server.register("4821").await;
    let code = agent.code_shown().await;
    let mut channel = wire.shake_with(&code, ice).await;
    let mut media = Media::new().await;
    let offer = channel.seal(Kind::Offer, media.offer.as_bytes()).unwrap();
    wire.relay_to_agent(&offer).await;
    let request = agent.request().await;
    agent.accept(request, true).await;
    let (kind, answer) = channel.open(&wire.relayed_by_agent().await).unwrap();
    assert_eq!(kind, Kind::Answer);
    media.connect(&decode_signal::<Answer>(&answer).unwrap().sdp);
    assert!(matches!(agent.event().await, AgentEvent::Started { .. }));
    media.wait_open().await;
    ((agent, wire, channel, media), offer)
}

/// Holds the sessions, which share the thread of the test, until their screens
/// have ended. Then they find out everything at the same time, and may look at
/// it in any order: hence several.
pub fn hold_until_the_screens_end(sessions: &[Session]) {
    let over = |session: &Session| session.agent.screen.ended.load(Ordering::Relaxed) == 1;
    hold_until("the screens end", || sessions.iter().all(over));
}

/// Holds the sessions until the one of that answer has no connection any more.
/// It finds that out afterwards, together with whatever else has happened.
pub fn hold_until_disconnected(answer: &str) {
    let candidate = answer.lines().find(|line| line.starts_with("a=candidate:"));
    let port = candidate.and_then(|line| line.split(' ').nth(5));
    let port: u16 = port.expect("an address").parse().unwrap();
    // It is free again once the connection has let go of it.
    let is_free = || std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok();
    assert!(!is_free(), "not the port of the connection");
    hold_until("the connection ends", is_free);
}

fn hold_until(what: &str, mut so: impl FnMut() -> bool) {
    let since = Instant::now();
    while !so() {
        assert!(since.elapsed() < PATIENCE / 2, "never so: {what}");
        thread::sleep(Duration::from_millis(10));
    }
    thread::sleep(Duration::from_millis(100));
}
