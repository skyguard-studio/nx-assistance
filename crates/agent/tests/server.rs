//! A server that fails or attacks, played by the test.

mod common;

use std::sync::Arc;

use common::*;
use nx_agent::*;
use nx_protocol::*;
use nx_trust::{Handshake, Kind, Role, TrustError};
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use tokio::io::AsyncReadExt;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::PrivatePkcs8KeyDer;
use tokio_tungstenite::tungstenite::Message;

/// An agent that shows a code of this server, the server's end of its
/// connection, and the code.
async fn waiting(server: &FakeServer) -> (Agent, Wire, String) {
    let mut agent = Agent::start(server.address());
    agent.ask(AgentCommand::NewCode).await;
    let wire = server.register("4821").await;
    let code = agent.code_shown().await;
    assert!(code.starts_with("4821 "));
    (agent, wire, code)
}

/// Changes one digit of the first DTLS fingerprint.
fn swap_fingerprint(message: &mut [u8]) {
    let marker = b"a=fingerprint:sha-256 ";
    let at = message
        .windows(marker.len())
        .position(|w| w == marker)
        .expect("the body travels in clear")
        + marker.len();
    message[at] = if message[at] == b'0' { b'1' } else { b'0' };
}

/// The person does it so soon that there is no answer yet.
#[tokio::test(start_paused = true)]
async fn finishing_while_the_connection_is_prepared_is_told_too() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, code) = waiting(&server).await;
    let mut channel = wire.shake(&code).await;
    let media = Media::new().await;
    let offer = channel.seal(Kind::Offer, media.offer.as_bytes()).unwrap();
    wire.relay_to_agent(&offer).await;
    let request = agent.request().await;
    agent.accept(request, true).await;
    agent.ask(AgentCommand::Finish).await;
    assert_eq!(agent.ended().await, EndReason::ClientFinished);
    let (kind, reason) = channel.open(&wire.relayed_by_agent().await).unwrap();
    assert_eq!(kind, Kind::End);
    assert_eq!(decode_channel(&reason), Ok(EndReason::ClientFinished));
    wire.left_by_agent().await;
}

/// The attempt failed: whoever was trying is told, and nobody else.
async fn assert_failed_attempt(agent: &mut Agent, wire: &mut Wire) {
    assert_eq!(wire.relayed_by_agent().await, b"");
    agent.silent().await;
    assert_eq!(agent.screen.runs(), 0);
}

