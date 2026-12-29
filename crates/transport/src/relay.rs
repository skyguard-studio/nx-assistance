//! The way through a relay (TURN), for PCs that cannot reach each other.
//!
//! The client is that of the `turn` crate. Here is what it lacks: TLS, a limit
//! to every wait, and not trusting what the relay says. The relay only sees
//! packets that are already encrypted for the technician.

mod messages;
mod path;
#[cfg(test)]
mod renewals;
mod tls;

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use nx_protocol::IceServer;
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout, timeout_at};
use turn::client::{Client, ClientConfig};
use webrtc_util::Conn;

use crate::TransportError;
pub(crate) use messages::Question;
use messages::Verdict;
pub(crate) use path::RelayPath;
use tls::Tls;

/// Longest wait for a relay. The technician gives its own the same.
const PATIENCE: Duration = Duration::from_secs(2);
/// An attempt goes on for longer, although nobody waits for it, so that a late
/// relay is released and does not keep a place for minutes.
const ATTEMPT_PATIENCE: Duration = Duration::from_secs(5);
/// How long to wait for UDP when TLS already works. UDP needs fewer round trips
/// to get ready, so if it is not by then it is probably blocked.
const UDP_ADVANTAGE: Duration = Duration::from_millis(200);
/// Longest wait for the relay to confirm that it has released everything.
const RELEASE_PATIENCE: Duration = Duration::from_millis(500);
/// Of the addresses that the server gives, and of those that each name has.
const MAX_ROUTES: usize = 8;
const MAX_ADDRESSES: usize = 4;

type Result<T, E = webrtc_util::Error> = std::result::Result<T, E>;

/// Who may vouch for a relay by TLS: whom Windows trusts, and nobody else in
/// production.
#[derive(Clone, Copy, Default)]
pub(crate) struct Trust {
    #[cfg(feature = "test-net")]
    pub(crate) authority: Option<&'static [u8]>,
}

/// Asks a relay for an address, by UDP (`turn:`) or TLS (`turns:`).
///
/// If the server has both, UDP is preferred. What is sent through the result
/// leaves from its `local_addr`. Closing it releases the address; otherwise the
/// relay keeps it for some minutes.
pub async fn allocate(server: &IceServer) -> Result<Arc<dyn Conn + Send + Sync>, TransportError> {
    let relay = allocate_any(std::slice::from_ref(server), Trust::default()).await?;
    Ok(Arc::new(relay))
}

/// Asks all of them at once, and keeps the best of those that answer in time.
pub(crate) async fn allocate_any(
    servers: &[IceServer],
    trust: Trust,
) -> Result<Relay, TransportError> {
    let routes: Vec<_> = servers.iter().flat_map(routes).take(MAX_ROUTES).collect();
    if routes.is_empty() {
        return Err(TransportError::RelayUnsupported);
    }
    let (results_tx, mut results) = mpsc::channel(MAX_ROUTES);
    for route in routes {
        let results = results_tx.clone();
        tokio::spawn(async move {
            let attempt = timeout(ATTEMPT_PATIENCE, route.allocate(trust)).await;
            let result = attempt.unwrap_or(Err(TransportError::RelayUnreachable));
            // Too late: somebody else was chosen.
            if let Err(mpsc::error::SendError(Ok(relay))) = results.send(result).await {
                let _ = relay.close().await;
            }
        });
    }
    drop(results_tx);

    let mut deadline = Instant::now() + PATIENCE;
    let mut best: Option<Relay> = None;
    let mut failure = TransportError::RelayUnreachable;
    while let Ok(Some(result)) = timeout_at(deadline, results.recv()).await {
        match result {
            Ok(relay) => {
                let is_udp = relay.is_udp();
                if is_udp || best.is_none() {
                    release(best.replace(relay));
                } else {
                    release(Some(relay));
                }
                if is_udp {
                    break;
                }
                deadline = deadline.min(Instant::now() + UDP_ADVANTAGE);
            }
            // That one does not answer says less than any other reason.
            Err(TransportError::RelayUnreachable) => {}
            Err(e) => failure = e,
        }
    }
    results.close();
    while let Ok(result) = results.try_recv() {
        release(result.ok());
    }
    best.ok_or(failure)
}

