//! Who is in charge of what the person sees and of what becomes of a session.
//!
//! A page can hang, reload or crash, so it only draws and asks. This keeps the
//! state, decides what each request is worth, and sees that:
//!
//! - what the page shows is always the present state, also after reloading;
//! - an expired code is forgotten, here too;
//! - only the request on the screen can be accepted, and not before it could
//!   be read;
//! - the notice is in sight from before the agent hears `Accept` until it says
//!   `Ended`, or the session is finished;
//! - closing the app during a session finishes it first;
//! - a session that is finished and does not end takes the app with it.

use std::future::pending;
use std::time::Duration;

use nx_agent::{AgentCommand, AgentEvent, Permissions};
use nx_protocol::EndReason;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until};
use tracing::{info, warn};

use crate::page::{NoticeEvent, PageEvent, Phase, Reason};

/// From a request to when it can be accepted. The page counts it too, from
/// when it can be seen.
const LOOK: Duration = Duration::from_secs(1);
/// Between two looks at the notice, or at whether the code has expired.
const BEAT: Duration = Duration::from_millis(500);
/// Looks in a row without the notice in sight, after which it cannot be shown:
/// something covers it everywhere, or whoever looks after the windows is stuck.
/// 10 s.
const LOOKS_WITHOUT_NOTICE: u32 = 20;
/// For a session to end once it is finished. Then the app exits without it:
/// only the end of the process is sure to stop the video. The agent takes 4.5 s
/// at most.
pub const EXIT_WITHIN: Duration = Duration::from_secs(6);

/// How a page hears what it has to show.
pub type Page<E> = Box<dyn Fn(E) + Send>;

pub enum Request {
    /// The main page has been loaded, or loaded again.
    Watch(Page<PageEvent>),
    /// The page of the notice has.
    WatchNotice(Page<Option<NoticeEvent>>),
    NewCode,
    /// Leaves the ending of a session without asking for a code.
    GoBack,
    Accept {
        request: u32,
        control: bool,
    },
    Reject {
        request: u32,
    },
    Finish,
    /// The answer to `Windows::keep_notice`: whether it is whole and in sight,
    /// or cannot be.
    Notice {
        in_sight: bool,
    },
    /// The page of the notice has crashed.
    NoticeCrashed,
    /// The person closes the app, or Windows does.
    Close,
}

/// The windows, as seen from here. Nothing waits for them.
pub trait Windows: Send {
    /// Puts the notice in sight, or back there if something hid it. The answer
    /// is `Request::Notice`, or none if it is not in sight but may be later.
    fn keep_notice(&self);
    fn hide_notice(&self);
    /// Somebody waits for the person: the main window has to be seen.
    fn call_person(&self);
}

pub type Agent = (mpsc::Sender<AgentCommand>, mpsc::Receiver<AgentEvent>);

/// Works until the app can exit. Without an agent there is no server to ask for
/// a code. `uptime` counts the time that the PC is suspended.
pub async fn run(
    agent: Option<Agent>,
    mut requests: mpsc::UnboundedReceiver<Request>,
    windows: impl Windows,
    uptime: impl Fn() -> Duration + Send,
) {
    let (commands, mut events) = agent.unzip();
    let mut desk = Desk {
        state: match commands {
            Some(_) => State::Blank(PageEvent::NoCode),
            None => State::Blank(PageEvent::NoServer),
        },
        commands,
        windows,
        uptime,
        page: None,
        notice: None,
        closing: false,
        deadline: None,
    };
    desk.new_code();
    let mut beat = interval(BEAT);
    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    while !desk.can_exit() {
        let deadline = desk.deadline;
        tokio::select! {
            event = next(&mut events) => match event {
                Some(event) => desk.hear(event),
                None => {
                    warn!("the agent is gone");
                    events = None;
                    desk.agent_gone();
                }
            },
            request = requests.recv() => match request {
                Some(request) => desk.attend(request),
                None => desk.close(),
            },
            _ = beat.tick(), if desk.needs_beat() => desk.beat(),
            () = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                warn!("the session does not end: exiting without it");
                return;
            }
        }
    }
}

