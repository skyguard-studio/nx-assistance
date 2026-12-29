//! Against the real server, and against one that the test plays by hand.

use std::io::Write;
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use nx_protocol::{Permissions, ToServer, decode_signal};
use nx_signal::ServerAddress;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{WebSocketStream, accept_async};
use tracing_subscriber::prelude::*;

use super::*;
use crate::page::Key;

const CODE: &str = "4821 9035-1167";
const KEY: &str = "token-de-prueba-de-ana";
/// Of that key, with the weakest parameters of Argon2.
const KEY_HASH: &str =
    "$argon2id$v=19$m=8,t=1,p=1$c2FsIGRlIHBydWViYQ$W61Xbu3oUzzWdoF/7ua7Fu8eJ4Iz1JwbyKMgQBxjO9k";
const OFFER: &str =
    "v=0 the offer\r\na=candidate:1 1 udp 2122 hidden-name.local 50123 typ host\r\n";
const ANSWER: &str = "v=0 the answer";
const LEAVES: Request = Request::Finish { lost: false };
/// Real time that anything may take.
const PATIENCE: Duration = Duration::from_secs(10);

/// Real time, also with a stopped clock.
async fn real_pause(time: Duration) {
    let (done, waiting) = oneshot::channel();
    std::thread::spawn(move || {
        std::thread::sleep(time);
        let _ = done.send(());
    });
    let _ = waiting.await;
}

/// Everything here is on time, or the test fails.
async fn soon<T>(work: impl Future<Output = T>) -> T {
    tokio::select! {
        done = work => done,
        () = real_pause(PATIENCE) => panic!("nothing arrived"),
    }
}

/// Nothing comes in a while.
async fn nothing<T>(work: impl Future<Output = T>) {
    tokio::select! {
        _ = work => panic!("something arrived"),
        () = real_pause(Duration::from_millis(150)) => {}
    }
}

// --- The program, without its window -----------------------------------------

struct Pc {
    key: Option<&'static str>,
    hooks: Arc<Mutex<Vec<&'static str>>>,
}

