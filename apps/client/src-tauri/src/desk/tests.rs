use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use tokio::task::{JoinHandle, yield_now};
use tokio::time::{advance, sleep, timeout};

use super::*;

const CODE: &str = "4821 9035 1167";
const REASONS: [EndReason; 7] = [
    EndReason::ClientFinished,
    EndReason::TechnicianFinished,
    EndReason::Rejected,
    EndReason::ConnectionLost,
    EndReason::Security,
    EndReason::ScreenUnavailable,
    EndReason::InputUnavailable,
];

/// Windows that do what they are told, unless a test says otherwise.
#[derive(Clone)]
struct FakeWindows {
    requests: mpsc::UnboundedSender<Request>,
    /// The notice can be shown.
    works: Arc<AtomicBool>,
    /// Somebody looks after the windows.
    answers: Arc<AtomicBool>,
    in_sight: Arc<AtomicBool>,
    calls: Arc<AtomicU64>,
}

impl Windows for FakeWindows {
    fn keep_notice(&self) {
        if self.answers.load(SeqCst) {
            let in_sight = self.works.load(SeqCst);
            self.in_sight.store(in_sight, SeqCst);
            let _ = self.requests.send(Request::Notice { in_sight });
        }
    }

    fn hide_notice(&self) {
        self.in_sight.store(false, SeqCst);
    }

    fn call_person(&self) {
        self.calls.fetch_add(1, SeqCst);
    }
}

type Shown<E> = Arc<Mutex<Vec<E>>>;

struct Desk {
    commands: mpsc::Receiver<AgentCommand>,
    events: mpsc::Sender<AgentEvent>,
    requests: mpsc::UnboundedSender<Request>,
    windows: FakeWindows,
    page: Shown<PageEvent>,
    notice: Shown<Option<NoticeEvent>>,
    /// Seconds that the PC has been suspended.
    suspended: Arc<AtomicU64>,
    work: JoinHandle<()>,
}

fn page<E: Send + 'static>() -> (Shown<E>, Page<E>) {
    let shown = Shown::default();
    let to = shown.clone();
    (shown, Box::new(move |event| to.lock().unwrap().push(event)))
}

impl Desk {
    /// With both pages loaded, and the first code asked for.
    async fn open() -> Self {
        let mut desk = Self::without_pages().await;
        desk.load().await;
        desk.load_notice().await;
        assert_eq!(desk.command(), Some(AgentCommand::NewCode));
        desk
    }

    async fn without_pages() -> Self {
        let (commands_tx, commands) = mpsc::channel(32);
        let (events, events_rx) = mpsc::channel(32);
        Self::with(Some((commands_tx, events_rx)), commands, events).await
    }

    async fn with(
        agent: Option<Agent>,
        commands: mpsc::Receiver<AgentCommand>,
        events: mpsc::Sender<AgentEvent>,
    ) -> Self {
        let (requests, requests_rx) = mpsc::unbounded_channel();
        let windows = FakeWindows {
            requests: requests.clone(),
            works: Arc::new(true.into()),
            answers: Arc::new(true.into()),
            in_sight: Arc::default(),
            calls: Arc::default(),
        };
        let suspended = Arc::new(AtomicU64::new(0));
        let start = Instant::now();
        let asleep = suspended.clone();
        let uptime = move || start.elapsed() + Duration::from_secs(asleep.load(SeqCst));
        let work = tokio::spawn(run(agent, requests_rx, windows.clone(), uptime));
        let desk = Self {
            commands,
            events,
            requests,
            windows,
            page: Shown::default(),
            notice: Shown::default(),
            suspended,
            work,
        };
        settle().await;
        desk
    }

    async fn load(&mut self) {
        let (shown, page) = page();
        self.page = shown;
        self.ask(Request::Watch(page)).await;
    }

    async fn load_notice(&mut self) {
        let (shown, page) = page();
        self.notice = shown;
        self.ask(Request::WatchNotice(page)).await;
    }

    async fn ask(&self, request: Request) {
        assert!(self.requests.send(request).is_ok(), "nobody at the desk");
        settle().await;
    }

    async fn hear(&self, event: AgentEvent) {
        self.events.send(event).await.unwrap();
        settle().await;
    }

    fn command(&mut self) -> Option<AgentCommand> {
        self.commands.try_recv().ok()
    }

