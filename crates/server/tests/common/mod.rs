//! A real server on a local port, WebSocket clients and a clock that only moves
//! when a test says so.

#![allow(dead_code)]

use std::cell::RefCell;
use std::net::SocketAddr;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use argon2::password_hash::{PasswordHasher, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use futures_util::{SinkExt, StreamExt};
use nx_protocol::*;
use nx_server::{Account, Config, Coturn, Limits, Relay, serve};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

pub const ANA: &str = "token-de-prueba-de-ana";
pub const BETO: &str = "token-de-prueba-de-beto";
pub const RELAY_SECRET: &str = "secreto-de-prueba-del-rele";

/// Longer than anything that a test makes the clock jump.
const NEVER: Duration = Duration::from_secs(1_000_000);

thread_local! {
    /// Each test has its own thread, and so its own alarm.
    static ALARM: RefCell<Option<watch::Receiver<()>>> = const { RefCell::new(None) };
}

/// Tokio's paused clock jumps ahead whenever it has nothing to do, also while
/// bytes travel through a socket. A blocking task that does not end prevents
/// it. The clock stays still even if a test hangs: otherwise what should not
/// happen until later would happen then, and the test would pass.
pub struct Frozen(#[allow(dead_code)] mpsc::Sender<()>);

pub fn freeze() -> Frozen {
    let (hold, held) = mpsc::channel::<()>();
    let (ring, alarm) = watch::channel(());
    ALARM.set(Some(alarm));
    tokio::task::spawn_blocking(move || {
        if held.recv_timeout(Duration::from_secs(20)) == Err(RecvTimeoutError::Timeout) {
            drop(ring);
            let _ = held.recv();
        }
    });
    Frozen(hold)
}

/// Every wait on a socket goes through here: 20 real seconds after the start of
/// the test it fails, instead of waiting for ever.
pub async fn within<T>(work: impl Future<Output = T>) -> T {
    let mut alarm = ALARM.with_borrow(Clone::clone).expect("call freeze first");
    tokio::select! {
        biased;
        _ = alarm.changed() => panic!("nothing arrived"),
        done = work => done,
    }
}

pub async fn advance(seconds: u64) {
    tokio::time::advance(Duration::from_secs(seconds)).await;
}

pub fn account(name: &str, token: &str) -> Account {
    // The weakest parameters: these tests do not measure Argon2.
    let hash = Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        Params::new(8, 1, 1, None).unwrap(),
    )
    .hash_password(
        token.as_bytes(),
        &SaltString::encode_b64(b"sal de prueba").unwrap(),
    )
    .unwrap()
    .to_string();
    Account::new(name.into(), hash).unwrap()
}

pub fn config() -> Config {
    Config {
        accounts: vec![account("Ana", ANA), account("Beto", BETO)],
        limits: Limits {
            // So that a jump of the clock does not look like a dead client.
            ping_every: NEVER,
            ..Limits::default()
        },
        ..Config::default()
    }
}

pub fn config_with_relay() -> Config {
    Config {
        relay: Some(Relay::Coturn(Coturn {
            urls: vec!["turn:relay.example:3478?transport=udp".into()],
            secret: RELAY_SECRET.into(),
        })),
        ..config()
    }
}

pub struct Server {
    pub address: SocketAddr,
    pub task: JoinHandle<()>,
}

pub async fn start(config: Config) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { serve(config, listener).await.unwrap() });
    Server { address, task }
}

