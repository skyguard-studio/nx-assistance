//! An internet with a router in front of each PC, all of it on 127.0.0.1.
//!
//! What a PC sends leaves with the address that its router gives it, always the
//! same one. A router lets in only what comes from an address and port that its
//! PC has already sent something to, as those of most homes do.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use tokio::net::UdpSocket;
use tokio::task::JoinSet;

/// More than the sockets of a test: some of them are of attempts to get a relay.
const ROUTERS: usize = 8;

pub struct Internet {
    /// Tells whoever asks which address it sees them with.
    pub server: SocketAddr,
    network: Arc<Network>,
    /// They stop when this is dropped.
    _carriers: JoinSet<()>,
}

struct Network {
    /// The server, and then the outside of each router.
    sockets: Vec<UdpSocket>,
    server_answers: bool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The router of each PC, by its address inside.
    homes: HashMap<SocketAddr, usize>,
    /// Which router has sent something to which address.
    sent: HashSet<(usize, SocketAddr)>,
}

impl Internet {
    pub async fn start(server_answers: bool) -> Self {
        let mut sockets = Vec::new();
        for _ in 0..=ROUTERS {
            sockets.push(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        }
        let server = sockets[0].local_addr().unwrap();
        let network = Arc::new(Network {
            sockets,
            server_answers,
            state: Mutex::default(),
        });
        let mut carriers = JoinSet::new();
        for reached in 0..=ROUTERS {
            carriers.spawn(Arc::clone(&network).carry(reached));
        }
        Self {
            server,
            network,
            _carriers: carriers,
        }
    }

    /// The address that others see that PC with.
    pub fn public_of(&self, pc: SocketAddr) -> SocketAddr {
        let router = self.network.router_of(pc);
        self.network.sockets[router].local_addr().unwrap()
    }
}

impl Network {
    fn router_of(&self, pc: SocketAddr) -> usize {
        let homes = &mut self.state.lock().unwrap().homes;
        let next = homes.len() + 1;
        assert!(next <= ROUTERS || homes.contains_key(&pc), "too many PCs");
        *homes.entry(pc).or_insert(next)
    }

    /// Takes what is sent to that socket where it goes, if anybody lets it in.
    async fn carry(self: Arc<Self>, reached: usize) {
        let mut buffer = [0; 2048];
        loop {
            let socket = &self.sockets[reached];
            // Windows says here that somebody has gone.
            let Ok((length, pc)) = socket.recv_from(&mut buffer).await else {
                continue;
            };
            let contents = &buffer[..length];
            let router = self.router_of(pc);
            let public = self.sockets[router].local_addr().unwrap();
            if reached == 0 {
                if self.server_answers && is_question(contents) {
                    let _ = socket.send_to(&answer_to(contents, public), pc).await;
                }
                continue;
            }
            let inside = {
                let mut state = self.state.lock().unwrap();
                state.sent.insert((router, socket.local_addr().unwrap()));
                let let_in = state.sent.contains(&(reached, public));
                let mut homes = state.homes.iter();
                homes
                    .find(|(_, r)| let_in && **r == reached)
                    .map(|(pc, _)| *pc)
            };
            if let Some(inside) = inside {
                let _ = self.sockets[router].send_to(contents, inside).await;
            }
        }
    }
}

const COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];

/// Whether it is a STUN Binding request, with no credentials.
pub fn is_question(message: &[u8]) -> bool {
    message.len() == 20 && message[..4] == [0, 1, 0, 0] && message[4..8] == COOKIE
}

/// Written by hand, to not trust what is being tested.
pub fn answer_to(question: &[u8], address: SocketAddr) -> Vec<u8> {
    let IpAddr::V4(ip) = address.ip() else {
        panic!("only IPv4");
    };
    let mut answer = vec![1, 1, 0, 12];
    answer.extend(&question[4..20]);
    answer.extend([0, 0x20, 0, 8, 0, 1]);
    let hidden = |bytes: &[u8]| bytes.iter().zip(COOKIE).map(|(b, c)| b ^ c).collect();
    let (port, ip): (Vec<u8>, Vec<u8>) =
        (hidden(&address.port().to_be_bytes()), hidden(&ip.octets()));
    answer.extend([port, ip].concat());
    answer
}