struct Hooked(Arc<Mutex<Vec<&'static str>>>);

impl Drop for Hooked {
    fn drop(&mut self) {
        self.0.lock().unwrap().push("off");
    }
}

impl Hook for Hooked {
    fn image_focus(&self, has_it: bool) {
        let what = if has_it { "focus" } else { "no focus" };
        self.0.lock().unwrap().push(what);
    }
}

impl Surroundings for Pc {
    type Hook = Hooked;

    fn key(&self) -> Option<String> {
        self.key.map(Into::into)
    }

    fn hook(&self, page: Page) -> Hooked {
        self.hooks.lock().unwrap().push("on");
        page(PageEvent::Key(Key {
            scancode: 51_234,
            extended: false,
            down: true,
            repeat: false,
        }));
        Hooked(self.hooks.clone())
    }
}

struct Program {
    requests: mpsc::UnboundedSender<Request>,
    events: mpsc::UnboundedReceiver<PageEvent>,
    hooks: Arc<Mutex<Vec<&'static str>>>,
    task: JoinHandle<()>,
}

type Pending<T> = oneshot::Receiver<Result<T, Problem>>;

impl Program {
    fn start(server: Option<ServerAddress>, key: Option<&'static str>) -> Self {
        let (requests, to_attend) = mpsc::unbounded_channel();
        let hooks = Arc::default();
        let pc = Pc {
            key,
            hooks: Arc::clone(&hooks),
        };
        let task = tokio::spawn(run(server, pc, to_attend));
        let mut program = Self {
            requests,
            events: mpsc::unbounded_channel().1,
            hooks,
            task,
        };
        program.load_page();
        program
    }

    fn load_page(&mut self) {
        let (page, events) = mpsc::unbounded_channel();
        self.events = events;
        self.ask(Request::Watch(Arc::new(move |event| {
            let _ = page.send(event);
        })));
    }

    fn ask(&self, request: Request) {
        self.requests.send(request).ok().unwrap();
    }

    fn connect(&self, code: &str) -> Pending<Vec<IceServer>> {
        let (reply, answer) = oneshot::channel();
        let code = code.into();
        self.ask(Request::Connect { code, reply });
        answer
    }

    fn offer(&self, sdp: &str) -> Pending<Accepted> {
        let (reply, answer) = oneshot::channel();
        let sdp = sdp.into();
        self.ask(Request::Offer { sdp, reply });
        answer
    }

    async fn event(&mut self) -> PageEvent {
        soon(self.events.recv()).await.unwrap()
    }

    async fn no_event(&mut self) {
        nothing(self.events.recv()).await;
    }
}

async fn settled<T>(pending: Pending<T>) -> Result<T, Problem> {
    soon(pending).await.unwrap()
}

// --- The other side ----------------------------------------------------------

struct FakeServer(TcpListener);

impl FakeServer {
    async fn start() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").await.unwrap())
    }

    fn address(&self) -> ServerAddress {
        let port = self.0.local_addr().unwrap().port();
        ServerAddress::parse(&format!("ws://127.0.0.1:{port}/ws")).unwrap()
    }

    fn program(&self) -> Program {
        Program::start(Some(self.address()), Some(KEY))
    }

    async fn accept(&self) -> Wire {
        let (stream, _) = soon(self.0.accept()).await.unwrap();
        Wire(soon(accept_async(stream)).await.unwrap())
    }

    /// The program asks for its place and gets it.
    async fn join(&self) -> Wire {
        let mut wire = self.accept().await;
        let ToServer::TechJoin {
            token, session_id, ..
        } = wire.recv().await
        else {
            panic!("it did not ask for a place");
        };
        assert_eq!((&*token, &*session_id), (KEY, "4821"));
        wire.joined("first").await;
        wire
    }

    /// The same, and then a client's PC with that code.
    async fn meet(&self, code: &str) -> (Wire, SecureChannel) {
        let mut wire = self.join().await;
        let code = AccessCode::parse(code).unwrap();
        let (handshake, message) = Handshake::start(Role::Host, &code);
        let technician = wire.relayed().await;
        wire.relay(message).await;
        (wire, handshake.finish(&technician).unwrap())
    }

    /// Until the program waits for the person, with the offer already verified.
    async fn asked(&self) -> (Program, Wire, SecureChannel, Pending<Accepted>) {
        let program = self.program();
        let joining = program.connect(CODE);
        let (mut wire, mut channel) = self.meet(CODE).await;
        settled(joining).await.unwrap();
        let answer = program.offer(OFFER);
        let offer = channel.open(&wire.relayed().await).unwrap();
        assert_eq!(offer, (Kind::Offer, OFFER.as_bytes().to_vec()));
        (program, wire, channel, answer)
    }

    /// Until the page says that its connection was lost, with the hook gone.
    async fn lost(&self) -> (Program, Wire, SecureChannel) {
        let (mut program, wire, channel) = self.answered().await;
        program.ask(Request::Connected);
        assert!(matches!(program.event().await, PageEvent::Key(_)));
        program.ask(Request::Lost);
        program.no_event().await;
        assert_eq!(*program.hooks.lock().unwrap(), ["on", "off"]);
        (program, wire, channel)
    }

    /// Until the page has the answer.
    async fn answered(&self) -> (Program, Wire, SecureChannel) {
        let (program, mut wire, mut channel, answer) = self.asked().await;
        wire.relay(channel.seal(Kind::Answer, &accepted(true)).unwrap())
            .await;
        settled(answer).await.unwrap();
        (program, wire, channel)
    }
}

struct Wire(WebSocketStream<TcpStream>);

impl Wire {
    async fn send(&mut self, message: &FromServer) {
        let text = String::from_utf8(encode(message)).unwrap();
        soon(self.0.send(Message::text(text))).await.unwrap();
    }

    async fn joined(&mut self, token: &str) {
        let ice = vec![IceServer {
            urls: vec!["turns:relay.example:443".into()],
            username: "user".into(),
            credential: "relay-password".into(),
        }];
        let resume_token = token.into();
        self.send(&FromServer::Joined { resume_token, ice }).await;
    }

    /// Shows that the server is alive, and waits until the program knows.
    async fn ping(&mut self) {
        soon(self.0.send(Message::Ping("".into()))).await.unwrap();
        loop {
            match soon(self.0.next()).await {
                Some(Ok(Message::Pong(_))) => return,
                Some(Ok(Message::Ping(_))) => {}
                other => panic!("expected a pong, got {other:?}"),
            }
        }
    }

    async fn relay(&mut self, payload: Vec<u8>) {
        self.send(&FromServer::Relay { payload }).await;
    }

