//! The client's side through a relay, all of it on 127.0.0.1.

#[allow(dead_code, reason = "each test file uses a part of it")]
mod common;
#[path = "common/relay_server.rs"]
mod relay_server;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use common::{Connected, Seen, Technician, frame};
use nx_protocol::IceServer;
use nx_transport::{HostEvent, HostPeer, TestNet, TransportError, allocate};
use relay_server::{CREDENTIAL, Identity, Relay, TlsFront, USERNAME, slow_network, tls_ice};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{Mutex, MutexGuard};

/// With direct addresses, but only of this PC.
const DIRECT: TestNet = TestNet {
    delay_ms: 0,
    loss_pct: 0.0,
    rate_bps: None,
    loopback_only: true,
    relay_only: false,
    relay_ca: None,
    cut: None,
};
const RELAY_ONLY: TestNet = TestNet {
    relay_only: true,
    ..DIRECT
};
const PATIENCE: Duration = Duration::from_secs(5);
const FRAME_TIME: Duration = Duration::from_micros(16_667);

/// The tests take turns, so that none slows down the ones that measure time.
async fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::const_new(());
    TURN.lock().await
}

/// Connects, and says whether it was through a relay.
async fn connect(ice: &[IceServer], net: TestNet) -> (HostPeer, Connected, bool) {
    let (technician, offer) = Technician::new().await;
    connect_with(technician, &offer, ice, net).await
}

async fn connect_with(
    technician: Technician,
    offer: &str,
    ice: &[IceServer],
    net: TestNet,
) -> (HostPeer, Connected, bool) {
    let (mut host, answer) = HostPeer::accept_with(offer, ice, net).await.unwrap();
    let mut technician = technician.start(&answer);
    let relayed = loop {
        let event = tokio::time::timeout(PATIENCE, host.next_event()).await;
        match event.expect("it connects in time").unwrap() {
            HostEvent::Connected { relayed } => break relayed,
            HostEvent::Disconnected(_) => panic!("disconnected"),
            _ => {}
        }
    };
    while !matches!(technician.next().await, Seen::Connected) {}
    (host, technician, relayed)
}

struct Result {
    sent: usize,
    decoded: usize,
    /// From being captured to being received, in order of arrival.
    delays: Vec<Duration>,
}

impl Result {
    /// Not every image has to arrive: `stream` does not wait to be ready, and
    /// one that comes before the last one has left takes its place. On a busy PC
    /// some do.
    fn assert_it_goes_on(&self) {
        let (decoded, sent) = (self.decoded, self.sent);
        assert!(decoded * 2 >= sent, "{decoded} of {sent}");
    }

    fn percentile(&self, percent: usize) -> Duration {
        let mut sorted = self.delays.clone();
        sorted.sort_unstable();
        sorted[(sorted.len() - 1) * percent / 100]
    }

    fn report(&self, name: &str) {
        println!(
            "{name}: {} of {} decoded, delay p50 {:.1?} p95 {:.1?} worst {:.1?} last {:.1?}",
            self.decoded,
            self.sent,
            self.percentile(50),
            self.percentile(95),
            self.percentile(100),
            self.delays.last().unwrap(),
        );
    }
}

/// Sends 60 frames per second for a while, obeying the requests for keyframes.
async fn stream(
    host: &mut HostPeer,
    technician: &mut Connected,
    bytes: usize,
    time: Duration,
) -> Result {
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
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut result = Result {
        sent: captured.len(),
        decoded: 0,
        delays: Vec::new(),
    };
    while let Ok(seen) = technician.seen.try_recv() {
        if let Seen::Frame(frame) = seen {
            result.decoded += usize::from(frame.decodable);
            let delay = frame.received_at - captured[frame.index as usize];
            result.delays.push(delay);
        }
    }
    result
}

/// What a TLS relay needs to be trusted, with no direct addresses.
fn trusting(identity: &Identity) -> TestNet {
    TestNet {
        relay_ca: Some(identity.authority),
        ..RELAY_ONLY
    }
}

/// Swallows all that it gets. The first one is by UDP and the second by TLS.
async fn silent_relays() -> (UdpSocket, TcpListener, IceServer) {
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut server = relay_server::ice(format!("turn:{}", udp.local_addr().unwrap()));
    server.urls.extend(tls_ice(tcp.local_addr().unwrap()).urls);
    (udp, tcp, server)
}