/// Who can tell which address this PC is seen with: the first of the relays by
/// UDP, which are STUN servers too. Only by IPv4, as with IPv6 it is its own.
pub(crate) async fn mirror(servers: &[IceServer]) -> Option<SocketAddr> {
    let route = servers
        .iter()
        .flat_map(routes)
        .find(|route| !route.secure)?;
    let name = (route.host.as_str(), route.port);
    let mut addresses = tokio::net::lookup_host(name).await.ok()?;
    addresses.find(SocketAddr::is_ipv4)
}

fn release(relay: Option<Relay>) {
    if let Some(relay) = relay {
        tokio::spawn(async move { relay.close().await });
    }
}

/// One of the ways to one of the relays.
struct Route {
    secure: bool,
    host: String,
    port: u16,
    username: String,
    credential: String,
}

fn routes(server: &IceServer) -> impl Iterator<Item = Route> + '_ {
    server.urls.iter().filter_map(|url| {
        let (secure, host, port) = parse(url)?;
        Some(Route {
            secure,
            host: host.to_owned(),
            port,
            username: server.username.clone(),
            credential: server.credential.clone(),
        })
    })
}

/// Understands `turn:host:port?transport=udp` and `turns:host:port?transport=tcp`.
/// The port and the transport may be missing. `turn:` by TCP is left out on
/// purpose: networks that block UDP seldom let through more than TLS.
fn parse(url: &str) -> Option<(bool, &str, u16)> {
    let (scheme, rest) = url.split_once(':')?;
    let (address, transport) = match rest.split_once('?') {
        Some((address, query)) => (address, Some(query.strip_prefix("transport=")?)),
        None => (rest, None),
    };
    let (secure, default_port) = match (scheme, transport) {
        ("turn", None | Some("udp")) => (false, 3478),
        ("turns", None | Some("tcp")) => (true, 5349),
        _ => return None,
    };
    let (host, port) = match address.strip_prefix('[') {
        Some(v6) => {
            let (host, port) = v6.split_once(']')?;
            (host, port.strip_prefix(':'))
        }
        None => match address.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (address, None),
        },
    };
    let port = port.map_or(Some(default_port), |port| port.parse().ok())?;
    (!host.is_empty()).then_some((secure, host, port))
}

impl Route {
    async fn allocate(self, trust: Trust) -> Result<Relay, TransportError> {
        let unreachable = |_| TransportError::RelayUnreachable;
        let name = (self.host.as_str(), self.port);
        let addresses: Vec<_> = tokio::net::lookup_host(name)
            .await
            .map_err(|_| TransportError::RelayUnreachable)?
            .take(MAX_ADDRESSES)
            .collect();
        let (wire, server) = if self.secure {
            let (tcp, server) = connect_tcp(addresses).await.map_err(unreachable)?;
            (
                Wire::Tls(Box::new(Tls::connect(tcp, &self.host, trust).await?)),
                server,
            )
        } else {
            let (udp, server) = connect_udp(addresses).await.map_err(unreachable)?;
            (Wire::Udp(udp), server)
        };
        Relay::open(wire, server, self.username, self.credential).await
    }
}

/// The first of the addresses that answers. Windows takes 2 s to give up one
/// that does not, so they are not tried in turns.
async fn connect_tcp(addresses: Vec<SocketAddr>) -> io::Result<(TcpStream, SocketAddr)> {
    let mut attempts = JoinSet::new();
    for address in addresses {
        attempts.spawn(async move { Ok((TcpStream::connect(address).await?, address)) });
    }
    let mut failure = io::ErrorKind::NotFound.into();
    while let Some(attempt) = attempts.join_next().await {
        match attempt {
            Ok(Ok(connected)) => return Ok(connected),
            Ok(Err(e)) => failure = e,
            Err(_) => {}
        }
    }
    Err(failure)
}

/// The first of the addresses that this PC has a way to.
async fn connect_udp(addresses: Vec<SocketAddr>) -> io::Result<(UdpSocket, SocketAddr)> {
    let mut failure = io::ErrorKind::NotFound.into();
    for address in addresses {
        match udp_towards(address).await {
            Ok(socket) => return Ok((socket, address)),
            Err(e) => failure = e,
        }
    }
    Err(failure)
}