// --- Altered messages --------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn server_swapping_sdp_ends_with_security() {
    let _frozen = freeze();
    let server = FakeServer::start().await;

    // In the offer: it is one attempt less, and the person sees nothing.
    let (mut agent, mut wire, code) = waiting(&server).await;
    let mut media = Media::new().await;
    for last in [false, false, true] {
        let mut channel = wire.shake(&code).await;
        let mut offer = channel.seal(Kind::Offer, media.offer.as_bytes()).unwrap();
        swap_fingerprint(&mut offer);
        wire.relay_to_agent(&offer).await;
        assert_eq!(wire.relayed_by_agent().await, b"");
        if !last {
            agent.silent().await;
        }
    }
    assert_eq!(agent.event().await, AgentEvent::CodeInvalidated);
    wire.left_by_agent().await;
    assert_eq!(agent.screen.runs(), 0);

    // In the answer: the technician refuses it, and no media ever flows.
    let (mut agent, mut wire, code) = waiting(&server).await;
    let mut channel = wire.shake(&code).await;
    let offer = channel.seal(Kind::Offer, media.offer.as_bytes()).unwrap();
    wire.relay_to_agent(&offer).await;
    let request = agent.request().await;
    agent.accept(request, true).await;
    let mut answer = wire.relayed_by_agent().await;
    // The server can read it: 9 bytes, the body, and 32 more.
    let read: Answer = decode_signal(&answer[9..answer.len() - 32]).unwrap();
    swap_fingerprint(&mut answer);
    assert_eq!(channel.open(&answer), Err(TrustError::InvalidMessage));
    wire.send(&FromServer::PeerLeft).await;
    agent.silent().await;
    // So the server takes the place of the technician, with its own key.
    let mut server_itself = Media::impostor(&media.offer).await;
    server_itself.connect(&read.sdp);
    assert_eq!(agent.ended().await, EndReason::Security);
    assert!(!server_itself.saw_anything(), "it saw the screen");
    assert!(!media.saw_anything(), "it had refused the answer");

    // Anything after a valid offer: while the person decides...
    let altered = |message: &[u8]| {
        let mut altered = message.to_vec();
        *altered.last_mut().unwrap() ^= 1;
        altered
    };
    let (mut agent, mut wire, code) = waiting(&server).await;
    let mut channel = wire.shake(&code).await;
    let offer = channel.seal(Kind::Offer, media.offer.as_bytes()).unwrap();
    wire.relay_to_agent(&offer).await;
    let request = agent.request().await;
    let end = channel.seal(Kind::End, b"").unwrap();
    wire.relay_to_agent(&altered(&end)).await;
    assert_eq!(agent.ended().await, EndReason::Security);
    wire.left_by_agent().await;
    agent.accept(request, true).await;
    agent.silent().await;
    assert_eq!(agent.screen.runs(), 0);

    // ...and during the session.
    let (mut agent, mut wire, mut channel, mut media) = session_with_fake(&server).await;
    let end = channel.seal(Kind::End, b"").unwrap();
    wire.relay_to_agent(&altered(&end)).await;
    assert_eq!(agent.ended().await, EndReason::Security);
    assert_eq!(agent.journal.all(), [InputEvent::ReleaseAll]);
    media.closed().await;
}

#[tokio::test(start_paused = true)]
async fn repeated_or_unexpected_messages_after_the_offer_end_with_security() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    for unexpected in [None, Some(Kind::Offer), Some(Kind::Answer)] {
        let (mut agent, mut wire, code) = waiting(&server).await;
        let mut channel = wire.shake(&code).await;
        let offer = channel.seal(Kind::Offer, b"an offer").unwrap();
        wire.relay_to_agent(&offer).await;
        agent.request().await;
        let message = match unexpected {
            None => offer,
            Some(kind) => channel.seal(kind, b"another").unwrap(),
        };
        wire.relay_to_agent(&message).await;
        let reason = agent.ended().await;
        assert_eq!(reason, EndReason::Security, "{unexpected:?}");
    }
}

/// The technician connected and then lost it, before this side had connected. It
/// is a cut, and not an attack.
#[tokio::test(start_paused = true)]
async fn an_offer_before_ever_connecting_ends_as_a_cut() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, code) = waiting(&server).await;
    let mut channel = wire.shake(&code).await;
    let media = Media::new().await;
    let offer = channel.seal(Kind::Offer, media.offer.as_bytes()).unwrap();
    wire.relay_to_agent(&offer).await;
    let request = agent.request().await;
    agent.accept(request, true).await;
    channel.open(&wire.relayed_by_agent().await).unwrap();
    let again = channel.seal(Kind::Offer, media.offer.as_bytes()).unwrap();
    wire.relay_to_agent(&again).await;
    assert_eq!(agent.ended().await, EndReason::ConnectionLost);
    wire.left_by_agent().await;
}

#[tokio::test(start_paused = true)]
async fn a_technician_may_change_its_mind() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, code) = waiting(&server).await;
    let mut channel = wire.shake(&code).await;
    for kind in [Kind::Offer, Kind::End] {
        wire.relay_to_agent(&channel.seal(kind, b"").unwrap()).await;
    }
    agent.request().await;
    assert_eq!(agent.ended().await, EndReason::TechnicianFinished);
}

// --- What costs an attempt ---------------------------------------------------