#[tokio::test]
async fn connects_through_udp_relay() {
    let _turn = turn().await;
    let relay = Relay::start().await;
    let (mut host, mut technician, relayed) = connect(&[relay.ice()], RELAY_ONLY).await;
    assert!(relayed);
    assert_eq!(relay.allocations().await, 1);
    let result = stream(&mut host, &mut technician, 5_000, Duration::from_secs(1)).await;
    result.assert_it_goes_on();

    host.close().await;
    assert_eq!(relay.allocations().await, 0, "it was not released");
}

#[tokio::test]
async fn connects_through_tls_relay() {
    let _turn = turn().await;
    let relay = Relay::start().await;
    let identity = Identity::of("127.0.0.1");
    let front = TlsFront::start(relay.address, &identity, &[]).await;
    let (mut host, mut technician, relayed) = connect(&[front.ice()], trusting(&identity)).await;
    assert!(relayed);
    let result = stream(&mut host, &mut technician, 5_000, Duration::from_secs(1)).await;
    result.assert_it_goes_on();

    host.close().await;
    assert_eq!(relay.allocations().await, 0, "it was not released");
}

#[tokio::test]
async fn prefers_direct_path() {
    let _turn = turn().await;
    let relay = Relay::start().await;
    let (host, _technician, relayed) = connect(&[relay.ice()], DIRECT).await;
    assert!(!relayed);
    assert_eq!(relay.allocations().await, 1, "it had both");
    host.close().await;
}

/// The offer says which addresses belong to a relay of the technician's.
#[tokio::test]
async fn the_technicians_relay_counts_as_relayed() {
    let _turn = turn().await;
    let (technician, offer) = Technician::new().await;
    let offer = offer.replace("typ host", "typ relay raddr 0.0.0.0 rport 0");
    let (host, _technician, relayed) = connect_with(technician, &offer, &[], DIRECT).await;
    assert!(relayed);
    host.close().await;
}

#[tokio::test]
async fn rejects_invalid_certificate() {
    let relay = Relay::start().await;
    let identity = Identity::self_signed("127.0.0.1");
    let front = TlsFront::start(relay.address, &identity, &[]).await;
    let result = allocate(&front.ice()).await;
    assert_eq!(result.err(), Some(TransportError::RelayUntrusted));
    assert_eq!(front.heard.load(Ordering::Relaxed), 0, "it sent something");
}

/// A valid certificate, but of another server.
#[tokio::test]
async fn rejects_the_certificate_of_another_name() {
    let _turn = turn().await;
    let relay = Relay::start().await;
    let identity = Identity::of("relay.example");
    let front = TlsFront::start(relay.address, &identity, &[]).await;
    let net = TestNet {
        relay_only: false,
        ..trusting(&identity)
    };
    let (host, _technician, relayed) = connect(&[front.ice()], net).await;
    assert!(!relayed);
    assert_eq!(front.heard.load(Ordering::Relaxed), 0, "it sent something");
    assert_eq!(relay.allocations().await, 0);
    host.close().await;
}

#[tokio::test]
async fn wrong_credentials_are_refused_and_not_repeated() {
    let relay = Relay::start().await;
    let mut server = relay.ice();
    server.credential = "not-the-credential".into();
    let started = Instant::now();
    let error = allocate(&server).await.err().expect("refused");
    assert_eq!(error, TransportError::RelayRefused);
    assert!(started.elapsed() < Duration::from_secs(1));
    let text = format!("{error} {error:?} {server:?}");
    assert!(!text.contains("not-the-credential"));
    assert!(!format!("{error} {error:?}").contains(USERNAME));
    assert!(!format!("{:?}", relay.ice()).contains(CREDENTIAL));
}

#[tokio::test]
async fn only_known_kinds_of_relay_are_used() {
    for url in [
        "stun:127.0.0.1:3478",
        "turn:127.0.0.1:3478?transport=tcp",
        "turns:127.0.0.1:443?transport=udp",
        "turn:",
        "turn:127.0.0.1:99999",
        "https://127.0.0.1",
        "",
    ] {
        let result = allocate(&relay_server::ice(url.into())).await;
        assert_eq!(
            result.err(),
            Some(TransportError::RelayUnsupported),
            "{url}"
        );
    }
}

