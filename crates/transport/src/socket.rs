//! The UDP sockets under the connection, one for each local address.
//!
//! Packets are told apart by their local address. The relay will be one more
//! path here, with its own address.

use std::future::poll_fn;
use std::io;
use std::net::SocketAddr;
use std::task::{Context, Poll};

use if_addrs::{IfAddr, Interface};
use tokio::io::ReadBuf;
use tokio::net::UdpSocket;

use crate::TransportError;

/// More than any packet that fits in an Ethernet frame.
const LARGEST_PACKET: usize = 2048;

// What Windows reports about a single packet, sent or received. The socket
// still works.
const WSAEMSGSIZE: i32 = 10040;
const WSAENETRESET: i32 = 10052;
const WSAECONNRESET: i32 = 10054;

pub(crate) struct Datagram {
    pub(crate) source: SocketAddr,
    /// The local address that it reached.
    pub(crate) destination: SocketAddr,
    pub(crate) contents: Vec<u8>,
}

pub(crate) struct Sockets {
    direct: Direct,
    #[cfg(feature = "test-net")]
    simulation: Simulation,
}

impl Sockets {
    /// Binds a socket to every usable address of this PC.
    pub(crate) async fn open() -> Result<Self, TransportError> {
        Ok(Self {
            direct: Direct::open(&local_addresses()?).await?,
            #[cfg(feature = "test-net")]
            simulation: Simulation::new(crate::TestNet::default()),
        })
    }

    #[cfg(feature = "test-net")]
    pub(crate) async fn open_simulated(net: crate::TestNet) -> Result<Self, TransportError> {
        let addresses = if net.loopback_only {
            vec![SocketAddr::from(([127, 0, 0, 1], 0))]
        } else {
            local_addresses()?
        };
        Ok(Self {
            direct: Direct::open(&addresses).await?,
            simulation: Simulation::new(net),
        })
    }

    pub(crate) fn addresses(&self) -> impl Iterator<Item = SocketAddr> + '_ {
        self.direct.sockets.iter().map(|(address, _)| *address)
    }

    /// Sends now or not at all: if Windows has no room, the packet is lost, as
    /// it could be anywhere else on its way.
    #[cfg(not(feature = "test-net"))]
    pub(crate) fn send(&mut self, source: SocketAddr, to: SocketAddr, contents: &[u8]) {
        self.direct.send(source, to, contents);
    }

    /// The next packet, or `None` if no socket works any more. No packet is
    /// lost if the future is dropped.
    #[cfg(not(feature = "test-net"))]
    pub(crate) async fn receive(&mut self) -> Option<Datagram> {
        poll_fn(|cx| self.direct.poll_receive(cx)).await
    }
}

struct Direct {
    sockets: Vec<(SocketAddr, UdpSocket)>,
    /// The one to look at first, so that a busy socket does not hide the rest.
    first: usize,
    buffer: Box<[u8; LARGEST_PACKET]>,
}

impl Direct {
    async fn open(addresses: &[SocketAddr]) -> Result<Self, TransportError> {
        let mut sockets = Vec::new();
        for address in addresses {
            // An address may have just gone away: the others are enough.
            if let Ok(bound) = bind(*address).await {
                sockets.push(bound);
            }
        }
        if sockets.is_empty() {
            return Err(TransportError::NoNetwork);
        }
        Ok(Self {
            sockets,
            first: 0,
            buffer: Box::new([0; LARGEST_PACKET]),
        })
    }

    fn send(&self, source: SocketAddr, to: SocketAddr, contents: &[u8]) {
        if let Some((_, socket)) = self.sockets.iter().find(|(address, _)| *address == source) {
            let _ = socket.try_send_to(contents, to);
        }
    }

    fn poll_receive(&mut self, cx: &mut Context<'_>) -> Poll<Option<Datagram>> {
        let mut tried = 0;
        while tried < self.sockets.len() {
            let index = (self.first + tried) % self.sockets.len();
            let (destination, socket) = &self.sockets[index];
            let mut buffer = ReadBuf::new(&mut self.buffer[..]);
            match socket.poll_recv_from(cx, &mut buffer) {
                Poll::Pending => tried += 1,
                Poll::Ready(Ok(source)) => {
                    self.first = index + 1;
                    return Poll::Ready(Some(Datagram {
                        source,
                        destination: *destination,
                        contents: buffer.filled().to_vec(),
                    }));
                }
                Poll::Ready(Err(e)) if is_about_one_packet(&e) => {}
                Poll::Ready(Err(_)) => {
                    self.sockets.remove(index);
                    // The order changed, so look at all of them again.
                    tried = 0;
                }
            }
        }
        if self.sockets.is_empty() {
            Poll::Ready(None)
        } else {
            Poll::Pending
        }
    }
}

async fn bind(address: SocketAddr) -> io::Result<(SocketAddr, UdpSocket)> {
    let socket = UdpSocket::bind(address).await?;
    // `try_send_to` fails until the socket has been seen ready once.
    socket.writable().await?;
    Ok((socket.local_addr()?, socket))
}

