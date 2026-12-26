//! From a code to the person's decision. What happens after it is in `live`.

use std::sync::Arc;

use nx_protocol::{EndReason, FromServer, IceServer, Permissions};
use nx_trust::{AccessCode, CodeError, CodeGuard, Handshake, Kind, Role, SecureChannel};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, sleep_until};
use tracing::{info, warn};

use crate::connect::SignalError;
use crate::hands::Hands;
use crate::limits::*;
use crate::live;
use crate::signal::{Pauses, Server, Signal};
use crate::{AgentCommand, AgentConfig, AgentEvent, VideoSource};

pub(crate) async fn run(
    cfg: AgentConfig,
    commands: mpsc::Receiver<AgentCommand>,
    events: mpsc::Sender<AgentEvent>,
) {
    let agent = Agent {
        server: Server {
            address: cfg.server,
            net: cfg.net,
        },
        video: cfg.video,
        hands: Hands::new(cfg.input),
        app: App { commands, events },
        pauses: Pauses::new(),
        requests: 0,
    };
    let Err(AppGone) = agent.work().await;
    info!("the app is gone");
}

/// The app, which is how the person sees and decides.
pub(crate) struct App {
    commands: mpsc::Receiver<AgentCommand>,
    events: mpsc::Sender<AgentEvent>,
}

/// It dropped an end of the channels: without it the person can neither see
/// what happens nor stop it.
pub(crate) struct AppGone;

impl App {
    /// None is lost if the future is dropped.
    pub async fn command(&mut self) -> Result<AgentCommand, AppGone> {
        tokio::select! {
            command = self.commands.recv() => command.ok_or(AppGone),
            () = self.events.closed() => Err(AppGone),
        }
    }

    pub async fn tell(&self, event: AgentEvent) -> Result<(), AppGone> {
        self.events.send(event).await.map_err(|_| AppGone)
    }

    /// Resolves when the person, or the app, wants to end the session.
    pub async fn finished(&mut self) {
        while self
            .command()
            .await
            .is_ok_and(|command| command != AgentCommand::Finish)
        {}
    }

    /// Like `tell`, during a session: the person can end it even if the app
    /// does not read what it is told.
    pub async fn tell_or_finish(&mut self, event: AgentEvent) -> Result<(), EndReason> {
        let events = self.events.clone();
        tokio::select! {
            biased;
            told = events.send(event) => told.map_err(|_| EndReason::ClientFinished),
            () = self.finished() => Err(EndReason::ClientFinished),
        }
    }
}

struct Agent {
    server: Server,
    video: Arc<dyn VideoSource>,
    hands: Hands,
    app: App,
    pauses: Pauses,
    /// How many there have been, which gives each one its number.
    requests: u32,
}

/// What to do when there is no code or it has ended.
enum Next {
    /// Until the person asks for another.
    Wait,
    /// The person has asked for another.
    NewCode,
    /// The server was lost, and the person already knows.
    Recover,
}

/// How the negotiations of a code end.
enum Outcome {
    Proven(Request),
    Invalidated,
    Expired,
    NewCode,
    ServerLost,
}

enum Decision {
    Accepted(Permissions),
    Rejected,
    Over(EndReason),
    ServerLost,
}

impl Agent {
    /// It never ends while there is an app.
    async fn work(mut self) -> Result<std::convert::Infallible, AppGone> {
        let mut next = Next::Wait;
        loop {
            next = match next {
                Next::Wait => loop {
                    if self.app.command().await? == AgentCommand::NewCode {
                        break Next::NewCode;
                    }
                },
                Next::NewCode => self.serve_code(false).await?,
                Next::Recover => self.serve_code(true).await?,
            }
        }
    }