async fn udp_towards(relay: SocketAddr) -> io::Result<UdpSocket> {
    let own: IpAddr = match relay.ip() {
        // Nobody else needs to reach the socket.
        ip if ip.is_loopback() => ip,
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    // Fails if this PC does not use that version of IP.
    let socket = UdpSocket::bind((own, 0)).await?;
    // Windows discards then what comes from anywhere else.
    socket.connect(relay).await?;
    Ok(socket)
}

/// An address in a relay.
pub(crate) struct Relay {
    allocation: Box<dyn Conn + Send + Sync>,
    client: Client,
    link: Arc<Link>,
}

impl Relay {
    async fn open(
        wire: Wire,
        server: SocketAddr,
        username: String,
        credential: String,
    ) -> Result<Self, TransportError> {
        let local = wire
            .local_addr()
            .map_err(|_| TransportError::RelayUnreachable)?;
        let link = Arc::new(Link {
            wire,
            server,
            local,
            channels: Mutex::default(),
            closing: AtomicBool::new(false),
            released: Notify::new(),
        });
        // From here on, the credentials are used.
        let refused = |_| TransportError::RelayRefused;
        let client = Client::new(ClientConfig {
            stun_serv_addr: String::new(),
            turn_serv_addr: server.to_string(),
            username,
            password: credential,
            realm: String::new(),
            software: String::new(),
            rto_in_ms: 0,
            conn: link.clone(),
            vnet: None,
        })
        .await
        .map_err(refused)?;
        client.listen().await.map_err(refused)?;
        match client.allocate().await {
            Ok(allocation) => Ok(Self {
                allocation: Box::new(allocation),
                client,
                link,
            }),
            Err(_) => {
                let _ = client.close().await;
                Err(TransportError::RelayRefused)
            }
        }
    }

    pub(crate) fn is_udp(&self) -> bool {
        !matches!(self.link.wire, Wire::Tls(_))
    }

    /// The address of this PC that the relay is reached from.
    pub(crate) fn base(&self) -> SocketAddr {
        self.link.local
    }
}

#[async_trait]
impl Conn for Relay {
    async fn connect(&self, address: SocketAddr) -> Result<()> {
        self.allocation.connect(address).await
    }

    async fn recv(&self, buffer: &mut [u8]) -> Result<usize> {
        self.allocation.recv(buffer).await
    }

    async fn recv_from(&self, buffer: &mut [u8]) -> Result<(usize, SocketAddr)> {
        self.allocation.recv_from(buffer).await
    }

    async fn send(&self, contents: &[u8]) -> Result<usize> {
        self.allocation.send(contents).await
    }

    async fn send_to(&self, contents: &[u8], to: SocketAddr) -> Result<usize> {
        self.allocation.send_to(contents, to).await
    }

    fn local_addr(&self) -> Result<SocketAddr> {
        self.allocation.local_addr()
    }

    fn remote_addr(&self) -> Option<SocketAddr> {
        self.allocation.remote_addr()
    }

    /// Gives the address back, and waits for the relay to confirm it, although
    /// not for long.
    async fn close(&self) -> Result<()> {
        self.link.closing.store(true, Ordering::Relaxed);
        let _ = timeout(RELEASE_PATIENCE, async {
            // It does not wait for the answer, but repeats the question.
            self.allocation.close().await?;
            self.link.released.notified().await;
            Ok::<_, webrtc_util::Error>(())
        })
        .await;
        let _ = self.client.close().await;
        Ok(())
    }

    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
        self
    }
}

enum Wire {
    Udp(UdpSocket),
    Tls(Box<Tls>),
    /// In the place of UDP, with a clock that the test moves.
    #[cfg(test)]
    Simulated(renewals::Network),
}

impl Wire {
    fn local_addr(&self) -> io::Result<SocketAddr> {
        match self {
            Self::Udp(socket) => socket.local_addr(),
            Self::Tls(tls) => tls.local_addr(),
            #[cfg(test)]
            Self::Simulated(_) => Ok(renewals::LOCAL),
        }
    }
}

/// What the client of `turn` talks to the relay through. It only gives it what
/// it can take.
struct Link {
    wire: Wire,
    server: SocketAddr,
    local: SocketAddr,
    /// Those that the client has asked for.
    channels: Mutex<Vec<u16>>,
    closing: AtomicBool,
    released: Notify,
}

impl Link {
    fn judge(&self, message: &[u8]) -> bool {
        let channels = self.channels.lock().unwrap_or_else(PoisonError::into_inner);
        match messages::judge(message, &channels) {
            Verdict::Discard => false,
            Verdict::Deliver => true,
            Verdict::DeliverRefresh => {
                if self.closing.load(Ordering::Relaxed) {
                    self.released.notify_one();
                }
                true
            }
        }
    }
}

