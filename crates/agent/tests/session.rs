//! What the person and the technician live through, with the real server and a
//! simulated screen.

mod common;
#[allow(dead_code)]
#[path = "../../transport/tests/common/relay_server.rs"]
mod relay_server;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use common::*;
use nx_agent::*;
use nx_input::{InputError, InputSink, TrackedInput};
use nx_protocol::*;
use nx_transport::TestNet;
use nx_trust::{Kind, TrustError};

const KEY: InputEvent = InputEvent::Key {
    scancode: 0x1e,
    extended: false,
    down: true,
};
const MOVE: InputEvent = InputEvent::MouseMove { x: 1, y: 2 };

#[tokio::test(start_paused = true)]
async fn no_answer_before_consent() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let mut agent = Agent::start(server.address());
    let code = agent.new_code().await;
    let mut technician = Technician::join(&server, ANA, &code).await;
    let mut media = Media::new().await;
    technician.send(Kind::Offer, media.offer.as_bytes()).await;

    let AgentEvent::ConsentRequested {
        request,
        technician: name,
    } = agent.event().await
    else {
        panic!("expected a request");
    };
    assert_eq!(name, "Ana");
    technician.wire.silent().await;
    assert_eq!(agent.screen.runs(), 0, "captured without permission");

    agent.accept(request, true).await;
    let answer = technician.answer().await;
    let permissions = Permissions {
        view: true,
        control: true,
    };
    assert_eq!(answer.permissions, permissions);
    media.connect(&answer.sdp);
    let started = AgentEvent::Started {
        technician: "Ana".into(),
        permissions,
    };
    assert_eq!(agent.event().await, started);
    assert!(media.frame().await.decodable);
    assert_eq!(agent.screen.runs(), 1);
}

#[tokio::test(start_paused = true)]
async fn reject_ends_without_media() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let mut agent = Agent::start(server.address());
    let code = agent.new_code().await;
    let mut technician = Technician::join(&server, ANA, &code).await;
    technician.send(Kind::Offer, b"an offer").await;
    let request = agent.request().await;
    agent.ask(AgentCommand::Reject { request }).await;

    assert_eq!(agent.ended().await, EndReason::Rejected);
    assert_eq!(technician.open().await, Ok((Kind::Rejected, vec![])));
    assert_eq!(
        technician.wire.recv::<FromServer>().await,
        FromServer::PeerLeft
    );
    assert_eq!(agent.screen.runs(), 0);
    assert_code_is_dead(&server, &code).await;
}

#[tokio::test(start_paused = true)]
async fn wrong_code_three_times_invalidates() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let mut agent = Agent::start(server.address());
    let code = agent.new_code().await;
    for _ in 0..3 {
        agent.silent().await;
        let mut technician = Technician::join(&server, ANA, &wrong(&code)).await;
        technician.send(Kind::Offer, b"an offer").await;
        // It is told with something that opens with no key.
        assert_eq!(technician.open().await, Err(TrustError::InvalidMessage));
        let _ = technician.wire.send(&ToServer::Leave).await;
    }
    assert_eq!(agent.event().await, AgentEvent::CodeInvalidated);
    assert_code_is_dead(&server, &code).await;
    agent.silent().await;
    assert_ne!(agent.new_code().await, code);
}

#[tokio::test(start_paused = true)]
async fn the_right_code_works_after_two_wrong_ones() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let mut agent = Agent::start(server.address());
    let code = agent.new_code().await;
    for _ in 0..2 {
        let mut technician = Technician::join(&server, BETO, &wrong(&code)).await;
        technician.send(Kind::Offer, b"an offer").await;
        technician.open().await.unwrap_err();
        technician.wire.send(&ToServer::Leave).await;
        // Its place is free once the server has closed the matter.
        real_pause(Duration::from_millis(20)).await;
    }
    let mut technician = Technician::join(&server, ANA, &code).await;
    technician.send(Kind::Offer, b"an offer").await;
    agent.request().await;
}

/// Nobody gets in with it, and the server does not know it any more.
async fn assert_code_is_dead(server: &RealServer, code: &str) {
    for _ in 0..100 {
        let (_, answer) = server.join(BETO, code).await;
        if let FromServer::Error {
            code: ErrorCode::BadCode,
        } = answer
        {
            return;
        }
        // `Busy` while the goodbyes are on their way.
        real_pause(Duration::from_millis(20)).await;
    }
    panic!("the code still serves");
}

// --- Consent -----------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn an_old_accept_does_not_let_in_the_next_technician() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let mut agent = Agent::start(server.address());
    let code = agent.new_code().await;
    let mut first = Technician::join(&server, ANA, &code).await;
    first.send(Kind::Offer, b"an offer").await;
    let old = agent.request().await;
    first.wire.send(&ToServer::Leave).await;
    assert_eq!(agent.ended().await, EndReason::TechnicianFinished);

    let code = agent.new_code().await;
    let mut second = Technician::join(&server, BETO, &code).await;
    let mut media = Media::new().await;
    second.send(Kind::Offer, media.offer.as_bytes()).await;
    let new = agent.request().await;
    assert_ne!(old, new);
    // The person pressed the button for the first one, a moment too late.
    agent.accept(old, true).await;
    agent.ask(AgentCommand::Reject { request: old }).await;
    second.wire.silent().await;
    agent.silent().await;
    assert_eq!(agent.screen.runs(), 0);

    agent.accept(new, false).await;
    media.connect(&second.answer().await.sdp);
    assert!(matches!(agent.event().await, AgentEvent::Started { .. }));
}

