//! The connection to the technician is lost: only that technician comes back,
//! only within 30 s, and only with what the person had already allowed.

mod common;
#[allow(dead_code)]
#[path = "../../transport/tests/common/relay_server.rs"]
mod relay_server;

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::*;
use nx_agent::*;
use nx_media::MediaError;
use nx_protocol::*;
use nx_transport::TestNet;
use nx_trust::Kind;
use webrtc::Seen;

const KEY: InputEvent = InputEvent::Key {
    scancode: 0x1e,
    extended: false,
    down: true,
};

#[tokio::test(start_paused = true)]
async fn reconnects_within_30_s_without_new_consent() {
    let _frozen = freeze();
    for control in [true, false] {
        let mut session = Session::start(control).await;
        session.cut().await;
        advance(29).await;
        let answer = session.offer_again().await;
        assert_eq!(answer.permissions.control, control);
        session.media.connect(&answer.sdp);
        // Nobody is asked anything.
        let started = AgentEvent::Started {
            technician: "Ana".into(),
            permissions: Permissions {
                view: true,
                control,
            },
        };
        assert_eq!(session.agent.event().await, started);
        // Whoever has just connected knows nothing, and gets everything anew.
        let (mut open, mut first) = (0, None);
        while open < 3 || first.is_none() {
            match session.media.next().await.expect("connected") {
                Seen::Open => open += 1,
                Seen::Frame(frame) => _ = first.get_or_insert(frame.keyframe),
                _ => {}
            }
        }
        assert_eq!(first, Some(true));
        session.media.still_sees().await;
        let screen = &session.agent.screen;
        assert_eq!(screen.runs(), 2);
        assert_eq!(screen.ended.load(Ordering::Relaxed), 1);
        // The 30 s are over, and that means nothing any more.
        advance(2).await;
        session.media.still_sees().await;
        session.media.send("input", &KEY);
        if control {
            let journal = session.agent.journal.clone();
            until("the key arrives", || journal.all().last() == Some(&KEY)).await;
        }
        session.agent.silent().await;
    }
}

/// What the first connection was told is told again.
#[tokio::test(start_paused = true)]
async fn whoever_comes_back_hears_how_everything_is() {
    let _frozen = freeze();
    let mut session = Session::start(true).await;
    session.cut().await;
    session.come_back().await;
    let (mut protected, mut input) = (false, false);
    while !(protected && input) {
        match session.media.control_message().await {
            ControlMessage::ScreenProtected(true) => protected = true,
            ControlMessage::InputRefused { .. } => input = true,
            _ => {}
        }
    }
}

#[tokio::test(start_paused = true)]
async fn ends_after_30_s() {
    let _frozen = freeze();
    let mut session = Session::start(true).await;
    session.cut().await;
    advance(20).await;
    session.agent.silent().await;
    // An offer that does not get to connect does not give more time.
    session.offer_again().await;
    advance(9).await;
    session.agent.silent().await;
    advance(1).await;
    assert_eq!(session.agent.ended().await, EndReason::ConnectionLost);
    let left = session.technician.wire.recv::<FromServer>().await;
    assert_eq!(left, FromServer::PeerLeft);
    assert_eq!(session.agent.screen.runs(), 1);
    session.agent.new_code().await;
}

/// Neither the one that began the session nor one of after the cut.
#[tokio::test(start_paused = true)]
async fn old_offer_cannot_resume() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    for again in [false, true] {
        let (session, mut offer) = session_and_offer(&server, vec![], LOOPBACK).await;
        let (mut agent, mut wire, mut channel, media) = session;
        drop(media);
        assert_eq!(agent.event().await, AgentEvent::Reconnecting);
        if again {
            let media = Media::new().await;
            offer = channel.seal(Kind::Offer, media.offer.as_bytes()).unwrap();
            wire.relay_to_agent(&offer).await;
            channel.open(&wire.relayed_by_agent().await).unwrap();
        }
        wire.relay_to_agent(&offer).await;
        assert_eq!(agent.ended().await, EndReason::Security);
        wire.left_by_agent().await;
        assert_eq!(agent.screen.runs(), 1);
    }
}

/// Authentic or not, nothing else is good meanwhile.
#[tokio::test(start_paused = true)]
async fn only_an_offer_or_the_end_is_heard_meanwhile() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let [lost, other] = [EndReason::ConnectionLost, EndReason::Security].map(|r| encode(&r));
    for (kind, body, reason) in [
        (Some(Kind::End), &b""[..], EndReason::TechnicianFinished),
        (Some(Kind::End), &*lost, EndReason::ConnectionLost),
        // The rest is not for the technician to say.
        (Some(Kind::End), &*other, EndReason::TechnicianFinished),
        (Some(Kind::Answer), b"", EndReason::Security),
        (Some(Kind::Rejected), b"", EndReason::Security),
        (Some(Kind::Offer), b"not an offer", EndReason::Security),
        (Some(Kind::Offer), b"\xff", EndReason::Security),
        (None, b"garbage", EndReason::Security),
    ] {
        let (mut agent, mut wire, mut channel, media) = session_with_fake(&server).await;
        // Its own offer makes it begin again, sooner than its silence.
        let again = Media::new().await;
        let offer = channel.seal(Kind::Offer, again.offer.as_bytes()).unwrap();
        wire.relay_to_agent(&offer).await;
        assert_eq!(agent.event().await, AgentEvent::Reconnecting);
        channel.open(&wire.relayed_by_agent().await).unwrap();
        drop(media);
        let message = match kind {
            Some(kind) => channel.seal(kind, body).unwrap(),
            None => body.to_vec(),
        };
        wire.relay_to_agent(&message).await;
        assert_eq!(agent.ended().await, reason, "{kind:?}");
        wire.left_by_agent().await;
    }
}

