//! The client's side against a second `str0m`, over 127.0.0.1.

mod common;

use std::net::UdpSocket;
use std::time::{Duration, Instant};

use common::{Connected, Seen, Technician, frame};
use nx_protocol::MAX_CHANNEL_BYTES;
use nx_transport::{Channel, HostEvent, HostPeer, TestNet, TransportError};
use tokio::sync::{Mutex, MutexGuard};

const LOOPBACK: TestNet = TestNet {
    delay_ms: 0,
    loss_pct: 0.0,
    rate_bps: None,
    loopback_only: true,
};
const PATIENCE: Duration = Duration::from_secs(5);
const FRAME_TIME: Duration = Duration::from_micros(16_667);

/// The tests take turns, so that none slows down the ones that measure time.
async fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::const_new(());
    TURN.lock().await
}

async fn connect(net: TestNet) -> (HostPeer, Connected) {
    connect_with(Technician::new().await, net).await
}

async fn connect_with(
    (technician, offer): (Technician, String),
    net: TestNet,
) -> (HostPeer, Connected) {
    let (mut host, answer) = HostPeer::accept_with(&offer, &[], net).await.unwrap();
    let mut technician = technician.start(&answer);
    while next_event(&mut host).await != (HostEvent::Connected { relayed: false }) {}
    // It may be a little later: its last handshake packet can get lost.
    while !matches!(technician.next().await, Seen::Connected) {}
    (host, technician)
}

async fn next_event(host: &mut HostPeer) -> HostEvent {
    tokio::time::timeout(PATIENCE, host.next_event())
        .await
        .expect("no event in 5 s")
        .expect("no more events")
}

async fn next_data(host: &mut HostPeer) -> (Channel, Vec<u8>) {
    loop {
        if let HostEvent::Data(channel, data) = next_event(host).await {
            return (channel, data);
        }
    }
}

fn port_of(sdp: &str) -> u16 {
    let candidate = sdp.lines().find(|l| l.starts_with("a=candidate:")).unwrap();
    candidate.split(' ').nth(5).unwrap().parse().unwrap()
}

/// Sends 60 frames per second for a while, obeying the requests for keyframes,
/// and returns when each was captured.
async fn stream(host: &mut HostPeer, bytes: usize, time: Duration) -> Vec<Instant> {
    let mut captured = Vec::new();
    let mut keyframe = true;
    let start = tokio::time::Instant::now();
    let mut ticks = tokio::time::interval_at(start, FRAME_TIME);
    while start.elapsed() < time {
        tokio::select! {
            _ = ticks.tick() => {
                let frame = frame(captured.len() as u32, keyframe, bytes);
                keyframe = false;
                captured.push(frame.captured_at);
                host.send_video(frame);
            }
            event = host.next_event() => match event.expect("still connected") {
                HostEvent::KeyframeRequested => keyframe = true,
                HostEvent::Disconnected => panic!("disconnected"),
                _ => {}
            }
        }
    }
    captured
}

#[tokio::test]
async fn connects_and_delivers_video() {
    let _turn = turn().await;
    let (host, mut technician) = connect(LOOPBACK).await;
    for index in 0..100 {
        let sent = frame(index, index == 0, 5_000);
        let expected = sent.annex_b.clone();
        host.send_video(sent);
        let received = technician.next_frame().await;
        assert_eq!(received.index, index);
        assert!(received.decodable);
        assert!(received.annex_b == expected, "frame {index} changed");
    }
    host.close().await;
}

#[tokio::test]
async fn channels_reach_both_sides() {
    let _turn = turn().await;
    let (technician, offer) = Technician::new().await;
    let (mut host, answer) = HostPeer::accept_with(&offer, &[], LOOPBACK).await.unwrap();
    let all = [Channel::Pointer, Channel::Input, Channel::Control];
    // Before connecting on purpose: they wait until the channels open.
    for channel in all {
        host.send(channel, format!("to {}", channel.label()).into())
            .unwrap();
    }
    let mut technician = technician.start(&answer);
    let mut received = Vec::new();
    let mut open = 0;
    while received.len() < all.len() || open < all.len() {
        match technician.next().await {
            Seen::Data(label, data) => received.push((label, data)),
            Seen::Open => open += 1,
            _ => {}
        }
    }
    received.sort();
    let expected = ["control", "input", "pointer"].map(|l| (l.into(), format!("to {l}").into()));
    assert_eq!(received, expected);

    for channel in all {
        let largest = vec![channel.label().as_bytes()[0]; MAX_CHANNEL_BYTES];
        technician.send(channel.label(), &largest);
        assert!(next_data(&mut host).await == (channel, largest));
    }
}