#[tokio::test(start_paused = true)]
async fn accepting_without_the_screen_is_a_rejection() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let mut agent = Agent::start(server.address());
    let code = agent.new_code().await;
    let mut technician = Technician::join(&server, ANA, &code).await;
    technician.send(Kind::Offer, b"an offer").await;
    let request = agent.request().await;
    let permissions = Permissions {
        view: false,
        control: true,
    };
    agent
        .ask(AgentCommand::Accept {
            request,
            permissions,
        })
        .await;
    assert_eq!(agent.ended().await, EndReason::Rejected);
    assert_eq!(technician.open().await, Ok((Kind::Rejected, vec![])));
    assert_eq!(agent.screen.runs(), 0);
}

#[tokio::test(start_paused = true)]
async fn commands_out_of_place_do_nothing() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let mut agent = Agent::start(server.address());
    for command in [AgentCommand::Finish, AgentCommand::Reject { request: 1 }] {
        agent.ask(command).await;
    }
    agent.accept(1, true).await;
    let code = agent.new_code().await;
    agent.accept(1, true).await;
    agent.ask(AgentCommand::Reject { request: 1 }).await;
    agent.ask(AgentCommand::Finish).await;
    agent.silent().await;

    let mut technician = Technician::join(&server, ANA, &code).await;
    let mut media = Media::new().await;
    technician.send(Kind::Offer, media.offer.as_bytes()).await;
    let request = agent.request().await;
    agent.ask(AgentCommand::NewCode).await;
    agent.ask(AgentCommand::Finish).await;
    technician.wire.silent().await;
    // Twice, and the second time asking for more.
    agent.accept(request, false).await;
    agent.accept(request, true).await;
    agent.ask(AgentCommand::Reject { request }).await;
    let answer = technician.answer().await;
    assert!(!answer.permissions.control);
    media.connect(&answer.sdp);
    let AgentEvent::Started { permissions, .. } = agent.event().await else {
        panic!("expected the start");
    };
    assert!(!permissions.control);
    agent.ask(AgentCommand::NewCode).await;
    media.still_sees().await;
    technician.wire.silent().await;
    agent.silent().await;
}

#[tokio::test(start_paused = true)]
async fn consent_does_not_wait_for_ever() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let mut agent = Agent::start(server.address());
    let code = agent.new_code().await;
    let mut technician = Technician::join(&server, ANA, &code).await;
    technician.send(Kind::Offer, b"an offer").await;
    let request = agent.request().await;
    advance(119).await;
    agent.silent().await;
    advance(1).await;
    assert_eq!(agent.ended().await, EndReason::Rejected);
    agent.accept(request, true).await;
    agent.silent().await;
    assert_eq!(agent.screen.runs(), 0);
}

#[tokio::test(start_paused = true)]
async fn an_unusable_offer_ends_with_security() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let mut agent = Agent::start(server.address());
    let code = agent.new_code().await;
    let mut technician = Technician::join(&server, ANA, &code).await;
    technician.send(Kind::Offer, b"not an SDP").await;
    let request = agent.request().await;
    agent.accept(request, true).await;
    assert_eq!(agent.ended().await, EndReason::Security);
    assert_eq!(
        technician.wire.recv::<FromServer>().await,
        FromServer::PeerLeft
    );
    assert_eq!(agent.screen.runs(), 0);
    assert_eq!(agent.journal.all(), [InputEvent::ReleaseAll]);
}

/// As the server can do: it has read the offer and the answer, and it gets
/// there before the technician.
#[tokio::test(start_paused = true)]
async fn whoever_has_another_key_ends_with_security() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let agent = Agent::start(server.address());
    let (mut session, answer) = Session::accepted(server, agent, true).await;
    let mut impostor = Media::impostor(&session.media.offer).await;
    impostor.connect(&answer);
    // Without a `Started` before.
    assert_eq!(session.agent.ended().await, EndReason::Security);
    session.media.connect(&answer);
    session.agent.silent().await;
    assert!(!impostor.saw_anything(), "somebody got in");
    assert!(!session.media.saw_anything(), "it came too late");
    // And the person can try again.
    session.agent.new_code().await;
}