#[tokio::test(start_paused = true)]
async fn cannot_resume_after_finish() {
    let _frozen = freeze();
    // With a connection, and while there is none.
    for connected in [true, false] {
        let mut session = Session::start(true).await;
        if !connected {
            session.cut().await;
        }
        session.agent.ask(AgentCommand::Finish).await;
        if connected {
            session.told().await;
        } else {
            let (kind, reason) = session.technician.open().await.unwrap();
            assert_eq!(kind, Kind::End);
            assert_eq!(decode_channel(&reason), Ok(EndReason::ClientFinished));
        }
        assert_eq!(session.agent.ended().await, EndReason::ClientFinished);
        let offer = Media::new().await.offer;
        session.technician.send(Kind::Offer, offer.as_bytes()).await;
        session.agent.silent().await;
        assert_eq!(session.agent.screen.runs(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn keys_are_released_on_disconnect() {
    let _frozen = freeze();
    let mut session = Session::start(true).await;
    let journal = session.agent.journal.clone();
    session.media.send("input", &KEY);
    until("the key arrives", || journal.all() == [KEY]).await;
    session.media = Media::new().await;
    assert_eq!(session.agent.event().await, AgentEvent::Reconnecting);
    // By the time that the person hears of it, and the capture is over too.
    assert_eq!(journal.all(), [KEY, InputEvent::ReleaseAll]);
    let ended = session.agent.screen.ended.load(Ordering::Relaxed);
    assert_eq!(ended, 1);
    // And there is nothing else to lift at the end.
    session.agent.ask(AgentCommand::Finish).await;
    assert_eq!(session.agent.ended().await, EndReason::ClientFinished);
    assert_eq!(journal.all(), [KEY, InputEvent::ReleaseAll]);
}

/// The technician noticed it first, or its own connection failed.
#[tokio::test(start_paused = true)]
async fn an_offer_while_connected_begins_again() {
    let _frozen = freeze();
    let mut session = Session::start(true).await;
    let mut old = std::mem::replace(&mut session.media, Media::new().await);
    let offer = session.media.offer.clone();
    session.technician.send(Kind::Offer, offer.as_bytes()).await;
    assert_eq!(session.agent.event().await, AgentEvent::Reconnecting);
    old.closed().await;
    let answer = session.technician.answer().await;
    session.media.connect(&answer.sdp);
    let started = session.agent.event().await;
    assert!(matches!(started, AgentEvent::Started { .. }), "{started:?}");
    session.media.still_sees().await;
}

#[tokio::test(start_paused = true)]
async fn only_the_latest_offer_counts() {
    let _frozen = freeze();
    let mut session = Session::start(true).await;
    session.cut().await;
    let old = session.offer_again().await;
    let mut late = std::mem::replace(&mut session.media, Media::new().await);
    let new = session.offer_again().await;
    // Each answer says which one it is for.
    assert_eq!((old.offer, new.offer), (2, 3));
    late.connect(&old.sdp);
    session.agent.silent().await;
    assert!(!late.saw_anything());
    session.media.connect(&new.sdp);
    let started = session.agent.event().await;
    assert!(matches!(started, AgentEvent::Started { .. }), "{started:?}");
    session.media.still_sees().await;
    assert!(!late.saw_anything());
}

/// There is no way for the technician to come back.
#[tokio::test(start_paused = true)]
async fn a_cut_without_the_server_ends_at_once() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, _channel, media) = session_with_fake(&server).await;
    wire.send(&FromServer::PeerLeft).await;
    wire.left_by_agent().await;
    agent.silent().await;
    drop(media);
    assert_eq!(agent.ended().await, EndReason::ConnectionLost);
}

/// The cut may have taken both, and the connection to the server says nothing.
#[tokio::test(start_paused = true)]
async fn a_line_that_died_with_the_connection_comes_back_too() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, dead, mut channel, media) = session_with_fake(&server).await;
    drop(media);
    assert_eq!(agent.event().await, AgentEvent::Reconnecting);
    server.nobody_comes().await;
    // Its question has no answer, as nobody attends to that one any more.
    advance(3).await;
    server.nobody_comes().await;
    advance(1).await;
    let mut wire = server.resume("4821", "first", "second").await;
    drop(dead);
    let mut media = Media::new().await;
    let offer = channel.seal(Kind::Offer, media.offer.as_bytes()).unwrap();
    wire.relay_to_agent(&offer).await;
    let (_, answer) = channel.open(&wire.relayed_by_agent().await).unwrap();
    media.connect(&decode_signal::<Answer>(&answer).unwrap().sdp);
    assert!(matches!(agent.event().await, AgentEvent::Started { .. }));
}