#[tokio::test(start_paused = true)]
async fn every_failure_before_the_offer_costs_one_attempt() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, code) = waiting(&server).await;
    // A message that is not of the handshake.
    wire.peer_joined("Ana").await;
    wire.relayed_by_agent().await;
    wire.relay_to_agent(b"garbage").await;
    assert_failed_attempt(&mut agent, &mut wire).await;
    // What else it says does not count, for good or for bad.
    let (_, message) = Handshake::start(Role::Technician, &parse(&code));
    for _ in 0..5 {
        wire.relay_to_agent(&message).await;
    }
    wire.silent().await;
    agent.silent().await;

    // It knows the code, but does not start with an offer.
    let mut channel = wire.shake(&code).await;
    let end = channel.seal(Kind::End, b"").unwrap();
    wire.relay_to_agent(&end).await;
    assert_failed_attempt(&mut agent, &mut wire).await;

    // It leaves without a word.
    wire.shake(&code).await;
    wire.send(&FromServer::PeerLeft).await;
    assert_eq!(agent.event().await, AgentEvent::CodeInvalidated);
    wire.left_by_agent().await;
}

#[tokio::test(start_paused = true)]
async fn a_silent_technician_costs_one_attempt() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, code) = waiting(&server).await;
    for last in [false, false, true] {
        wire.peer_joined("Ana").await;
        wire.relayed_by_agent().await;
        wire.stay_alive(10).await;
        // The limit is for all of it, not for each message.
        let (_, message) = Handshake::start(Role::Technician, &parse(&code));
        wire.relay_to_agent(&message).await;
        wire.silent().await;
        advance(9).await;
        wire.silent().await;
        advance(1).await;
        assert_eq!(wire.relayed_by_agent().await, b"");
        if !last {
            agent.silent().await;
        }
    }
    assert_eq!(agent.event().await, AgentEvent::CodeInvalidated);
}

/// The server may say that somebody arrived without the other one leaving.
#[tokio::test(start_paused = true)]
async fn each_arrival_is_an_attempt() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, code) = waiting(&server).await;
    let mut old = wire.shake(&code).await;
    let mut new = wire.shake(&code).await;
    // The first one knew the code too, but its turn is over.
    let offer = old.seal(Kind::Offer, b"an offer").unwrap();
    wire.relay_to_agent(&offer).await;
    assert_failed_attempt(&mut agent, &mut wire).await;
    let offer = new.seal(Kind::Offer, b"an offer").unwrap();
    wire.relay_to_agent(&offer).await;
    agent.silent().await;

    let mut third = wire.shake(&code).await;
    let offer = third.seal(Kind::Offer, b"an offer").unwrap();
    wire.relay_to_agent(&offer).await;
    agent.request().await;

    let (mut agent, mut wire, _) = waiting(&server).await;
    for _ in 0..4 {
        wire.peer_joined("Ana").await;
    }
    assert_eq!(agent.event().await, AgentEvent::CodeInvalidated);
    for _ in 0..3 {
        assert_ne!(wire.relayed_by_agent().await, b"");
    }
    wire.left_by_agent().await;
}

/// What a technician sent before leaving may arrive when there is another.
#[tokio::test(start_paused = true)]
async fn two_technicians_never_mix() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, code) = waiting(&server).await;
    let mut old = wire.shake(&code).await;
    wire.send(&FromServer::PeerLeft).await;
    let offer = old.seal(Kind::Offer, b"an offer").unwrap();
    // With nobody there it is ignored.
    wire.relay_to_agent(&offer).await;
    wire.silent().await;
    // With another one, it takes its attempt.
    wire.peer_joined("Beto").await;
    wire.relayed_by_agent().await;
    wire.relay_to_agent(&offer).await;
    assert_failed_attempt(&mut agent, &mut wire).await;
}

#[tokio::test(start_paused = true)]
async fn another_technician_cannot_touch_the_session() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    for says_goodbye in [true, false] {
        let (mut agent, mut wire, _channel, mut media) = session_with_fake(&server).await;
        if says_goodbye {
            wire.send(&FromServer::PeerLeft).await;
        }
        wire.peer_joined("Beto").await;
        wire.relay_to_agent(b"garbage").await;
        // Nobody else can enter with that code, so it does not stay there.
        wire.left_by_agent().await;
        media.still_sees().await;
        agent.silent().await;
    }
}