/// The same attack, noticed at the same time as the end of the screen.
#[tokio::test(start_paused = true)]
async fn another_key_is_not_hidden_by_a_screen_that_fails() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let agent = Agent::with(server.address(), Scene::FailsWhileWaiting, LOOPBACK);
    let (mut session, answer) = Session::accepted(server, agent, true).await;
    let mut impostor = Media::impostor(&session.media.offer).await;
    // The server has just spoken, so it is the turn of the screen.
    session.technician.wire.send(&ToServer::Leave).await;
    session.agent.silent().await;
    session.agent.screen.broken.store(true, Ordering::Relaxed);
    hold_until_the_screens_end(std::slice::from_ref(&session));
    impostor.connect(&answer);
    hold_until_disconnected(&answer);
    assert_eq!(session.agent.ended().await, EndReason::Security);
}

// --- What a session survives -------------------------------------------------

#[tokio::test(start_paused = true)]
async fn session_survives_code_expiry() {
    let _frozen = freeze();
    let mut session = Session::start(true).await;
    advance(11 * 60).await;
    session.media.still_sees().await;
    session.agent.silent().await;
    session.media.send("input", &KEY);
    let journal = session.agent.journal.clone();
    until("the key arrives", || journal.all() == [KEY]).await;
}

#[tokio::test(start_paused = true)]
async fn session_survives_server_shutdown() {
    let _frozen = freeze();
    let mut session = Session::start(true).await;
    session.server.task.abort();
    session.technician.wire.closed().await;
    session.media.still_sees().await;
    // Until the agent gives up coming back.
    for _ in 0..4 {
        advance(10).await;
        session.media.still_sees().await;
    }
    session.agent.silent().await;
    session.agent.ask(AgentCommand::Finish).await;
    assert_eq!(session.media.told().await, EndReason::ClientFinished);
    assert_eq!(session.agent.ended().await, EndReason::ClientFinished);
}

#[tokio::test(start_paused = true)]
async fn session_survives_the_technician_leaving_the_server() {
    let _frozen = freeze();
    let mut session = Session::start(true).await;
    session.technician.wire.send(&ToServer::Leave).await;
    session.media.still_sees().await;
    session.agent.silent().await;
}

// --- Control -----------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn view_only_ignores_input() {
    let _frozen = freeze();
    let mut session = Session::start(false).await;
    session.media.send("pointer", &MOVE);
    session.media.send("input", &KEY);
    session.media.send("input", &InputEvent::ReleaseAll);
    // It comes after the others and is not valid, so they were all read.
    session.media.send_raw("input", b"{}");
    assert_eq!(session.agent.ended().await, EndReason::Security);
    assert_eq!(session.agent.journal.all(), []);
}

#[tokio::test(start_paused = true)]
async fn control_reaches_the_sink_and_is_released_at_the_end() {
    let _frozen = freeze();
    let mut session = Session::start(true).await;
    let journal = session.agent.journal.clone();
    session.media.send("input", &KEY);
    until("the key arrives", || journal.all().len() == 1).await;
    session.media.send("pointer", &MOVE);
    until("the movement arrives", || journal.all().len() == 2).await;
    let end = ControlMessage::End {
        // What it says is not repeated to the person.
        reason: EndReason::ClientFinished,
    };
    session.media.send("control", &end);
    assert_eq!(session.agent.ended().await, EndReason::TechnicianFinished);
    assert_eq!(journal.all(), [KEY, MOVE, InputEvent::ReleaseAll]);
}