#[async_trait]
impl Conn for Link {
    async fn recv_from(&self, buffer: &mut [u8]) -> Result<(usize, SocketAddr)> {
        loop {
            let length = match &self.wire {
                Wire::Udp(socket) => match socket.recv(buffer).await {
                    Ok(length) => length,
                    Err(e) if crate::socket::is_about_one_packet(&e) => continue,
                    Err(e) => return Err(e.into()),
                },
                #[cfg(test)]
                Wire::Simulated(network) => network.receive(buffer).await?,
                Wire::Tls(tls) => {
                    let message = tls.receive().await?;
                    let Some(room) = buffer.get_mut(..message.len()) else {
                        continue;
                    };
                    room.copy_from_slice(&message);
                    message.len()
                }
            };
            if self.judge(&buffer[..length]) {
                return Ok((length, self.server));
            }
        }
    }

    async fn send_to(&self, message: &[u8], _: SocketAddr) -> Result<usize> {
        if let Some(channel) = messages::requested_channel(message) {
            let mut channels = self.channels.lock().unwrap_or_else(PoisonError::into_inner);
            if !channels.contains(&channel) {
                channels.push(channel);
            }
        }
        // By UDP, what Windows does not send is lost, as it could be anywhere
        // else on its way. The client must not know: it would give up what it
        // is renewing, and forget channels that the relay goes on using.
        match &self.wire {
            Wire::Udp(socket) => drop(socket.send(message).await),
            #[cfg(test)]
            Wire::Simulated(network) => drop(network.send(message)),
            Wire::Tls(tls) => tls.send(message).await?,
        }
        Ok(message.len())
    }

    fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.local)
    }

    fn remote_addr(&self) -> Option<SocketAddr> {
        Some(self.server)
    }

    async fn close(&self) -> Result<()> {
        Ok(())
    }

    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
        self
    }

    // The client does not use the rest.

    async fn connect(&self, _: SocketAddr) -> Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported).into())
    }

    async fn recv(&self, _: &mut [u8]) -> Result<usize> {
        Err(io::Error::from(io::ErrorKind::Unsupported).into())
    }

    async fn send(&self, _: &[u8]) -> Result<usize> {
        Err(io::Error::from(io::ErrorKind::Unsupported).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_address_that_cannot_be_used_does_not_hide_the_next_one() {
        // An IPv4 one, for a socket that is only of IPv6.
        let unusable = "[::ffff:127.0.0.1]:3478".parse().unwrap();
        let usable = SocketAddr::from(([127, 0, 0, 1], 3478));
        assert!(connect_udp(vec![unusable]).await.is_err());
        let (_, chosen) = connect_udp(vec![unusable, usable]).await.unwrap();
        assert_eq!(chosen, usable);
    }

    /// With a real socket. What would follow from an error is in `renewals`.
    #[tokio::test]
    async fn what_windows_does_not_send_by_udp_is_not_an_error() {
        let server = SocketAddr::from(([127, 0, 0, 1], 3478));
        let (socket, _) = connect_udp(vec![server]).await.unwrap();
        socket2::SockRef::from(&socket)
            .shutdown(std::net::Shutdown::Write)
            .unwrap();
        let error = socket.send(&[0; 20]).await.unwrap_err();
        assert!(!crate::socket::is_about_one_packet(&error), "{error}");

        let link = Link {
            local: socket.local_addr().unwrap(),
            wire: Wire::Udp(socket),
            server,
            channels: Mutex::default(),
            closing: AtomicBool::new(false),
            released: Notify::new(),
        };
        assert_eq!(link.send_to(&[0; 20], server).await.unwrap(), 20);
    }

    #[test]
    fn urls_are_understood() {
        for (url, expected) in [
            (
                "turn:a.example:1?transport=udp",
                Some((false, "a.example", 1)),
            ),
            ("turn:a.example", Some((false, "a.example", 3478))),
            (
                "turns:a.example:443?transport=tcp",
                Some((true, "a.example", 443)),
            ),
            ("turns:192.0.2.1", Some((true, "192.0.2.1", 5349))),
            ("turns:[2001:db8::1]:443", Some((true, "2001:db8::1", 443))),
            ("turn:[2001:db8::1]", Some((false, "2001:db8::1", 3478))),
            ("turn:a.example?transport=tcp", None),
            ("turns:a.example?transport=udp", None),
            ("turn:a.example?other=udp", None),
            ("turn:a.example:", None),
            ("turn:a.example:65536", None),
            ("turn:[2001:db8::1", None),
            ("turn:", None),
            ("stun:a.example", None),
            ("turn", None),
        ] {
            assert_eq!(parse(url), expected, "{url}");
        }
    }
}
