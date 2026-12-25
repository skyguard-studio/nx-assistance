//! A long session through a relay by UDP, in simulated time: what the client
//! asked for expires at the relay unless it is renewed.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use stun::attributes::{ATTR_CHANNEL_NUMBER, ATTR_NONCE, ATTR_REALM};
use stun::error_code::{ErrorCode, ErrorCodeAttribute};
use stun::message::{
    CLASS_ERROR_RESPONSE, CLASS_INDICATION, CLASS_SUCCESS_RESPONSE, Getter, METHOD_ALLOCATE,
    METHOD_CHANNEL_BIND, METHOD_CREATE_PERMISSION, METHOD_DATA, METHOD_REFRESH, Message,
    MessageType, Method, Setter, is_message,
};
use stun::textattrs::TextAttribute;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until, timeout};
use turn::proto::data::Data;
use turn::proto::lifetime::Lifetime;
use turn::proto::peeraddr::PeerAddress;
use turn::proto::relayaddr::RelayedAddress;

use super::path::RelayPath;
use super::{Relay, Wire};

pub(super) const LOCAL: SocketAddr = address(1);
const SERVER: SocketAddr = address(2);
const RELAYED: SocketAddr = address(3);
const TECHNICIAN: SocketAddr = address(4);

/// What RFC 8656 says.
const ALLOCATION: Duration = Duration::from_secs(600);
const CHANNEL: Duration = Duration::from_secs(600);
const PERMISSION: Duration = Duration::from_secs(300);

/// Between two packets of the session.
const EVERY: Duration = Duration::from_millis(50);
/// The first byte of a packet of video.
const VIDEO: u8 = 0x80;

const fn address(last: u8) -> SocketAddr {
    SocketAddr::new(
        IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, last)),
        1000 + last as u16,
    )
}

#[derive(Clone)]
struct Faults {
    /// How long it takes from here to the relay, and back.
    one_way: Duration,
    /// How long a nonce is good for.
    nonce: Duration,
    /// Windows refuses to send for 300 ms from each of these.
    unsendable: Vec<Duration>,
    /// Answers to lose: how many, to what, and from when on.
    lost: Vec<(usize, Method, Duration)>,
}

impl Default for Faults {
    fn default() -> Self {
        Self {
            one_way: Duration::from_millis(20),
            nonce: Duration::from_secs(100_000),
            unsendable: Vec::new(),
            lost: Vec::new(),
        }
    }
}

/// What the relay saw.
#[derive(Default)]
struct Log {
    /// Those that it accepted.
    renewed: HashMap<u16, usize>,
    stale: usize,
    lost: usize,
    refused_by_windows: usize,
}

/// Both directions between this PC and the relay.
pub(super) struct Network {
    start: Instant,
    faults: Faults,
    log: Arc<Mutex<Log>>,
    up: mpsc::UnboundedSender<(Instant, Vec<u8>)>,
    down: tokio::sync::Mutex<mpsc::UnboundedReceiver<(Instant, Vec<u8>)>>,
}

impl Network {
    pub(super) fn send(&self, message: &[u8]) -> io::Result<usize> {
        const WSAEHOSTUNREACH: i32 = 10065;
        let now = self.start.elapsed();
        let unsendable = |from: &Duration| (*from..*from + ms(300)).contains(&now);
        if self.faults.unsendable.iter().any(unsendable) {
            self.log.lock().unwrap().refused_by_windows += 1;
            return Err(io::Error::from_raw_os_error(WSAEHOSTUNREACH));
        }
        let arrival = Instant::now() + self.faults.one_way;
        let _ = self.up.send((arrival, message.to_vec()));
        Ok(message.len())
    }

    pub(super) async fn receive(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut down = self.down.lock().await;
        let next = down.recv().await;
        let (arrival, message) = next.ok_or(io::ErrorKind::UnexpectedEof)?;
        sleep_until(arrival).await;
        buffer[..message.len()].copy_from_slice(&message);
        Ok(message.len())
    }
}