#[tokio::test(start_paused = true)]
async fn malformed_messages_end_with_security() {
    let _frozen = freeze();
    let stats = encode(&ControlMessage::Stats {
        fps: 1,
        hardware: true,
        relayed: false,
    });
    for (channel, message) in [
        ("pointer", &b"\xff"[..]),
        ("input", br#"{"type":"format"}"#),
        ("control", b"null"),
        // Valid, but only this side may say it.
        ("control", &stats),
    ] {
        let mut session = Session::start(true).await;
        session.media.send_raw(channel, message);
        let reason = session.agent.ended().await;
        assert_eq!(reason, EndReason::Security, "{channel}");
        assert_eq!(session.agent.journal.all(), [InputEvent::ReleaseAll]);
        session.media.closed().await;
    }
}

/// The technician sends as much as it can, to a mouse that takes 2 ms with each
/// event, and does not stop. What `end` does has to be noticed all the same.
async fn ends_during_a_flood(end: impl AsyncFnOnce(&mut Session), reason: EndReason) {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let agent = Agent::reacting(server.address(), Scene::Works, LOOPBACK, |_| {
        thread::sleep(Duration::from_millis(2));
    });
    let mut session = Session::with(server, agent, true).await;
    let _flood = session.media.flood();
    let journal = session.agent.journal.clone();
    until("the flood arrives", || journal.all().len() > 50).await;
    let since = Instant::now();
    end(&mut session).await;
    if reason != EndReason::TechnicianFinished {
        assert_eq!(session.told().await, reason);
    }
    assert_eq!(session.agent.ended().await, reason);
    let took = since.elapsed();
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_eq!(journal.all().last(), Some(&InputEvent::ReleaseAll));
}

#[tokio::test(start_paused = true)]
async fn a_flood_does_not_keep_the_person_waiting() {
    let finish = async |session: &mut Session| session.agent.ask(AgentCommand::Finish).await;
    ends_during_a_flood(finish, EndReason::ClientFinished).await;
}

#[tokio::test(start_paused = true)]
async fn a_flood_does_not_hide_a_screen_that_fails() {
    let fail = async |session: &mut Session| {
        session.agent.screen.broken.store(true, Ordering::Relaxed);
    };
    ends_during_a_flood(fail, EndReason::ScreenUnavailable).await;
}

#[tokio::test(start_paused = true)]
async fn a_flood_does_not_hide_the_messages_of_the_server() {
    let leave = async |session: &mut Session| session.technician.send(Kind::End, b"").await;
    ends_during_a_flood(leave, EndReason::TechnicianFinished).await;
}

// --- Input that Windows refuses ----------------------------------------------

/// A journal that has an effect, except when it refuses.
#[derive(Clone, Default)]
struct Moody {
    journal: Journal,
    refuses: Arc<AtomicBool>,
}

impl InputSink for Moody {
    fn apply(&mut self, e: &InputEvent) -> Result<(), InputError> {
        let _ = self.journal.apply(e);
        match self.still_refuses() {
            true => Err(InputError::Refused),
            false => Ok(()),
        }
    }

    fn still_refuses(&mut self) -> bool {
        self.refuses.load(Ordering::Relaxed)
    }
}

/// The next thing that the technician hears about its input.
async fn next_about_input(media: &mut Media) -> bool {
    loop {
        if let ControlMessage::InputRefused { refused } = media.control_message().await {
            return refused;
        }
    }
}

/// What it has heard about it that it did not know, giving it time to arrive.
async fn more_about_input(media: &mut Media) -> Vec<ControlMessage> {
    real_pause(Duration::from_millis(600)).await;
    let mut told = media.told_so_far();
    told.retain(|message| matches!(message, ControlMessage::InputRefused { .. }));
    told
}

/// A session whose mouse and keyboard refuse when the test says so.
async fn moody_session(control: bool) -> (Session, Moody) {
    let server = RealServer::start().await;
    let sink = Moody::default();
    let agent = Agent::using(server.address(), sink.journal.clone(), sink.clone());
    (Session::with(server, agent, control).await, sink)
}

#[tokio::test(start_paused = true)]
async fn the_technician_knows_whether_its_input_is_refused() {
    let _frozen = freeze();
    let (mut session, sink) = moody_session(true).await;
    // From the start, as it knows nothing of what came before.
    assert!(!next_about_input(&mut session.media).await);
    for _ in 0..2 {
        sink.refuses.store(true, Ordering::Relaxed);
        for _ in 0..30 {
            session.media.send("input", &KEY);
        }
        assert!(next_about_input(&mut session.media).await);
        assert_eq!(more_about_input(&mut session.media).await, []);
        // As when the person closes that window.
        sink.refuses.store(false, Ordering::Relaxed);
        assert!(!next_about_input(&mut session.media).await);
        assert_eq!(more_about_input(&mut session.media).await, []);
    }
    session.agent.silent().await;
}

#[tokio::test(start_paused = true)]
async fn whoever_only_looks_hears_nothing_about_input() {
    let _frozen = freeze();
    let (mut session, sink) = moody_session(false).await;
    sink.refuses.store(true, Ordering::Relaxed);
    session.media.send("input", &KEY);
    assert_eq!(more_about_input(&mut session.media).await, []);
}

/// The technician sends as much as it can, and the screen has a lot to say.
#[tokio::test(start_paused = true)]
async fn a_flood_does_not_hide_that_the_input_is_refused() {
    let _frozen = freeze();
    let (mut session, sink) = moody_session(true).await;
    assert!(!next_about_input(&mut session.media).await);
    let _flood = session.media.flood();
    let journal = session.agent.journal.clone();
    until("the flood arrives", || journal.all().len() > 50).await;
    for now in [true, false, true, false] {
        sink.refuses.store(now, Ordering::Relaxed);
        let since = Instant::now();
        assert_eq!(next_about_input(&mut session.media).await, now);
        let took = since.elapsed();
        assert!(took < Duration::from_secs(1), "{took:?}");
    }
}

/// As when the technician opens the prompt of Windows with Ctrl+Shift+Enter, and
/// the session ends there.
#[tokio::test(start_paused = true)]
async fn what_a_session_left_down_is_lifted_after_it() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let sink = Moody::default();
    let (journal, refuses) = (sink.journal.clone(), sink.refuses.clone());
    let tracked = TrackedInput::new(sink);
    let agent = Agent::using(server.address(), journal.clone(), tracked);
    let mut session = Session::with(server, agent, true).await;
    session.media.send("input", &KEY);
    until("it arrives", || journal.all() == [KEY]).await;
    refuses.store(true, Ordering::Relaxed);
    session.technician.send(Kind::End, b"").await;
    assert_eq!(session.agent.ended().await, EndReason::TechnicianFinished);
    let lifted = InputEvent::Key {
        scancode: 0x1e,
        extended: false,
        down: false,
    };
    real_pause(Duration::from_millis(600)).await;
    assert_eq!(journal.all(), [KEY, lifted], "it was in vain");

    // The next one starts with what is so then.
    let Session { server, agent, .. } = session;
    let mut session = Session::with(server, agent, true).await;
    assert!(next_about_input(&mut session.media).await);
    session.technician.send(Kind::End, b"").await;
    assert_eq!(session.agent.ended().await, EndReason::TechnicianFinished);
    let tries = journal.all().len();
    // Nobody has control any more.
    refuses.store(false, Ordering::Relaxed);
    until("it is lifted", || journal.all().len() > tries).await;
    real_pause(Duration::from_millis(600)).await;
    let last = &journal.all()[tries..];
    assert_eq!(last, [lifted]);
    let Session { server, agent, .. } = session;
    let mut session = Session::with(server, agent, true).await;
    assert!(!next_about_input(&mut session.media).await);
}

