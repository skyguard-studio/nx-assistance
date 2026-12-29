//! The way in: from the code that the client dictates to a verified answer.
//!
//! Neither the server nor the client's PC is trusted. What protects both ends is
//! the `SecureChannel`, which only lives here:
//!
//! - the page gets an SDP only if it came out of `open` as a `Kind::Answer`, and
//!   only once for each offer;
//! - the first sealed message that does not open is a wrong code; anything
//!   unexpected after that ends everything with `Problem::Security`;
//! - the code is forgotten as soon as the handshake has started;
//! - after a cut the page has 30 s for more offers, sealed with the same key. An
//!   answer says which one it is for, and only that of the last one is good.
//!
//! A page can hang, reload or crash: another one that arrives ends whatever the
//! one before was doing. Every wait has a limit.

use std::future::pending;
use std::net::IpAddr;
use std::pin::{Pin, pin};
use std::time::Duration;

use nx_protocol::{
    Answer, EndReason, ErrorCode, FromServer, IceServer, decode_channel, decode_signal, encode,
};
use nx_signal::{Server, ServerAddress, Signal, SignalError};
use nx_trust::{AccessCode, Handshake, Kind, Role, SecureChannel};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep_until, timeout, timeout_at};
use tracing::{info, warn};

use crate::page::{Accepted, Page, PageEvent, Problem};

/// How it introduces itself to the server.
const PROGRAM: &str = concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"));