/// `None` once the agent is gone. Without one it never comes.
async fn next(events: &mut Option<mpsc::Receiver<AgentEvent>>) -> Option<AgentEvent> {
    match events {
        Some(events) => events.recv().await,
        None => pending().await,
    }
}

struct Desk<W, U> {
    commands: Option<mpsc::Sender<AgentCommand>>,
    windows: W,
    uptime: U,
    state: State,
    page: Option<Page<PageEvent>>,
    /// The page of the notice, while it works.
    notice: Option<Page<Option<NoticeEvent>>>,
    /// The app exits as soon as there is no session.
    closing: bool,
    /// Until when it waits for a session that is finished.
    deadline: Option<Instant>,
}

enum State {
    /// Something that is only told, without anything to remember.
    Blank(PageEvent),
    Code {
        display: String,
        /// When it expires, in uptime.
        until: Duration,
    },
    Asked {
        request: u32,
        technician: String,
        since: Instant,
    },
    /// The person said no, and the agent has not finished with it yet.
    Rejecting,
    Session(Session),
    Ended(Reason),
}

/// From `Accept` until `Ended`. The notice is in sight all that time.
struct Session {
    technician: String,
    control: bool,
    stage: Stage,
    /// Whether the technician got to connect. Then only `Ended` ends it.
    connected: bool,
    /// Why it is finished from here.
    cause: Reason,
    /// Looks in a row without the notice in sight.
    unseen: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// The agent hears `Accept` once the notice is in sight.
    Opening {
        request: u32,
    },
    Accepted,
    /// The connection was cut, and the agent waits for the technician. It has the
    /// permissions already, so the notice stays.
    Reconnecting,
    Finishing,
}

impl Session {
    fn phase(&self) -> Phase {
        match self.stage {
            Stage::Finishing => Phase::Finishing,
            Stage::Reconnecting => Phase::Reconnecting,
            _ if self.connected => Phase::Connected,
            _ => Phase::Connecting,
        }
    }
}

impl<W: Windows, U: Fn() -> Duration> Desk<W, U> {
    fn hear(&mut self, event: AgentEvent) {
        if let State::Session(session) = &mut self.state {
            match event {
                AgentEvent::Started {
                    technician,
                    permissions,
                } => {
                    session.technician = technician;
                    session.control = permissions.control;
                    session.connected = true;
                    if session.stage == Stage::Reconnecting {
                        session.stage = Stage::Accepted;
                    }
                    return self.tell();
                }
                AgentEvent::Reconnecting => {
                    if session.stage == Stage::Accepted {
                        session.stage = Stage::Reconnecting;
                        self.tell();
                    }
                    return;
                }
                AgentEvent::Ended(_) => {}
                // The request was already over when it was accepted.
                _ if !session.connected => {}
                _ => return warn!("an event that does not belong to a session"),
            }
        }
        let state = match event {
            AgentEvent::Code {
                display,
                expires_in_s,
            } => State::Code {
                display,
                until: (self.uptime)() + Duration::from_secs(expires_in_s.into()),
            },
            AgentEvent::CodeInvalidated => State::Blank(PageEvent::CodeInvalidated),
            AgentEvent::ServerUnreachable => State::Blank(PageEvent::ServerUnreachable),
            AgentEvent::ConsentRequested {
                request,
                technician,
            } => {
                self.windows.call_person();
                State::Asked {
                    request,
                    technician,
                    since: Instant::now(),
                }
            }
            AgentEvent::Started {
                technician,
                permissions,
            } => {
                // It cannot happen. If it did, nobody would have accepted it.
                warn!("a session that nobody accepted");
                self.open_session(Session {
                    technician,
                    control: permissions.control,
                    stage: Stage::Accepted,
                    connected: true,
                    cause: Reason::Security,
                    unseen: 0,
                });
                return self.finish(Reason::Security);
            }
            AgentEvent::Ended(reason) => {
                let rejected = matches!(self.state, State::Rejecting);
                if rejected && reason != EndReason::Security {
                    self.enter(State::Blank(PageEvent::NoCode));
                    return self.new_code();
                }
                State::Ended(self.reason(reason))
            }
            // Of a session that there is not.
            AgentEvent::Reconnecting => return,
        };
        self.enter(state);
    }