#[tokio::test(start_paused = true)]
async fn consent_ends_when_the_technician_leaves() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    for replaced in [false, true] {
        let (mut agent, mut wire, code) = waiting(&server).await;
        let mut channel = wire.shake(&code).await;
        let offer = channel.seal(Kind::Offer, b"an offer").unwrap();
        wire.relay_to_agent(&offer).await;
        let request = agent.request().await;
        if replaced {
            wire.peer_joined("Beto").await;
        } else {
            wire.send(&FromServer::PeerLeft).await;
        }
        assert_eq!(agent.ended().await, EndReason::TechnicianFinished);
        agent.accept(request, true).await;
        wire.left_by_agent().await;
        agent.silent().await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_name_is_cleaned() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, code) = waiting(&server).await;
    wire.peer_joined(&format!("\u{202e}Ana\r\n\0 {}", "x".repeat(1_000)))
        .await;
    let from_agent = wire.relayed_by_agent().await;
    let (handshake, message) = Handshake::start(Role::Technician, &parse(&code));
    wire.relay_to_agent(&message).await;
    let mut channel = handshake.finish(&from_agent).unwrap();
    let offer = channel.seal(Kind::Offer, b"an offer").unwrap();
    wire.relay_to_agent(&offer).await;
    let AgentEvent::ConsentRequested { technician, .. } = agent.event().await else {
        panic!("expected a request");
    };
    assert_eq!(technician, format!("Ana {}", "x".repeat(60)));
}

// --- The life of a code ------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn the_agent_counts_the_ten_minutes_itself() {
    let _frozen = freeze();
    for claimed in [1, u32::MAX] {
        let server = FakeServer::start().await;
        let mut agent = Agent::start(server.address());
        agent.ask(AgentCommand::NewCode).await;
        let mut wire = server.accept().await;
        wire.recv::<ToServer>().await;
        wire.send(&FromServer::Registered {
            session_id: "4821".into(),
            expires_in_s: claimed,
            resume_token: "first".into(),
        })
        .await;
        let code = agent.code_shown().await;
        wire.stay_alive(599).await;
        // In time to begin, and it may end later.
        let mut channel = wire.shake(&code).await;
        advance(5).await;
        let offer = channel.seal(Kind::Offer, b"an offer").unwrap();
        wire.relay_to_agent(&offer).await;
        agent.request().await;

        let server = FakeServer::start().await;
        let (mut agent, mut wire, _) = waiting(&server).await;
        wire.stay_alive(599).await;
        advance(1).await;
        // Nobody can use it any more, and there is nothing to tell the person.
        wire.left_by_agent().await;
        agent.silent().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_attempt_after_the_ten_minutes_was_the_last() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, _) = waiting(&server).await;
    wire.stay_alive(599).await;
    wire.peer_joined("Ana").await;
    wire.relayed_by_agent().await;
    advance(10).await;
    wire.silent().await;
    wire.relay_to_agent(b"garbage").await;
    assert_failed_attempt(&mut agent, &mut wire).await;
    wire.left_by_agent().await;
}

#[tokio::test(start_paused = true)]
async fn another_code_replaces_the_one_before() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, code) = waiting(&server).await;
    let mut channel = wire.shake(&code).await;
    agent.ask(AgentCommand::NewCode).await;
    let second = server.register("4821").await;
    let other = agent.code_shown().await;
    assert_ne!(code, other);
    wire.left_by_agent().await;
    // The secret changes even if the server repeats the id.
    let offer = channel.seal(Kind::Offer, b"an offer").unwrap();
    let mut wire = second;
    wire.peer_joined("Ana").await;
    wire.relayed_by_agent().await;
    wire.relay_to_agent(&offer).await;
    assert_failed_attempt(&mut agent, &mut wire).await;
}