    /// The whole life of a code, with its session if it comes to that.
    async fn serve_code(&mut self, recovering: bool) -> Result<Next, AppGone> {
        let (mut signal, code) = self.new_code(recovering).await?;
        let since = Instant::now();
        let shown = AgentEvent::Code {
            display: code.display(),
            expires_in_s: CodeGuard::LIFETIME.as_secs() as u32,
        };
        self.app.tell(shown).await?;

        let outcome = self.negotiate(&mut signal, &code).await?;
        drop(code);
        self.pauses.lasted(since.elapsed());
        let request = match outcome {
            Outcome::Proven(request) => request,
            Outcome::Invalidated => {
                warn!("three attempts failed: the code no longer serves");
                drop(signal);
                self.app.tell(AgentEvent::CodeInvalidated).await?;
                return Ok(Next::Wait);
            }
            Outcome::Expired => return Ok(Next::Wait),
            Outcome::NewCode => return Ok(Next::NewCode),
            Outcome::ServerLost => return self.server_lost().await,
        };
        self.attend(signal, request).await
    }

    /// Asks the server for a place until it gives one.
    async fn new_code(&mut self, recovering: bool) -> Result<(Signal, AccessCode), AppGone> {
        let mut told = recovering;
        let mut wait = recovering;
        loop {
            if wait {
                let pause = self.pauses.next();
                tokio::select! {
                    () = sleep(pause) => {}
                    asked = asked_for_code(&mut self.app) => asked?,
                }
            }
            wait = true;
            let attempt = async {
                let (signal, session_id) = Signal::register(&self.server).await?;
                // The id comes from the server, so it may be anything.
                let code =
                    AccessCode::generate(&session_id).map_err(|_| SignalError::Unexpected)?;
                Ok((signal, code))
            };
            let result: Result<_, SignalError> = tokio::select! {
                result = attempt => result,
                () = app_gone(&mut self.app) => return Err(AppGone),
            };
            match result {
                Ok(ready) => {
                    info!("registered");
                    return Ok(ready);
                }
                Err(error) => {
                    warn!(%error, "no code");
                    if !told {
                        told = true;
                        self.app.tell(AgentEvent::ServerUnreachable).await?;
                    }
                }
            }
        }
    }

    /// Lets technicians try the code, one after another, until one proves that
    /// it knows it.
    async fn negotiate(
        &mut self,
        signal: &mut Signal,
        code: &AccessCode,
    ) -> Result<Outcome, AppGone> {
        let created = Instant::now();
        let mut guard = CodeGuard::new(created.into_std());
        // The only negotiation of this code at any moment.
        let mut current: Option<Attempt> = None;
        loop {
            if current.is_none() {
                match guard.check(Instant::now().into_std()) {
                    Ok(()) => {}
                    Err(CodeError::Expired) => return Ok(Outcome::Expired),
                    Err(_) => return Ok(Outcome::Invalidated),
                }
            }
            let deadline = match &current {
                Some(attempt) => attempt.until,
                None => created + CodeGuard::LIFETIME,
            };
            let message = tokio::select! {
                command = self.app.command() => {
                    if command? == AgentCommand::NewCode {
                        return Ok(Outcome::NewCode);
                    }
                    continue;
                }
                message = signal.next() => message,
                () = sleep_until(deadline) => {
                    if current.take().is_some() {
                        tell_failure(signal);
                    }
                    continue;
                }
            };
            match message {
                None => return Ok(Outcome::ServerLost),
                Some(FromServer::PeerJoined { technician, ice }) => {
                    // Whoever was there has lost its turn, even if the server
                    // did not say that it left.
                    current = None;
                    if guard.begin_attempt(Instant::now().into_std()).is_ok() {
                        info!("a technician tries the code");
                        let (attempt, message) = Attempt::start(code, &technician, ice);
                        signal.relay(message);
                        current = Some(attempt);
                    }
                }
                Some(FromServer::PeerLeft) => current = None,
                Some(FromServer::Relay { payload }) => {
                    // From nobody in particular if there is no negotiation.
                    let Some(attempt) = current.take() else {
                        continue;
                    };
                    match attempt.receive(&payload) {
                        Progress::Pending(attempt) => current = Some(attempt),
                        Progress::Proven(request) => {
                            return Ok(match guard.succeeded() {
                                Ok(()) => Outcome::Proven(request),
                                Err(_) => Outcome::Invalidated,
                            });
                        }
                        Progress::Failed => tell_failure(signal),
                    }
                }
                Some(_) => {}
            }
        }
    }