#[tokio::test]
async fn wrong_fingerprint_never_connects() {
    let _turn = turn().await;
    let (technician, offer) = Technician::new().await;
    let marker = "a=fingerprint:sha-256 ";
    let at = offer.find(marker).unwrap() + marker.len();
    let altered = if &offer[at..=at] == "0" { "1" } else { "0" };
    // It is repeated in each section.
    let wrong = offer.replace(
        &offer[at - marker.len()..=at],
        &format!("{marker}{altered}"),
    );
    assert_ne!(offer, wrong);

    let (mut host, answer) = HostPeer::accept_with(&wrong, &[], LOOPBACK).await.unwrap();
    host.send(Channel::Control, b"secret".to_vec()).unwrap();
    host.send_video(frame(0, true, 1_000));
    let mut technician = technician.start(&answer);

    let deadline = tokio::time::Instant::now() + PATIENCE;
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, host.next_event()).await {
        assert!(
            !matches!(event, HostEvent::Connected { .. } | HostEvent::Data(..)),
            "{event:?}"
        );
    }
    tokio::time::sleep_until(deadline).await;
    while let Ok(seen) = technician.seen.try_recv() {
        assert!(
            !matches!(seen, Seen::Open | Seen::Data(..) | Seen::Frame(_)),
            "something reached a technician that was not verified"
        );
    }
}

#[tokio::test]
async fn slow_network_drops_old_frames() {
    let _turn = turn().await;
    let net = TestNet {
        rate_bps: Some(1_000_000),
        ..LOOPBACK
    };
    let (mut host, mut technician) = connect(net).await;
    // 8 Mbps at 60 frames per second.
    let captured = stream(&mut host, 16_667, PATIENCE).await;
    let end = Instant::now();

    let mut last = None;
    let mut worst = Duration::ZERO;
    let mut count = 0;
    while let Ok(seen) = technician.seen.try_recv() {
        if let Seen::Frame(f) = seen
            && f.decodable
        {
            count += 1;
            worst = worst.max(f.received_at - captured[f.index as usize]);
            last = Some(captured[f.index as usize]);
        }
    }
    let age = end - last.expect("some frame");
    println!("{count} frames, the last one {age:?} old, worst delay {worst:?}");
    assert!(age < Duration::from_millis(500), "{age:?}");
}

#[tokio::test]
async fn keyframe_request_after_loss() {
    let _turn = turn().await;
    let net = TestNet {
        loss_pct: 2.0,
        delay_ms: 20,
        ..LOOPBACK
    };
    let (mut host, mut technician) = connect(net).await;
    let captured = stream(&mut host, 4_000, Duration::from_secs(10)).await;
    let end = Instant::now();

    let mut decoded = Vec::new();
    while let Ok(seen) = technician.seen.try_recv() {
        if let Seen::Frame(f) = seen
            && f.decodable
        {
            decoded.push(captured[f.index as usize]);
        }
    }
    let age = end - *decoded.last().expect("some frame");
    println!(
        "{} of {} decoded, last {age:?} old",
        decoded.len(),
        captured.len()
    );
    assert!(age < Duration::from_millis(500), "{age:?}");
    assert!(decoded.len() > captured.len() / 2);
}

#[tokio::test]
async fn skipped_frames_ask_for_a_keyframe() {
    let _turn = turn().await;
    let (mut host, mut technician) = connect(LOOPBACK).await;
    // A stream cannot start in the middle.
    host.send_video(frame(0, false, 1_000));
    while next_event(&mut host).await != HostEvent::KeyframeRequested {}
    // Nor go on with the frames that follow the missing one.
    host.send_video(frame(1, false, 1_000));
    tokio::time::sleep(FRAME_TIME).await;
    host.send_video(frame(2, true, 1_000));
    assert_eq!(technician.next_frame().await.index, 2);
    host.send_video(frame(3, false, 1_000));
    assert_eq!(technician.next_frame().await.index, 3);
}

