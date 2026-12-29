//! The line to the server: it asks for a place, comes back to it after a cut,
//! and carries messages. It does not look inside them.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use nx_protocol::{
    ErrorCode, FromServer, IceServer, PROTOCOL_VERSION, ToServer, decode_signal, encode,
};
use tokio::sync::{Notify, mpsc};
use tokio::time::{Instant, sleep, timeout, timeout_at};
use tokio_tungstenite::tungstenite::Message;
use tracing::info;

use crate::connect::{ServerAddress, SignalError, Socket, connect};
use crate::limits::*;

/// Where the server is, who vouches for it, and who calls it.
#[derive(Clone)]
pub struct Server {
    pub(crate) address: ServerAddress,
    pub(crate) program: &'static str,
    #[cfg(feature = "test-net")]
    pub(crate) authority: Option<&'static [u8]>,
}

impl Server {
    /// The program introduces itself with its name and version, `name/1.2.3`:
    /// services that stand in front of a server, such as Cloudflare, may turn
    /// away whoever does not.
    pub fn new(address: ServerAddress, program: &'static str) -> Self {
        Self {
            address,
            program,
            #[cfg(feature = "test-net")]
            authority: None,
        }
    }

    /// Trusts this certificate authority too, in DER.
    #[cfg(feature = "test-net")]
    pub fn vouched_by(mut self, authority: Option<&'static [u8]>) -> Self {
        self.authority = authority;
        self
    }
}

/// A place in the server, for one code: that of the client's PC or that of the
/// technician's. Dropping it leaves that place, after
/// sending what was still waiting.
///
/// A task of its own attends to it, so nothing is lost when whoever waits for
/// the next message stops doing so.
pub struct Signal {
    outgoing: mpsc::Sender<ToServer>,
    incoming: mpsc::Receiver<FromServer>,
    /// Asks the task to make sure that the connection works.
    doubt: Arc<Notify>,
}

impl fmt::Debug for Signal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signal").finish_non_exhaustive()
    }
}

impl Signal {
    /// Asks for the place of a client's PC. It comes with the id that the
    /// server gives.
    pub async fn register(server: &Server) -> Result<(Self, String), SignalError> {
        let register = ToServer::HostRegister {
            version: PROTOCOL_VERSION,
        };
        match Self::ask(server, &register).await? {
            (signal, Place::Host { session_id }) => Ok((signal, session_id)),
            _ => Err(SignalError::Unexpected),
        }
    }

    /// Asks for the place of the technician beside the client's PC of that id.
    /// It comes with the relays that the server offers.
    pub async fn join(
        server: &Server,
        token: String,
        session_id: String,
    ) -> Result<(Self, Vec<IceServer>), SignalError> {
        let join = ToServer::TechJoin {
            version: PROTOCOL_VERSION,
            token,
            session_id,
        };
        match Self::ask(server, &join).await? {
            (signal, Place::Technician { ice }) => Ok((signal, ice)),
            _ => Err(SignalError::Unexpected),
        }
    }

    async fn ask(server: &Server, request: &ToServer) -> Result<(Self, Place), SignalError> {
        let mut socket = connect(server).await?;
        let (place, resume_token) = claim(&mut socket, request).await?;
        let (outgoing, outgoing_rx) = mpsc::channel(MAX_SIGNAL_QUEUE);
        let (incoming_tx, incoming) = mpsc::channel(MAX_SIGNAL_QUEUE);
        let doubt = Arc::new(Notify::new());
        let line = Line {
            doubt: doubt.clone(),
            server: server.clone(),
            place: place.clone(),
            resume_token,
            outgoing: outgoing_rx,
            incoming: incoming_tx,
            pauses: Pauses::new(),
        };
        tokio::spawn(line.attend(socket));
        let signal = Self {
            outgoing,
            incoming,
            doubt,
        };
        Ok((signal, place))
    }

