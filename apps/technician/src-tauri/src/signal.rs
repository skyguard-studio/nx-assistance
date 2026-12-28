//! The way in: from the code that the client dictates to a verified answer.
//!
//! Neither the server nor the client's PC is trusted. What protects both ends is
//! the `SecureChannel`, which only lives here:
//!
//! - the page gets an SDP only if it came out of `open` as a `Kind::Answer`, and
//!   only once for each offer;
//! - the first sealed message that does not open is a wrong code; anything
//!   unexpected after that ends everything with `Problem::Security`;
//! - the code is forgotten as soon as the handshake has started.
//!
//! A page can hang, reload or crash: another one that arrives ends whatever the
//! one before was doing. Every wait has a limit.

use std::future::pending;
use std::pin::Pin;
use std::time::Duration;

use nx_protocol::{
    Answer, EndReason, ErrorCode, FromServer, IceServer, decode_channel, decode_signal, encode,
};
use nx_signal::{Server, Signal, SignalError};
use nx_trust::{AccessCode, Handshake, Kind, Role, SecureChannel};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep_until, timeout, timeout_at};
use tracing::{info, warn};

use crate::page::{Accepted, Page, PageEvent, Problem};

/// From having a place in the server to the offer: what the client's PC waits.
const NEGOTIATION_WITHIN: Duration = Duration::from_secs(20);
/// The 120 s that the client's PC gives the person, and the 10 that it may take
/// to get ready after that. It says so itself; this is in case that is lost.
const CONSENT_WITHIN: Duration = Duration::from_secs(135);
/// For the page to connect, once it has the answer. It gives up at 30 s.
const CONNECT_WITHIN: Duration = Duration::from_secs(30);
/// How long the place in the server is kept once connected: the client's PC may
/// have said there that it was ending.
const KEPT_FOR: Duration = Duration::from_secs(10);
/// For the page to finish the session when the window is closed. It needs 500 ms
/// for its farewell.
const FAREWELL_WITHIN: Duration = Duration::from_millis(1500);
/// For the server to hear that this PC leaves, before the program exits.
const LEAVE_WITHIN: Duration = Duration::from_secs(1);
/// All of that, from the request to close.
pub const EXIT_WITHIN: Duration = FAREWELL_WITHIN.saturating_add(LEAVE_WITHIN);
/// Longest offer. With its base64 it has to fit in a message of the server, and
/// those of a browser take some 5 KB.
const MAX_SDP: usize = 40 * 1024;

pub type Reply<T> = oneshot::Sender<Result<T, Problem>>;

pub enum Request {
    /// The page has been loaded, or loaded again.
    Watch(Page),
    /// With the 12 digits, as the person wrote them.
    Connect {
        code: String,
        reply: Reply<Vec<IceServer>>,
    },
    /// The answer comes when the person at the client's PC decides.
    Offer { sdp: String, reply: Reply<Accepted> },
    /// The page has a direct connection to the client's PC.
    Connected,
    /// Whether what the technician types is for the image.
    ImageFocus(bool),
    /// The technician leaves, at any moment.
    Finish,
    /// The person closes the window, or Windows does.
    Close,
    /// The page has nothing left to finish.
    Closed,
}

/// The rest of the program, as seen from here.
pub trait Surroundings: Send {
    type Hook: Hook;

    /// The technician's key, if there is one. It is not kept.
    fn key(&self) -> Option<String>;
    fn hook(&self, page: Page) -> Self::Hook;
}

/// While one is alive, the keyboard may be for the client's PC.
pub trait Hook: Send {
    /// It is, as long as the image has the focus.
    fn image_focus(&self, has_it: bool);
}

/// Works until the program can exit. Without a server nobody can connect.
pub async fn run<S: Surroundings>(
    server: Option<Server>,
    surroundings: S,
    mut requests: mpsc::UnboundedReceiver<Request>,
) {
    let mut desk = Desk {
        server,
        surroundings,
        page: None,
        stage: Stage::Idle,
        close_at: None,
    };
    loop {
        let close_at = desk.close_at;
        tokio::select! {
            request = requests.recv() => match request {
                Some(Request::Closed) if close_at.is_some() => break,
                Some(Request::Close) if close_at.is_none() => {
                    if !desk.ask_to_finish() {
                        break;
                    }
                }
                Some(request) => desk.attend(request),
                None => break,
            },
            news = desk.stage.next() => desk.hear(news),
            () = sleep_until(close_at.unwrap_or_else(Instant::now)), if close_at.is_some() => {
                warn!("the page does not finish: exiting without it");
                break;
            }
        }
    }
    info!("closing");
    if let Some(line) = desk.finish() {
        let _ = timeout(LEAVE_WITHIN, line.signal.leave()).await;
    }
}