/// Closing the old connection may take a while, and the 30 s are running.
#[tokio::test(start_paused = true)]
async fn the_line_is_checked_as_soon_as_there_is_a_cut() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let agent = Agent::with(server.address(), Scene::Hangs, LOOPBACK);
    let (session, _) = session_of(agent, &server, vec![]).await;
    let (mut agent, mut wire, _channel, media) = session;
    drop(media);
    wire.asked().await;
    // The screen has not stopped yet, so the person has not heard of the cut.
    agent.silent().await;
    advance(1).await;
    assert_eq!(agent.event().await, AgentEvent::Reconnecting);
}

/// Neither the one that another offer replaced nor the last one.
#[tokio::test]
async fn no_attempt_to_come_back_outlives_the_session() {
    set_alarm();
    let relay = relay_server::Relay::start().await;
    let server = FakeServer::start().await;
    let net = TestNet {
        relay_only: true,
        ..LOOPBACK
    };
    let session = session_through(&server, vec![relay.ice()], net).await;
    let (mut agent, mut wire, mut channel, _media) = session;
    for _ in 0..2 {
        let media = Media::new().await;
        let offer = channel.seal(Kind::Offer, media.offer.as_bytes()).unwrap();
        wire.relay_to_agent(&offer).await;
        channel.open(&wire.relayed_by_agent().await).unwrap();
    }
    assert!(relay.allocations().await > 0);
    assert_eq!(agent.event().await, AgentEvent::Reconnecting);
    agent.ask(AgentCommand::Finish).await;
    assert_eq!(agent.ended().await, EndReason::ClientFinished);
    assert_eq!(relay.allocations().await, 0, "a relay was not released");
}

/// Twice is not a limit.
#[tokio::test(start_paused = true)]
async fn each_cut_has_its_own_30_s() {
    let _frozen = freeze();
    let mut session = Session::start(true).await;
    for _ in 0..2 {
        // The technician notices first, so that it takes less.
        let offer = std::mem::replace(&mut session.media, Media::new().await);
        drop(offer);
        let answer = {
            let offer = session.media.offer.clone();
            session.technician.send(Kind::Offer, offer.as_bytes()).await;
            assert_eq!(session.agent.event().await, AgentEvent::Reconnecting);
            session.technician.answer().await
        };
        advance(20).await;
        session.media.connect(&answer.sdp);
        let started = session.agent.event().await;
        assert!(matches!(started, AgentEvent::Started { .. }), "{started:?}");
        session.media.wait_open().await;
    }
    session.media.still_sees().await;
}

/// A screen that begins again with another size, as when its resolution changes,
/// and by software, as when the graphics card cannot encode that one.
struct Resizing;

impl VideoSource for Resizing {
    fn run(&self, link: &VideoLink) -> Result<(), MediaError> {
        let mut index = 0;
        while link.wait_ready() {
            let begins = index == 0 || index == 20;
            let bytes = if index < 20 { 2_000 } else { 9_000 };
            let keyframe = link.take_keyframe_request() || begins;
            link.send(webrtc::frame(index, keyframe, bytes));
            if index % 20 == 10 {
                link.tell(ControlMessage::Stats {
                    fps: 60,
                    hardware: index < 20,
                    relayed: false,
                });
            }
            index += 1;
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

/// `another_size_needs_another_encoder` checks the rest, without a connection.
#[tokio::test(start_paused = true)]
async fn resolution_change_keeps_session() {
    let _frozen = freeze();
    let server = RealServer::start().await;
    let agent = Agent::showing(server.address(), Resizing, LOOPBACK, |_| {});
    let mut session = Session::with(server, agent, true).await;
    let mut frame = session.media.frame().await;
    while frame.annex_b.len() < 9_000 {
        frame = session.media.frame().await;
    }
    assert!(frame.keyframe);
    let by_software =
        |message| matches!(message, ControlMessage::Stats { hardware, .. } if !hardware);
    while !by_software(session.media.control_message().await) {}
    session.media.still_sees().await;
    session.agent.silent().await;
}

#[tokio::test(start_paused = true)]
async fn client_exit_notifies_technician() {
    let _frozen = freeze();
    let mut session = Session::start(true).await;
    session.media.still_sees().await;
    let since = Instant::now();
    session.agent.ask(AgentCommand::Finish).await;
    assert_eq!(session.media.farewell().await, EndReason::ClientFinished);
    assert!(since.elapsed() < Duration::from_secs(1));
}