/// A relay that forgets what is not renewed. The technician behind it sends
/// back all that it gets.
struct Server {
    start: Instant,
    faults: Faults,
    log: Arc<Mutex<Log>>,
    nonce: (usize, Instant),
    allocation: Instant,
    permission: Instant,
    /// Number and expiry. There is only one technician.
    channel: Option<(u16, Instant)>,
}

impl Server {
    async fn run(
        mut self,
        mut up: mpsc::UnboundedReceiver<(Instant, Vec<u8>)>,
        down: mpsc::UnboundedSender<(Instant, Vec<u8>)>,
    ) {
        while let Some((arrival, message)) = up.recv().await {
            sleep_until(arrival).await;
            if let Some(answer) = self.answer(&message) {
                let _ = down.send((Instant::now() + self.faults.one_way, answer));
            }
        }
    }

    fn answer(&mut self, raw: &[u8]) -> Option<Vec<u8>> {
        let now = Instant::now();
        let open = self.allocation > now && self.permission > now;
        if !is_message(raw) {
            let number = u16::from_be_bytes([raw[0], raw[1]]);
            let length = usize::from(u16::from_be_bytes([raw[2], raw[3]]));
            let bound = self
                .channel
                .is_some_and(|(n, until)| n == number && until > now);
            return (bound && open).then(|| self.echo(&raw[4..4 + length]));
        }
        let mut message = Message::new();
        message.raw = raw.to_vec();
        message.decode().unwrap();
        if message.typ.class == CLASS_INDICATION {
            let mut data = Data::default();
            data.get_from(&message).unwrap();
            return open.then(|| self.echo(&data.0));
        }

        let method = message.typ.method;
        let answer = self.answer_request(&message);
        let since = self.start.elapsed();
        let mut log = self.log.lock().unwrap();
        for (times, of, from) in &mut self.faults.lost {
            if *of == method && since >= *from && *times > 0 {
                *times -= 1;
                log.lost += 1;
                return None;
            }
        }
        Some(answer)
    }

    fn answer_request(&mut self, request: &Message) -> Vec<u8> {
        let now = Instant::now();
        let method = request.typ.method;
        if now >= self.nonce.1 {
            self.nonce = (self.nonce.0 + 1, now + self.faults.nonce);
        }
        let nonce = format!("nonce {}", self.nonce.0);
        let failure = |code| {
            build(
                request,
                CLASS_ERROR_RESPONSE,
                vec![
                    Box::new(ErrorCodeAttribute {
                        code: ErrorCode(code),
                        reason: Vec::new(),
                    }),
                    Box::new(TextAttribute::new(ATTR_NONCE, nonce.clone())),
                    Box::new(TextAttribute::new(ATTR_REALM, "test".to_owned())),
                ],
            )
        };
        match TextAttribute::get_from_as(request, ATTR_NONCE) {
            Err(_) => return failure(401),
            Ok(given) if given.text != nonce => {
                self.log.lock().unwrap().stale += 1;
                return failure(438);
            }
            Ok(_) => {}
        }
        if method != METHOD_ALLOCATE && self.allocation <= now {
            return failure(437);
        }
        let mut contents: Vec<Box<dyn Setter>> = Vec::new();
        match method {
            METHOD_ALLOCATE | METHOD_REFRESH => {
                self.allocation = now + ALLOCATION;
                contents.push(Box::new(Lifetime(ALLOCATION)));
                contents.push(Box::new(RelayedAddress {
                    ip: RELAYED.ip(),
                    port: RELAYED.port(),
                }));
            }
            METHOD_CREATE_PERMISSION => self.permission = now + PERMISSION,
            METHOD_CHANNEL_BIND => {
                let number = request.get(ATTR_CHANNEL_NUMBER).unwrap();
                let number = u16::from_be_bytes([number[0], number[1]]);
                if self
                    .channel
                    .is_some_and(|(n, until)| n != number && until > now)
                {
                    return failure(400);
                }
                self.channel = Some((number, now + CHANNEL));
                self.permission = now + PERMISSION;
            }
            _ => panic!("unexpected {}", request.typ),
        }
        let mut log = self.log.lock().unwrap();
        *log.renewed.entry(method.value()).or_default() += 1;
        build(request, CLASS_SUCCESS_RESPONSE, contents)
    }