/// A place in the server beside the client's PC, and the key that both share.
struct Line {
    signal: Signal,
    channel: SecureChannel,
}

type Joining = Pin<Box<dyn Future<Output = Result<Joined, Problem>> + Send>>;

struct Joined {
    line: Line,
    ice: Vec<IceServer>,
    /// The offer has to be there by then.
    until: Instant,
}

enum Stage<H> {
    Idle,
    /// Asking the server for a place, and agreeing on a key.
    Joining {
        work: Joining,
        reply: Reply<Vec<IceServer>>,
        /// Dropping it cancels the work.
        wanted: oneshot::Sender<()>,
    },
    /// Waiting for the offer of the page.
    Ready {
        line: Line,
        until: Instant,
    },
    /// Waiting for the person at the client's PC.
    Asked {
        line: Line,
        until: Instant,
        reply: Reply<Accepted>,
    },
    /// The page has the answer, and the rest is up to it.
    Answered {
        /// `None` once this side has left the server.
        line: Option<Line>,
        until: Instant,
        control: bool,
        connected: bool,
        /// Only while connected, and with control.
        hook: Option<H>,
    },
}

enum News {
    Joined(Result<Joined, Problem>),
    /// `None` if the place in the server is lost.
    Message(Option<FromServer>),
    TimeIsUp,
}

impl<H> Stage<H> {
    /// None is lost if the future is dropped.
    async fn next(&mut self) -> News {
        let (line, until) = match self {
            Self::Joining { work, .. } => return News::Joined(work.await),
            Self::Ready { line, until } | Self::Asked { line, until, .. } => (line, *until),
            Self::Answered {
                line: Some(line),
                until,
                ..
            } => (line, *until),
            Self::Idle | Self::Answered { line: None, .. } => return pending().await,
        };
        tokio::select! {
            message = line.signal.next() => News::Message(message),
            () = sleep_until(until) => News::TimeIsUp,
        }
    }
}

struct Desk<S: Surroundings> {
    server: Option<Server>,
    surroundings: S,
    page: Option<Page>,
    stage: Stage<S::Hook>,
    /// The person has closed the window: until when the page may take.
    close_at: Option<Instant>,
}

impl<S: Surroundings> Desk<S> {
    fn attend(&mut self, request: Request) {
        match request {
            Request::Watch(page) => {
                // Whatever the page before was doing went with it.
                self.leave();
                self.page = Some(page);
            }
            Request::Connect { code, reply } => match self.connect(&code) {
                Ok((work, wanted)) => {
                    self.stage = Stage::Joining {
                        work,
                        reply,
                        wanted,
                    }
                }
                Err(problem) => {
                    let _ = reply.send(Err(problem));
                }
            },
            Request::Offer { sdp, reply } => self.offer(&sdp, reply),
            Request::Connected => self.connected(),
            Request::ImageFocus(has_it) => {
                if let Stage::Answered {
                    hook: Some(hook), ..
                } = &self.stage
                {
                    hook.image_focus(has_it);
                }
            }
            Request::Finish => self.leave(),
            Request::Close | Request::Closed => {}
        }
    }

    fn connect(&self, code: &str) -> Result<(Joining, oneshot::Sender<()>), Problem> {
        if !matches!(self.stage, Stage::Idle) || self.close_at.is_some() {
            return Err(Problem::Refused);
        }
        let code = AccessCode::parse(code).map_err(|_| Problem::MalformedCode)?;
        let server = self.server.clone().ok_or(Problem::NoService)?;
        let key = self.surroundings.key().ok_or(Problem::Unauthorized)?;
        let (wanted, unwanted) = oneshot::channel();
        Ok((Box::pin(join(server, key, code, unwanted)), wanted))
    }

    fn offer(&mut self, sdp: &str, reply: Reply<Accepted>) {
        let is_offer = !sdp.is_empty() && sdp.len() <= MAX_SDP;
        let mut line = match std::mem::replace(&mut self.stage, Stage::Idle) {
            Stage::Ready { line, .. } if is_offer => line,
            other => {
                self.stage = other;
                let _ = reply.send(Err(Problem::Refused));
                return;
            }
        };
        if line.send(Kind::Offer, sdp.as_bytes()).is_err() {
            let _ = reply.send(Err(Problem::Security));
            return;
        }
        info!("waiting for the person at the client's PC");
        self.stage = Stage::Asked {
            line,
            until: Instant::now() + CONSENT_WITHIN,
            reply,
        };
    }