#[tokio::test]
async fn technician_can_ask_for_a_keyframe() {
    let _turn = turn().await;
    let (mut host, mut technician) = connect(LOOPBACK).await;
    host.send_video(frame(0, true, 1_000));
    assert!(technician.next_frame().await.decodable);
    // Only the technician can tell that number 1 is missing.
    host.send_video(frame(2, false, 1_000));
    assert!(!technician.next_frame().await.decodable);
    while next_event(&mut host).await != HostEvent::KeyframeRequested {}
}

#[tokio::test]
async fn unexpected_messages_are_discarded() {
    let _turn = turn().await;
    let technician = Technician::with_channels(&["files"]).await;
    let (mut host, mut technician) = connect_with(technician, LOOPBACK).await;
    technician.wait_open(4).await;
    technician.send("files", b"unknown");
    technician.send("control", &vec![1; MAX_CHANNEL_BYTES + 1]);
    technician.send("control", b"good");
    let (channel, data) = next_data(&mut host).await;
    assert!((channel, &data[..]) == (Channel::Control, b"good"));

    let too_large = vec![1; MAX_CHANNEL_BYTES + 1];
    assert_eq!(
        host.send(Channel::Control, too_large),
        Err(TransportError::MessageTooLarge)
    );
}

#[tokio::test]
async fn closing_and_dropping_free_everything() {
    let _turn = turn().await;
    for drop_it in [false, true] {
        let (technician, offer) = Technician::new().await;
        let (mut host, answer) = HostPeer::accept_with(&offer, &[], LOOPBACK).await.unwrap();
        let port = port_of(&answer);
        let mut technician = technician.start(&answer);
        while next_event(&mut host).await != (HostEvent::Connected { relayed: false }) {}
        technician.wait_open(3).await;
        assert!(UdpSocket::bind(("127.0.0.1", port)).is_err());

        let start = Instant::now();
        if drop_it {
            drop(host);
            while UdpSocket::bind(("127.0.0.1", port)).is_err() {
                assert!(start.elapsed() < Duration::from_millis(500), "still open");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        } else {
            host.close().await;
            UdpSocket::bind(("127.0.0.1", port)).expect("closed on return");
        }
        while !matches!(technician.next().await, Seen::Closed) {}
        assert!(start.elapsed() < Duration::from_secs(1));
    }
}

#[tokio::test]
async fn technician_leaving_ends_the_connection() {
    let _turn = turn().await;
    let (mut host, technician) = connect(LOOPBACK).await;
    // It vanishes without a word, as when its PC loses the network.
    drop(technician);
    let start = Instant::now();
    loop {
        let event = tokio::time::timeout(2 * PATIENCE, host.next_event()).await;
        if event.expect("noticed in 10 s") == Some(HostEvent::Disconnected) {
            break;
        }
    }
    println!("noticed after {:?}", start.elapsed());
    assert_eq!(host.next_event().await, None);
    assert_eq!(
        host.send(Channel::Control, vec![1]),
        Err(TransportError::ChannelClosed)
    );
}

#[tokio::test]
async fn unusable_offers_are_refused() {
    let _turn = turn().await;
    let (_technician, offer) = Technician::new().await;
    let without = |start: &str| -> String {
        offer
            .split_inclusive('\n')
            .filter(|l| !l.starts_with(start))
            .collect()
    };
    let cases = [
        ("hello".into(), TransportError::MalformedOffer),
        (String::new(), TransportError::MalformedOffer),
        (
            without("a=fingerprint:"),
            TransportError::MissingFingerprint,
        ),
        (
            offer.replace("a=recvonly", "a=sendrecv"),
            TransportError::UnexpectedMedia,
        ),
        (
            offer.replace("m=video", "m=audio"),
            TransportError::UnexpectedMedia,
        ),
        (
            offer.replace("H264/", "VP8/"),
            TransportError::H264NotOffered,
        ),
        (without("a=group:"), TransportError::MalformedOffer),
    ];
    for (offer, expected) in cases {
        let result = HostPeer::accept_with(&offer, &[], LOOPBACK).await;
        assert_eq!(result.err(), Some(expected));
    }
}