    /// The next one, which may come as late as the notice is given up. And a few
    /// more looks at the notice, for whatever comes after it.
    async fn late_command(&mut self) -> Option<AgentCommand> {
        let patience = Duration::from_secs(11);
        let command = timeout(patience, self.commands.recv()).await.ok().flatten();
        sleep(BEAT * 4).await;
        settle().await;
        command
    }

    fn shows(&self) -> PageEvent {
        self.page.lock().unwrap().last().expect("nothing").clone()
    }

    fn notice_shows(&self) -> Option<NoticeEvent> {
        let shown = self.notice.lock().unwrap();
        shown.last().expect("nothing").clone()
    }

    fn notice_in_sight(&self) -> bool {
        self.windows.in_sight.load(SeqCst)
    }

    async fn code(&self) {
        self.hear(AgentEvent::Code {
            display: CODE.into(),
            expires_in_s: 600,
        })
        .await;
    }

    /// A request that has been on the screen for long enough.
    async fn request(&self, request: u32) {
        self.hear(requested(request)).await;
        sleep(LOOK).await;
        settle().await;
    }

    async fn accept(&self, request: u32) {
        let control = true;
        self.ask(Request::Accept { request, control }).await;
    }

    /// With a technician connected.
    async fn session() -> Self {
        let mut desk = Self::open().await;
        desk.request(1).await;
        desk.accept(1).await;
        assert!(matches!(desk.command(), Some(AgentCommand::Accept { .. })));
        desk.hear(started()).await;
        desk
    }

    async fn is_over(&mut self) -> bool {
        settle().await;
        self.work.is_finished()
    }
}

fn requested(request: u32) -> AgentEvent {
    AgentEvent::ConsentRequested {
        request,
        technician: "Ana".into(),
    }
}

fn started() -> AgentEvent {
    AgentEvent::Started {
        technician: "Ana".into(),
        permissions: Permissions {
            view: true,
            control: true,
        },
    }
}

fn asked(request: u32) -> PageEvent {
    PageEvent::ConsentRequested {
        request,
        technician: "Ana".into(),
    }
}

fn session(phase: Phase) -> Option<NoticeEvent> {
    Some(NoticeEvent {
        technician: "Ana".into(),
        phase,
    })
}

fn ended(reason: Reason) -> PageEvent {
    PageEvent::Ended { reason }
}

