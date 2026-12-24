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

pub(crate) enum Arrival {
    Packet(Datagram),
    /// Windows reported a problem with one packet instead of delivering it.
    /// Anybody can cause these without end, so each one is handed over like any
    /// other packet: whoever receives must be able to do other things between.
    Discarded,
}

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

    /// The next arrival, or `None` if no socket works any more. No packet is
    /// lost if the future is dropped.
    #[cfg(not(feature = "test-net"))]
    pub(crate) async fn receive(&mut self) -> Option<Arrival> {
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

    fn poll_receive(&mut self, cx: &mut Context<'_>) -> Poll<Option<Arrival>> {
        let mut tried = 0;
        while tried < self.sockets.len() {
            let index = (self.first + tried) % self.sockets.len();
            let (destination, socket) = &self.sockets[index];
            let mut buffer = ReadBuf::new(&mut self.buffer[..]);
            match socket.poll_recv_from(cx, &mut buffer) {
                Poll::Pending => tried += 1,
                Poll::Ready(Ok(source)) => {
                    self.first = index + 1;
                    return Poll::Ready(Some(Arrival::Packet(Datagram {
                        source,
                        destination: *destination,
                        contents: buffer.filled().to_vec(),
                    })));
                }
                Poll::Ready(Err(e)) if is_about_one_packet(&e) => {
                    self.first = index + 1;
                    return Poll::Ready(Some(Arrival::Discarded));
                }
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

    pub(crate) async fn receive(&mut self) -> Option<Arrival> {
        loop {
            let now = std::time::Instant::now();
            self.send_arrived(now);
            if let Some(packet) = self.simulation.downstream.pop_arrived(now) {
                return Some(Arrival::Packet(packet));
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
                    let Arrival::Packet(packet) = packet? else {
                        return Some(Arrival::Discarded);
                    };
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
    use std::net::{IpAddr, Ipv4Addr};
    use std::time::Duration;

    use if_addrs::{IfOperStatus, Ifv4Addr, Ifv6Addr};

    use super::*;

    fn interface(ip: &str, oper_status: IfOperStatus) -> Interface {
        let addr = match ip.parse().unwrap() {
            IpAddr::V4(ip) => IfAddr::V4(Ifv4Addr {
                ip,
                netmask: [255, 255, 255, 0].into(),
                prefixlen: 24,
                broadcast: None,
            }),
            IpAddr::V6(ip) => IfAddr::V6(Ifv6Addr {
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

    const LOCALHOST: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

    /// Polls once per arrival, as `Pending` would mean that nothing came.
    async fn next(direct: &mut Direct) -> Arrival {
        let arrival = poll_fn(|cx| direct.poll_receive(cx));
        tokio::time::timeout(Duration::from_secs(1), arrival)
            .await
            .expect("something arrives")
            .expect("the socket still works")
    }

    async fn assert_still_receives(direct: &mut Direct, sender: &UdpSocket) {
        let to = direct.sockets[0].0;
        sender.send_to(b"good", to).await.unwrap();
        let Arrival::Packet(packet) = next(direct).await else {
            panic!("discarded a good packet");
        };
        assert_eq!(packet.contents, b"good");
    }

    #[tokio::test]
    async fn packets_that_do_not_fit_are_handed_over_as_discarded() {
        let mut direct = Direct::open(&[LOCALHOST]).await.unwrap();
        let sender = UdpSocket::bind(LOCALHOST).await.unwrap();
        for _ in 0..2 {
            let to = direct.sockets[0].0;
            sender.send_to(&[1; LARGEST_PACKET + 1], to).await.unwrap();
        }
        for _ in 0..2 {
            assert!(matches!(next(&mut direct).await, Arrival::Discarded));
        }
        assert_still_receives(&mut direct, &sender).await;
    }

    /// Windows reports on the socket that a packet it sent reached nobody.
    #[tokio::test]
    async fn closed_ports_are_handed_over_as_discarded() {
        let mut direct = Direct::open(&[LOCALHOST]).await.unwrap();
        let closed = UdpSocket::bind(LOCALHOST).await.unwrap();
        let nobody = closed.local_addr().unwrap();
        drop(closed);
        direct.send(direct.sockets[0].0, nobody, b"hello");
        assert!(matches!(next(&mut direct).await, Arrival::Discarded));
        let sender = UdpSocket::bind(LOCALHOST).await.unwrap();
        assert_still_receives(&mut direct, &sender).await;
    }

    #[tokio::test]
    async fn a_busy_socket_does_not_hide_the_others() {
        let mut direct = Direct::open(&[LOCALHOST, LOCALHOST]).await.unwrap();
        let sender = UdpSocket::bind(LOCALHOST).await.unwrap();
        let [busy, quiet] = [0, 1].map(|i| direct.sockets[i].0);
        for _ in 0..3 {
            let junk = [1; LARGEST_PACKET + 1];
            sender.send_to(&junk, busy).await.unwrap();
        }
        sender.send_to(b"good", quiet).await.unwrap();
        // Let all of them arrive, so that both sockets are ready.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let first = [next(&mut direct).await, next(&mut direct).await];
        assert!(first.iter().any(|a| matches!(a, Arrival::Packet(_))));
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