/// With what the product uses to remember them.
#[tokio::test(start_paused = true)]
async fn every_ending_lifts_what_is_down_and_only_once() {
    let _frozen = freeze();
    let click = |down| InputEvent::MouseButton { button: 0, down };
    let lifted = InputEvent::Key {
        scancode: 0x1e,
        extended: false,
        down: false,
    };
    for reason in [
        EndReason::ClientFinished,
        EndReason::TechnicianFinished,
        EndReason::ConnectionLost,
        EndReason::Security,
        EndReason::ScreenUnavailable,
    ] {
        let server = RealServer::start().await;
        let sink = Moody::default();
        let journal = sink.journal.clone();
        let tracked = TrackedInput::new(sink);
        let agent = Agent::using(server.address(), journal.clone(), tracked);
        let session = Session::with(server, agent, true).await;
        for event in [KEY, click(true)] {
            session.media.send("input", &event);
        }
        until("they arrive", || journal.all().len() == 2).await;
        let Session {
            mut agent,
            mut media,
            ..
        } = session;
        match reason {
            EndReason::ClientFinished => agent.ask(AgentCommand::Finish).await,
            EndReason::TechnicianFinished => {
                media.send("control", &ControlMessage::End { reason });
            }
            EndReason::ConnectionLost => media = Media::new().await,
            EndReason::Security => media.send_raw("input", b"{}"),
            _ => agent.screen.broken.store(true, Ordering::Relaxed),
        }
        let all = [KEY, click(true), click(false), lifted];
        until("they are lifted", || journal.all().len() >= all.len()).await;
        advance(1).await;
        assert_eq!(agent.ended().await, reason);
        drop(agent);
        real_pause(Duration::from_millis(50)).await;
        assert_eq!(journal.all(), all, "{reason:?}");
        drop(media);
    }
}

// --- A mouse and a keyboard that fail ----------------------------------------

/// An agent whose keyboard does not return from any call until the door opens.
fn stuck_behind(door: &Arc<AtomicBool>, server: &RealServer) -> Agent {
    let door = door.clone();
    Agent::reacting(server.address(), Scene::Works, LOOPBACK, move |_| {
        while !door.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(1));
        }
    })
}

#[tokio::test(start_paused = true)]
async fn an_input_that_panics_ends_with_its_reason() {
    let _frozen = freeze();
    let mut server = RealServer::start().await;
    // With `ReleaseAll` too.
    let mut agent = Agent::reacting(server.address(), Scene::Works, LOOPBACK, |_| {
        panic!("on purpose");
    });
    for time in 1..=2 {
        let mut session = Session::with(server, agent, true).await;
        session.media.send("input", &KEY);
        assert_eq!(session.media.farewell().await, EndReason::InputUnavailable);
        let journal = session.agent.journal.clone();
        until("released", || journal.all().len() == 2 * time).await;
        advance(1).await;
        assert_eq!(session.agent.ended().await, EndReason::InputUnavailable);
        let expected = [KEY, InputEvent::ReleaseAll].repeat(time);
        assert_eq!(session.agent.journal.all(), expected);
        Session { server, agent, .. } = session;
    }
}