    fn reason(&self, reason: EndReason) -> Reason {
        match (reason, &self.state) {
            // It was from here, so it is known better why.
            (EndReason::ClientFinished | EndReason::Rejected, State::Session(session))
                if session.stage == Stage::Finishing =>
            {
                session.cause
            }
            (EndReason::ClientFinished, _) => Reason::ClientFinished,
            (EndReason::TechnicianFinished, _) => Reason::TechnicianFinished,
            // The person did not press anything.
            (EndReason::Rejected, _) => Reason::TimedOut,
            (EndReason::ConnectionLost, _) => Reason::ConnectionLost,
            (EndReason::Security, _) => Reason::Security,
            (EndReason::ScreenUnavailable, _) => Reason::ScreenUnavailable,
            (EndReason::InputUnavailable, _) => Reason::InputUnavailable,
        }
    }

    fn agent_gone(&mut self) {
        self.commands = None;
        self.enter(State::Ended(Reason::Broken));
    }

    fn attend(&mut self, request: Request) {
        match request {
            Request::Watch(page) => {
                self.page = Some(page);
                self.tell();
            }
            Request::WatchNotice(page) => {
                self.notice = Some(page);
                self.tell_notice();
            }
            Request::NewCode => self.new_code(),
            Request::GoBack => {
                if matches!(self.state, State::Ended(_)) && self.commands.is_some() {
                    self.enter(State::Blank(PageEvent::NoCode));
                }
            }
            Request::Accept { request, control } => self.accept(request, control),
            Request::Reject { request } => {
                if matches!(self.state, State::Asked { request: asked, .. } if asked == request) {
                    info!("rejected");
                    self.command(AgentCommand::Reject { request });
                    self.enter(State::Rejecting);
                }
            }
            Request::Finish => self.finish(Reason::ClientFinished),
            Request::Notice { in_sight: true } => self.notice_in_sight(),
            Request::Notice { in_sight: false } => self.finish(Reason::NoticeUnavailable),
            Request::NoticeCrashed => {
                self.notice = None;
                self.finish(Reason::NoticeUnavailable);
            }
            Request::Close => self.close(),
        }
    }

    fn new_code(&mut self) {
        let may = match &self.state {
            State::Code { .. } | State::Ended(_) => true,
            State::Blank(shown) => matches!(
                shown,
                PageEvent::NoCode | PageEvent::CodeExpired | PageEvent::CodeInvalidated
            ),
            _ => false,
        };
        // After something about security, the person goes back first.
        let warned = matches!(self.state, State::Ended(Reason::Security | Reason::Broken));
        if may && !warned {
            self.command(AgentCommand::NewCode);
            self.enter(State::Blank(PageEvent::Preparing));
        }
    }

    fn accept(&mut self, request: u32, control: bool) {
        let State::Asked {
            request: asked,
            technician,
            since,
        } = &self.state
        else {
            return;
        };
        if *asked != request || since.elapsed() < LOOK {
            return warn!("an acceptance that does not match the screen");
        }
        info!(control, "accepted");
        let session = Session {
            technician: technician.clone(),
            control,
            stage: Stage::Opening { request },
            connected: false,
            cause: Reason::ClientFinished,
            unseen: 0,
        };
        self.open_session(session);
    }

    fn open_session(&mut self, session: Session) {
        self.enter(State::Session(session));
        self.windows.keep_notice();
    }