    /// A technician knows the code: the person decides.
    async fn attend(&mut self, mut signal: Signal, mut request: Request) -> Result<Next, AppGone> {
        self.requests += 1;
        let number = self.requests;
        info!("a technician asks to connect");
        let asked = AgentEvent::ConsentRequested {
            request: number,
            technician: request.technician.clone(),
        };
        self.app.tell(asked).await?;
        let reason = match self.decide(&mut signal, &mut request, number).await? {
            Decision::Accepted(permissions) => {
                live::run(
                    &mut self.app,
                    self.video.clone(),
                    &mut self.hands,
                    self.server.net,
                    signal,
                    request,
                    permissions,
                )
                .await
            }
            Decision::Rejected => {
                if let Ok(rejected) = request.channel.seal(Kind::Rejected, b"") {
                    signal.relay(rejected);
                }
                drop(signal);
                EndReason::Rejected
            }
            Decision::Over(reason) => {
                drop(signal);
                reason
            }
            Decision::ServerLost => return self.server_lost().await,
        };
        info!(?reason, "ended");
        self.app.tell(AgentEvent::Ended(reason)).await?;
        Ok(Next::Wait)
    }

    /// Nothing reaches the technician meanwhile.
    async fn decide(
        &mut self,
        signal: &mut Signal,
        pending: &mut Request,
        number: u32,
    ) -> Result<Decision, AppGone> {
        let until = Instant::now() + CONSENT_WITHIN;
        loop {
            tokio::select! {
                command = self.app.command() => match command? {
                    // Another number is the answer to a request that is over.
                    AgentCommand::Accept { request, permissions } if request == number => {
                        return Ok(if permissions.view {
                            Decision::Accepted(permissions)
                        } else {
                            Decision::Rejected
                        });
                    }
                    AgentCommand::Reject { request } if request == number => {
                        return Ok(Decision::Rejected);
                    }
                    _ => {}
                },
                message = signal.next() => match message {
                    None => return Ok(Decision::ServerLost),
                    Some(FromServer::Relay { payload }) => {
                        return Ok(Decision::Over(match pending.channel.open(&payload) {
                            Ok((Kind::End, _)) => EndReason::TechnicianFinished,
                            _ => EndReason::Security,
                        }));
                    }
                    Some(FromServer::PeerLeft | FromServer::PeerJoined { .. }) => {
                        return Ok(Decision::Over(EndReason::TechnicianFinished));
                    }
                    Some(_) => {}
                },
                () = sleep_until(until) => return Ok(Decision::Rejected),
            }
        }
    }

    async fn server_lost(&mut self) -> Result<Next, AppGone> {
        warn!("the server was lost");
        self.app.tell(AgentEvent::ServerUnreachable).await?;
        Ok(Next::Recover)
    }
}

/// Resolves when the person asks for a code; whatever else it asks for makes no
/// sense without one.
async fn asked_for_code(app: &mut App) -> Result<(), AppGone> {
    while app.command().await? != AgentCommand::NewCode {}
    Ok(())
}

/// Meanwhile there is nothing to do with what the person asks for.
async fn app_gone(app: &mut App) {
    while app.command().await.is_ok() {}
}

/// A message that opens with no key. It tells the technician that the attempt
/// failed, and nothing else: it cannot tell a wrong code from a deadline.
fn tell_failure(signal: &Signal) {
    info!("an attempt failed");
    signal.relay(Vec::new());
}

/// A technician that has not proved yet that it knows the code.
struct Attempt {
    technician: String,
    ice: Vec<IceServer>,
    step: Step,
    until: Instant,
}

enum Step {
    /// Waiting for its half of the PAKE.
    Pake(Handshake),
    /// Waiting for its offer.
    Offer(SecureChannel),
}