    /// `None` once the program has closed the connection.
    async fn try_recv(&mut self) -> Option<ToServer> {
        loop {
            match soon(self.0.next()).await {
                Some(Ok(Message::Text(text))) => {
                    return Some(decode_signal(text.as_bytes()).unwrap());
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => return None,
            }
        }
    }

    async fn recv(&mut self) -> ToServer {
        self.try_recv().await.expect("the program closed")
    }

    async fn relayed(&mut self) -> Vec<u8> {
        match self.recv().await {
            ToServer::Relay { payload } => payload,
            other => panic!("expected a relayed message, got {other:?}"),
        }
    }

    async fn left(&mut self) {
        assert_eq!(self.recv().await, ToServer::Leave);
        assert_eq!(self.try_recv().await, None);
    }

    /// It says that the technician has finished, sealed, and leaves.
    async fn told_and_left(&mut self, channel: &mut SecureChannel) {
        self.told(channel, EndReason::TechnicianFinished).await;
    }

    /// The same, with that reason.
    async fn told(&mut self, channel: &mut SecureChannel, reason: EndReason) {
        let (kind, body) = channel.open(&self.relayed().await).unwrap();
        assert_eq!((kind, body), (Kind::End, encode(&reason)));
        self.left().await;
    }
}

fn accepted(control: bool) -> Vec<u8> {
    answer_to(1, control)
}

fn answer_to(offer: u64, control: bool) -> Vec<u8> {
    encode(&Answer {
        offer,
        sdp: ANSWER.into(),
        permissions: Permissions {
            view: true,
            control,
        },
    })
}

// --- Tests -------------------------------------------------------------------

/// Whatever is in front of the server may turn away a program that does not.
#[tokio::test]
async fn it_says_which_program_it_is() {
    let server = FakeServer::start().await;
    let program = server.program();
    let _joining = program.connect(CODE);
    let (mut stream, _) = soon(server.0.accept()).await.unwrap();
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        assert_ne!(soon(stream.read_buf(&mut request)).await.unwrap(), 0);
    }
    let request = String::from_utf8(request).unwrap().to_lowercase();
    let expected = concat!(
        "\r\nuser-agent: nx-technician/",
        env!("CARGO_PKG_VERSION"),
        "\r\n"
    );
    assert!(request.contains(expected), "{request}");
}

#[tokio::test]
async fn the_page_gets_the_answer_of_the_client_through_the_real_server() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("ws://{}/ws", listener.local_addr().unwrap());
    let address = ServerAddress::parse(&address).unwrap();
    let config = nx_server::Config {
        accounts: vec![nx_server::Account::new("Ana".into(), KEY_HASH.into()).unwrap()],
        ..Default::default()
    };
    tokio::spawn(async move { nx_server::serve(config, listener).await });

    let server = Server::new(address.clone(), "nx-client/0.0.0");
    let (mut host, id) = soon(Signal::register(&server)).await.unwrap();
    let code = AccessCode::generate(&id).unwrap();
    let program = Program::start(Some(address), Some(KEY));
    let joining = program.connect(&code.display());
    let joined = soon(host.next()).await;
    assert!(matches!(joined, Some(FromServer::PeerJoined { .. })));
    let (handshake, message) = Handshake::start(Role::Host, &code);
    host.relay(message);
    let Some(FromServer::Relay { payload }) = soon(host.next()).await else {
        panic!("nothing from the technician");
    };
    let mut channel = handshake.finish(&payload).unwrap();
    settled(joining).await.unwrap();

    let answer = program.offer(OFFER);
    let Some(FromServer::Relay { payload }) = soon(host.next()).await else {
        panic!("no offer");
    };
    let offer = (Kind::Offer, OFFER.as_bytes().to_vec());
    assert_eq!(channel.open(&payload).unwrap(), offer);
    host.relay(channel.seal(Kind::Answer, &accepted(false)).unwrap());
    let sdp = ANSWER.into();
    let control = false;
    assert_eq!(settled(answer).await, Ok(Accepted { sdp, control }));

    // The place is free again as soon as the technician leaves.
    program.ask(LEAVES);
    assert!(matches!(
        soon(host.next()).await,
        Some(FromServer::Relay { .. })
    ));
    assert_eq!(soon(host.next()).await, Some(FromServer::PeerLeft));
}