    fn notice_in_sight(&mut self) {
        let State::Session(session) = &mut self.state else {
            return;
        };
        // A window without its page is an empty one.
        if self.notice.is_none() {
            return;
        }
        session.unseen = 0;
        if let Stage::Opening { request } = session.stage {
            session.stage = Stage::Accepted;
            let permissions = Permissions {
                view: true,
                control: session.control,
            };
            self.command(AgentCommand::Accept {
                request,
                permissions,
            });
        }
    }

    /// Ends the session, if there is one and nobody has done it yet.
    fn finish(&mut self, cause: Reason) {
        let State::Session(session) = &mut self.state else {
            return;
        };
        let command = match session.stage {
            Stage::Opening { request } => AgentCommand::Reject { request },
            Stage::Accepted | Stage::Reconnecting => AgentCommand::Finish,
            Stage::Finishing => return,
        };
        info!(?cause, "finishing");
        session.stage = Stage::Finishing;
        session.cause = cause;
        self.deadline = Some(Instant::now() + EXIT_WITHIN);
        self.command(command);
        self.tell();
    }

    fn close(&mut self) {
        if !self.closing {
            info!("closing");
            self.closing = true;
            self.finish(Reason::ClientFinished);
        }
    }

    fn can_exit(&self) -> bool {
        self.closing && !matches!(self.state, State::Session(_))
    }

    fn needs_beat(&self) -> bool {
        matches!(self.state, State::Code { .. } | State::Session(_))
    }

    fn beat(&mut self) {
        if self.expire() {
            self.tell();
        }
        if let State::Session(session) = &mut self.state {
            session.unseen += 1;
            let lost = session.unseen > LOOKS_WITHOUT_NOTICE;
            self.windows.keep_notice();
            if lost {
                warn!("the notice is not in sight");
                self.finish(Reason::NoticeUnavailable);
            }
        }
    }

    /// Forgets a code whose time is over.
    fn expire(&mut self) -> bool {
        let over = matches!(self.state, State::Code { until, .. } if until <= (self.uptime)());
        if over {
            self.state = State::Blank(PageEvent::CodeExpired);
        }
        over
    }

    fn enter(&mut self, state: State) {
        let had_notice = matches!(self.state, State::Session(_));
        self.state = state;
        self.tell();
        if had_notice && !matches!(self.state, State::Session(_)) {
            self.deadline = None;
            self.windows.hide_notice();
        }
    }

    /// Tells the pages the present state.
    fn tell(&mut self) {
        self.expire();
        if let Some(page) = &self.page {
            page(self.shown());
        }
        self.tell_notice();
    }

    fn tell_notice(&self) {
        if let Some(notice) = &self.notice {
            notice(match &self.state {
                State::Session(session) => Some(NoticeEvent {
                    technician: session.technician.clone(),
                    phase: session.phase(),
                }),
                _ => None,
            });
        }
    }

    fn shown(&self) -> PageEvent {
        match &self.state {
            State::Blank(shown) => shown.clone(),
            State::Code { display, until } => PageEvent::Code {
                display: display.clone(),
                expires_in_ms: until.saturating_sub((self.uptime)()).as_millis() as u64,
            },
            State::Asked {
                request,
                technician,
                ..
            } => PageEvent::ConsentRequested {
                request: *request,
                technician: technician.clone(),
            },
            State::Rejecting => PageEvent::Preparing,
            State::Session(session) => {
                let (technician, control) = (session.technician.clone(), session.control);
                match session.phase() {
                    Phase::Connecting => PageEvent::Connecting {
                        technician,
                        control,
                    },
                    Phase::Connected => PageEvent::Started {
                        technician,
                        control,
                    },
                    Phase::Reconnecting => PageEvent::Reconnecting { technician },
                    Phase::Finishing => PageEvent::Finishing,
                }
            }
            State::Ended(reason) => PageEvent::Ended { reason: *reason },
        }
    }

    fn command(&self, command: AgentCommand) {
        let Some(commands) = &self.commands else {
            return;
        };
        // There is room for many more than can be waiting.
        if commands.try_send(command).is_err() {
            warn!("the agent does not take commands");
        }
    }
}

#[cfg(test)]
mod tests;