pub struct Client(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Server {
    pub async fn connect(&self) -> Client {
        self.try_connect(None).await.unwrap()
    }

    pub async fn connect_from(&self, forwarded_for: &str) -> Client {
        self.try_connect(Some(forwarded_for)).await.unwrap()
    }

    pub async fn try_connect(&self, forwarded_for: Option<&str>) -> Result<Client, Error> {
        let mut request = format!("ws://{}/ws", self.address)
            .into_client_request()
            .unwrap();
        if let Some(value) = forwarded_for {
            request
                .headers_mut()
                .insert("x-forwarded-for", value.parse().unwrap());
        }
        let (socket, _) = within(connect_async(request)).await?;
        Ok(Client(socket))
    }

    /// A Host with its room: the client, the id and the resume token.
    pub async fn host(&self) -> (Client, String, String) {
        let mut host = self.connect().await;
        let (id, token) = host.register().await;
        (host, id, token)
    }

    /// Two PCs that are already in the same room, and its id.
    pub async fn pair(&self) -> (Client, Client, String) {
        let (mut host, id, _) = self.host().await;
        let mut technician = self.connect().await;
        technician.join(ANA, &id).await;
        assert!(matches!(technician.recv().await, FromServer::Joined { .. }));
        assert!(matches!(host.recv().await, FromServer::PeerJoined { .. }));
        (host, technician, id)
    }
}

impl Client {
    pub async fn send(&mut self, message: &ToServer) {
        self.send_raw(Message::text(String::from_utf8(encode(message)).unwrap()))
            .await;
    }

    pub async fn send_raw(&mut self, message: Message) {
        self.try_send(message).await.unwrap();
    }

    pub async fn try_send(&mut self, message: Message) -> Result<(), Error> {
        within(self.0.send(message)).await
    }

    /// Straight to the TCP connection, without the WebSocket library.
    pub async fn send_bytes(&mut self, bytes: &[u8]) {
        let MaybeTlsStream::Plain(stream) = self.0.get_mut() else {
            panic!("tests do not use TLS");
        };
        within(stream.write_all(bytes)).await.unwrap();
    }

    pub async fn relay(&mut self, payload: &[u8]) {
        self.send(&ToServer::Relay {
            payload: payload.to_vec(),
        })
        .await;
    }

    pub async fn join(&mut self, token: &str, session_id: &str) {
        self.send(&ToServer::TechJoin {
            version: PROTOCOL_VERSION,
            token: token.into(),
            session_id: session_id.into(),
        })
        .await;
    }

    pub async fn resume(&mut self, resume_token: &str) {
        self.send(&ToServer::Resume {
            resume_token: resume_token.into(),
        })
        .await;
    }

    pub async fn register(&mut self) -> (String, String) {
        self.send(&ToServer::HostRegister {
            version: PROTOCOL_VERSION,
        })
        .await;
        self.registered().await
    }

    /// The id and the resume token.
    pub async fn registered(&mut self) -> (String, String) {
        match self.recv().await {
            FromServer::Registered {
                session_id,
                resume_token,
                ..
            } => (session_id, resume_token),
            other => panic!("expected Registered, got {other:?}"),
        }
    }

    pub async fn joined(&mut self) -> String {
        match self.recv().await {
            FromServer::Joined { resume_token, .. } => resume_token,
            other => panic!("expected Joined, got {other:?}"),
        }
    }

    async fn next(&mut self) -> Option<Message> {
        within(self.0.next()).await.and_then(Result::ok)
    }

    pub async fn recv(&mut self) -> FromServer {
        loop {
            match self.next().await {
                Some(Message::Text(text)) => return decode_signal(text.as_bytes()).unwrap(),
                Some(Message::Ping(_)) => {}
                other => panic!("expected a message, got {other:?}"),
            }
        }
    }

    /// The next message has to be this error.
    pub async fn refused(&mut self) -> ErrorCode {
        match self.recv().await {
            FromServer::Error { code } => code,
            other => panic!("expected an error, got {other:?}"),
        }
    }

    pub async fn relayed(&mut self) -> Vec<u8> {
        match self.recv().await {
            FromServer::Relay { payload } => payload,
            other => panic!("expected a relayed message, got {other:?}"),
        }
    }

    /// Waits for the ping of the server; the next `recv` answers it.
    pub async fn pinged(&mut self) {
        assert!(matches!(self.next().await, Some(Message::Ping(_))));
    }

    /// Waits for bytes from the server without reading them, because reading
    /// answers pings.
    pub async fn hears_something(&self) {
        let MaybeTlsStream::Plain(stream) = self.0.get_ref() else {
            panic!("tests do not use TLS");
        };
        within(stream.peek(&mut [0])).await.unwrap();
    }

    /// Waits until the server closes, and returns what it said before.
    pub async fn closed(&mut self) -> Vec<FromServer> {
        let mut said = Vec::new();
        while let Some(message) = self.next().await {
            if let Message::Text(text) = message {
                said.push(decode_signal(text.as_bytes()).unwrap());
            }
        }
        said
    }

    /// Drops the connection without `Leave`, and returns once the server knows.
    pub async fn cut(mut self) {
        let _ = self.try_send(Message::Close(None)).await;
        self.closed().await;
    }
}