    /// Sends a message to whoever is in the room, if anybody. It arrives once
    /// or not at all, without notice.
    pub fn relay(&self, payload: Vec<u8>) {
        // Full only if the server has not taken the few before.
        let _ = self.outgoing.try_send(ToServer::Relay { payload });
    }

    /// Makes sure that the connection to the server works, because something else
    /// has just been lost: a dead one says nothing. The server has 3 s to give a
    /// sign of life, or this comes back to its place with another connection.
    pub fn check(&self) {
        self.doubt.notify_one();
    }

    /// Leaves the place, and waits until the server has heard of it or 2 s have
    /// passed. Only for before the process exits: dropping it does the same.
    pub async fn leave(self) {
        let Self {
            outgoing,
            mut incoming,
            ..
        } = self;
        drop(outgoing);
        while incoming.recv().await.is_some() {}
    }

    /// The next message, or `None` if the place was lost for good. None is lost
    /// if the future is dropped.
    pub async fn next(&mut self) -> Option<FromServer> {
        self.incoming.recv().await
    }
}

/// How long to wait before each attempt to connect.
pub struct Pauses {
    next: Duration,
}

impl Default for Pauses {
    fn default() -> Self {
        Self::new()
    }
}

impl Pauses {
    pub fn new() -> Self {
        Self { next: FIRST_PAUSE }
    }

    pub fn take(&mut self) -> Duration {
        let pause = self.next;
        self.next = (pause * 2).min(LONGEST_PAUSE);
        pause
    }

    /// Takes into account how long the last connection was good for.
    pub fn lasted(&mut self, time: Duration) {
        if time >= STEADY {
            self.next = FIRST_PAUSE;
        }
    }
}

/// The connection has to be left, or was already lost.
struct Lost;

enum Ending {
    Lost,
    /// The session does not need it any more.
    Left,
}

/// What the server gives, which says whose place it is.
#[derive(Clone)]
enum Place {
    Host { session_id: String },
    Technician { ice: Vec<IceServer> },
}

impl Place {
    /// Whether it could be the same one, after coming back. The relays are given
    /// anew each time.
    fn is(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Host { session_id: one }, Self::Host { session_id: other }) => one == other,
            (Self::Technician { .. }, Self::Technician { .. }) => true,
            _ => false,
        }
    }
}

struct Line {
    server: Server,
    place: Place,
    resume_token: String,
    outgoing: mpsc::Receiver<ToServer>,
    incoming: mpsc::Sender<FromServer>,
    doubt: Arc<Notify>,
    pauses: Pauses,
}

impl Line {
    async fn attend(mut self, mut socket: Socket) {
        loop {
            let since = Instant::now();
            match self.talk(&mut socket).await {
                Ending::Left => return leave(socket).await,
                Ending::Lost => self.pauses.lasted(since.elapsed()),
            }
            // Before coming back: a late message from here could be one that
            // also arrives there, and the secure channel would take it for an
            // attack.
            drop(socket);
            let incoming = self.incoming.clone();
            socket = tokio::select! {
                resumed = self.resume() => match resumed {
                    Some(socket) => socket,
                    None => return,
                },
                () = incoming.closed() => return,
            };
        }
    }

    async fn talk(&mut self, socket: &mut Socket) -> Ending {
        let mut hear_by = Instant::now() + SILENCE;
        loop {
            tokio::select! {
                message = self.outgoing.recv() => {
                    let Some(message) = message else {
                        return Ending::Left;
                    };
                    // If it fails nobody knows whether it arrived, so it cannot
                    // be sent again.
                    if write(socket, &message).await.is_err() {
                        return Ending::Lost;
                    }
                }
                () = self.doubt.notified() => {
                    if ask(socket).await.is_err() {
                        return Ending::Lost;
                    }
                    hear_by = hear_by.min(Instant::now() + CHECK_WITHIN);
                }
                heard = hear(socket, &self.incoming, hear_by) => {
                    if heard.is_err() {
                        return Ending::Lost;
                    }
                    hear_by = Instant::now() + SILENCE;
                }
            }
        }
    }