#[tokio::test]
async fn an_answer_that_does_not_open_never_reaches_the_page() {
    let server = FakeServer::start().await;
    // Altered on its way, or sealed by somebody who has another code.
    let (_program, mut wire, mut channel, answer) = server.asked().await;
    let mut sealed = channel.seal(Kind::Answer, &accepted(true)).unwrap();
    *sealed.last_mut().unwrap() ^= 1;
    wire.relay(sealed).await;
    assert_eq!(settled(answer).await, Err(Problem::WrongCode));
    wire.left().await;

    let program = server.program();
    let joining = program.connect(CODE);
    let (mut wire, mut channel) = server.meet("4821 9035 1168").await;
    settled(joining).await.unwrap();
    let answer = program.offer(OFFER);
    channel.open(&wire.relayed().await).unwrap_err();
    wire.relay(vec![]).await;
    assert_eq!(settled(answer).await, Err(Problem::WrongCode));
    wire.left().await;
}

#[tokio::test]
async fn what_an_honest_client_never_sends_ends_everything() {
    let server = FakeServer::start().await;
    // Authentic, but not what should come now, or not as it should.
    for (kind, body) in [
        (Kind::Offer, OFFER.as_bytes().to_vec()),
        (Kind::Answer, b"not an answer".to_vec()),
        (Kind::End, b"not a reason".to_vec()),
    ] {
        let (_program, mut wire, mut channel, answer) = server.asked().await;
        wire.relay(channel.seal(kind, &body).unwrap()).await;
        assert_eq!(settled(answer).await, Err(Problem::Security), "{kind:?}");
        wire.left().await;
    }

    // After a valid one, whatever does not open is an attack too. So is another
    // answer, which the page never sees.
    let bad = |mut channel: SecureChannel| {
        let another = channel.seal(Kind::Answer, &accepted(true)).unwrap();
        let mut altered = channel.seal(Kind::End, b"").unwrap();
        altered[0] ^= 1;
        [another, altered, vec![]]
    };
    for which in 0..3 {
        let (mut program, mut wire, channel) = server.answered().await;
        program.ask(Request::Connected);
        assert!(matches!(program.event().await, PageEvent::Key(_)));
        wire.relay(bad(channel)[which].clone()).await;
        let reason = Problem::Security;
        assert_eq!(program.event().await, PageEvent::Ended { reason });
        assert_eq!(*program.hooks.lock().unwrap(), ["on", "off"]);
        wire.left().await;
    }
}

// --- After a cut

#[tokio::test]
async fn after_a_cut_the_page_gets_the_answer_to_its_last_offer() {
    let server = FakeServer::start().await;
    let (mut program, mut wire, mut channel) = server.lost().await;
    // Without an answer there is no connection to have the keyboard for.
    program.ask(Request::Connected);
    let first = program.offer("second offer");
    let (kind, body) = channel.open(&wire.relayed().await).unwrap();
    assert_eq!((kind, &*body), (Kind::Offer, &b"second offer"[..]));
    program.no_event().await;
    // It did not connect in time, so the page tries again.
    let mut second = program.offer("third offer");
    assert_eq!(settled(first).await, Err(Problem::Cancelled));
    channel.open(&wire.relayed().await).unwrap();
    assert_eq!(channel.last_opened(), 3);

    // The answer to the one before was still on its way.
    let old = channel.seal(Kind::Answer, &answer_to(2, true)).unwrap();
    wire.relay(old).await;
    nothing(&mut second).await;
    let new = channel.seal(Kind::Answer, &answer_to(3, true)).unwrap();
    wire.relay(new).await;
    let accepted = settled(second).await.unwrap();
    assert_eq!((&*accepted.sdp, accepted.control), (ANSWER, true));
    program.ask(Request::Connected);
    assert!(matches!(program.event().await, PageEvent::Key(_)));
    assert_eq!(*program.hooks.lock().unwrap(), ["on", "off", "on"]);
    // And there are no more offers until the next one.
    let refused = settled(program.offer(OFFER)).await;
    assert_eq!(refused, Err(Problem::Refused));

    // Late too, and as harmless. The session goes on.
    let old = channel.seal(Kind::Answer, &answer_to(2, true)).unwrap();
    wire.relay(old).await;
    program.no_event().await;
}