// --- Cuts --------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_cut_before_the_session_is_not_noticed() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, wire, code) = waiting(&server).await;
    // While the code waits.
    drop(wire);
    server.nobody_comes().await;
    advance(1).await;
    let mut wire = server.resume("4821", "first", "second").await;
    // In the middle of a negotiation.
    let mut channel = wire.shake(&code).await;
    drop(wire);
    server.nobody_comes().await;
    advance(2).await;
    let mut wire = server.resume("4821", "second", "third").await;
    let media = Media::new().await;
    let offer = channel.seal(Kind::Offer, media.offer.as_bytes()).unwrap();
    wire.relay_to_agent(&offer).await;
    let request = agent.request().await;
    // While the person decides, who does so before the agent is back.
    drop(wire);
    server.nobody_comes().await;
    agent.accept(request, true).await;
    advance(2).await;
    let mut wire = server.resume("4821", "third", "fourth").await;
    let (kind, _) = channel.open(&wire.relayed_by_agent().await).unwrap();
    assert_eq!(kind, Kind::Answer);
    agent.silent().await;
}

/// A late message of the old connection would close the secure channel.
#[tokio::test(start_paused = true)]
async fn the_old_connection_is_closed_before_the_resume() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut old, _) = waiting(&server).await;
    // Any sign of life counts.
    advance(44).await;
    old.send_raw(Message::Ping("".into())).await;
    old.silent_but_for_pongs().await;
    advance(44).await;
    old.silent_but_for_pongs().await;
    // The server falls silent, but the connection still works.
    advance(1).await;
    old.closed().await;
    server.nobody_comes().await;
    advance(1).await;
    server.resume("4821", "first", "second").await;
    agent.silent().await;
}

#[tokio::test(start_paused = true)]
async fn what_the_server_should_not_send_cuts_the_connection() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    for message in [
        Message::text("{}"),
        Message::text("x".repeat(MAX_SIGNAL_BYTES + 1)),
        Message::binary(encode(&FromServer::PeerLeft)),
    ] {
        let (mut agent, mut wire, _) = waiting(&server).await;
        wire.send_raw(message).await;
        wire.closed().await;
        advance(1).await;
        server.resume("4821", "first", "second").await;
        agent.silent().await;
    }
}

#[tokio::test(start_paused = true)]
async fn oversized_messages_are_not_stored() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (_agent, mut wire, _) = waiting(&server).await;
    // Only the header of a text that would be one byte too long.
    let mut header = vec![0x81, 127];
    header.extend((MAX_SIGNAL_BYTES as u64 + 1).to_be_bytes());
    wire.send_bytes(&header).await;
    wire.closed().await;
}

#[tokio::test(start_paused = true)]
async fn a_lost_code_is_replaced_when_the_server_returns() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, mut code) = waiting(&server).await;
    // Each time later, or such a server would keep this PC busy.
    for pause in [1, 2, 4] {
        drop(wire);
        server.nobody_comes().await;
        advance(1).await;
        let mut refusing = server.accept().await;
        refusing.recv::<ToServer>().await;
        let expired = FromServer::Error {
            code: ErrorCode::Expired,
        };
        refusing.send(&expired).await;
        assert_eq!(agent.event().await, AgentEvent::ServerUnreachable);
        server.nobody_comes().await;
        advance(pause - 1).await;
        server.nobody_comes().await;
        advance(1).await;
        wire = server.register("4821").await;
        let other = agent.code_shown().await;
        assert_ne!(other, code);
        code = other;
    }
}

#[tokio::test(start_paused = true)]
async fn coming_back_has_a_limit_of_30_s() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, wire, _) = waiting(&server).await;
    drop(wire);
    server.nobody_comes().await;
    // After 1, 3, 5... and 29 s; the next one would be too late.
    advance(1).await;
    drop(server.accept_tcp().await);
    for _ in 0..14 {
        server.nobody_comes().await;
        advance(2).await;
        drop(server.accept_tcp().await);
    }
    agent.silent().await;
    advance(1).await;
    assert_eq!(agent.event().await, AgentEvent::ServerUnreachable);
}

