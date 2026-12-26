//! The line to the server: it registers this PC, comes back after a cut, and
//! carries messages. It does not look inside them.

use std::fmt;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use nx_protocol::{ErrorCode, FromServer, PROTOCOL_VERSION, ToServer, decode_signal, encode};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout, timeout_at};
use tokio_tungstenite::tungstenite::Message;
use tracing::info;

use crate::Net;
use crate::connect::{ServerAddress, SignalError, Socket, connect};
use crate::limits::*;

/// The way to the server.
#[derive(Clone)]
pub(crate) struct Server {
    pub address: ServerAddress,
    pub net: Net,
}

/// A place in the server, for one code. Dropping it leaves that place, after
/// sending what was still waiting.
///
/// A task of its own attends to it, so nothing is lost when whoever waits for
/// the next message stops doing so.
pub(crate) struct Signal {
    outgoing: mpsc::Sender<ToServer>,
    incoming: mpsc::Receiver<FromServer>,
}

impl fmt::Debug for Signal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signal").finish_non_exhaustive()
    }
}

impl Signal {
    /// Asks for a place. It comes with the id that the server gives.
    pub async fn register(server: &Server) -> Result<(Self, String), SignalError> {
        let mut socket = connect(&server.address, server.net).await?;
        let register = ToServer::HostRegister {
            version: PROTOCOL_VERSION,
        };
        let (session_id, resume_token) = claim(&mut socket, &register).await?;
        let (outgoing, outgoing_rx) = mpsc::channel(MAX_SIGNAL_QUEUE);
        let (incoming_tx, incoming) = mpsc::channel(MAX_SIGNAL_QUEUE);
        let line = Line {
            server: server.clone(),
            session_id: session_id.clone(),
            resume_token,
            outgoing: outgoing_rx,
            incoming: incoming_tx,
            pauses: Pauses::new(),
        };
        tokio::spawn(line.attend(socket));
        Ok((Self { outgoing, incoming }, session_id))
    }

    /// Sends a message to whoever is in the room, if anybody. It arrives once
    /// or not at all, without notice.
    pub fn relay(&self, payload: Vec<u8>) {
        // Full only if the server has not taken the few before.
        let _ = self.outgoing.try_send(ToServer::Relay { payload });
    }

    /// The next message, or `None` if the place was lost for good. None is lost
    /// if the future is dropped.
    pub async fn next(&mut self) -> Option<FromServer> {
        self.incoming.recv().await
    }
}

/// How long to wait before each attempt to connect.
pub(crate) struct Pauses {
    next: Duration,
}

impl Pauses {
    pub fn new() -> Self {
        Self { next: FIRST_PAUSE }
    }

    pub fn next(&mut self) -> Duration {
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

struct Line {
    server: Server,
    session_id: String,
    resume_token: String,
    outgoing: mpsc::Receiver<ToServer>,
    incoming: mpsc::Sender<FromServer>,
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
        let mut heard_at = Instant::now();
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
                heard = hear(socket, &self.incoming, heard_at) => {
                    if heard.is_err() {
                        return Ending::Lost;
                    }
                    heard_at = Instant::now();
                }
            }
        }
    }

    /// Takes the same place with a new connection, while the server keeps it.
    async fn resume(&mut self) -> Option<Socket> {
        let give_up_at = Instant::now() + RESUME_WITHIN;
        loop {
            let pause = self.pauses.next();
            let attempt = async {
                sleep(pause).await;
                let mut socket = connect(&self.server.address, self.server.net).await?;
                let resume = ToServer::Resume {
                    resume_token: self.resume_token.clone(),
                };
                let (session_id, resume_token) = claim(&mut socket, &resume).await?;
                if session_id != self.session_id {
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

/// Asks for a place, new or the one before, and returns its id and the token to
/// come back to it.
async fn claim(socket: &mut Socket, request: &ToServer) -> Result<(String, String), SignalError> {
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
        } => Ok((session_id, resume_token)),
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

/// Reads one message and hands it over. If the future is dropped, that message
/// stays where it was.
async fn hear(
    socket: &mut Socket,
    incoming: &mpsc::Sender<FromServer>,
    heard_at: Instant,
) -> Result<(), Lost> {
    let Ok(room) = incoming.reserve().await else {
        // Nobody listens, and the other end of the queue is about to say so.
        return std::future::pending().await;
    };
    let message = timeout_at(heard_at + SILENCE, socket.next()).await;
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