#[tokio::test]
async fn an_unreachable_relay_does_not_prevent_a_direct_session() {
    let _turn = turn().await;
    let (_udp, _tcp, server) = silent_relays().await;
    let started = Instant::now();
    let (technician, offer) = Technician::new().await;
    let answer = HostPeer::accept_with(&offer, std::slice::from_ref(&server), DIRECT).await;
    let waited = started.elapsed();
    assert!(waited < Duration::from_millis(2_300), "{waited:?}");
    drop((technician, answer));

    let (host, _technician, relayed) = connect(&[server], DIRECT).await;
    assert!(!relayed);
    let started = Instant::now();
    host.close().await;
    let waited = started.elapsed();
    assert!(waited < Duration::from_secs(1), "{waited:?} to close");
}

/// UDP is blocked, as in many companies, but TLS works.
#[tokio::test]
async fn tls_takes_over_when_udp_is_blocked() {
    let _turn = turn().await;
    let relay = Relay::start().await;
    let identity = Identity::of("127.0.0.1");
    let front = TlsFront::start(relay.address, &identity, &[]).await;
    let blocked = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut server = front.ice();
    let udp = format!("turn:{}?transport=udp", blocked.local_addr().unwrap());
    server.urls.insert(0, udp);
    let started = Instant::now();
    let (host, _technician, relayed) = connect(&[server], trusting(&identity)).await;
    assert!(relayed);
    let waited = started.elapsed();
    assert!(waited < Duration::from_millis(1_500), "{waited:?}");
    host.close().await;
}

/// With both, only the one by UDP stays.
#[tokio::test]
async fn udp_is_preferred_and_the_other_one_released() {
    let _turn = turn().await;
    let relay = Relay::start().await;
    let identity = Identity::of("127.0.0.1");
    let front = TlsFront::start(relay.address, &identity, &[]).await;
    let servers = [front.ice(), relay.ice()];
    let (mut host, mut technician, relayed) = connect(&servers, trusting(&identity)).await;
    assert!(relayed);
    let before = front.heard.load(Ordering::Relaxed);
    let result = stream(&mut host, &mut technician, 5_000, Duration::from_secs(1)).await;
    result.assert_it_goes_on();
    let by_tls = front.heard.load(Ordering::Relaxed) - before;
    // Not even one image.
    assert!(by_tls < 5_000, "{by_tls} bytes by TLS");
    assert_eq!(relay.allocations().await, 1);
    host.close().await;
    assert_eq!(relay.allocations().await, 0);
}

/// 12 Mbps.
#[tokio::test]
async fn relays_carry_all_the_video() {
    let _turn = turn().await;
    let relay = Relay::start().await;
    let identity = Identity::of("127.0.0.1");
    let front = TlsFront::start(relay.address, &identity, &[]).await;
    let cases = [
        ("direct", vec![], DIRECT),
        ("relay by UDP", vec![relay.ice()], RELAY_ONLY),
        ("relay by TLS", vec![front.ice()], trusting(&identity)),
    ];
    for (name, ice, net) in cases {
        let (mut host, mut technician, relayed) = connect(&ice, net).await;
        assert_eq!(relayed, !ice.is_empty(), "{name}");
        // Until the capacity is known, there is less video than asked for, also
        // without a relay. So the start does not count.
        let start = Duration::from_secs(6);
        stream(&mut host, &mut technician, 25_000, start)
            .await
            .report(&format!("{name}, start"));
        let time = Duration::from_secs(3);
        let result = stream(&mut host, &mut technician, 25_000, time).await;
        result.report(name);
        assert!(result.decoded * 100 >= result.sent * 90, "{name}");
        assert!(result.percentile(95) < Duration::from_millis(100), "{name}");
        host.close().await;
    }
}

/// A slow network after the relay's TCP makes packets wait in this PC, where
/// nothing is lost. If many did, the images would come later and later.
#[tokio::test]
async fn a_slow_relay_by_tls_does_not_accumulate_delay() {
    let _turn = turn().await;
    // On a busy PC one in 50 goes over these limits by itself. Without a limit to
    // what waits here all of them do: they are 0.7 s and over 2.2 s.
    for attempt in 1.. {
        let result = through_a_falling_network().await;
        let limits = [(50, 500), (100, 2_000)];
        let within = |(percent, ms)| result.percentile(percent) < Duration::from_millis(ms);
        let recovers = *result.delays.last().unwrap() < Duration::from_millis(400);
        if limits.into_iter().all(within) && recovers {
            break;
        }
        assert!(attempt < 3, "it accumulates delay each time");
    }
}