    /// Takes the same place with a new connection, while the server keeps it.
    async fn resume(&mut self) -> Option<Socket> {
        let give_up_at = Instant::now() + RESUME_WITHIN;
        loop {
            let pause = self.pauses.take().min(LONGEST_RESUME_PAUSE);
            let attempt = async {
                sleep(pause).await;
                let mut socket = connect(&self.server).await?;
                let resume = ToServer::Resume {
                    resume_token: self.resume_token.clone(),
                };
                let (place, resume_token) = claim(&mut socket, &resume).await?;
                if !place.is(&self.place) {
                    return Err(SignalError::Unexpected);
                }
                Ok((socket, resume_token))
            };
            match timeout_at(give_up_at, attempt).await.ok()? {
                Ok((socket, resume_token)) => {
                    info!("back with the server");
                    self.resume_token = resume_token;
                    return Some(socket);
                }
                // It may work a little later.
                Err(SignalError::Unreachable | SignalError::Refused(ErrorCode::RateLimited)) => {}
                Err(_) => return None,
            }
        }
    }
}

/// Asks for a place, new or the one before, and returns it with the token to come
/// back to it.
async fn claim(socket: &mut Socket, request: &ToServer) -> Result<(Place, String), SignalError> {
    write(socket, request)
        .await
        .map_err(|Lost| SignalError::Unreachable)?;
    let answer = timeout(ANSWER_WITHIN, async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Text(text))) => {
                    return decode_signal(text.as_bytes()).map_err(|_| SignalError::Unexpected);
                }
                Some(Ok(_)) => return Err(SignalError::Unexpected),
                Some(Err(_)) | None => return Err(SignalError::Unreachable),
            }
        }
    });
    match answer.await.unwrap_or(Err(SignalError::Unreachable))? {
        FromServer::Registered {
            session_id,
            resume_token,
            // The agent counts the time of its code itself.
            expires_in_s: _,
        } => Ok((Place::Host { session_id }, resume_token)),
        FromServer::Joined { resume_token, ice } => Ok((Place::Technician { ice }, resume_token)),
        FromServer::Error { code } => Err(SignalError::Refused(code)),
        _ => Err(SignalError::Unexpected),
    }
}

async fn write(socket: &mut Socket, message: &ToServer) -> Result<(), Lost> {
    let text = String::from_utf8(encode(message)).expect("JSON is UTF-8");
    match timeout(WRITE_WITHIN, socket.send(Message::text(text))).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(Lost),
    }
}

/// Whether anybody is there. Any message is an answer.
async fn ask(socket: &mut Socket) -> Result<(), Lost> {
    match timeout(CHECK_WITHIN, socket.send(Message::Ping("".into()))).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(Lost),
    }
}

/// Reads one message and hands it over. If the future is dropped, that message
/// stays where it was.
async fn hear(
    socket: &mut Socket,
    incoming: &mpsc::Sender<FromServer>,
    hear_by: Instant,
) -> Result<(), Lost> {
    let Ok(room) = incoming.reserve().await else {
        // Nobody listens, and the other end of the queue is about to say so.
        return std::future::pending().await;
    };
    let message = timeout_at(hear_by, socket.next()).await;
    match message.map_err(|_| Lost)? {
        Some(Ok(Message::Text(text))) => {
            room.send(decode_signal(text.as_bytes()).map_err(|_| Lost)?);
            Ok(())
        }
        // The library answers the pings.
        Some(Ok(Message::Ping(_) | Message::Pong(_))) => Ok(()),
        _ => Err(Lost),
    }
}

/// Tells the server, and waits until it closes: closing first, with something
/// unread, could discard what was just sent.
async fn leave(mut socket: Socket) {
    let _ = timeout(LEAVE_WITHIN, async {
        write(&mut socket, &ToServer::Leave).await?;
        let _ = socket.close(None).await;
        while let Some(Ok(_)) = socket.next().await {}
        Ok::<_, Lost>(())
    })
    .await;
}
