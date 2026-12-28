//! The client's side against a second `str0m`, over 127.0.0.1.

mod common;

use std::net::UdpSocket;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use common::{CONNECTING, Connected, Seen, Technician, frame};
use nx_media::FIRST_ESTIMATE;
use nx_protocol::MAX_CHANNEL_BYTES;
use nx_transport::{Channel, Ending, HostEvent, HostPeer, TestNet, TransportError};
use tokio::sync::{Mutex, MutexGuard};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::*;

const LOOPBACK: TestNet = TestNet {
    delay_ms: 0,
    loss_pct: 0.0,
    rate_bps: None,
    loopback_only: true,
    relay_only: false,
    relay_ca: None,
    cut: None,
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
    let connected = HostEvent::Connected { relayed: false };
    while next_event_within(&mut host, CONNECTING).await != connected {}
    // It may be a little later: its last handshake packet can get lost.
    while !matches!(technician.next_within(CONNECTING).await, Seen::Connected) {}
    (host, technician)
}

async fn next_event(host: &mut HostPeer) -> HostEvent {
    next_event_within(host, PATIENCE).await
}

async fn next_event_within(host: &mut HostPeer, time: Duration) -> HostEvent {
    tokio::time::timeout(time, host.next_event())
        .await
        .expect("no event in time")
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
                HostEvent::Disconnected(_) => panic!("disconnected"),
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

    let start = tokio::time::Instant::now();
    let deadline = start + PATIENCE;
    let mut closed_after = None;
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, host.next_event()).await {
        assert!(
            !matches!(event, HostEvent::Connected { .. } | HostEvent::Data(..)),
            "{event:?}"
        );
        if let HostEvent::Disconnected(ending) = event {
            assert_eq!(ending, Ending::WrongKey);
            closed_after = Some(start.elapsed());
        }
    }
    println!("closed after {closed_after:?}");
    let closed_after = closed_after.expect("the connection closes");
    assert!(closed_after < Duration::from_secs(1), "{closed_after:?}");
    tokio::time::sleep_until(deadline).await;
    while let Ok(seen) = technician.seen.try_recv() {
        assert!(
            !matches!(seen, Seen::Open | Seen::Data(..) | Seen::Frame(_)),
            "something reached a technician that was not verified"
        );
    }
}