#[tokio::test]
async fn nothing_else_is_good_after_a_cut() {
    let server = FakeServer::start().await;
    let finished = encode(&EndReason::ClientFinished);
    for (kind, body, problem) in [
        (Some(Kind::End), &*finished, Problem::ClientFinished),
        (Some(Kind::Offer), b"", Problem::Security),
        (Some(Kind::Rejected), b"", Problem::Security),
        (Some(Kind::Answer), b"not an answer", Problem::Security),
        // With more than the person allowed, or less.
        (Some(Kind::Answer), &*answer_to(2, false), Problem::Security),
        (None, b"garbage", Problem::Security),
    ] {
        let (mut program, mut wire, mut channel) = server.lost().await;
        let answer = program.offer(OFFER);
        channel.open(&wire.relayed().await).unwrap();
        let message = match kind {
            Some(kind) => channel.seal(kind, body).unwrap(),
            None => body.to_vec(),
        };
        wire.relay(message).await;
        assert_eq!(settled(answer).await, Err(problem), "{kind:?}");
        let ended = PageEvent::Ended { reason: problem };
        assert_eq!(program.event().await, ended);
        wire.left().await;
    }

    // Twice the same answer.
    let (mut program, mut wire, mut channel) = server.lost().await;
    let answer = program.offer(OFFER);
    channel.open(&wire.relayed().await).unwrap();
    for _ in 0..2 {
        let body = answer_to(2, true);
        wire.relay(channel.seal(Kind::Answer, &body).unwrap()).await;
    }
    settled(answer).await.unwrap();
    let reason = Problem::Security;
    assert_eq!(program.event().await, PageEvent::Ended { reason });
}

#[tokio::test]
async fn without_the_server_a_cut_is_the_end() {
    let server = FakeServer::start().await;
    for left_before in [true, false] {
        let (mut program, mut wire, _channel) = server.answered().await;
        program.ask(Request::Connected);
        program.event().await;
        if left_before {
            wire.send(&FromServer::PeerLeft).await;
            program.no_event().await;
            program.ask(Request::Lost);
        } else {
            program.ask(Request::Lost);
            program.no_event().await;
            wire.send(&FromServer::PeerLeft).await;
        }
        let reason = Problem::ConnectionLost;
        assert_eq!(program.event().await, PageEvent::Ended { reason });
        assert_eq!(*program.hooks.lock().unwrap(), ["on", "off"]);
    }
}

#[tokio::test]
async fn the_client_says_why_there_is_no_session() {
    let server = FakeServer::start().await;
    for (kind, reason, problem) in [
        (Kind::Rejected, None, Problem::Rejected),
        (
            Kind::End,
            Some(EndReason::ClientFinished),
            Problem::ClientFinished,
        ),
        (
            Kind::End,
            Some(EndReason::ScreenUnavailable),
            Problem::ScreenUnavailable,
        ),
        (
            Kind::End,
            Some(EndReason::InputUnavailable),
            Problem::InputUnavailable,
        ),
    ] {
        let body = reason.map(|reason| encode(&reason)).unwrap_or_default();
        let (_program, mut wire, mut channel, answer) = server.asked().await;
        wire.relay(channel.seal(kind, &body).unwrap()).await;
        assert_eq!(settled(answer).await, Err(problem));

        if kind == Kind::End {
            let (mut program, mut wire, mut channel) = server.answered().await;
            wire.relay(channel.seal(kind, &body).unwrap()).await;
            let ended = PageEvent::Ended { reason: problem };
            assert_eq!(program.event().await, ended);
        }
    }

    let (_program, mut wire, _channel, answer) = server.asked().await;
    wire.send(&FromServer::PeerLeft).await;
    assert_eq!(settled(answer).await, Err(Problem::CodeGone));

    // Once there is an answer, that says nothing about the session.
    let (mut program, mut wire, _channel) = server.answered().await;
    wire.send(&FromServer::PeerLeft).await;
    wire.left().await;
    program.no_event().await;
}

#[tokio::test]
async fn what_the_server_refuses_has_its_reason() {
    let server = FakeServer::start().await;
    for (code, problem) in [
        (ErrorCode::BadCode, Problem::BadCode),
        (ErrorCode::Expired, Problem::BadCode),
        (ErrorCode::Busy, Problem::Busy),
        (ErrorCode::RateLimited, Problem::RateLimited),
        (ErrorCode::Unauthorized, Problem::Unauthorized),
        (ErrorCode::Version, Problem::Version),
        (ErrorCode::Malformed, Problem::NoService),
    ] {
        let program = server.program();
        let joining = program.connect(CODE);
        let mut wire = server.accept().await;
        wire.recv().await;
        wire.send(&FromServer::Error { code }).await;
        assert_eq!(settled(joining).await, Err(problem), "{code:?}");
    }

    let nobody = {
        let gone = FakeServer::start().await;
        gone.address()
    };
    for (server, key, code, problem) in [
        (Some(nobody.clone()), Some(KEY), CODE, Problem::NoService),
        (None, Some(KEY), CODE, Problem::NoService),
        (Some(nobody.clone()), None, CODE, Problem::Unauthorized),
        (
            Some(nobody),
            Some(KEY),
            "4821 9035 116",
            Problem::MalformedCode,
        ),
    ] {
        let program = Program::start(server, key);
        assert_eq!(settled(program.connect(code)).await, Err(problem));
    }
}

