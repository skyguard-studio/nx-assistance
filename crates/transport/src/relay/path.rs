//! An address in a relay as one more path of the connection.
//!
//! The client of `turn` can make a packet wait for an answer of the relay: the
//! first one to each address, and any while it renews something. It does so
//! every 2 minutes at least, and asks three times in a row even if the first
//! answer is good. So it works in tasks of its own, behind short queues.

use std::net::SocketAddr;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use webrtc_util::Conn;

use super::Relay;
use crate::socket::{Datagram, LARGEST_PACKET};

/// Packets that may wait to be sent. By UDP they only wait for the relay's
/// answers: these are 26 ms at 20 Mbps.
const WAITING_BY_UDP: usize = 64;
/// By TLS they also wait when the network is slow: these are 32 ms at 5 Mbps.
const WAITING_BY_TLS: usize = 16;
/// Packets of video that have waited for longer are not sent: they would be a
/// burst of the past after each renewal. Without one, none waited for more than
/// 0.5 ms at 19 Mbps. It does not apply to TLS, where up to 0.2 s is normal in a
/// slow network and the queue is short anyway.
const LATEST_BY_UDP: Duration = Duration::from_millis(50);
/// Packets that have arrived and nobody has looked at. The rest are lost.
const ARRIVED: usize = 256;
/// How long to leave alone an address that the relay does not send to, such as
/// one of a private network. Asking again holds up the other packets.
const REFUSED_FOR: Duration = Duration::from_secs(10);
/// Of the addresses above. An offer has far fewer.
const MAX_REFUSED: usize = 32;
/// Longest wait on closing: for the packets that wait and the relay's answer.
const CLOSE_PATIENCE: Duration = Duration::from_millis(700);

struct Outgoing {
    to: SocketAddr,
    contents: Vec<u8>,
    since: Instant,
}

pub(crate) struct RelayPath {
    /// What the relay sends for this PC comes from here.
    pub(crate) address: SocketAddr,
    /// The address of this PC that the relay is reached from.
    pub(crate) base: SocketAddr,
    outgoing: mpsc::Sender<Outgoing>,
    incoming: mpsc::Receiver<Datagram>,
    released: oneshot::Receiver<()>,
}

impl RelayPath {
    /// `None` if the relay gave an address that makes no sense.
    pub(crate) fn new(relay: Relay) -> Option<Self> {
        let address = relay.local_addr().ok()?;
        let base = relay.base();
        let waiting = if relay.is_udp() {
            WAITING_BY_UDP
        } else {
            WAITING_BY_TLS
        };
        let (outgoing, to_send) = mpsc::channel(waiting);
        let (arrived, incoming) = mpsc::channel(ARRIVED);
        let (released_tx, released) = oneshot::channel();
        let relay = Arc::new(relay);
        tokio::spawn(receive(relay.clone(), address, arrived));
        tokio::spawn(async move {
            send(&relay, to_send).await;
            let _ = relay.close().await;
            let _ = released_tx.send(());
        });
        Some(Self {
            address,
            base,
            outgoing,
            incoming,
            released,
        })
    }

    /// Sends soon or not at all.
    pub(crate) fn send(&self, to: SocketAddr, contents: &[u8]) {
        let _ = self.outgoing.try_send(Outgoing {
            to,
            contents: contents.to_vec(),
            since: Instant::now(),
        });
    }

    /// The next packet, or `None` if there will be no more.
    pub(crate) fn poll_receive(&mut self, cx: &mut Context<'_>) -> Poll<Option<Datagram>> {
        self.incoming.poll_recv(cx)
    }

    /// Sends what waits and gives the address back to the relay.
    pub(crate) async fn close(self) {
        drop(self.outgoing);
        let _ = tokio::time::timeout(CLOSE_PATIENCE, self.released).await;
    }
}

async fn send(relay: &Relay, mut waiting: mpsc::Receiver<Outgoing>) {
    let mut refused: Vec<(SocketAddr, Instant)> = Vec::new();
    while let Some(packet) = waiting.recv().await {
        let Outgoing { to, contents, .. } = packet;
        let late = packet.since.elapsed() > LATEST_BY_UDP;
        if relay.is_udp() && late && is_video(&contents) {
            continue;
        }
        if !refused.is_empty() {
            refused.retain(|(_, since)| since.elapsed() < REFUSED_FOR);
            if refused.iter().any(|(address, _)| *address == to) {
                continue;
            }
        }
        if relay.send_to(&contents, to).await.is_err() && refused.len() < MAX_REFUSED {
            refused.push((to, Instant::now()));
        }
    }
}

/// RTP, or its reports, by RFC 7983. The rest looks for paths, or carries
/// messages that would only be repeated later.
fn is_video(packet: &[u8]) -> bool {
    matches!(packet.first(), Some(128..=191))
}

async fn receive(relay: Arc<Relay>, address: SocketAddr, arrived: mpsc::Sender<Datagram>) {
    // The client fails with a packet that does not fit, so all of them do.
    let mut buffer = vec![0; usize::from(u16::MAX)];
    while let Ok((length, source)) = relay.recv_from(&mut buffer).await {
        if length > LARGEST_PACKET {
            continue;
        }
        let packet = Datagram {
            source,
            destination: address,
            contents: buffer[..length].to_vec(),
        };
        if let Err(mpsc::error::TrySendError::Closed(_)) = arrived.try_send(packet) {
            break;
        }
    }
}