/// It has read the offer, as the server can, and gets here first. The technician
/// arrives while the connection is ending, and changes nothing.
#[tokio::test]
async fn whoever_has_another_key_is_told_from_a_lost_connection() {
    let _turn = turn().await;
    let (technician, offer) = Technician::new().await;
    let impostor = Technician::impostor(&offer).await;
    let (mut host, answer) = HostPeer::accept_with(&offer, &[], LOOPBACK).await.unwrap();
    host.send(Channel::Control, b"secret".to_vec()).unwrap();
    host.send_video(frame(0, true, 1_000));
    let mut impostor = impostor.start(&answer);
    let event = next_event(&mut host).await;
    assert_eq!(event, HostEvent::Disconnected(Ending::WrongKey));
    assert_eq!(host.next_event().await, None);

    let mut technician = technician.start(&answer);
    tokio::time::sleep(Duration::from_secs(1)).await;
    for seen in [&mut impostor.seen, &mut technician.seen] {
        assert!(seen.try_recv().is_err(), "somebody got in");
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
    // The worst is at the start, when nobody knows yet how little fits.
    assert!(worst < Duration::from_millis(700), "{worst:?}");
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

/// A capture thread that encodes only when there is room. A keyframe is much
/// larger than the rest, and there is one every 2 s besides those requested.
#[tokio::test]
async fn respecting_readiness_keeps_every_frame_decodable() {
    let _turn = turn().await;
    let net = TestNet {
        rate_bps: Some(10_000_000),
        delay_ms: 10,
        ..LOOPBACK
    };
    let (mut host, mut technician) = connect(net).await;
    let video = host.video_sender();
    let keyframe_wanted = Arc::new(AtomicBool::new(true));
    let wanted = keyframe_wanted.clone();
    let capture = thread::spawn(move || {
        let mut captured = Vec::new();
        let start = Instant::now();
        let mut tick = start;
        while tick < start + 2 * PATIENCE {
            thread::sleep(tick.saturating_duration_since(Instant::now()));
            assert!(video.wait_ready(), "still connected");
            let index = captured.len() as u32;
            let keyframe = wanted.swap(false, Ordering::Relaxed) || index % 120 == 119;
            let frame = frame(index, keyframe, if keyframe { 150_000 } else { 8_000 });
            captured.push(frame.captured_at);
            video.send(frame);
            tick = (tick + FRAME_TIME).max(Instant::now());
        }
        captured
    });
    let mut requests = 0;
    while !capture.is_finished() {
        let event = tokio::time::timeout(FRAME_TIME, host.next_event()).await;
        if let Ok(Some(HostEvent::KeyframeRequested)) = event {
            requests += 1;
            keyframe_wanted.store(true, Ordering::Relaxed);
        }
    }
    let end = Instant::now();
    let captured = capture.join().unwrap();
    // The last ones are still on their way.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let mut decoded = 0;
    let mut newest = None;
    let mut worst = Duration::ZERO;
    while let Ok(seen) = technician.seen.try_recv() {
        if let Seen::Frame(f) = seen
            && f.decodable
        {
            let captured_at = captured[f.index as usize];
            decoded += 1;
            worst = worst.max(f.received_at - captured_at);
            if f.received_at <= end {
                newest = Some(captured_at);
            }
        }
    }
    let age = end - newest.expect("some frame");
    println!(
        "{decoded} of {} decoded, {requests} requests, newest {age:?} old, worst delay {worst:?}",
        captured.len()
    );
    assert!(captured.len() > 200, "{} frames", captured.len());
    assert!(decoded * 100 >= captured.len() * 95);
    assert!(age < Duration::from_millis(500), "{age:?}");
}

/// A quiet screen sends so little that only probing finds out what fits. Here
/// everything does, so it has to find room for 10 Mbps of video.
#[tokio::test]
async fn an_unlimited_network_is_not_taken_for_a_slow_one() {
    let _turn = turn().await;
    let (mut host, _technician) = connect(LOOPBACK).await;
    let start = Instant::now();
    let mut ticks = tokio::time::interval(FRAME_TIME);
    let mut sent = 0;
    let mut estimates = Vec::new();
    while start.elapsed() < 2 * PATIENCE {
        tokio::select! {
            _ = ticks.tick() => {
                host.send_video(frame(sent, sent == 0, 1_300));
                sent += 1;
            }
            event = host.next_event() => {
                if let HostEvent::Bandwidth(bps) = event.expect("still connected") {
                    estimates.push(bps);
                }
            }
        }
    }
    println!("estimates: {estimates:?}");
    let last = *estimates.last().expect("some estimate");
    // Video may use 85 % of it.
    assert!(last > 11_800_000, "{last} bps");
}

/// What it supposes at first is not an estimate, and may be far from what fits.
#[tokio::test]
async fn what_it_supposes_before_measuring_is_not_told() {
    let _turn = turn().await;
    let (mut host, _technician) = connect(LOOPBACK).await;
    let start = Instant::now();
    let mut ticks = tokio::time::interval(FRAME_TIME);
    let mut sent = 0;
    let first = loop {
        assert!(start.elapsed() < PATIENCE, "no estimate");
        tokio::select! {
            _ = ticks.tick() => {
                host.send_video(frame(sent, sent == 0, 1_300));
                sent += 1;
            }
            event = host.next_event() => {
                if let HostEvent::Bandwidth(bps) = event.expect("still connected") {
                    break bps;
                }
            }
        }
    };
    assert_ne!(first, FIRST_ESTIMATE);
}

/// Finding out what fits must not fill the queues of a network where little does.
#[tokio::test]
async fn probing_does_not_delay_a_quiet_screen() {
    let _turn = turn().await;
    for rate in [1_000_000, 5_000_000] {
        let net = TestNet {
            rate_bps: Some(rate),
            ..LOOPBACK
        };
        let (mut host, mut technician) = connect(net).await;
        // 0.6 Mbps.
        let captured = stream(&mut host, 1_300, 2 * PATIENCE).await;
        // Every 5 s it looks for more.
        let settled = captured[0] + Duration::from_secs(4);
        let mut delays = Vec::new();
        while let Ok(seen) = technician.seen.try_recv() {
            if let Seen::Frame(f) = seen
                && captured[f.index as usize] > settled
            {
                delays.push(f.received_at - captured[f.index as usize]);
            }
        }
        delays.sort();
        let worst = *delays.last().expect("some frame");
        println!(
            "{rate} bps: {} frames, p95 {:?}, worst {worst:?}",
            delays.len(),
            delays[delays.len() * 95 / 100]
        );
        assert!(worst < Duration::from_millis(150), "{worst:?}");
    }
}

#[tokio::test]
async fn readiness_follows_the_connection() {
    let _turn = turn().await;
    let (technician, offer) = Technician::new().await;
    let (mut host, answer) = HostPeer::accept_with(&offer, &[], LOOPBACK).await.unwrap();
    assert!(!host.ready_for_video(), "not connected yet");
    let video = host.video_sender();
    let waiting = thread::spawn(move || video.wait_ready());
    let mut technician = technician.start(&answer);
    while next_event(&mut host).await != (HostEvent::Connected { relayed: false }) {}
    assert!(finish(waiting).await);
    while !matches!(technician.next().await, Seen::Connected) {}

    assert!(host.ready_for_video());
    host.send_video(frame(0, true, 100_000));
    assert!(!host.ready_for_video(), "that frame has not left yet");
    technician.next_frame().await;
    let video = host.video_sender();
    assert!(finish(thread::spawn(move || video.wait_ready())).await);
}

/// They leave by the same line, and at once.
#[tokio::test]
async fn messages_take_the_place_of_video() {
    let _turn = turn().await;
    let (mut host, mut technician) = connect(LOOPBACK).await;
    technician.wait_open(3).await;
    let start = Instant::now();
    // They go first, and take more than the 250 ms that messages may.
    for _ in 0..8 {
        host.send(Channel::Control, vec![b' '; MAX_CHANNEL_BYTES])
            .unwrap();
    }
    host.send_video(frame(0, true, 1_000));
    // Those are at the first estimate. What is left of them takes no longer if it
    // falls, and is shorter when it rises after that. The estimates have to be
    // read as they come: only the last one waits.
    let (mut lowest, mut highest) = (FIRST_ESTIMATE, FIRST_ESTIMATE);
    let frame = technician.next_frame();
    tokio::pin!(frame);
    let waited = loop {
        tokio::select! {
            biased;
            event = host.next_event() => {
                if let HostEvent::Bandwidth(bps) = event.expect("still connected") {
                    (lowest, highest) = (lowest.min(bps), highest.max(bps));
                }
            }
            frame = &mut frame => break frame.received_at - start,
        }
    };
    let shorter = f64::from(lowest) / f64::from(highest);
    let least = Duration::from_millis(250).mul_f64(shorter);
    let least = least.saturating_sub(Duration::from_millis(40));
    assert!(waited >= least, "{waited:?} of {least:?}");
}

#[tokio::test]
async fn discarded_frames_leave_room_for_the_next() {
    let _turn = turn().await;
    let (mut host, _technician) = connect(LOOPBACK).await;
    // Nothing before it, so it is not sent.
    host.send_video(frame(0, false, 1_000));
    while next_event(&mut host).await != HostEvent::KeyframeRequested {}
    let video = host.video_sender();
    assert!(finish(thread::spawn(move || video.wait_ready())).await);
}

#[derive(Debug)]
enum Way {
    Close,
    Drop,
    TechnicianLeaves,
}

#[tokio::test]
async fn waiting_for_readiness_stops_with_the_connection() {
    let _turn = turn().await;
    // So slow that a frame keeps the next one waiting for much longer than the
    // test lasts.
    let net = TestNet {
        rate_bps: Some(200_000),
        ..LOOPBACK
    };
    for ending in [Way::Close, Way::Drop, Way::TechnicianLeaves] {
        let (mut host, technician) = connect(net).await;
        let video = host.video_sender();
        host.send_video(frame(0, true, 10_000_000));
        let waiting = {
            let video = video.clone();
            thread::spawn(move || video.wait_ready())
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!waiting.is_finished(), "{ending:?}: did not wait");
        match ending {
            Way::Close => host.close().await,
            Way::Drop => drop(host),
            Way::TechnicianLeaves => {
                drop(technician);
                let lost = HostEvent::Disconnected(Ending::Lost);
                while next_event_within(&mut host, 2 * PATIENCE).await != lost {}
            }
        }
        assert!(!finish(waiting).await, "{ending:?}");
        // It is final, whatever is sent.
        video.send(frame(1, true, 1_000));
        assert!(!video.is_ready() && !video.wait_ready(), "{ending:?}");
    }
}

/// The result of a thread that must end by itself at once.
async fn finish(thread: thread::JoinHandle<bool>) -> bool {
    let deadline = Instant::now() + Duration::from_secs(1);
    while !thread.is_finished() {
        assert!(Instant::now() < deadline, "still waiting");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    thread.join().unwrap()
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

/// Anybody who finds the port can send to it, and packets are always waiting.
#[tokio::test]
async fn a_flood_of_junk_does_not_stop_the_video() {
    let _turn = turn().await;
    // Windows reports the ones that do not fit in the buffer as errors.
    for (bytes, threads) in [(40, 2), (3_000, 2), (3_000, 4)] {
        // It does not look like anything, or it looks like somebody's video.
        let junk = [vec![0xff; bytes], vec![0x80; bytes]];
        let decoded = decoded_under_a_flood(&junk, threads, false).await;
        println!("{decoded} of 120 decoded under {threads} floods of {bytes} bytes");
        assert!(decoded >= 60, "{decoded} with {threads} of {bytes} bytes");
    }
}

/// The address of the technician can be forged, but not its encryption.
#[tokio::test]
async fn a_flood_of_forged_packets_does_not_stop_the_video() {
    let _turn = turn().await;
    // Their first bytes say DTLS, RTP and RTCP.
    let junk = [vec![22; 40], vec![0x80; 40], vec![0x80, 200, 0, 9]];
    let decoded = decoded_under_a_flood(&junk, junk.len(), true).await;
    println!("{decoded} of 120 decoded under forged floods");
    assert!(decoded >= 60, "{decoded}");
}

/// How many of 120 frames arrive in 2 s.
async fn decoded_under_a_flood(junk: &[Vec<u8>], threads: usize, forged: bool) -> u32 {
    let (technician, offer) = Technician::new().await;
    let (mut host, answer) = HostPeer::accept_with(&offer, &[], LOOPBACK).await.unwrap();
    let port = port_of(&answer);
    let mut technician = technician.start(&answer);
    while next_event(&mut host).await != (HostEvent::Connected { relayed: false }) {}
    while !matches!(technician.next().await, Seen::Connected) {}

    let flooding = Arc::new(AtomicBool::new(true));
    let floods: Vec<_> = (0..threads)
        .map(|n| {
            let flooding = flooding.clone();
            let junk = junk[n % junk.len()].clone();
            let socket = if forged {
                technician.same_address.try_clone().unwrap()
            } else {
                UdpSocket::bind("127.0.0.1:0").unwrap()
            };
            thread::spawn(move || {
                while flooding.load(Ordering::Relaxed) {
                    let _ = socket.send_to(&junk, ("127.0.0.1", port));
                }
            })
        })
        .collect();
    stream(&mut host, 8_000, Duration::from_secs(2)).await;
    flooding.store(false, Ordering::Relaxed);
    for flood in floods {
        flood.join().unwrap();
    }
    let mut decoded = 0;
    while let Ok(seen) = technician.seen.try_recv() {
        decoded += u32::from(matches!(seen, Seen::Frame(f) if f.decodable));
    }
    decoded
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
        if event.expect("noticed in 10 s") == Some(HostEvent::Disconnected(Ending::Lost)) {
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

/// The network thread of each connection, stopped until this is dropped.
struct Frozen(Vec<HANDLE>);

impl Frozen {
    fn new() -> Self {
        let mut frozen = Self(Vec::new());
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        // SAFETY: the structure says its size, the handles are closed only once,
        // and those threads belong to this process. The text of a name is lost,
        // which for a test does not matter.
        unsafe {
            let all = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).unwrap();
            let mut more = Thread32First(all, &mut entry);
            while more.is_ok() {
                if entry.th32OwnerProcessID == GetCurrentProcessId() {
                    let access = THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION;
                    let thread = OpenThread(access, false, entry.th32ThreadID).unwrap();
                    let name = GetThreadDescription(thread).unwrap().to_string();
                    if name.unwrap() == "nx-transport" {
                        assert_ne!(SuspendThread(thread), u32::MAX);
                        frozen.0.push(thread);
                    } else {
                        CloseHandle(thread).unwrap();
                    }
                }
                more = Thread32Next(all, &mut entry);
            }
            CloseHandle(all).unwrap();
        }
        assert!(!frozen.0.is_empty(), "no network thread");
        frozen
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        for thread in self.0.drain(..) {
            // SAFETY: it is one of those above, and nobody else closes it.
            unsafe {
                ResumeThread(thread);
                let _ = CloseHandle(thread);
            }
        }
    }
}

/// As with the PC suspended, while Windows goes on keeping what arrives: the
/// first thing that the thread finds on waking is a packet of the technician.
#[tokio::test]
async fn what_arrives_during_a_long_silence_does_not_hide_it() {
    let _turn = turn().await;
    let (mut host, mut technician) = connect(LOOPBACK).await;
    technician.wait_open(3).await;
    technician.send("input", b"before");
    assert_eq!(next_data(&mut host).await.1, b"before");

    let start = Instant::now();
    let frozen = Frozen::new();
    host.send_video(frame(0, true, 5_000));
    // A little more than the longest silence.
    while start.elapsed() < Duration::from_millis(5_500) {
        technician.send("input", b"during");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let silence = start.elapsed();
    drop(frozen);

    // Nothing of what it sent counts, not even as a sign of life.
    let lost = HostEvent::Disconnected(Ending::Lost);
    loop {
        match next_event(&mut host).await {
            HostEvent::Data(..) => panic!("the connection went on"),
            event if event == lost => break,
            _ => {}
        }
    }
    let told = host.silent_for().unwrap();
    assert!(told >= silence, "{told:?} of {silence:?}");
    // And it sees nothing more.
    while let Ok(Some(seen)) = tokio::time::timeout(FRAME_TIME * 30, technician.seen.recv()).await {
        assert!(
            !matches!(seen, Seen::Frame(_)),
            "an image after the silence"
        );
    }
}

/// The same, but nothing of the technician is there on waking: what waited to be
/// sent must not go out before looking at the time.
#[tokio::test]
async fn an_image_that_waited_for_too_long_does_not_go_out() {
    let _turn = turn().await;
    let (mut host, mut technician) = connect(LOOPBACK).await;
    technician.wait_open(3).await;
    let address = technician.same_address.try_clone().unwrap();
    let mut buffer = [0; 2048];

    // One that takes a while to leave, and another that waits for it.
    host.send_video(frame(0, true, 200_000));
    tokio::time::sleep(Duration::from_millis(50)).await;
    host.send_video(frame(1, false, 5_000));
    tokio::time::sleep(Duration::from_millis(20)).await;

    let start = Instant::now();
    let frozen = Frozen::new();
    // It vanishes, and from now on its packets come here.
    drop(technician);
    // A little more than the longest silence.
    tokio::time::sleep(Duration::from_millis(5_500).saturating_sub(start.elapsed())).await;
    while address.recv(&mut buffer).is_ok() {}
    drop(frozen);

    while next_event(&mut host).await != HostEvent::Disconnected(Ending::Lost) {}
    host.close().await;
    // RTP, and not the RTCP that shares its first byte.
    let is_image = |packet: &[u8]| packet[0] >> 6 == 2 && !(192..224).contains(&packet[1]);
    let mut images = 0;
    while let Ok(length) = address.recv(&mut buffer) {
        images += usize::from(is_image(&buffer[..length]));
    }
    assert_eq!(images, 0, "packets of an image after the silence");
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