    fn echo(&self, contents: &[u8]) -> Vec<u8> {
        if let Some((number, until)) = self.channel
            && until > Instant::now()
        {
            let mut message = number.to_be_bytes().to_vec();
            message.extend((contents.len() as u16).to_be_bytes());
            message.extend(contents);
            return message;
        }
        let mut message = Message::new();
        let kind = MessageType::new(METHOD_DATA, CLASS_INDICATION);
        let peer = PeerAddress {
            ip: TECHNICIAN.ip(),
            port: TECHNICIAN.port(),
        };
        message
            .build(&[
                Box::new(kind),
                Box::new(peer),
                Box::new(Data(contents.to_vec())),
            ])
            .unwrap();
        message.raw
    }
}

fn build(
    request: &Message,
    class: stun::message::MessageClass,
    contents: Vec<Box<dyn Setter>>,
) -> Vec<u8> {
    let mut setters: Vec<Box<dyn Setter>> = vec![
        Box::new(request.clone()),
        Box::new(MessageType::new(request.typ.method, class)),
    ];
    setters.extend(contents);
    let mut message = Message::new();
    message.build(&setters).unwrap();
    message.raw
}

trait Value {
    fn value(&self) -> u16;
}

impl Value for Method {
    fn value(&self) -> u16 {
        MessageType::new(*self, CLASS_SUCCESS_RESPONSE).value()
    }
}

const fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

const fn s(s: u64) -> Duration {
    Duration::from_secs(s)
}

async fn open(faults: Faults) -> (RelayPath, Arc<Mutex<Log>>) {
    let start = Instant::now();
    let log = Arc::new(Mutex::new(Log::default()));
    let (up, up_rx) = mpsc::unbounded_channel();
    let (down_tx, down) = mpsc::unbounded_channel();
    let server = Server {
        start,
        faults: faults.clone(),
        log: log.clone(),
        nonce: (0, start + faults.nonce),
        allocation: start,
        permission: start,
        channel: None,
    };
    tokio::spawn(server.run(up_rx, down_tx));
    let network = Network {
        start,
        faults,
        log: log.clone(),
        up,
        down: tokio::sync::Mutex::new(down),
    };
    let wire = Wire::Simulated(network);
    let relay = Relay::open(wire, SERVER, "user".to_owned(), "password".to_owned()).await;
    (RelayPath::new(relay.unwrap()).unwrap(), log)
}

async fn receive(path: &mut RelayPath) -> Vec<u8> {
    let packet = std::future::poll_fn(|cx| path.poll_receive(cx)).await;
    let packet = packet.expect("the path ended");
    assert_eq!(packet.source, TECHNICIAN);
    packet.contents
}

/// Sends and receives for `time`. Returns the longest time without receiving.
async fn converse(path: &mut RelayPath, time: Duration) -> Duration {
    let start = Instant::now();
    let mut ticks = tokio::time::interval(EVERY);
    let (mut last, mut longest) = (start, Duration::ZERO);
    while start.elapsed() < time {
        tokio::select! {
            _ = ticks.tick() => path.send(TECHNICIAN, &[VIDEO; 100]),
            _ = receive(path) => {
                longest = longest.max(last.elapsed());
                last = Instant::now();
            }
        }
    }
    longest.max(last.elapsed())
}

/// Leaves nothing on its way.
async fn drain(path: &mut RelayPath, mut seen: impl FnMut(Vec<u8>)) {
    while let Ok(packet) = timeout(s(1), receive(path)).await {
        seen(packet);
    }
}