#[tokio::test(start_paused = true)]
async fn an_input_that_hangs_ends_with_its_reason() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let door = Arc::new(AtomicBool::new(false));
    let agent = stuck_behind(&door, &server);
    let journal = agent.journal.clone();
    let mut session = Session::with(server, agent, true).await;
    for event in [KEY, MOVE, KEY] {
        session.media.send("input", &event);
    }
    until("the key arrives", || journal.all() == [KEY]).await;
    session.agent.silent().await;
    advance(2).await;
    session.agent.silent().await;
    advance(1).await;
    assert_eq!(session.media.told().await, EndReason::InputUnavailable);
    assert_eq!(session.agent.ended().await, EndReason::InputUnavailable);
    assert_eq!(journal.all(), [KEY], "it is still stuck");

    // Then nobody can take control...
    let (mut server, mut agent) = (session.server, session.agent);
    let code = agent.new_code().await;
    let mut technician = Technician::join(&server, ANA, &code).await;
    technician.send(Kind::Offer, b"an offer").await;
    let request = agent.request().await;
    agent.accept(request, true).await;
    assert_eq!(agent.ended().await, EndReason::InputUnavailable);
    let (kind, reason) = technician.open().await.unwrap();
    assert_eq!(kind, Kind::End);
    assert_eq!(decode_channel(&reason), Ok(EndReason::InputUnavailable));
    assert_eq!(agent.screen.runs(), 1);

    // ...but the screen can still be shown.
    let mut session = Session::with(server, agent, false).await;
    session.media.still_sees().await;
    session.agent.ask(AgentCommand::Finish).await;
    assert_eq!(session.media.told().await, EndReason::ClientFinished);
    assert_eq!(session.agent.ended().await, EndReason::ClientFinished);

    // What was waiting is lost, and everything works again.
    door.store(true, Ordering::Relaxed);
    let released = [KEY, InputEvent::ReleaseAll];
    until("released", || journal.all() == released).await;
    (server, agent) = (session.server, session.agent);
    let session = Session::with(server, agent, true).await;
    session.media.send("input", &KEY);
    until("the key arrives", || {
        journal.all() == [KEY, InputEvent::ReleaseAll, KEY]
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn too_much_input_waiting_ends_with_its_reason() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let door = Arc::new(AtomicBool::new(false));
    let agent = stuck_behind(&door, &server);
    let mut session = Session::with(server, agent, true).await;
    // At once they would be too many for the connection.
    for _ in 0..3 {
        for _ in 0..100 {
            session.media.send("input", &KEY);
        }
        real_pause(Duration::from_millis(50)).await;
    }
    assert_eq!(session.media.farewell().await, EndReason::InputUnavailable);
    door.store(true, Ordering::Relaxed);
    let journal = session.agent.journal.clone();
    until("released", || journal.all().len() > 1).await;
    advance(1).await;
    assert_eq!(session.agent.ended().await, EndReason::InputUnavailable);
    assert_eq!(journal.all(), [KEY, InputEvent::ReleaseAll]);
}

/// The app may close the process as soon as it hears that it ended.
#[tokio::test(start_paused = true)]
async fn the_end_waits_until_nothing_is_down() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let released = Arc::new(AtomicBool::new(false));
    let done = released.clone();
    let agent = Agent::reacting(server.address(), Scene::Works, LOOPBACK, move |event| {
        if *event == InputEvent::ReleaseAll {
            thread::sleep(Duration::from_millis(300));
            done.store(true, Ordering::Relaxed);
        }
    });
    let mut session = Session::with(server, agent, true).await;
    session.technician.send(Kind::End, b"").await;
    assert_eq!(session.agent.ended().await, EndReason::TechnicianFinished);
    assert!(released.load(Ordering::Relaxed));
}

// --- Endings -----------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn finish_tells_the_technician() {
    let _frozen = freeze();
    let mut session = Session::start(true).await;
    session.media.still_sees().await;
    session.agent.ask(AgentCommand::Finish).await;
    assert_eq!(session.media.farewell().await, EndReason::ClientFinished);
    // The connection is still open, for that message to arrive. But nothing is
    // pressed any more, nobody captures the screen, and the last images were
    // already on their way.
    let journal = session.agent.journal.clone();
    until("released", || journal.all() == [InputEvent::ReleaseAll]).await;
    let screen = session.agent.screen.clone();
    until("the capture stops", || {
        screen.ended.load(Ordering::Relaxed) == 1
    })
    .await;
    session.agent.silent().await;
    session.media.saw_anything();
    session.agent.silent().await;
    assert!(!session.media.saw_anything(), "still showing the screen");
    advance(1).await;
    assert_eq!(session.agent.ended().await, EndReason::ClientFinished);
    assert_eq!(session.agent.journal.all(), [InputEvent::ReleaseAll]);
    let left = session.technician.wire.recv::<FromServer>().await;
    assert_eq!(left, FromServer::PeerLeft);
    // And everything starts again.
    session.agent.new_code().await;
}