/// The images of a while with a relay by TLS that has just got much slower.
async fn through_a_falling_network() -> Result {
    let relay = Relay::start().await;
    let identity = Identity::of("127.0.0.1");
    let front = TlsFront::start(relay.address, &identity, &[]).await;
    let rate = Arc::new(AtomicU32::new(10_000_000));
    let slow = slow_network(front.address, rate.clone()).await;
    let (mut host, mut technician, _) = connect(&[tls_ice(slow)], trusting(&identity)).await;
    let time = Duration::from_secs(4);
    let result = stream(&mut host, &mut technician, 10_000, time).await;
    result.report("TLS at 10 Mbps");
    assert!(result.percentile(100) < Duration::from_millis(300));

    // From twice what is sent to less than a quarter, without a warning.
    rate.store(1_000_000, Ordering::Relaxed);
    let result = stream(&mut host, &mut technician, 10_000, time).await;
    result.report("TLS falling to 1 Mbps");
    assert!(result.decoded > 20, "{} decoded", result.decoded);
    host.close().await;
    result
}

/// All that a relay can say wrong without breaking the stream.
#[tokio::test]
async fn nonsense_from_the_relay_does_not_stop_the_video() {
    let _turn = turn().await;
    let mut noise = Vec::new();
    // Far more than any packet.
    noise.extend([0x40, 0x00, 0xff, 0xff]);
    noise.extend([0; 65_536]);
    // For a channel that does not exist.
    noise.extend([0x4f, 0xff, 0, 4, 1, 2, 3, 4]);
    // In a channel of the reserved ones.
    noise.extend([0x7f, 0xff, 0, 4, 1, 2, 3, 4]);
    let stun = |kind: u16, body: &[u8]| {
        let mut message = kind.to_be_bytes().to_vec();
        message.extend((body.len() as u16).to_be_bytes());
        message.extend([0x21, 0x12, 0xa4, 0x42]);
        message.extend([7; 12]);
        message.extend(body);
        message
    };
    // A request, data from nobody, an answer to nothing, an attribute larger
    // than its message, and STUN without its mark.
    noise.extend(stun(0x0001, &[]));
    noise.extend(stun(0x0017, &[]));
    noise.extend(stun(0x0103, &[]));
    noise.extend(stun(0x0103, &[0, 9, 0xff, 0xff]));
    noise.extend([0; 20]);
    let noise = Box::leak(noise.into_boxed_slice());

    let relay = Relay::start().await;
    let identity = Identity::of("127.0.0.1");
    let front = TlsFront::start(relay.address, &identity, noise).await;
    let (mut host, mut technician, relayed) = connect(&[front.ice()], trusting(&identity)).await;
    assert!(relayed);
    let result = stream(&mut host, &mut technician, 5_000, Duration::from_secs(2)).await;
    result.report("nonsense from the relay");
    assert!(result.decoded * 100 >= result.sent * 90);
    host.close().await;
}

/// Anybody that the relay lets through can send to its address.
#[tokio::test]
async fn a_flood_through_the_relay_does_not_stop_the_video() {
    let _turn = turn().await;
    let relay = Relay::start().await;
    let (technician, offer) = Technician::new().await;
    let accepted = HostPeer::accept_with(&offer, &[relay.ice()], RELAY_ONLY).await;
    let (mut host, answer) = accepted.unwrap();
    let candidate = answer.lines().find(|l| l.starts_with("a=candidate:"));
    let port = candidate.unwrap().split(' ').nth(5).unwrap();
    let target = format!("127.0.0.1:{port}");
    let mut technician = technician.start(&answer);
    while !matches!(technician.next().await, Seen::Connected) {}

    let stop = Arc::new(AtomicBool::new(false));
    let floods: Vec<_> = [40, 3_000]
        .into_iter()
        .map(|length| {
            let (stop, target) = (stop.clone(), target.clone());
            std::thread::spawn(move || {
                let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
                while !stop.load(Ordering::Relaxed) {
                    let _ = socket.send_to(&vec![0xff; length], &target);
                }
            })
        })
        .collect();
    let result = stream(&mut host, &mut technician, 5_000, Duration::from_secs(2)).await;
    stop.store(true, Ordering::Relaxed);
    for flood in floods {
        flood.join().unwrap();
    }
    result.report("flood through the relay");
    assert!(result.decoded * 2 >= result.sent);
    host.close().await;
}