#[tokio::test]
async fn the_page_can_only_ask_for_what_comes_next() {
    let server = FakeServer::start().await;
    let refused = Err(Problem::Refused);
    let program = server.program();
    assert_eq!(settled(program.offer(OFFER)).await, refused);
    program.ask(Request::Connected);
    assert!(program.hooks.lock().unwrap().is_empty());

    let joining = program.connect(CODE);
    assert_eq!(settled(program.offer(OFFER)).await, refused);
    let (mut wire, mut channel) = server.meet(CODE).await;
    settled(joining).await.unwrap();
    let again = settled(program.connect(CODE)).await;
    assert_eq!(again, Err(Problem::Refused));
    for wrong in [String::new(), "x".repeat(MAX_SDP + 1)] {
        assert_eq!(settled(program.offer(&wrong)).await, refused);
    }

    let answer = program.offer(OFFER);
    assert_eq!(settled(program.offer("another")).await, refused);
    channel.open(&wire.relayed().await).unwrap();
    wire.relay(channel.seal(Kind::Answer, &accepted(true)).unwrap())
        .await;
    settled(answer).await.unwrap();
    assert_eq!(settled(program.offer("another")).await, refused);
}

#[tokio::test]
async fn a_cut_before_the_answer_changes_nothing() {
    let server = FakeServer::start().await;
    let (_program, wire, mut channel, answer) = server.asked().await;
    drop(wire);
    let mut wire = server.accept().await;
    let resume_token = "first".into();
    assert_eq!(wire.recv().await, ToServer::Resume { resume_token });
    wire.joined("second").await;
    wire.relay(channel.seal(Kind::Answer, &accepted(true)).unwrap())
        .await;
    assert_eq!(settled(answer).await.unwrap().sdp, ANSWER);
}

#[tokio::test]
async fn the_technician_can_leave_at_any_moment() {
    let server = FakeServer::start().await;
    // The new page that arrives when one is loaded again does the same.
    for reload in [false, true] {
        let leave = |program: &mut Program| match reload {
            true => program.load_page(),
            false => program.ask(LEAVES),
        };

        // While the server answers, which may have already given the place. It is
        // free again as soon as it can be.
        let mut program = server.program();
        let joining = program.connect(CODE);
        let mut wire = server.accept().await;
        wire.recv().await;
        leave(&mut program);
        assert_eq!(settled(joining).await, Err(Problem::Cancelled));
        wire.joined("first").await;
        wire.left().await;

        // While the client's PC answers.
        let mut program = server.program();
        let joining = program.connect(CODE);
        let mut wire = server.join().await;
        wire.relayed().await;
        leave(&mut program);
        assert_eq!(settled(joining).await, Err(Problem::Cancelled));
        wire.left().await;

        // Before the offer, which has to be the first sealed message.
        let mut program = server.program();
        let joining = program.connect(CODE);
        let (mut wire, _channel) = server.meet(CODE).await;
        settled(joining).await.unwrap();
        leave(&mut program);
        wire.left().await;

        // While the person decides.
        let (mut program, mut wire, mut channel, answer) = server.asked().await;
        leave(&mut program);
        assert_eq!(settled(answer).await, Err(Problem::Cancelled));
        wire.told_and_left(&mut channel).await;

        // With a session.
        let (mut program, mut wire, mut channel) = server.answered().await;
        program.ask(Request::Connected);
        program.event().await;
        leave(&mut program);
        wire.told_and_left(&mut channel).await;
        assert_eq!(*program.hooks.lock().unwrap(), ["on", "off"]);

        // While it comes back after a cut.
        let (mut program, mut wire, mut channel) = server.lost().await;
        let answer = program.offer(OFFER);
        channel.open(&wire.relayed().await).unwrap();
        leave(&mut program);
        assert_eq!(settled(answer).await, Err(Problem::Cancelled));
        wire.told_and_left(&mut channel).await;

        // And then everything starts again.
        let joining = program.connect(CODE);
        server.meet(CODE).await;
        settled(joining).await.unwrap();
    }
}