/// Lets everybody else do what they have pending.
async fn settle() {
    for _ in 0..20 {
        yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_code_is_asked_for_and_shown() {
    let mut desk = Desk::open().await;
    assert_eq!(desk.shows(), PageEvent::Preparing);
    desk.code().await;
    let code = PageEvent::Code {
        display: CODE.into(),
        expires_in_ms: 600_000,
    };
    assert_eq!(desk.shows(), code);

    desk.ask(Request::NewCode).await;
    assert_eq!(desk.command(), Some(AgentCommand::NewCode));
    assert_eq!(desk.shows(), PageEvent::Preparing);
    // Whoever is in a hurry does not get two.
    desk.ask(Request::NewCode).await;
    assert_eq!(desk.command(), None);
}

#[tokio::test(start_paused = true)]
async fn a_code_disappears_when_it_expires() {
    let mut desk = Desk::open().await;
    desk.code().await;
    advance(Duration::from_secs(400)).await;
    desk.load().await;
    let code = PageEvent::Code {
        display: CODE.into(),
        expires_in_ms: 200_000,
    };
    assert_eq!(desk.shows(), code);
    advance(Duration::from_secs(201)).await;
    settle().await;
    assert_eq!(desk.shows(), PageEvent::CodeExpired);
    desk.load().await;
    assert_eq!(desk.shows(), PageEvent::CodeExpired);
    desk.ask(Request::NewCode).await;
    assert_eq!(desk.command(), Some(AgentCommand::NewCode));
}

#[tokio::test(start_paused = true)]
async fn a_code_expires_while_the_pc_is_suspended() {
    let mut desk = Desk::open().await;
    desk.code().await;
    desk.suspended.store(3600, SeqCst);
    // A page that asks before the next beat must not see it either.
    desk.load().await;
    assert_eq!(desk.shows(), PageEvent::CodeExpired);
    sleep(BEAT).await;
    settle().await;
    assert_eq!(desk.shows(), PageEvent::CodeExpired);
}

#[tokio::test(start_paused = true)]
async fn what_the_agent_says_of_the_code_is_shown() {
    let mut desk = Desk::open().await;
    desk.code().await;
    desk.hear(AgentEvent::CodeInvalidated).await;
    assert_eq!(desk.shows(), PageEvent::CodeInvalidated);
    desk.ask(Request::NewCode).await;
    assert_eq!(desk.command(), Some(AgentCommand::NewCode));

    desk.hear(AgentEvent::ServerUnreachable).await;
    assert_eq!(desk.shows(), PageEvent::ServerUnreachable);
    // The agent goes on trying by itself, and leaves by itself.
    desk.ask(Request::NewCode).await;
    assert_eq!(desk.command(), None);
    desk.code().await;
    assert!(matches!(desk.shows(), PageEvent::Code { .. }));
}

#[tokio::test(start_paused = true)]
async fn a_request_is_shown_and_accepted() {
    for control in [false, true] {
        let mut desk = Desk::open().await;
        desk.code().await;
        desk.request(1).await;
        assert_eq!(desk.shows(), asked(1));
        assert_eq!(desk.windows.calls.load(SeqCst), 1);
        assert!(!desk.notice_in_sight());

        desk.ask(Request::Accept {
            request: 1,
            control,
        })
        .await;
        let permissions = Permissions {
            view: true,
            control,
        };
        let accept = AgentCommand::Accept {
            request: 1,
            permissions,
        };
        assert_eq!(desk.command(), Some(accept));
        let technician = String::from("Ana");
        let connecting = PageEvent::Connecting {
            technician,
            control,
        };
        assert_eq!(desk.shows(), connecting);
        assert_eq!(desk.notice_shows(), session(Phase::Connecting));
        // Twice is once.
        desk.accept(1).await;
        assert_eq!(desk.command(), None);
    }
}

#[tokio::test(start_paused = true)]
async fn only_what_is_on_the_screen_can_be_accepted() {
    let mut desk = Desk::open().await;
    desk.accept(1).await;
    desk.code().await;
    desk.accept(1).await;
    desk.request(2).await;
    desk.accept(1).await;
    desk.ask(Request::Reject { request: 1 }).await;
    assert_eq!(desk.command(), None);
    assert_eq!(desk.shows(), asked(2));

    // It has just been replaced.
    desk.hear(requested(3)).await;
    desk.accept(3).await;
    assert_eq!(desk.command(), None, "before it could be read");
    sleep(LOOK).await;
    desk.accept(2).await;
    assert_eq!(desk.command(), None);
    desk.accept(3).await;
    assert!(matches!(
        desk.command(),
        Some(AgentCommand::Accept { request: 3, .. })
    ));
}

#[tokio::test(start_paused = true)]
async fn a_rejection_leads_to_a_new_code() {
    let mut desk = Desk::open().await;
    desk.request(1).await;
    desk.ask(Request::Reject { request: 1 }).await;
    assert_eq!(desk.command(), Some(AgentCommand::Reject { request: 1 }));
    assert_eq!(desk.shows(), PageEvent::Preparing);
    // Before that, the agent would not listen.
    assert_eq!(desk.command(), None);
    desk.hear(AgentEvent::Ended(EndReason::Rejected)).await;
    assert_eq!(desk.command(), Some(AgentCommand::NewCode));
    assert_eq!(desk.shows(), PageEvent::Preparing);
}

#[tokio::test(start_paused = true)]
async fn a_request_that_ends_by_itself_says_why() {
    for (end, reason) in [
        (EndReason::Rejected, Reason::TimedOut),
        (EndReason::TechnicianFinished, Reason::TechnicianFinished),
        (EndReason::Security, Reason::Security),
    ] {
        let mut desk = Desk::open().await;
        desk.request(1).await;
        desk.hear(AgentEvent::Ended(end)).await;
        assert_eq!(desk.shows(), ended(reason));
        assert_eq!(desk.command(), None);
        desk.accept(1).await;
        assert_eq!(desk.command(), None);
    }
}

/// The person accepted just when the request was over, so the agent ignores it.
#[tokio::test(start_paused = true)]
async fn accepting_what_is_already_over_leaves_no_notice() {
    let desk = Desk::open().await;
    desk.request(1).await;
    desk.accept(1).await;
    assert!(desk.notice_in_sight());
    desk.hear(AgentEvent::ServerUnreachable).await;
    assert_eq!(desk.shows(), PageEvent::ServerUnreachable);
    assert!(!desk.notice_in_sight());
}

#[tokio::test(start_paused = true)]
async fn the_notice_is_in_sight_from_accept_to_ended() {
    for reason in REASONS {
        let mut desk = Desk::open().await;
        desk.request(1).await;
        desk.accept(1).await;
        assert!(desk.notice_in_sight());
        assert!(matches!(desk.command(), Some(AgentCommand::Accept { .. })));
        desk.hear(started()).await;
        assert_eq!(desk.notice_shows(), session(Phase::Connected));

        // None of these belongs to a session.
        for event in [
            AgentEvent::CodeInvalidated,
            AgentEvent::ServerUnreachable,
            requested(2),
        ] {
            desk.hear(event).await;
            assert!(desk.notice_in_sight());
            assert!(matches!(desk.shows(), PageEvent::Started { .. }));
        }
        desk.code().await;
        assert!(desk.notice_in_sight());
        assert!(matches!(desk.shows(), PageEvent::Started { .. }));

        // Something hides it, and it comes back.
        desk.windows.in_sight.store(false, SeqCst);
        sleep(BEAT * 2).await;
        settle().await;
        assert!(desk.notice_in_sight());

        desk.ask(Request::Finish).await;
        assert_eq!(desk.command(), Some(AgentCommand::Finish));
        assert!(desk.notice_in_sight(), "it is not over yet");
        assert_eq!(desk.notice_shows(), session(Phase::Finishing));

        desk.hear(AgentEvent::Ended(reason)).await;
        assert!(!desk.notice_in_sight());
        assert_eq!(desk.notice_shows(), None);
        assert!(matches!(desk.shows(), PageEvent::Ended { .. }));
        sleep(BEAT * 4).await;
        assert!(!desk.notice_in_sight(), "it came back");
    }
}

/// The technician may be back at any moment, without asking.
#[tokio::test(start_paused = true)]
async fn the_notice_stays_while_the_technician_comes_back() {
    let mut desk = Desk::session().await;
    let connected = desk.shows();
    desk.hear(AgentEvent::Reconnecting).await;
    let technician = String::from("Ana");
    assert_eq!(desk.shows(), PageEvent::Reconnecting { technician });
    assert_eq!(desk.notice_shows(), session(Phase::Reconnecting));
    // Something hides it, and it comes back.
    desk.windows.in_sight.store(false, SeqCst);
    sleep(BEAT * 2).await;
    settle().await;
    assert!(desk.notice_in_sight());

    desk.hear(started()).await;
    assert_eq!(desk.shows(), connected);
    assert_eq!(desk.notice_shows(), session(Phase::Connected));

    // It can be finished meanwhile, and then it does not matter who comes back.
    desk.hear(AgentEvent::Reconnecting).await;
    desk.ask(Request::Finish).await;
    assert_eq!(desk.command(), Some(AgentCommand::Finish));
    desk.hear(started()).await;
    desk.hear(AgentEvent::Reconnecting).await;
    assert_eq!(desk.shows(), PageEvent::Finishing);
    assert!(desk.notice_in_sight());
    desk.hear(AgentEvent::Ended(EndReason::ClientFinished))
        .await;
    assert_eq!(desk.shows(), ended(Reason::ClientFinished));
    assert!(!desk.notice_in_sight());

    // Without a notice nobody comes back.
    let mut desk = Desk::session().await;
    desk.hear(AgentEvent::Reconnecting).await;
    desk.windows.works.store(false, SeqCst);
    assert_eq!(desk.late_command().await, Some(AgentCommand::Finish));
}

#[tokio::test(start_paused = true)]
async fn the_agent_does_not_hear_accept_without_a_notice() {
    // It cannot be shown, nobody answers, or its page never came.
    for case in 0..3 {
        let mut desk = Desk::without_pages().await;
        desk.load().await;
        assert_eq!(desk.command(), Some(AgentCommand::NewCode));
        if case < 2 {
            desk.load_notice().await;
        }
        desk.windows.works.store(case != 0, SeqCst);
        desk.windows.answers.store(case != 1, SeqCst);
        desk.request(1).await;
        desk.accept(1).await;
        let reject = AgentCommand::Reject { request: 1 };
        assert_eq!(desk.late_command().await, Some(reject), "case {case}");
        assert_eq!(desk.shows(), PageEvent::Finishing);
        desk.hear(AgentEvent::Ended(EndReason::Rejected)).await;
        assert_eq!(desk.shows(), ended(Reason::NoticeUnavailable));
        assert_eq!(desk.command(), None);
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_that_loses_its_notice_is_finished() {
    for case in 0..3 {
        let mut desk = Desk::session().await;
        match case {
            0 => desk.windows.works.store(false, SeqCst),
            1 => desk.windows.answers.store(false, SeqCst),
            _ => desk.ask(Request::NoticeCrashed).await,
        }
        let finish = Some(AgentCommand::Finish);
        assert_eq!(desk.late_command().await, finish, "case {case}");
        assert_eq!(desk.command(), None, "once is enough");
        desk.hear(AgentEvent::Ended(EndReason::ClientFinished))
            .await;
        assert_eq!(desk.shows(), ended(Reason::NoticeUnavailable));
    }
}

/// Something covers it for a while, and then lets go.
#[tokio::test(start_paused = true)]
async fn a_notice_that_comes_back_in_time_ends_nothing() {
    let mut desk = Desk::session().await;
    for _ in 0..3 {
        desk.windows.answers.store(false, SeqCst);
        sleep(Duration::from_secs(9)).await;
        desk.windows.answers.store(true, SeqCst);
        sleep(BEAT * 2).await;
    }
    settle().await;
    assert_eq!(desk.command(), None);
}

#[tokio::test(start_paused = true)]
async fn a_session_that_nobody_accepted_is_finished() {
    let mut desk = Desk::open().await;
    desk.hear(started()).await;
    assert_eq!(desk.command(), Some(AgentCommand::Finish));
    assert!(desk.notice_in_sight());
}

#[tokio::test(start_paused = true)]
async fn every_ending_has_its_reason() {
    let expected = [
        Reason::ClientFinished,
        Reason::TechnicianFinished,
        Reason::TimedOut,
        Reason::ConnectionLost,
        Reason::Security,
        Reason::ScreenUnavailable,
        Reason::InputUnavailable,
    ];
    for (end, reason) in REASONS.into_iter().zip(expected) {
        let mut desk = Desk::session().await;
        desk.hear(AgentEvent::Ended(end)).await;
        assert_eq!(desk.shows(), ended(reason));
        // After something about security, first back.
        desk.ask(Request::NewCode).await;
        let new_code = (reason != Reason::Security).then_some(AgentCommand::NewCode);
        assert_eq!(desk.command(), new_code);
    }
}

#[tokio::test(start_paused = true)]
async fn going_back_shows_no_code_until_it_is_asked_for() {
    let mut desk = Desk::session().await;
    desk.hear(AgentEvent::Ended(EndReason::Security)).await;
    desk.ask(Request::GoBack).await;
    assert_eq!(desk.shows(), PageEvent::NoCode);
    assert_eq!(desk.command(), None);
    desk.ask(Request::NewCode).await;
    assert_eq!(desk.command(), Some(AgentCommand::NewCode));
}

#[tokio::test(start_paused = true)]
async fn a_page_that_reloads_sees_the_present_state() {
    let mut desk = Desk::without_pages().await;
    // It was not there yet when these came.
    desk.hear(requested(1)).await;
    desk.load().await;
    assert_eq!(desk.shows(), asked(1));
    desk.load_notice().await;
    assert_eq!(desk.notice_shows(), None);

    desk.request(2).await;
    desk.accept(2).await;
    for event in [None, Some(started())] {
        if let Some(event) = event {
            desk.hear(event).await;
        }
        let (shown, notice) = (desk.shows(), desk.notice_shows());
        desk.load().await;
        desk.load_notice().await;
        assert_eq!(desk.shows(), shown);
        assert_eq!(desk.notice_shows(), notice);
        assert!(desk.notice_in_sight());
    }
    desk.ask(Request::Finish).await;
    desk.load().await;
    assert_eq!(desk.shows(), PageEvent::Finishing);
    desk.hear(AgentEvent::Ended(EndReason::ClientFinished))
        .await;
    desk.load().await;
    assert_eq!(desk.shows(), ended(Reason::ClientFinished));
    desk.hear(AgentEvent::ServerUnreachable).await;
    desk.load().await;
    assert_eq!(desk.shows(), PageEvent::ServerUnreachable);
}

/// Drawing the request again would tick what the person has unticked.
#[tokio::test(start_paused = true)]
async fn a_notice_that_reloads_does_not_touch_the_main_page() {
    let mut desk = Desk::open().await;
    desk.request(1).await;
    let drawn = desk.page.lock().unwrap().len();
    desk.ask(Request::NoticeCrashed).await;
    desk.load_notice().await;
    assert_eq!(desk.notice_shows(), None);
    assert_eq!(desk.page.lock().unwrap().len(), drawn);
}

#[tokio::test(start_paused = true)]
async fn closing_without_a_session_exits_at_once() {
    for event in [
        None,
        Some(requested(1)),
        Some(AgentEvent::ServerUnreachable),
    ] {
        let mut desk = Desk::open().await;
        if let Some(event) = event {
            desk.hear(event).await;
        }
        desk.ask(Request::Close).await;
        assert!(desk.is_over().await);
    }
}

#[tokio::test(start_paused = true)]
async fn closing_during_a_session_finishes_it_first() {
    for connected in [false, true] {
        let mut desk = Desk::open().await;
        desk.request(1).await;
        desk.accept(1).await;
        assert!(matches!(desk.command(), Some(AgentCommand::Accept { .. })));
        if connected {
            desk.hear(started()).await;
        }
        desk.ask(Request::Close).await;
        assert_eq!(desk.command(), Some(AgentCommand::Finish));
        assert_eq!(desk.shows(), PageEvent::Finishing);
        // Pressing the cross again changes nothing.
        desk.ask(Request::Close).await;
        assert_eq!(desk.command(), None);
        assert!(!desk.is_over().await);
        assert!(desk.notice_in_sight());
        desk.hear(AgentEvent::Ended(EndReason::ClientFinished))
            .await;
        assert!(desk.is_over().await);
    }
}

#[tokio::test(start_paused = true)]
async fn closing_does_not_wait_for_ever() {
    let mut desk = Desk::session().await;
    desk.ask(Request::Finish).await;
    desk.ask(Request::Close).await;
    sleep(EXIT_WITHIN - BEAT).await;
    assert!(!desk.is_over().await);
    timeout(BEAT * 2, &mut desk.work).await.unwrap().unwrap();
}

/// Neither does the person who presses "Finalizar": if the agent is stuck, only
/// the end of the process is sure to stop the video.
#[tokio::test(start_paused = true)]
async fn finishing_does_not_wait_for_ever() {
    for hears in [true, false] {
        let mut desk = Desk::session().await;
        if !hears {
            desk.commands.close();
        }
        desk.ask(Request::Finish).await;
        sleep(EXIT_WITHIN - BEAT).await;
        assert!(!desk.is_over().await);
        let over = timeout(BEAT * 2, &mut desk.work).await;
        assert!(over.is_ok(), "hears: {hears}");
    }

    let mut desk = Desk::session().await;
    desk.ask(Request::Finish).await;
    desk.hear(AgentEvent::Ended(EndReason::ClientFinished))
        .await;
    sleep(EXIT_WITHIN * 2).await;
    assert!(!desk.is_over().await, "it had ended");
}

#[tokio::test(start_paused = true)]
async fn without_an_agent_nothing_pretends_to_work() {
    let desk = Desk::session().await;
    let Desk { events, page, .. } = desk;
    drop(events);
    settle().await;
    assert_eq!(page.lock().unwrap().last(), Some(&ended(Reason::Broken)));
    assert!(!desk.windows.in_sight.load(SeqCst));
}

#[tokio::test(start_paused = true)]
async fn a_build_without_a_server_says_so() {
    let (_, commands) = mpsc::channel(1);
    let (events, _) = mpsc::channel(1);
    let mut desk = Desk::with(None, commands, events).await;
    desk.load().await;
    assert_eq!(desk.shows(), PageEvent::NoServer);
    desk.ask(Request::NewCode).await;
    assert_eq!(desk.shows(), PageEvent::NoServer);
    desk.ask(Request::Close).await;
    assert!(desk.is_over().await);
}

#[test]
fn neither_the_code_nor_the_name_is_in_debug() {
    let code = PageEvent::Code {
        display: CODE.into(),
        expires_in_ms: 1,
    };
    let shown = format!("{code:?} {:?} {:?}", asked(1), session(Phase::Connected));
    assert!(!shown.contains("4821") && !shown.contains("Ana"), "{shown}");
}