/// From having a place in the server to the offer: what the client's PC waits.
const NEGOTIATION_WITHIN: Duration = Duration::from_secs(20);
/// The 120 s that the client's PC gives the person, and the 10 that it may take
/// to get ready after that. It says so itself; this is in case that is lost.
const CONSENT_WITHIN: Duration = Duration::from_secs(135);
/// For the page to connect, once it has the answer. It gives up by itself.
const CONNECT_WITHIN: Duration = Duration::from_secs(30);
/// How much later than that it is clear that it does not.
const PAGE_LATE_BY: Duration = Duration::from_secs(5);
/// For it to connect again after a cut. The client's PC waits as long.
const RECOVER_WITHIN: Duration = Duration::from_secs(30);
/// Between two looks at the clock: the time that this PC spends suspended does
/// not end a wait.
const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(1);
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
    /// It has not got it any more, and is going to offer another one.
    Lost,
    /// Whether what the technician types is for the image.
    ImageFocus(bool),
    /// The page is done with the client's PC, at any moment: the technician
    /// leaves or, if it is `lost`, there is no connection, or there never was.
    Finish { lost: bool },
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
    server: Option<ServerAddress>,
    surroundings: S,
    mut requests: mpsc::UnboundedReceiver<Request>,
) {
    let mut desk = Desk {
        server: server.map(|address| Server::new(address, PROGRAM)),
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
    if let Some(line) = desk.finish(EndReason::TechnicianFinished) {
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
    /// The page has the answer, and connects.
    Answered {
        /// `None` once the place in the server is lost. The session goes on
        /// without it.
        line: Option<Line>,
        until: Instant,
        control: bool,
    },
    /// The rest is up to the page. The place in the server is for a cut, and for
    /// what the client's PC says there.
    Connected {
        line: Option<Line>,
        control: bool,
        /// Only with control. It exists nowhere else.
        hook: Option<H>,
    },
    /// The page has lost its connection, and offers others.
    Lost {
        line: Line,
        until: Instant,
        /// What the person had allowed.
        control: bool,
        offered: Offered,
    },
}

/// How it goes with the last offer after a cut.
enum Offered {
    No,
    /// The client's PC has not answered it.
    Waiting(Reply<Accepted>),
    /// The page has the answer.
    Answered,
}

enum News {
    Joined(Result<Joined, Problem>),
    /// `None` if the place in the server is lost.
    Message(Option<FromServer>),
    TimeIsUp,
}

impl<H> Stage<H> {
    /// The place in the server, once there is a key.
    fn line(&mut self) -> Option<&mut Line> {
        match self {
            Self::Idle | Self::Joining { .. } => None,
            Self::Ready { line, .. } | Self::Asked { line, .. } | Self::Lost { line, .. } => {
                Some(line)
            }
            Self::Answered { line, .. } | Self::Connected { line, .. } => line.as_mut(),
        }
    }

    /// None is lost if the future is dropped.
    async fn next(&mut self) -> News {
        let (line, until) = match self {
            Self::Joining { work, .. } => return News::Joined(work.await),
            Self::Ready { line, until }
            | Self::Asked { line, until, .. }
            | Self::Lost { line, until, .. } => (Some(line), Some(*until)),
            Self::Answered { line, until, .. } => (line.as_mut(), Some(*until)),
            Self::Connected { line, .. } => (line.as_mut(), None),
            Self::Idle => (None, None),
        };
        let mut message = pin!(async {
            match line {
                Some(line) => line.signal.next().await,
                None => pending().await,
            }
        });
        loop {
            let now = Instant::now();
            // Before any message: this PC may have been suspended.
            if until.is_some_and(|until| now >= until) {
                return News::TimeIsUp;
            }
            let look_at = until.map(|until| until.min(now + LOOK_AGAIN_AFTER));
            tokio::select! {
                message = &mut message => return News::Message(message),
                () = sleep_until(look_at.unwrap_or(now)), if look_at.is_some() => {}
            }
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
                self.leave(EndReason::TechnicianFinished);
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
            Request::Lost => self.lost(),
            Request::ImageFocus(has_it) => {
                if let Stage::Connected {
                    hook: Some(hook), ..
                } = &self.stage
                {
                    hook.image_focus(has_it);
                }
            }
            Request::Finish { lost } => self.leave(match lost {
                true => EndReason::ConnectionLost,
                false => EndReason::TechnicianFinished,
            }),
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
        let line = match &mut self.stage {
            Stage::Ready { line, .. } | Stage::Lost { line, .. } if is_offer => line,
            _ => {
                let _ = reply.send(Err(Problem::Refused));
                return;
            }
        };
        if line.send(Kind::Offer, sdp.as_bytes()).is_err() {
            let _ = reply.send(Err(Problem::Security));
            return self.end(Problem::Security);
        }
        self.stage = match std::mem::replace(&mut self.stage, Stage::Idle) {
            Stage::Ready { line, .. } => {
                if !says_an_address(sdp) {
                    // What `front` asks of WebView2 for this does nothing any more.
                    warn!(
                        "WebView2 hides the address of this PC: in the same network it may need a relay"
                    );
                }
                info!("waiting for the person at the client's PC");
                Stage::Asked {
                    line,
                    until: Instant::now() + CONSENT_WITHIN,
                    reply,
                }
            }
            Stage::Lost {
                line,
                until,
                control,
                offered,
            } => {
                info!("trying to come back");
                // The page has given up the one before.
                offered.fails(Problem::Cancelled);
                Stage::Lost {
                    line,
                    until,
                    control,
                    offered: Offered::Waiting(reply),
                }
            }
            other => other,
        };
    }

    fn connected(&mut self) {
        self.stage = match std::mem::replace(&mut self.stage, Stage::Idle) {
            Stage::Answered { line, control, .. } => self.session(line, control),
            Stage::Lost {
                line,
                control,
                offered: Offered::Answered,
                ..
            } => self.session(Some(line), control),
            other => other,
        };
    }

    fn session(&self, line: Option<Line>, control: bool) -> Stage<S::Hook> {
        info!(control, "connected");
        let page = self.page.as_ref().filter(|_| control);
        Stage::Connected {
            line,
            control,
            hook: page.map(|page| self.surroundings.hook(page.clone())),
        }
    }

    /// The keyboard goes back to this PC before anything else.
    fn lost(&mut self) {
        let Stage::Connected {
            line,
            control,
            hook,
        } = &mut self.stage
        else {
            return;
        };
        drop(hook.take());
        let control = *control;
        let Some(line) = line.take() else {
            // There is no way to agree on another connection.
            return self.end(Problem::ConnectionLost);
        };
        info!("the connection was lost");
        // Whatever cut it may have cut this one too.
        line.signal.check();
        self.stage = Stage::Lost {
            line,
            until: Instant::now() + RECOVER_WITHIN,
            control,
            offered: Offered::No,
        };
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
                Stage::Answered { .. } | Stage::Lost { .. } => {
                    // The client's PC may still be waiting.
                    if let Some(line) = self.stage.line() {
                        line.say_goodbye(EndReason::ConnectionLost);
                    }
                    self.end(Problem::ConnectionLost);
                }
                _ => self.end(Problem::CodeGone),
            },
        }
    }

    fn hear_message(&mut self, message: Option<FromServer>) {
        let line = match &mut self.stage {
            Stage::Ready { line, .. } | Stage::Asked { line, .. } => line,
            Stage::Answered { .. } | Stage::Connected { .. } | Stage::Lost { .. } => {
                return self.hear_after_the_answer(message);
            }
            Stage::Idle | Stage::Joining { .. } => return,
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
            Kind::Answer => self.answered(&body),
            Kind::Rejected => self.end(Problem::Rejected),
            Kind::End => self.end(ending(&body)),
            Kind::Offer => self.end(Problem::Security),
        }
    }

    /// The person has already accepted, so there is no wrong code any more.
    fn hear_after_the_answer(&mut self, message: Option<FromServer>) {
        let Some(line) = self.stage.line() else {
            return;
        };
        let payload = match message {
            Some(FromServer::Relay { payload }) => payload,
            Some(FromServer::PeerLeft | FromServer::Error { .. }) | None => {
                return self.without_the_server();
            }
            Some(_) => return,
        };
        match line.channel.open(&payload) {
            Ok((Kind::Answer, body)) => self.answered(&body),
            Ok((Kind::End, body)) => self.end(ending(&body)),
            _ => self.end(Problem::Security),
        }
    }

    /// A session needs it only to begin, and to come back.
    fn without_the_server(&mut self) {
        match &mut self.stage {
            Stage::Answered { line, .. } | Stage::Connected { line, .. } => *line = None,
            _ => self.end(Problem::ConnectionLost),
        }
    }

    /// The only place where the page gets an SDP: `body` is that of an answer that
    /// has opened.
    fn answered(&mut self, body: &[u8]) {
        let last_offer = self.stage.line().map(|line| line.channel.last_sent());
        let Ok(answer) = decode_signal::<Answer>(body) else {
            return self.end(Problem::Security);
        };
        if Some(answer.offer) != last_offer {
            info!("an answer to an old offer");
            return;
        }
        let Answer {
            sdp, permissions, ..
        } = answer;
        match std::mem::replace(&mut self.stage, Stage::Idle) {
            Stage::Asked { line, reply, .. } => {
                let control = permissions.control;
                info!(control, "accepted");
                self.stage = Stage::Answered {
                    line: Some(line),
                    until: Instant::now() + CONNECT_WITHIN + PAGE_LATE_BY,
                    control,
                };
                let _ = reply.send(Ok(Accepted { sdp, control }));
            }
            // Nobody has allowed anything since the first time.
            Stage::Lost {
                line,
                until,
                control,
                offered: Offered::Waiting(reply),
            } if permissions.control == control => {
                self.stage = Stage::Lost {
                    line,
                    until,
                    control,
                    offered: Offered::Answered,
                };
                let _ = reply.send(Ok(Accepted { sdp, control }));
            }
            // Another answer to the same offer.
            other => {
                self.stage = other;
                self.end(Problem::Security);
            }
        }
    }

    /// Ends everything, and tells the page why.
    fn end(&mut self, problem: Problem) {
        info!(?problem, "ended");
        match std::mem::replace(&mut self.stage, Stage::Idle) {
            Stage::Asked { reply, .. } => {
                let _ = reply.send(Err(problem));
                return;
            }
            Stage::Lost { offered, .. } => offered.fails(problem),
            _ => {}
        }
        self.tell(PageEvent::Ended { reason: problem });
    }

    /// The technician leaves. What was on its way still goes, by itself.
    fn leave(&mut self, reason: EndReason) {
        drop(self.finish(reason));
    }

    /// Ends everything from this side, tells the client's PC why, and returns the
    /// place in the server, if there still is one: dropping it leaves it.
    fn finish(&mut self, reason: EndReason) -> Option<Line> {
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
                line.say_goodbye(reason);
                Some(line)
            }
            Stage::Lost {
                mut line, offered, ..
            } => {
                offered.fails(Problem::Cancelled);
                line.say_goodbye(reason);
                Some(line)
            }
            Stage::Answered { line, .. } | Stage::Connected { line, .. } => {
                let mut line = line?;
                line.say_goodbye(reason);
                Some(line)
            }
        }
    }

    /// Whether the page has something to finish before the program exits.
    fn ask_to_finish(&mut self) -> bool {
        let has_session = self.page.is_some()
            && matches!(
                self.stage,
                Stage::Answered { .. } | Stage::Connected { .. } | Stage::Lost { .. }
            );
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

impl Offered {
    fn fails(self, problem: Problem) {
        if let Self::Waiting(reply) = self {
            let _ = reply.send(Err(problem));
        }
    }
}

impl Line {
    fn send(&mut self, kind: Kind, body: &[u8]) -> Result<(), nx_trust::TrustError> {
        let sealed = self.channel.seal(kind, body)?;
        self.signal.relay(sealed);
        Ok(())
    }

    /// The person at the client's PC reads one thing or the other: that the
    /// technician has finished, or that the connection was lost.
    fn say_goodbye(&mut self, reason: EndReason) {
        // It fails if the channel is of no use any more.
        let _ = self.send(Kind::End, &encode(&reason));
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

/// Whether the offer says an address of this PC, as an IP. WebView2 may give a
/// name ending in `.local` in its place, which means nothing to the client's PC.
fn says_an_address(offer: &str) -> bool {
    let mut candidates = offer
        .lines()
        .filter_map(|line| line.strip_prefix("a=candidate:"));
    candidates.any(|candidate| {
        let mut fields = candidate.split(' ').skip(2);
        let mut next = || fields.next().unwrap_or_default();
        let (protocol, _priority, address, _port) = (next(), next(), next(), next());
        protocol.eq_ignore_ascii_case("udp")
            && (next(), next()) == ("typ", "host")
            && address.parse::<IpAddr>().is_ok()
    })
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