enum Progress {
    Pending(Attempt),
    Proven(Request),
    Failed,
}

/// A technician that knows the code, and what it asks for.
pub(crate) struct Request {
    /// Clean, but as the server says it.
    pub technician: String,
    pub ice: Vec<IceServer>,
    pub channel: SecureChannel,
    pub offer: String,
}

impl Attempt {
    /// The caller has already counted it.
    fn start(code: &AccessCode, technician: &str, ice: Vec<IceServer>) -> (Self, Vec<u8>) {
        let (handshake, message) = Handshake::start(Role::Host, code);
        let attempt = Self {
            technician: clean_name(technician),
            ice,
            step: Step::Pake(handshake),
            until: Instant::now() + NEGOTIATION_WITHIN,
        };
        (attempt, message)
    }

    fn receive(self, payload: &[u8]) -> Progress {
        match self.step {
            Step::Pake(handshake) => match handshake.finish(payload) {
                Ok(channel) => Progress::Pending(Self {
                    step: Step::Offer(channel),
                    ..self
                }),
                Err(_) => Progress::Failed,
            },
            Step::Offer(mut channel) => {
                let Ok((Kind::Offer, offer)) = channel.open(payload) else {
                    return Progress::Failed;
                };
                let Ok(offer) = String::from_utf8(offer) else {
                    return Progress::Failed;
                };
                Progress::Proven(Request {
                    technician: self.technician,
                    ice: self.ice,
                    channel,
                    offer,
                })
            }
        }
    }
}

/// What can be shown of a name that the server gives: a short line, without
/// characters that hide, move or turn around the text next to it.
fn clean_name(name: &str) -> String {
    let visible: String = name
        .split_whitespace()
        .map(|word| word.chars().filter(|c| !is_invisible(*c)).collect())
        .filter(|word: &String| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let short: String = visible.chars().take(MAX_NAME).collect();
    short.trim_end().to_owned()
}

/// Control characters, those that set the direction of the text, and those that
/// take up no room.
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
            | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_app_that_does_not_read_can_still_finish() {
        let (commands_tx, commands) = mpsc::channel(4);
        let (events, mut events_rx) = mpsc::channel(1);
        let mut app = App { commands, events };
        let told = app.tell_or_finish(AgentEvent::Reconnecting).await;
        assert_eq!(told, Ok(()));
        // There is no room for another.
        for command in [AgentCommand::NewCode, AgentCommand::Finish] {
            commands_tx.try_send(command).unwrap();
        }
        let told = app.tell_or_finish(AgentEvent::CodeInvalidated);
        let told = tokio::time::timeout(CLOSE_WITHIN, told).await;
        assert_eq!(told, Ok(Err(EndReason::ClientFinished)));
        assert_eq!(events_rx.try_recv(), Ok(AgentEvent::Reconnecting));
        assert!(events_rx.try_recv().is_err());
    }

    #[test]
    fn names_are_one_short_visible_line() {
        for (name, clean) in [
            ("Ana Núñez", "Ana Núñez"),
            ("  Ana \t\r\n  Núñez ", "Ana Núñez"),
            ("\u{202e}anA\u{202c}", "anA"),
            ("Ana\u{2028}\u{2029}Beto", "Ana Beto"),
            ("A\0n\u{1b}[31ma\u{7f}\u{85}", "An[31ma"),
            ("\u{200f}\u{2066}Ana\u{2069}\u{61c}", "Ana"),
            ("Ana \u{200b} \u{feff} Beto", "Ana Beto"),
            ("\u{e0041}\u{ad}\u{3164}", ""),
            ("", ""),
        ] {
            assert_eq!(clean_name(name), clean, "{name:?}");
        }
        let long = clean_name(&"ñ ".repeat(1_000));
        assert_eq!(long.chars().count(), MAX_NAME - 1, "{long}");
        assert_eq!(clean_name(&"x".repeat(65)), "x".repeat(64));
    }
}