/// The page gives up at the same time as this side does, or before.
#[tokio::test]
async fn the_client_hears_whether_the_connection_was_lost() {
    let server = FakeServer::start().await;
    // It never connected.
    let (program, mut wire, mut channel) = server.answered().await;
    program.ask(Request::Finish { lost: true });
    wire.told(&mut channel, EndReason::ConnectionLost).await;

    // It did not come back after a cut.
    let (program, mut wire, mut channel) = server.lost().await;
    program.ask(Request::Finish { lost: true });
    wire.told(&mut channel, EndReason::ConnectionLost).await;
}

#[tokio::test]
async fn the_keyboard_is_for_a_session_with_control() {
    let server = FakeServer::start().await;
    let (mut program, _wire, _channel) = server.answered().await;
    program.ask(Request::ImageFocus(true));
    program.ask(Request::Connected);
    program.event().await;
    for request in [Request::ImageFocus(true), Request::ImageFocus(false)] {
        program.ask(request);
    }
    program.ask(LEAVES);
    program.ask(Request::ImageFocus(true));
    settled(program.offer(OFFER)).await.unwrap_err();
    let hooks = program.hooks.lock().unwrap().clone();
    assert_eq!(hooks, ["on", "focus", "no focus", "off"]);

    let (mut program, mut wire, mut channel, answer) = server.asked().await;
    wire.relay(channel.seal(Kind::Answer, &accepted(false)).unwrap())
        .await;
    assert!(!settled(answer).await.unwrap().control);
    program.ask(Request::Connected);
    program.no_event().await;
    assert!(program.hooks.lock().unwrap().is_empty());
}