    fn connected(&mut self) {
        if let Stage::Answered {
            until,
            control,
            connected: connected @ false,
            hook,
            ..
        } = &mut self.stage
        {
            info!(control, "connected");
            *connected = true;
            *until = Instant::now() + KEPT_FOR;
            if *control && let Some(page) = &self.page {
                *hook = Some(self.surroundings.hook(page.clone()));
            }
        }
    }

    fn hear(&mut self, news: News) {
        match news {
            News::Joined(result) => {
                let Stage::Joining { reply, .. } = std::mem::replace(&mut self.stage, Stage::Idle)
                else {
                    return;
                };
                let result = result.map(|Joined { line, ice, until }| {
                    self.stage = Stage::Ready { line, until };
                    ice
                });
                if let Err(problem) = &result {
                    info!(?problem, "no place beside the client's PC");
                }
                let _ = reply.send(result);
            }
            News::Message(message) => self.hear_message(message),
            News::TimeIsUp => match &mut self.stage {
                Stage::Answered { line, .. } => *line = None,
                _ => self.end(Problem::CodeGone),
            },
        }
    }

    fn hear_message(&mut self, message: Option<FromServer>) {
        let line = match &mut self.stage {
            Stage::Ready { line, .. } | Stage::Asked { line, .. } => line,
            Stage::Answered { .. } => return self.hear_after_the_answer(message),
            _ => return,
        };
        let payload = match message {
            Some(FromServer::Relay { payload }) => payload,
            Some(FromServer::PeerLeft) => return self.end(Problem::CodeGone),
            Some(FromServer::Error { code }) => return self.end(refusal(code)),
            Some(_) | None => return self.end(Problem::NoService),
        };
        // The first one that opens takes this out of these stages.
        let Ok((kind, body)) = line.channel.open(&payload) else {
            return self.end(Problem::WrongCode);
        };
        if !matches!(self.stage, Stage::Asked { .. }) {
            return self.end(Problem::Security);
        }
        match kind {
            Kind::Answer => match decode_signal::<Answer>(&body) {
                Ok(answer) => self.answered(answer),
                Err(_) => self.end(Problem::Security),
            },
            Kind::Rejected => self.end(Problem::Rejected),
            Kind::End => self.end(ending(&body)),
            Kind::Offer => self.end(Problem::Security),
        }
    }

    /// The only place where the page gets an SDP: of a message that has opened.
    fn answered(&mut self, answer: Answer) {
        let Stage::Asked { line, reply, .. } = std::mem::replace(&mut self.stage, Stage::Idle)
        else {
            return;
        };
        let control = answer.permissions.control;
        info!(control, "accepted");
        self.stage = Stage::Answered {
            line: Some(line),
            until: Instant::now() + CONNECT_WITHIN + KEPT_FOR,
            control,
            connected: false,
            hook: None,
        };
        let sdp = answer.sdp;
        let _ = reply.send(Ok(Accepted { sdp, control }));
    }

    /// The session no longer needs the server: only what the client's PC says
    /// through it matters.
    fn hear_after_the_answer(&mut self, message: Option<FromServer>) {
        let Stage::Answered { line, .. } = &mut self.stage else {
            return;
        };
        match (message, line.as_mut()) {
            (Some(FromServer::Relay { payload }), Some(open)) => {
                let problem = match open.channel.open(&payload) {
                    Ok((Kind::End, body)) => ending(&body),
                    _ => Problem::Security,
                };
                self.end(problem);
            }
            (None | Some(FromServer::PeerLeft | FromServer::Error { .. }), _) => *line = None,
            _ => {}
        }
    }

    /// Ends everything, and tells the page why.
    fn end(&mut self, problem: Problem) {
        info!(?problem, "ended");
        match std::mem::replace(&mut self.stage, Stage::Idle) {
            Stage::Asked { reply, .. } => {
                let _ = reply.send(Err(problem));
            }
            _ => self.tell(PageEvent::Ended { reason: problem }),
        }
    }

    /// The technician leaves. What was on its way still goes, by itself.
    fn leave(&mut self) {
        drop(self.finish());
    }