#[tokio::test(start_paused = true)]
async fn a_request_is_lost_with_the_server() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, code) = waiting(&server).await;
    let mut channel = wire.shake(&code).await;
    let offer = channel.seal(Kind::Offer, b"an offer").unwrap();
    wire.relay_to_agent(&offer).await;
    let request = agent.request().await;
    drop(wire);
    server.nobody_comes().await;
    advance(30).await;
    assert_eq!(agent.event().await, AgentEvent::ServerUnreachable);
    agent.accept(request, true).await;
    agent.silent().await;
    assert_eq!(agent.screen.runs(), 0);
}

#[tokio::test(start_paused = true)]
async fn an_unreachable_server_is_tried_with_growing_pauses() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let mut agent = Agent::start(server.address());
    server.nobody_comes().await;
    agent.ask(AgentCommand::NewCode).await;
    drop(server.accept_tcp().await);
    assert_eq!(agent.event().await, AgentEvent::ServerUnreachable);
    for pause in [1, 2, 4, 8, 16, 32, 60, 60] {
        // It has to be waiting before the clock moves.
        server.nobody_comes().await;
        advance(pause - 1).await;
        server.nobody_comes().await;
        advance(1).await;
        drop(server.accept_tcp().await);
    }
    // It is said once.
    agent.silent().await;
    // The person does not have to wait.
    agent.ask(AgentCommand::NewCode).await;
    let _wire = server.register("4821").await;
    agent.code_shown().await;
}

/// It lets the agent in and throws it out, to keep it busy. The place is lost in
/// 30 s, so the pauses cannot be long either.
#[tokio::test(start_paused = true)]
async fn a_server_that_drops_everybody_is_tried_now_and_then() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, mut wire, _) = waiting(&server).await;
    for (n, pause) in [1, 2, 2, 2].into_iter().enumerate() {
        drop(wire);
        server.nobody_comes().await;
        advance(pause - 1).await;
        server.nobody_comes().await;
        advance(1).await;
        let token = if n == 0 { "first" } else { "again" };
        wire = server.resume("4821", token, "again").await;
        agent.silent().await;
    }
    // One that lasts makes up for it.
    wire.stay_alive(60).await;
    drop(wire);
    server.nobody_comes().await;
    advance(1).await;
    server.resume("4821", "again", "again").await;
}

#[tokio::test(start_paused = true)]
async fn a_server_that_says_nothing_is_unreachable() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    // It does not even speak WebSocket.
    let mut agent = Agent::start(server.address());
    agent.ask(AgentCommand::NewCode).await;
    let _tcp = server.accept_tcp().await;
    server.nobody_comes().await;
    advance(9).await;
    agent.silent().await;
    advance(1).await;
    assert_eq!(agent.event().await, AgentEvent::ServerUnreachable);
    // It does not answer.
    let mut agent = Agent::start(server.address());
    agent.ask(AgentCommand::NewCode).await;
    let mut wire = server.accept().await;
    wire.recv::<ToServer>().await;
    server.nobody_comes().await;
    advance(9).await;
    agent.silent().await;
    advance(1).await;
    assert_eq!(agent.event().await, AgentEvent::ServerUnreachable);
}

#[tokio::test(start_paused = true)]
async fn a_server_that_gives_no_valid_code_is_unreachable() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let registered = |id: &str| FromServer::Registered {
        session_id: id.into(),
        expires_in_s: 600,
        resume_token: "first".into(),
    };
    let refused = |code| FromServer::Error { code };
    for answer in [
        registered("48211"),
        registered("<b>1"),
        refused(ErrorCode::Busy),
        refused(ErrorCode::RateLimited),
        refused(ErrorCode::Version),
        FromServer::PeerLeft,
    ] {
        let mut agent = Agent::start(server.address());
        agent.ask(AgentCommand::NewCode).await;
        let mut wire = server.accept().await;
        wire.recv::<ToServer>().await;
        wire.send(&answer).await;
        assert_eq!(agent.event().await, AgentEvent::ServerUnreachable);
    }
}