/// Tokio's stopped clock jumps ahead when it has nothing to do, also while
/// bytes travel through a socket. A blocking task prevents it.
struct Stopped(#[expect(dead_code)] std::sync::mpsc::Sender<()>);

fn stop_clock() -> Stopped {
    let (hold, held) = std::sync::mpsc::channel::<()>();
    tokio::task::spawn_blocking(move || held.recv());
    Stopped(hold)
}

#[tokio::test(start_paused = true)]
async fn every_wait_ends() {
    let _stopped = stop_clock();
    let server = FakeServer::start().await;

    // Nobody at the other side.
    let program = server.program();
    let joining = program.connect(CODE);
    let mut wire = server.join().await;
    wire.relayed().await;
    tokio::time::advance(NEGOTIATION_WITHIN).await;
    assert_eq!(settled(joining).await, Err(Problem::CodeGone));
    wire.left().await;

    // A page that makes no offer.
    let mut program = server.program();
    let joining = program.connect(CODE);
    let (mut wire, _channel) = server.meet(CODE).await;
    settled(joining).await.unwrap();
    tokio::time::advance(NEGOTIATION_WITHIN).await;
    let reason = Problem::CodeGone;
    assert_eq!(program.event().await, PageEvent::Ended { reason });
    wire.left().await;

    // A page that does not connect, and does not say so.
    let (mut program, mut wire, mut channel) = server.answered().await;
    tokio::time::advance(CONNECT_WITHIN + PAGE_LATE_BY).await;
    let reason = Problem::ConnectionLost;
    assert_eq!(program.event().await, PageEvent::Ended { reason });
    wire.told(&mut channel, EndReason::ConnectionLost).await;

    // Once connected there is no limit, and the place is kept for a cut.
    let (mut program, mut wire, mut channel) = server.answered().await;
    program.ask(Request::Connected);
    program.event().await;
    for _ in 0..4 {
        tokio::time::advance(Duration::from_secs(40)).await;
        wire.ping().await;
    }
    program.no_event().await;
    assert_eq!(*program.hooks.lock().unwrap(), ["on"]);

    // After one it is 30 s, whatever the page offers meanwhile.
    program.ask(Request::Lost);
    program.no_event().await;
    let mut wire = wire;
    wire.ping().await;
    tokio::time::advance(RECOVER_WITHIN - Duration::from_secs(1)).await;
    let answer = program.offer(OFFER);
    channel.open(&wire.relayed().await).unwrap();
    tokio::time::advance(Duration::from_secs(1)).await;
    let reason = Problem::ConnectionLost;
    assert_eq!(settled(answer).await, Err(reason));
    assert_eq!(program.event().await, PageEvent::Ended { reason });
    // The client's PC hears of it too.
    wire.told(&mut channel, EndReason::ConnectionLost).await;
}

/// The cut may have taken it too, and it says nothing.
#[tokio::test(start_paused = true)]
async fn after_a_cut_a_dead_line_is_replaced() {
    let _stopped = stop_clock();
    let server = FakeServer::start().await;
    let (_program, _dead, _channel) = server.lost().await;
    tokio::time::advance(Duration::from_secs(3)).await;
    nothing(server.0.accept()).await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let mut wire = server.accept().await;
    let resume_token = "first".into();
    assert_eq!(wire.recv().await, ToServer::Resume { resume_token });
}

#[tokio::test(start_paused = true)]
async fn closing_the_window_finishes_the_session_first() {
    let _stopped = stop_clock();
    let server = FakeServer::start().await;
    let program = server.program();
    program.ask(Request::Close);
    soon(program.task).await.unwrap();

    // The person at the client's PC hears of it too.
    let (program, mut wire, mut channel, _answer) = server.asked().await;
    program.ask(Request::Close);
    wire.told_and_left(&mut channel).await;
    drop(wire);
    soon(program.task).await.unwrap();

    for page_answers in [true, false] {
        let (mut program, mut wire, mut channel) = server.answered().await;
        program.ask(Request::Close);
        assert_eq!(program.event().await, PageEvent::Closing);
        nothing(&mut program.task).await;
        match page_answers {
            true => program.ask(Request::Closed),
            false => tokio::time::advance(FAREWELL_WITHIN).await,
        }
        wire.told_and_left(&mut channel).await;
        drop(wire);
        soon(program.task).await.unwrap();
    }
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn an_offer_says_an_address_of_this_pc_or_hides_it() {
    let lines = |candidates: &[&str]| {
        let lines = candidates.iter().map(|c| format!("a=candidate:{c}\r\n"));
        format!("v=0\r\n{}a=mid:0\r\n", lines.collect::<String>())
    };
    let hidden = "1 1 udp 2122 0a1b2c3d-0000-4000-8000-0123456789ab.local 50000 typ host";
    let public = "2 1 udp 1686 203.0.113.7 50000 typ srflx raddr 0.0.0.0 rport 0";
    let relayed = "3 1 udp 4100 198.51.100.2 50000 typ relay raddr 0.0.0.0 rport 0";
    let tcp = "4 1 tcp 1518 192.168.1.5 9 typ host tcptype active";
    for hiding in [&[][..], &[hidden], &[hidden, public, relayed, tcp]] {
        assert!(!says_an_address(&lines(hiding)), "{hiding:?}");
    }
    let v4 = "5 1 udp 2122 192.168.1.5 50000 typ host generation 0";
    let v6 = "6 1 UDP 2122 2001:db8::5 50000 typ host";
    for own in [v4, v6] {
        assert!(says_an_address(&lines(&[hidden, own])), "{own}");
    }
}

#[tokio::test]
async fn the_log_has_no_secret() {
    let captured = Captured::default();
    let writer = captured.clone();
    let lines = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .with_filter(crate::log_filter(
            tracing::level_filters::LevelFilter::TRACE,
        ));
    // It hears the other tests too, which have the same secrets.
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(lines)).unwrap();

    let server = FakeServer::start().await;
    let (mut program, mut wire, _channel) = server.answered().await;
    program.ask(Request::Connected);
    let key = program.event().await;
    tracing::info!(target: "nx_technician", ?key, "as anybody could do");
    wire.relay(vec![]).await;
    program.event().await;
    let refused = program.connect(CODE);
    server.accept().await;
    settled(refused).await.unwrap_err();

    let log = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    for expected in ["connected", "Security", "hides the address"] {
        assert!(log.contains(expected), "{log}");
    }
    for secret in [
        "4821",
        "9035",
        "1167",
        KEY,
        "the offer",
        "hidden-name",
        "50123",
        "the answer",
        "relay-password",
        "first",
        "51234",
    ] {
        // The time of each line has digits too.
        let said = log
            .lines()
            .filter_map(|line| line.split_once("Z "))
            .any(|(_, said)| said.contains(secret));
        assert!(!said, "{secret:?} is in the log: {log}");
    }
}