    /// Ends everything from this side, and returns the place in the server, if
    /// there still is one: dropping it leaves it.
    fn finish(&mut self) -> Option<Line> {
        match std::mem::replace(&mut self.stage, Stage::Idle) {
            Stage::Idle => None,
            Stage::Joining {
                work,
                reply,
                wanted,
            } => {
                // The server may have already given a place. Cutting this short
                // would keep it taken for 30 s, also for this technician: it
                // goes on until it can leave.
                drop(wanted);
                tokio::spawn(work);
                let _ = reply.send(Err(Problem::Cancelled));
                None
            }
            // Leaving is all that can be done before the offer.
            Stage::Ready { line, .. } => Some(line),
            Stage::Asked {
                mut line, reply, ..
            } => {
                let _ = reply.send(Err(Problem::Cancelled));
                line.say_goodbye();
                Some(line)
            }
            Stage::Answered { line, .. } => {
                let mut line = line?;
                line.say_goodbye();
                Some(line)
            }
        }
    }

    /// Whether the page has something to finish before the program exits.
    fn ask_to_finish(&mut self) -> bool {
        let has_session = matches!(self.stage, Stage::Answered { .. }) && self.page.is_some();
        if has_session {
            self.close_at = Some(Instant::now() + FAREWELL_WITHIN);
            self.tell(PageEvent::Closing);
        }
        has_session
    }

    fn tell(&self, event: PageEvent) {
        if let Some(page) = &self.page {
            page(event);
        }
    }
}

impl Line {
    fn send(&mut self, kind: Kind, body: &[u8]) -> Result<(), nx_trust::TrustError> {
        let sealed = self.channel.seal(kind, body)?;
        self.signal.relay(sealed);
        Ok(())
    }

    fn say_goodbye(&mut self) {
        // It fails if the channel is of no use any more.
        let _ = self.send(Kind::End, &encode(&EndReason::TechnicianFinished));
    }
}

/// Takes a place beside the client's PC of that code, and agrees with it on a key.
/// Once `unwanted` it leaves as soon as it has that place.
async fn join(
    server: Server,
    key: String,
    code: AccessCode,
    unwanted: oneshot::Receiver<()>,
) -> Result<Joined, Problem> {
    let place = Signal::join(&server, key, code.session_id.clone()).await;
    let (signal, ice) = place.map_err(|error| {
        warn!(%error, "no place in the server");
        match error {
            SignalError::Refused(code) => refusal(code),
            _ => Problem::NoService,
        }
    })?;
    tokio::select! {
        biased;
        _ = unwanted => Err(Problem::Cancelled),
        joined = agree(signal, ice, code) => joined,
    }
}

async fn agree(
    mut signal: Signal,
    ice: Vec<IceServer>,
    code: AccessCode,
) -> Result<Joined, Problem> {
    let until = Instant::now() + NEGOTIATION_WITHIN;
    let (handshake, message) = Handshake::start(Role::Technician, &code);
    drop(code);
    signal.relay(message);
    let answer = match timeout_at(until, signal.next()).await {
        Ok(Some(FromServer::Relay { payload })) => payload,
        Ok(Some(FromServer::PeerLeft)) | Err(_) => return Err(Problem::CodeGone),
        Ok(Some(FromServer::Error { code })) => return Err(refusal(code)),
        Ok(Some(_) | None) => return Err(Problem::NoService),
    };
    // It is malformed. Whether the code is right is not known yet.
    let channel = handshake.finish(&answer).map_err(|_| Problem::NoService)?;
    Ok(Joined {
        line: Line { signal, channel },
        ice,
        until,
    })
}

fn refusal(code: ErrorCode) -> Problem {
    match code {
        ErrorCode::BadCode | ErrorCode::Expired => Problem::BadCode,
        ErrorCode::Busy => Problem::Busy,
        ErrorCode::RateLimited => Problem::RateLimited,
        ErrorCode::Unauthorized => Problem::Unauthorized,
        ErrorCode::Version => Problem::Version,
        ErrorCode::Malformed => Problem::NoService,
    }
}

/// Why the client's PC says that it is ending. Only the first three can come from
/// ours.
fn ending(body: &[u8]) -> Problem {
    match decode_channel(body) {
        Ok(EndReason::ClientFinished) => Problem::ClientFinished,
        Ok(EndReason::ScreenUnavailable) => Problem::ScreenUnavailable,
        Ok(EndReason::InputUnavailable) => Problem::InputUnavailable,
        Ok(EndReason::Rejected) => Problem::Rejected,
        Ok(EndReason::ConnectionLost | EndReason::TechnicianFinished) => Problem::ConnectionLost,
        Ok(EndReason::Security) | Err(_) => Problem::Security,
    }
}

#[cfg(test)]
mod tests;
