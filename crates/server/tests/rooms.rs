mod common;

use common::*;
use nx_protocol::*;
use nx_server::{Config, Limits};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::Frame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};

/// Bytes of the largest relayed message, as JSON with base64 inside.
const LARGEST_PAYLOAD: usize =
    (MAX_SIGNAL_BYTES - r#"{"type":"relay","payload":""}"#.len()) / 4 * 3;

#[tokio::test(start_paused = true)]
async fn relays_only_inside_the_pair() {
    let _frozen = freeze();
    let server = start(config()).await;
    let (mut host_a, mut technician_a, _) = server.pair().await;
    let (mut host_b, mut technician_b, _) = server.pair().await;
    let (mut alone, _, _) = server.host().await;

    host_a.relay(b"a1").await;
    assert_eq!(technician_a.relayed().await, b"a1");
    technician_a.relay(b"a2").await;
    assert_eq!(host_a.relayed().await, b"a2");
    alone.relay(b"alone").await;
    alone.register().await;

    // Whatever had gone to the wrong place would arrive before these.
    host_b.relay(b"b1").await;
    assert_eq!(technician_b.relayed().await, b"b1");
    technician_b.relay(b"b2").await;
    assert_eq!(host_b.relayed().await, b"b2");
    host_a.relay(b"a3").await;
    assert_eq!(technician_a.relayed().await, b"a3");
    technician_a.relay(b"a4").await;
    assert_eq!(host_a.relayed().await, b"a4");
}

#[tokio::test(start_paused = true)]
async fn second_technician_gets_busy() {
    let _frozen = freeze();
    let server = start(config()).await;
    let (mut host, mut first, id) = server.pair().await;
    let mut second = server.connect().await;
    second.join(BETO, &id).await;
    assert_eq!(second.refused().await, ErrorCode::Busy);

    // It is not in the room, and those who are notice nothing.
    second.relay(b"intruder").await;
    second.join(BETO, &id).await;
    assert_eq!(second.refused().await, ErrorCode::Busy);
    first.relay(b"first").await;
    assert_eq!(host.relayed().await, b"first");

    // A wrong code needs another chance while the id lasts.
    first.send(&ToServer::Leave).await;
    assert_eq!(host.recv().await, FromServer::PeerLeft);
    second.join(BETO, &id).await;
    second.joined().await;
    let FromServer::PeerJoined { technician, .. } = host.recv().await else {
        panic!("expected PeerJoined");
    };
    assert_eq!(technician, "Beto");
}

#[tokio::test(start_paused = true)]
async fn unknown_and_expired_ids_look_the_same() {
    let _frozen = freeze();
    let server = start(config()).await;
    let (_alone, expired_alone, _) = server.host().await;
    let (mut host, mut technician, expired_pair) = server.pair().await;
    advance(10 * 60).await;

    let unknown = (0..10_000)
        .map(|n| format!("{n:04}"))
        .find(|id| *id != expired_alone && *id != expired_pair)
        .unwrap();
    let mut other = server.connect().await;
    for id in [
        &unknown,
        &expired_alone,
        &expired_pair,
        "",
        "12345",
        "+123",
        "abcd",
        "４８２１",
    ] {
        other.join(BETO, id).await;
        assert_eq!(other.refused().await, ErrorCode::BadCode, "{id}");
    }

    // The clock does not cut a pair that had already joined.
    host.relay(b"still here").await;
    assert_eq!(technician.relayed().await, b"still here");
    // But once it is broken, the id takes nobody else.
    technician.send(&ToServer::Leave).await;
    assert_eq!(host.recv().await, FromServer::PeerLeft);
    advance(60).await;
    let mut other = server.connect().await;
    other.join(BETO, &expired_pair).await;
    assert_eq!(other.refused().await, ErrorCode::BadCode);
}

#[tokio::test(start_paused = true)]
async fn invalid_token_is_unauthorized() {
    let _frozen = freeze();
    let server = start(config()).await;
    let (mut host, id, _) = server.host().await;
    let (_busy_host, _busy, busy_id) = server.pair().await;
    let mut technician = server.connect().await;
    // The same answer whatever the id is: the token goes first.
    for id in [id.as_str(), busy_id.as_str(), "no"] {
        for token in ["", "x", &ANA[1..], &format!("{ANA} "), "Ana"] {
            technician.join(token, id).await;
            assert_eq!(technician.refused().await, ErrorCode::Unauthorized);
        }
    }
    technician.join(ANA, &id).await;
    technician.joined().await;
    let FromServer::PeerJoined { technician, .. } = host.recv().await else {
        panic!("a refused technician was announced");
    };
    assert_eq!(technician, "Ana");
}

#[tokio::test(start_paused = true)]
async fn limits_joins() {
    let _frozen = freeze();
    let server = start(Config {
        trust_forwarded_for: true,
        ..config()
    })
    .await;
    let mut office = server.connect_from("192.0.2.1").await;
    let mut home = server.connect_from("192.0.2.2").await;
    for _ in 0..10 {
        office.join(ANA, "none").await;
        assert_eq!(office.refused().await, ErrorCode::BadCode);
    }
    // Ana is limited, from any address.
    office.join(ANA, "none").await;
    assert_eq!(office.refused().await, ErrorCode::RateLimited);
    home.join(ANA, "none").await;
    assert_eq!(home.refused().await, ErrorCode::RateLimited);
    // Wrong tokens also count for the address: 11 + 9.
    for _ in 0..9 {
        office.join("wrong", "none").await;
        assert_eq!(office.refused().await, ErrorCode::Unauthorized);
    }
    for token in [BETO, "wrong"] {
        office.join(token, "none").await;
        assert_eq!(office.refused().await, ErrorCode::RateLimited);
    }
    home.join(BETO, "none").await;
    assert_eq!(home.refused().await, ErrorCode::BadCode);

    advance(60).await;
    let mut office = server.connect_from("192.0.2.1").await;
    office.join(ANA, "none").await;
    assert_eq!(office.refused().await, ErrorCode::BadCode);
}

#[tokio::test(start_paused = true)]
async fn limits_registrations() {
    let _frozen = freeze();
    let server = start(config()).await;
    let mut host = server.connect().await;
    for _ in 0..10 {
        host.register().await;
    }
    host.send(&ToServer::HostRegister {
        version: PROTOCOL_VERSION,
    })
    .await;
    assert_eq!(host.refused().await, ErrorCode::RateLimited);
    advance(60).await;
    let mut host = server.connect().await;
    host.register().await;
}

#[tokio::test(start_paused = true)]
async fn limits_resumes() {
    let _frozen = freeze();
    let server = start(config()).await;
    let mut client = server.connect().await;
    for _ in 0..60 {
        client.resume("unknown").await;
        assert_eq!(client.refused().await, ErrorCode::Expired);
    }
    client.resume("unknown").await;
    assert_eq!(client.refused().await, ErrorCode::RateLimited);
}

#[tokio::test(start_paused = true)]
async fn resume_within_30_s_restores_pair() {
    let _frozen = freeze();
    let server = start(config()).await;
    let (mut host, id, host_token) = server.host().await;
    let mut technician = server.connect().await;
    technician.join(ANA, &id).await;
    let technician_token = technician.joined().await;
    host.recv().await;

    // The Host drops, and what arrives meanwhile waits for it.
    host.cut().await;
    technician.relay(b"one").await;
    technician.relay(b"two").await;
    advance(29).await;
    let mut host = server.connect().await;
    host.resume(&host_token).await;
    let FromServer::Registered {
        session_id,
        expires_in_s,
        resume_token: host_token,
    } = host.recv().await
    else {
        panic!("expected Registered");
    };
    assert_eq!((session_id, expires_in_s), (id, 600 - 29));
    assert_eq!(host.relayed().await, b"one");
    assert_eq!(host.relayed().await, b"two");

    // The technician drops.
    technician.cut().await;
    host.relay(b"three").await;
    advance(29).await;
    let mut technician = server.connect().await;
    technician.resume(&technician_token).await;
    let technician_token = technician.joined().await;
    assert_eq!(technician.relayed().await, b"three");

    // Neither heard about it: these are the next messages.
    host.relay(b"four").await;
    assert_eq!(technician.relayed().await, b"four");
    technician.relay(b"five").await;
    assert_eq!(host.relayed().await, b"five");

    // Too late for the technician. The Host goes on and can be joined again.
    technician.cut().await;
    advance(31).await;
    assert_eq!(host.recv().await, FromServer::PeerLeft);
    let mut late = server.connect().await;
    late.resume(&technician_token).await;
    assert_eq!(late.refused().await, ErrorCode::Expired);

    // Too late for the Host.
    let (mut other_host, id, _) = server.host().await;
    late.join(ANA, &id).await;
    late.joined().await;
    other_host.recv().await;
    other_host.cut().await;
    advance(31).await;
    assert_eq!(late.recv().await, FromServer::PeerLeft);
    host.cut().await;
    advance(31).await;
    late.resume(&host_token).await;
    assert_eq!(late.refused().await, ErrorCode::Expired);
}

#[tokio::test(start_paused = true)]
async fn a_resume_token_serves_once() {
    let _frozen = freeze();
    let server = start(config()).await;
    let (mut old, id, first_token) = server.host().await;

    // Without waiting for the server to notice that the old socket is dead.
    let mut host = server.connect().await;
    host.resume(&first_token).await;
    let (same_id, second_token) = host.registered().await;
    assert_eq!(same_id, id);
    assert_ne!(second_token, first_token);
    assert_eq!(old.closed().await, []);

    let mut thief = server.connect().await;
    thief.resume(&first_token).await;
    assert_eq!(thief.refused().await, ErrorCode::Expired);
    // The failed attempt took nothing from the Host.
    let mut technician = server.connect().await;
    technician.join(ANA, &id).await;
    technician.joined().await;
    assert!(matches!(host.recv().await, FromServer::PeerJoined { .. }));

    // Nor does a token outlive its room.
    host.send(&ToServer::Leave).await;
    assert_eq!(technician.recv().await, FromServer::PeerLeft);
    thief.resume(&second_token).await;
    assert_eq!(thief.refused().await, ErrorCode::Expired);
}

#[tokio::test(start_paused = true)]
async fn a_new_code_ends_the_previous_room() {
    let _frozen = freeze();
    let server = start(config()).await;
    let (mut host, mut technician, old_id) = server.pair().await;
    let (new_id, _) = host.register().await;
    assert_eq!(technician.recv().await, FromServer::PeerLeft);
    if new_id != old_id {
        technician.join(ANA, &old_id).await;
        assert_eq!(technician.refused().await, ErrorCode::BadCode);
    }
    technician.join(ANA, &new_id).await;
    technician.joined().await;
}

#[tokio::test(start_paused = true)]
async fn malformed_or_oversized_closes_socket() {
    let _frozen = freeze();
    let server = start(config()).await;
    let leave = String::from_utf8(encode(&ToServer::Leave)).unwrap();
    for bad in [
        Message::text("{"),
        Message::text(r#"{"type":"other"}"#),
        Message::text(r#"{"type":"relay","payload":"not base64"}"#),
        // Valid, but not text.
        Message::binary(leave.clone()),
        // Valid, but one byte too long.
        Message::text(leave.clone() + &" ".repeat(MAX_SIGNAL_BYTES + 1 - leave.len())),
    ] {
        let oversized = bad.len() > MAX_SIGNAL_BYTES;
        let (mut host, mut technician, _) = server.pair().await;
        // The server may close before it has read everything.
        let _ = host.try_send(bad).await;
        let said = host.closed().await;
        let malformed = [FromServer::Error {
            code: ErrorCode::Malformed,
        }];
        // The error is lost if the socket closes with bytes unread.
        assert!(
            said == malformed || (oversized && said.is_empty()),
            "{said:?}"
        );
        // At once: 30 s are for those who lose the connection.
        assert_eq!(technician.recv().await, FromServer::PeerLeft);
        advance(60).await;
    }
}

/// Oversized messages are refused before all of them is here: otherwise a
/// client could make the server store as much as it likes.
#[tokio::test(start_paused = true)]
async fn oversized_messages_are_not_stored() {
    let _frozen = freeze();
    let server = start(config()).await;

    // One frame that only announces its size: not a byte of it is ever sent.
    let (mut host, mut technician, _) = server.pair().await;
    let mut header = vec![0x81, 0xff];
    header.extend((MAX_SIGNAL_BYTES as u64 + 1).to_be_bytes());
    header.extend([0; 4]);
    host.send_bytes(&header).await;
    assert_eq!(technician.recv().await, FromServer::PeerLeft);
    host.closed().await;

    // Small frames of a message that never ends.
    let (mut host, mut technician, _) = server.pair().await;
    let part = "x".repeat(MAX_SIGNAL_BYTES / 2);
    for kind in [Data::Text, Data::Continue, Data::Continue] {
        let frame = Frame::message(part.clone(), OpCode::Data(kind), false);
        let _ = host.try_send(Message::Frame(frame)).await;
    }
    assert_eq!(technician.recv().await, FromServer::PeerLeft);
    host.closed().await;
}

#[tokio::test(start_paused = true)]
async fn the_largest_message_is_relayed() {
    let _frozen = freeze();
    let server = start(config()).await;
    let (mut host, mut technician, _) = server.pair().await;
    let payload = vec![0xff; LARGEST_PAYLOAD];
    host.relay(&payload).await;
    assert_eq!(technician.relayed().await, payload);
}

#[tokio::test(start_paused = true)]
async fn other_versions_are_told_and_closed() {
    let _frozen = freeze();
    let server = start(config()).await;
    for version in [0, PROTOCOL_VERSION + 1] {
        for message in [
            ToServer::HostRegister { version },
            ToServer::TechJoin {
                version,
                token: ANA.into(),
                session_id: "0000".into(),
            },
        ] {
            let mut client = server.connect().await;
            client.send(&message).await;
            assert_eq!(
                client.closed().await,
                [FromServer::Error {
                    code: ErrorCode::Version
                }]
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn whoever_says_nothing_is_closed() {
    let _frozen = freeze();
    let server = start(config()).await;
    // One that never asks for the WebSocket, and one that starts nothing.
    let mut raw = within(TcpStream::connect(server.address)).await.unwrap();
    within(raw.write_all(b"GET /ws HTTP/1.1\r\n"))
        .await
        .unwrap();
    let mut silent = server.connect().await;
    silent.send(&ToServer::Leave).await;
    silent.send_raw(Message::Ping("x".into())).await;
    let (mut host, _, _) = server.host().await;
    advance(11).await;
    assert_eq!(silent.closed().await, []);
    let mut rest = Vec::new();
    let _ = within(raw.read_to_end(&mut rest)).await;
    host.register().await;
}

#[tokio::test(start_paused = true)]
async fn whoever_is_in_no_room_has_a_minute() {
    let _frozen = freeze();
    let server = start(config()).await;
    let (mut host, _, _) = server.host().await;
    let (mut paired_host, mut technician, _) = server.pair().await;
    advance(9 * 60).await;
    technician.relay(b"still here").await;
    assert_eq!(paired_host.relayed().await, b"still here");

    // The code expires now, and there is time to ask for another one.
    advance(60).await;
    let mut other = server.connect().await;
    other.join(BETO, "none").await;
    assert_eq!(other.refused().await, ErrorCode::BadCode);
    advance(59).await;
    host.register().await;
    // Whoever writes a wrong code also has a minute to correct it.
    for _ in 0..2 {
        other.join(BETO, "none").await;
        assert_eq!(other.refused().await, ErrorCode::BadCode);
        advance(59).await;
    }
    advance(1).await;
    assert_eq!(other.closed().await, []);
    host.register().await;
    paired_host.relay(b"still here").await;
    assert_eq!(technician.relayed().await, b"still here");
}

#[tokio::test(start_paused = true)]
async fn whoever_does_not_answer_pings_is_dropped() {
    let _frozen = freeze();
    let server = start(Config {
        limits: Limits::default(),
        ..config()
    })
    .await;
    let (mut host, mut technician, _) = server.pair().await;
    for _ in 0..3 {
        advance(20).await;
        host.pinged().await;
        technician.pinged().await;
        // Reading answers the pings, and each answer goes before the message.
        host.relay(b"alive").await;
        assert_eq!(technician.relayed().await, b"alive");
        technician.relay(b"alive").await;
        assert_eq!(host.relayed().await, b"alive");
    }

    // The Host sees the ping but, as it does nothing else, does not answer.
    advance(20).await;
    host.pinged().await;
    advance(10).await;
    host.hears_something().await;
    // Reading does answer, but the server has already said goodbye.
    assert_eq!(host.closed().await, []);
}

#[tokio::test(start_paused = true)]
async fn whoever_does_not_read_is_cut() {
    let _frozen = freeze();
    let server = start(config()).await;
    let (host, mut technician, _) = server.pair().await;
    let payload = vec![0; LARGEST_PAYLOAD];
    // More than the queue and the buffers of the system hold, and fewer than
    // those that would get the technician expelled.
    for _ in 0..290 {
        technician.relay(&payload).await;
    }
    assert_eq!(technician.recv().await, FromServer::PeerLeft);
    drop(host);
}

#[tokio::test(start_paused = true)]
async fn whoever_floods_is_cut() {
    let _frozen = freeze();
    let server = start(config()).await;
    let (mut host, mut technician, _) = server.pair().await;
    for _ in 0..300 {
        host.send(&ToServer::Relay { payload: vec![] }).await;
    }
    host.closed().await;
    loop {
        match technician.recv().await {
            FromServer::Relay { .. } => {}
            other => break assert_eq!(other, FromServer::PeerLeft),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn open_sockets_are_limited() {
    let _frozen = freeze();
    let limits = |sockets, sockets_per_ip| Limits {
        sockets,
        sockets_per_ip,
        ..config().limits
    };

    let server = start(Config {
        limits: limits(3, 2),
        ..config()
    })
    .await;
    let first = server.connect().await;
    let _second = server.connect().await;
    assert!(server.try_connect(None).await.is_err());
    first.cut().await;
    let _third = server.connect().await;

    let server = start(Config {
        limits: limits(3, 2),
        trust_forwarded_for: true,
        ..config()
    })
    .await;
    let _a1 = server.connect_from("2001:db8::1").await;
    let _a2 = server.connect_from("2001:db8::2").await;
    assert!(server.try_connect(Some("2001:db8::3")).await.is_err());
    let _b = server.connect_from("192.0.2.1").await;
    assert!(server.try_connect(Some("192.0.2.2")).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn only_the_last_forwarded_address_counts() {
    let _frozen = freeze();
    let one_each = Limits {
        sockets_per_ip: 1,
        ..config().limits
    };
    let server = start(Config {
        limits: one_each.clone(),
        trust_forwarded_for: true,
        ..config()
    })
    .await;
    let _one = server.connect_from("198.51.100.1, 192.0.2.1").await;
    // The first entries are whatever the client wrote.
    assert!(
        server
            .try_connect(Some("198.51.100.2, 192.0.2.1"))
            .await
            .is_err()
    );
    let _other = server.connect_from("198.51.100.1, 192.0.2.2").await;

    // Ignored unless the configuration says that there is a proxy.
    let server = start(Config {
        limits: one_each,
        ..config()
    })
    .await;
    let _one = server.connect_from("192.0.2.1").await;
    assert!(server.try_connect(Some("192.0.2.2")).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn each_side_gets_its_own_relay_credentials() {
    let _frozen = freeze();
    let server = start(config_with_relay()).await;
    let (mut host, id, _) = server.host().await;
    let mut technician = server.connect().await;
    technician.join(ANA, &id).await;
    let FromServer::Joined { ice: a, .. } = technician.recv().await else {
        panic!("expected Joined");
    };
    let FromServer::PeerJoined { ice: b, .. } = host.recv().await else {
        panic!("expected PeerJoined");
    };
    assert_eq!((a.len(), b.len()), (1, 1));
    assert_ne!(a[0].username, b[0].username);
    assert_ne!(a[0].credential, b[0].credential);
    for server in [&a[0], &b[0]] {
        assert!(!server.username.contains("Ana") && !server.username.contains(&id));
        assert_eq!(server.urls, ["turn:relay.example:3478?transport=udp"]);
    }
}

#[tokio::test(start_paused = true)]
async fn stopping_the_server_closes_everything() {
    let _frozen = freeze();
    let server = start(config()).await;
    let (mut host, mut technician, _) = server.pair().await;
    server.task.abort();
    assert_eq!(host.closed().await, []);
    assert_eq!(technician.closed().await, []);
    assert!(server.try_connect(None).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn health_answers() {
    let _frozen = freeze();
    let server = start(config()).await;
    let mut socket = within(TcpStream::connect(server.address)).await.unwrap();
    within(socket.write_all(b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n"))
        .await
        .unwrap();
    let mut answer = String::new();
    within(socket.read_to_string(&mut answer)).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 200 OK"), "{answer}");
}