/// Coming back to another room would let another technician in.
#[tokio::test(start_paused = true)]
async fn coming_back_to_another_room_is_not_coming_back() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (mut agent, wire, _) = waiting(&server).await;
    drop(wire);
    server.nobody_comes().await;
    advance(1).await;
    let _wire = server.resume("4822", "first", "second").await;
    assert_eq!(agent.event().await, AgentEvent::ServerUnreachable);
}

#[tokio::test(start_paused = true)]
async fn an_app_that_goes_away_leaves_the_server() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (agent, mut wire, _) = waiting(&server).await;
    drop(agent.commands);
    wire.left_by_agent().await;

    let (mut agent, mut wire, code) = waiting(&server).await;
    let mut channel = wire.shake(&code).await;
    let offer = channel.seal(Kind::Offer, b"an offer").unwrap();
    wire.relay_to_agent(&offer).await;
    agent.request().await;
    drop(agent.events);
    wire.left_by_agent().await;
}

// --- TLS -----------------------------------------------------------------------

/// A server for `localhost`, and the authority that vouches for it.
fn identity() -> (TlsAcceptor, &'static [u8]) {
    let mut authority = CertificateParams::new(Vec::new()).unwrap();
    let name = &mut authority.distinguished_name;
    name.push(DnType::CommonName, "test authority");
    authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    authority.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let authority_key = KeyPair::generate().unwrap();
    let root = authority.self_signed(&authority_key).unwrap();
    let issuer = Issuer::new(authority, authority_key);

    let key = KeyPair::generate().unwrap();
    let certificate = CertificateParams::new(vec!["localhost".into()])
        .unwrap()
        .signed_by(&key, &issuer)
        .unwrap();
    #[expect(deprecated, reason = "the same one as the agent")]
    let provider = Arc::new(ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![certificate.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
    // The test needs it for as long as it runs.
    let root = Box::leak(root.der().to_vec().into_boxed_slice());
    (TlsAcceptor::from(Arc::new(config)), root)
}

/// Whatever is in front of the server may turn away a program that does not.
#[tokio::test(start_paused = true)]
async fn it_says_which_program_it_is() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let agent = Agent::start(server.address());
    agent.ask(AgentCommand::NewCode).await;
    let mut stream = server.accept_tcp().await;
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        assert_ne!(within(stream.read_buf(&mut request)).await.unwrap(), 0);
    }
    let request = String::from_utf8(request).unwrap().to_lowercase();
    let expected = concat!(
        "\r\nuser-agent: nx-client/",
        env!("CARGO_PKG_VERSION"),
        "\r\n"
    );
    assert!(request.contains(expected), "{request}");
}

#[tokio::test(start_paused = true)]
async fn the_certificate_of_the_server_is_verified() {
    let _frozen = freeze();
    let server = FakeServer::start().await;
    let (tls, authority) = identity();
    let address =
        |host: &str| ServerAddress::parse(&format!("wss://{host}:{}/ws", server.port())).unwrap();
    let trusting = nx_transport::TestNet {
        relay_ca: Some(authority),
        ..LOOPBACK
    };
    // Nobody vouches for it, or it is the certificate of another server.
    for (host, net) in [("localhost", LOOPBACK), ("127.0.0.1", trusting)] {
        let mut agent = Agent::with(address(host), Scene::Works, net);
        agent.ask(AgentCommand::NewCode).await;
        let refused = within(tls.accept(server.accept_tcp().await)).await;
        assert!(refused.is_err(), "the agent trusted {host}");
        assert_eq!(agent.event().await, AgentEvent::ServerUnreachable);
    }

    let mut agent = Agent::with(address("localhost"), Scene::Works, trusting);
    agent.ask(AgentCommand::NewCode).await;
    let stream = within(tls.accept(server.accept_tcp().await)).await.unwrap();
    let mut wire = Wire::accept(stream).await;
    assert!(matches!(
        wire.recv::<ToServer>().await,
        ToServer::HostRegister { .. }
    ));
    wire.registered("4821", "first").await;
    agent.code_shown().await;
}