fn is_about_one_packet(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(WSAEMSGSIZE | WSAENETRESET | WSAECONNRESET)
    )
}

fn local_addresses() -> Result<Vec<SocketAddr>, TransportError> {
    let interfaces = if_addrs::get_if_addrs().map_err(|_| TransportError::NoNetwork)?;
    Ok(interfaces
        .iter()
        .filter(|i| is_usable(i))
        .map(|i| SocketAddr::new(i.ip(), 0))
        .collect())
}

/// Link-local addresses are left out: IPv6 ones need a zone, which cannot be
/// written in a candidate, and IPv4 ones mean that there is no network.
fn is_usable(interface: &Interface) -> bool {
    interface.is_oper_up()
        && !interface.is_loopback()
        && match &interface.addr {
            IfAddr::V4(v4) => !v4.ip.is_link_local() && !v4.ip.is_unspecified(),
            IfAddr::V6(v6) => !v6.ip.is_unicast_link_local() && !v6.ip.is_unspecified(),
        }
}

#[cfg(feature = "test-net")]
struct Outgoing {
    source: SocketAddr,
    to: SocketAddr,
    contents: Vec<u8>,
}

#[cfg(feature = "test-net")]
struct Simulation {
    upstream: crate::impair::Link<Outgoing>,
    downstream: crate::impair::Link<Datagram>,
}

#[cfg(feature = "test-net")]
impl Simulation {
    fn new(net: crate::TestNet) -> Self {
        Self {
            upstream: crate::impair::Link::new(net, 1),
            downstream: crate::impair::Link::new(net, 2),
        }
    }
}

/// The same functions as above, through the simulated network.
#[cfg(feature = "test-net")]
impl Sockets {
    pub(crate) fn send(&mut self, source: SocketAddr, to: SocketAddr, contents: &[u8]) {
        let packet = Outgoing {
            source,
            to,
            contents: contents.to_vec(),
        };
        let now = std::time::Instant::now();
        self.simulation.upstream.push(now, contents.len(), packet);
        self.send_arrived(now);
    }

    pub(crate) async fn receive(&mut self) -> Option<Datagram> {
        loop {
            let now = std::time::Instant::now();
            self.send_arrived(now);
            if let Some(packet) = self.simulation.downstream.pop_arrived(now) {
                return Some(packet);
            }
            let arrivals = [
                self.simulation.upstream.next_arrival(),
                self.simulation.downstream.next_arrival(),
            ];
            let next = arrivals.into_iter().flatten().min();
            let arrival = async {
                match next {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                packet = poll_fn(|cx| self.direct.poll_receive(cx)) => {
                    let packet = packet?;
                    let now = std::time::Instant::now();
                    let bytes = packet.contents.len();
                    self.simulation.downstream.push(now, bytes, packet);
                }
                () = arrival => {}
            }
        }
    }

    fn send_arrived(&mut self, now: std::time::Instant) {
        while let Some(packet) = self.simulation.upstream.pop_arrived(now) {
            self.direct.send(packet.source, packet.to, &packet.contents);
        }
    }
}

/// What the simulated network still holds would otherwise vanish on closing.
#[cfg(feature = "test-net")]
impl Drop for Sockets {
    fn drop(&mut self) {
        for packet in self.simulation.upstream.drain() {
            self.direct.send(packet.source, packet.to, &packet.contents);
        }
    }
}

#[cfg(test)]
mod tests {
    use if_addrs::{IfOperStatus, Ifv4Addr, Ifv6Addr};

    use super::*;

    fn interface(ip: &str, oper_status: IfOperStatus) -> Interface {
        let addr = match ip.parse().unwrap() {
            std::net::IpAddr::V4(ip) => IfAddr::V4(Ifv4Addr {
                ip,
                netmask: [255, 255, 255, 0].into(),
                prefixlen: 24,
                broadcast: None,
            }),
            std::net::IpAddr::V6(ip) => IfAddr::V6(Ifv6Addr {
                ip,
                netmask: ip,
                prefixlen: 64,
                broadcast: None,
            }),
        };
        Interface {
            name: String::new(),
            addr,
            index: None,
            oper_status,
            is_p2p: false,
            mac_addr: None,
            adapter_name: String::new(),
        }
    }

    #[test]
    fn only_addresses_that_reach_somewhere_are_used() {
        for ip in ["192.168.1.5", "10.0.0.2", "2001:db8::1", "fd00::1"] {
            assert!(is_usable(&interface(ip, IfOperStatus::Up)), "{ip}");
            assert!(!is_usable(&interface(ip, IfOperStatus::Down)), "{ip}");
        }
        for ip in ["127.0.0.1", "::1", "169.254.1.1", "fe80::1"] {
            assert!(!is_usable(&interface(ip, IfOperStatus::Up)), "{ip}");
        }
    }
}