/// The screen may be waiting for a change when everything ends, with the
/// connection still open for the goodbye.
#[tokio::test(start_paused = true)]
async fn nothing_captured_after_the_end_reaches_the_technician() {
    let _frozen = freeze();
    for reason in [
        EndReason::ClientFinished,
        EndReason::TechnicianFinished,
        EndReason::ScreenUnavailable,
    ] {
        let server = RealServer::start().await;
        let agent = Agent::with(server.address(), Scene::ChangesLate, LOOPBACK);
        let mut session = Session::with(server, agent, true).await;
        let screen = session.agent.screen.clone();
        until("it waits for a change", || {
            screen.waiting.load(Ordering::Relaxed)
        })
        .await;
        match reason {
            EndReason::ClientFinished => session.agent.ask(AgentCommand::Finish).await,
            EndReason::TechnicianFinished => {
                session
                    .media
                    .send("control", &ControlMessage::End { reason });
            }
            _ => {
                screen.broken.store(true, Ordering::Relaxed);
                screen.changed.store(true, Ordering::Relaxed);
            }
        }
        // Whoever finishes does not need to be told.
        if reason != EndReason::TechnicianFinished {
            assert_eq!(session.media.farewell().await, reason);
        }
        let journal = session.agent.journal.clone();
        until("released", || journal.all() == [InputEvent::ReleaseAll]).await;
        real_pause(Duration::from_millis(50)).await;
        while session.media.saw_anything() {}
        screen.changed.store(true, Ordering::Relaxed);
        until("the capture stops", || {
            screen.ended.load(Ordering::Relaxed) == 1
        })
        .await;
        real_pause(Duration::from_millis(200)).await;
        assert!(!session.media.saw_anything(), "{reason:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn finish_works_before_the_technician_connects() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let mut agent = Agent::start(server.address());
    let code = agent.new_code().await;
    let mut technician = Technician::join(&server, ANA, &code).await;
    let media = Media::new().await;
    technician.send(Kind::Offer, media.offer.as_bytes()).await;
    let request = agent.request().await;
    agent.accept(request, true).await;
    technician.answer().await;
    agent.ask(AgentCommand::Finish).await;
    assert_eq!(agent.ended().await, EndReason::ClientFinished);
    // There is no other way to tell it yet.
    let (kind, reason) = technician.open().await.unwrap();
    assert_eq!(kind, Kind::End);
    assert_eq!(decode_channel(&reason), Ok(EndReason::ClientFinished));
}

#[tokio::test(start_paused = true)]
async fn a_technician_that_vanishes_ends_with_connection_lost() {
    let _frozen = freeze();
    let mut session = Session::start(true).await;
    session.media.send("input", &KEY);
    let journal = session.agent.journal.clone();
    until("the key arrives", || journal.all() == [KEY]).await;
    drop(session.media);
    assert_eq!(session.agent.ended().await, EndReason::ConnectionLost);
    assert_eq!(journal.all(), [KEY, InputEvent::ReleaseAll]);
}

/// The source hears first that the connection is over, and returns.
#[tokio::test(start_paused = true)]
async fn a_lost_connection_is_not_blamed_on_the_screen() {
    let _frozen = freeze();
    let mut sessions = Vec::new();
    for _ in 0..6 {
        let mut session = Session::start(true).await;
        session.media = Media::new().await;
        sessions.push(session);
    }
    hold_until_the_screens_end(&sessions);
    for mut session in sessions {
        assert_eq!(session.agent.ended().await, EndReason::ConnectionLost);
    }
}

/// Somebody may have seen the screen.
#[tokio::test(start_paused = true)]
async fn the_person_hears_of_a_connection_however_short() {
    let _frozen = freeze();
    let mut sessions = Vec::new();
    let mut answers = Vec::new();
    for _ in 0..6 {
        let server = RealServer::start().await;
        let agent = Agent::with(server.address(), Scene::FailsLater, LOOPBACK);
        let (session, answer) = Session::accepted(server, agent, true).await;
        sessions.push(session);
        answers.push(answer);
    }
    // In some of them the server has just spoken, so it is the turn of the
    // screen, which fails before it says anything.
    for session in &mut sessions[..3] {
        session.agent.screen.broken.store(true, Ordering::Relaxed);
        session.technician.wire.send(&ToServer::Leave).await;
        session.agent.silent().await;
    }
    for (session, answer) in sessions.iter_mut().zip(&answers) {
        session.media.connect(answer);
    }
    hold_until_the_screens_end(&sessions);
    for session in &mut sessions {
        let event = session.agent.event().await;
        assert!(matches!(event, AgentEvent::Started { .. }), "{event:?}");
        let told = session.media.farewell().await;
        assert_eq!(told, EndReason::ScreenUnavailable);
    }
    advance(1).await;
    for session in &mut sessions {
        let reason = session.agent.ended().await;
        assert_eq!(reason, EndReason::ScreenUnavailable);
    }
}

#[tokio::test(start_paused = true)]
async fn a_screen_that_fails_ends_with_its_reason() {
    let _frozen = freeze();
    for scene in [Scene::FailsLater, Scene::StopsByItself, Scene::Panics] {
        let server = RealServer::start().await;
        let agent = Agent::with(server.address(), scene, LOOPBACK);
        let mut session = Session::with(server, agent, true).await;
        let told = session.told().await;
        assert_eq!(told, EndReason::ScreenUnavailable, "{scene:?}");
        let reason = session.agent.ended().await;
        assert_eq!(reason, EndReason::ScreenUnavailable, "{scene:?}");
        assert_eq!(session.agent.journal.all(), [InputEvent::ReleaseAll]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_screen_that_does_not_start_ends_with_its_reason() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let mut agent = Agent::with(server.address(), Scene::FailsAtStart, LOOPBACK);
    let code = agent.new_code().await;
    let mut technician = Technician::join(&server, ANA, &code).await;
    let media = Media::new().await;
    technician.send(Kind::Offer, media.offer.as_bytes()).await;
    let request = agent.request().await;
    agent.accept(request, true).await;
    assert_eq!(agent.ended().await, EndReason::ScreenUnavailable);
    technician.answer().await;
    let (kind, reason) = technician.open().await.unwrap();
    assert_eq!(kind, Kind::End);
    assert_eq!(decode_channel(&reason), Ok(EndReason::ScreenUnavailable));
}

/// What the source says reaches the technician, and the other way round.
#[tokio::test(start_paused = true)]
async fn the_screen_and_the_technician_hear_each_other() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let agent = Agent::with(server.address(), Scene::LosesAFrame, LOOPBACK);
    let mut session = Session::with(server, agent, true).await;
    let protected = ControlMessage::ScreenProtected(true);
    while session.media.control_message().await != protected {}
    // After the lost one nothing can be decoded, until the technician asks.
    loop {
        let frame = session.media.frame().await;
        if frame.index > 10 && frame.decodable {
            break;
        }
    }
    let screen = session.agent.screen.clone();
    until("an estimate of the network arrives", || {
        screen.bandwidth.load(Ordering::Relaxed) > 0
    })
    .await;
}

/// Otherwise the technician would see a wrong cursor, or a black image without
/// knowing why, until the next change.
#[tokio::test(start_paused = true)]
async fn how_the_screen_stays_is_never_lost() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    // Much slower than what the screen has to say.
    let net = TestNet {
        rate_bps: Some(10_000_000),
        ..LOOPBACK
    };
    let agent = Agent::with(server.address(), Scene::ChangesTheCursor, net);
    let mut session = Session::with(server, agent, true).await;
    let screen = session.agent.screen.clone();
    until("calm", || screen.calm.load(Ordering::Relaxed)).await;
    let is_last = |message: &ControlMessage| match message {
        ControlMessage::CursorShape { slot, .. } => *slot == LAST_SHAPE,
        _ => false,
    };
    // There was no room for the last shape. The session tries again later, and
    // not all the time: its clock has not moved, so nothing else comes.
    let mut told = session.media.told_so_far();
    while !told.is_empty() {
        assert!(!told.iter().any(is_last), "there was always room");
        within(real_pause(Duration::from_millis(500))).await;
        told = session.media.told_so_far();
    }
    advance(1).await;
    while !is_last(&session.media.control_message().await) {}
    let protected = ControlMessage::ScreenProtected(false);
    while session.media.control_message().await != protected {}
    session.media.still_sees().await;
}

/// Whether the connection goes through a relay, which only the session knows.
#[tokio::test]
async fn the_screen_knows_of_the_relay() {
    set_alarm();
    let relay = relay_server::Relay::start().await;
    let server = FakeServer::start().await;
    for relayed in [false, true] {
        let ice = if relayed { vec![relay.ice()] } else { vec![] };
        let net = TestNet {
            relay_only: relayed,
            ..LOOPBACK
        };
        let (_agent, _wire, _channel, mut media) = session_through(&server, ice, net).await;
        let told = loop {
            if let ControlMessage::Stats { relayed, .. } = media.control_message().await {
                break relayed;
            }
        };
        assert_eq!(told, relayed);
    }
}

#[tokio::test(start_paused = true)]
async fn a_screen_that_hangs_does_not_keep_the_session_open() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let agent = Agent::with(server.address(), Scene::Hangs, LOOPBACK);
    let mut session = Session::with(server, agent, true).await;
    session.agent.ask(AgentCommand::Finish).await;
    session.media.told().await;
    session.media.closed().await;
    session.agent.silent().await;
    advance(1).await;
    assert_eq!(session.agent.ended().await, EndReason::ClientFinished);
    assert_eq!(session.agent.screen.ended.load(Ordering::Relaxed), 0);
}

#[tokio::test(start_paused = true)]
async fn an_app_that_goes_away_finishes_the_session() {
    let _frozen = freeze();
    for drop_events in [false, true] {
        let mut session = Session::start(true).await;
        if drop_events {
            drop(session.agent.events);
        } else {
            drop(session.agent.commands);
        }
        assert_eq!(session.media.told().await, EndReason::ClientFinished);
        let journal = session.agent.journal.clone();
        until("released", || journal.all() == [InputEvent::ReleaseAll]).await;
        session.media.closed().await;
    }
}

/// As when the app closes in the middle of a session.
#[tokio::test(start_paused = true)]
async fn keys_are_released_when_the_task_is_dropped() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let agent = {
        let _inside = runtime.enter();
        Agent::start(server.address())
    };
    let mut session = Session::with(server, agent, true).await;
    session.media.send("input", &KEY);
    let journal = session.agent.journal.clone();
    until("the key arrives", || journal.all() == [KEY]).await;
    runtime.shutdown_background();
    until("released", || {
        journal.all() == [KEY, InputEvent::ReleaseAll]
    })
    .await;
    session.media.closed().await;
}