/// Past every expiry more than twice, also with an answer of each kind lost.
#[tokio::test(start_paused = true)]
async fn a_long_session_renews_all_it_has() {
    let (mut path, log) = open(Faults {
        nonce: s(550),
        lost: vec![
            (1, METHOD_CREATE_PERMISSION, s(100)),
            (1, METHOD_REFRESH, s(200)),
            (1, METHOD_CHANNEL_BIND, s(200)),
        ],
        ..Faults::default()
    })
    .await;
    let longest = converse(&mut path, s(25 * 60)).await;
    let log = log.lock().unwrap();
    println!("longest silence {longest:?}, {} stale nonces", log.stale);
    assert!(longest < ms(600), "{longest:?}");
    assert_eq!(log.lost, 3);
    assert!(log.stale >= 2, "{}", log.stale);
    for (method, least) in [
        (METHOD_CREATE_PERMISSION, 12),
        (METHOD_REFRESH, 4),
        (METHOD_CHANNEL_BIND, 2),
    ] {
        let times = log.renewed[&method.value()];
        assert!(times >= least, "{method}: {times}");
    }
}

/// At any moment, and while each of the three is being renewed.
#[tokio::test(start_paused = true)]
async fn a_moment_when_windows_does_not_send_only_loses_packets() {
    let mut failures = 0;
    for at in [60_000, 119_900, 299_900, 300_050, 300_100, 300_200].map(ms) {
        let (mut path, log) = open(Faults {
            unsendable: vec![at],
            ..Faults::default()
        })
        .await;
        // The allocation would expire at 600 s.
        let longest = converse(&mut path, s(11 * 60)).await;
        println!("from {at:?}: longest silence {longest:?}");
        assert!(log.lock().unwrap().refused_by_windows > 0);
        failures += usize::from(longest > s(1));
    }
    assert_eq!(failures, 0);
}

/// The client gives up after 7 requests without an answer, but the relay goes on
/// using the channel, so the client must not have forgotten it.
#[tokio::test(start_paused = true)]
async fn a_channel_renewal_without_answers_does_not_end_reception() {
    let (mut path, log) = open(Faults {
        lost: vec![(7, METHOD_CHANNEL_BIND, s(200))],
        ..Faults::default()
    })
    .await;
    // Nothing is sent meanwhile, for some 8 s.
    let longest = converse(&mut path, s(25 * 60)).await;
    println!("longest silence {longest:?}");
    assert_eq!(log.lock().unwrap().lost, 7);
    assert!(longest < s(10), "{longest:?}");
}

/// A renewal holds the packets up for as long as the relay takes to answer.
#[tokio::test(start_paused = true)]
async fn video_held_up_by_a_renewal_is_not_sent_late() {
    let one_way = ms(70);
    let (mut path, _) = open(Faults {
        one_way,
        ..Faults::default()
    })
    .await;
    // Beyond the first permission and the binding of the channel.
    converse(&mut path, s(119)).await;
    drain(&mut path, |_| {}).await;

    let start = Instant::now();
    let (mut sent, mut others, mut held_up) = (0_usize, 0, Vec::new());
    let mut seen = |packet: Vec<u8>| {
        let sent_at = u32::from_be_bytes(packet[1..].try_into().unwrap());
        if packet[0] == VIDEO {
            held_up.push(start.elapsed() - ms(sent_at.into()) - one_way * 2);
        } else {
            others += 1;
        }
    };
    let mut ticks = tokio::time::interval(ms(10));
    while start.elapsed() < s(2) {
        tokio::select! {
            _ = ticks.tick() => {
                // Every fourth packet is not video but of another kind.
                let kind = if sent % 4 == 0 { 20 } else { VIDEO };
                sent += 1;
                let now = start.elapsed().as_millis() as u32;
                path.send(TECHNICIAN, &[&[kind], now.to_be_bytes().as_slice()].concat());
            }
            packet = receive(&mut path) => seen(packet),
        }
    }
    drain(&mut path, seen).await;
    let video = held_up.len();
    let late = held_up.iter().filter(|time| **time > ms(60)).count();
    let longest = held_up.iter().max();
    println!("of {sent}: {others} others, {video} of video, {late} late, {longest:?} at most");
    assert_eq!(others, sent.div_ceil(4), "only video may be lost");
    assert!(video < sent * 3 / 4, "the renewal held nothing up");
    // One is already with the client when the renewal begins.
    assert!(late <= 1, "{late} late");
}
