//! The address that others see this PC with, for two PCs in different networks.
//! All of it on 127.0.0.1.

#[allow(dead_code, reason = "each test file uses a part of it")]
mod common;
#[path = "common/routers.rs"]
mod routers;

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use common::{CONNECTING, Seen, Technician};
use nx_protocol::IceServer;
use nx_transport::{HostEvent, HostPeer, TestNet};
use routers::{Internet, answer_to, is_question};
use tokio::net::UdpSocket;

const NET: TestNet = TestNet {
    delay_ms: 0,
    loss_pct: 0.0,
    rate_bps: None,
    loopback_only: true,
    relay_only: false,
    relay_ca: None,
    cut: None,
};
/// Of nobody: it is kept for examples.
const PUBLIC: &str = "203.0.113.7:4321";

fn ice(relay: SocketAddr) -> Vec<IceServer> {
    vec![IceServer {
        urls: vec![format!("turn:{relay}?transport=udp")],
        username: "the-username".into(),
        credential: "the-credential".into(),
    }]
}

/// Address and port of the candidates of that kind.
fn candidates(sdp: &str, kind: &str) -> Vec<String> {
    let fields = sdp
        .lines()
        .filter_map(|line| line.strip_prefix("a=candidate:"))
        .map(|line| line.split(' ').collect::<Vec<_>>());
    fields
        .filter(|fields| fields[7] == kind)
        .map(|fields| format!("{}:{}", fields[4], fields[5]))
        .collect()
}

#[derive(Debug, Clone, Copy)]
enum Server {
    Silent,
    Says(&'static str),
    /// Says it when asked again: the first question got lost.
    SaysLate(&'static str),
    /// It answers to something that nobody asked.
    OtherQuestion,
    /// Somebody else says it, who knows even the question.
    SomebodyElse,
    /// After all of that, and more.
    SaysAmongJunk(&'static str),
}

impl Server {
    /// A relay that gives nothing else.
    async fn start(self) -> SocketAddr {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let somebody_else = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buffer = [0; 2048];
            let mut heard = 0;
            loop {
                let Ok((length, source)) = socket.recv_from(&mut buffer).await else {
                    continue;
                };
                let question = &buffer[..length];
                if !is_question(question) {
                    continue;
                }
                heard += 1;
                let good = |address: &str| answer_to(question, address.parse().unwrap());
                let mut other = good(PUBLIC);
                other[19] ^= 1;
                let mut refusal = good(PUBLIC);
                refusal[1] |= 0x10;
                let (own, wrong) = match self {
                    Self::Silent => (vec![], vec![]),
                    Self::Says(address) => (vec![good(address)], vec![]),
                    Self::SaysLate(_) if heard == 1 => (vec![], vec![]),
                    Self::SaysLate(address) => (vec![good(address)], vec![]),
                    Self::OtherQuestion => (vec![other, refusal], vec![]),
                    Self::SomebodyElse => (vec![], vec![good(PUBLIC)]),
                    Self::SaysAmongJunk(address) => {
                        let mut short = good(PUBLIC);
                        short.pop();
                        let own = vec![vec![], vec![1; 3000], other, refusal, short, good(address)];
                        (own, vec![good(PUBLIC)])
                    }
                };
                for message in wrong {
                    somebody_else.send_to(&message, source).await.unwrap();
                }
                for message in own {
                    socket.send_to(&message, source).await.unwrap();
                }
            }
        });
        address
    }
}

#[tokio::test]
async fn the_answer_says_the_address_that_others_see() {
    let mut cases = Vec::new();
    for (server, expected) in [
        (Server::Says(PUBLIC), Some(PUBLIC)),
        (Server::SaysLate(PUBLIC), Some(PUBLIC)),
        (
            Server::SaysAmongJunk("198.51.100.9:50000"),
            Some("198.51.100.9:50000"),
        ),
        (Server::Silent, None),
        (Server::OtherQuestion, None),
        (Server::SomebodyElse, None),
        (Server::Says("0.0.0.0:4321"), None),
        (Server::Says("224.0.0.1:4321"), None),
        (Server::Says("255.255.255.255:4321"), None),
        (Server::Says("203.0.113.7:0"), None),
    ] {
        cases.push(tokio::spawn(async move {
            let ice = ice(server.start().await);
            let (_technician, offer) = Technician::new().await;
            let started = Instant::now();
            let accepted = HostPeer::accept_with(&offer, &ice, NET).await;
            let waited = started.elapsed();
            let (_host, answer) = accepted.unwrap();
            let public = candidates(&answer, "srflx");
            assert_eq!(public, Vec::from_iter(expected), "{server:?}");
            assert_eq!(candidates(&answer, "host").len(), 1, "{server:?}");
            // As long as a relay that does not answer.
            assert!(waited < Duration::from_millis(2_300), "{waited:?}");
        }));
    }
    for case in cases {
        case.await.unwrap();
    }
}

/// Whether two PCs behind a router each find each other in that time, with no
/// relay.
async fn connects_through(internet: &Internet, within: Duration) -> bool {
    let (technician, offer) = Technician::behind(|own| internet.public_of(own)).await;
    // The addresses inside each home mean nothing outside it.
    let outside = |sdp: &str| {
        let lines = sdp.lines().filter(|line| !line.contains(" typ host"));
        lines.flat_map(|line| [line, "\r\n"]).collect::<String>()
    };
    let offer = outside(&offer);
    assert_eq!(candidates(&offer, "host").len(), 0);
    assert_eq!(candidates(&offer, "srflx").len(), 1);
    let accepted = HostPeer::accept_with(&offer, &ice(internet.server), NET).await;
    let (mut host, answer) = accepted.unwrap();
    let mut technician = technician.start(&outside(&answer));
    let connected = tokio::time::timeout(within, async {
        loop {
            match host.next_event().await {
                Some(HostEvent::Connected { relayed }) => {
                    assert!(!relayed);
                    break true;
                }
                Some(HostEvent::Disconnected(_)) | None => break false,
                Some(_) => {}
            }
        }
    });
    if !connected.await.unwrap_or(false) {
        return false;
    }
    while !matches!(technician.next().await, Seen::Connected) {}
    technician.wait_open(3).await;
    true
}

#[tokio::test]
async fn two_pcs_behind_routers_need_no_relay() {
    let internet = Internet::start(true).await;
    assert!(connects_through(&internet, CONNECTING).await);
}

/// It is the address that others see what does it, and not the routers.
#[tokio::test]
async fn without_that_address_they_do_need_one() {
    let internet = Internet::start(false).await;
    assert!(!connects_through(&internet, Duration::from_secs(4)).await);
}
