//! The connection to a relay by TLS, for networks where UDP does not work.
//!
//! TCP delivers everything, late if need be, so a slow network does not lose
//! packets: it makes them wait, here and out of sight. As little as possible
//! waits here, so that the rest is lost, as by UDP.

use std::future::poll_fn;
use std::io;
use std::mem::size_of;
use std::net::SocketAddr;
use std::os::windows::io::AsRawSocket;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rustls_platform_verifier::Verifier;
use socket2::SockRef;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::ClientConfig;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::ServerName;
use windows::Win32::Networking::WinSock::{SIO_TCP_INFO, SOCKET, TCP_INFO_v0, WSAIoctl};

use super::Trust;
use super::messages::Splitter;
use crate::TransportError;

/// Bytes that may wait in Windows besides those already on their way: about
/// 13 packets, which take 26 ms at 5 Mbps.
const BACKLOG: u32 = 16 * 1024;
/// Never let more than this be on its way: 20 Mbps with 200 ms of round trip.
const MOST_IN_FLIGHT: u32 = 512 * 1024;
/// How often to look at how much is on its way.
const MEASURE_EVERY: Duration = Duration::from_millis(20);
/// The most that TLS puts in one record.
const RECORD: usize = 16 * 1024;

pub(super) struct Tls {
    stream: Mutex<TlsStream<TcpStream>>,
    /// Held while a message is being written, so that they do not mix.
    writing: tokio::sync::Mutex<Limit>,
    reading: tokio::sync::Mutex<Reading>,
}

struct Limit {
    measured_at: Option<Instant>,
    bytes: u32,
}

struct Reading {
    splitter: Splitter,
    buffer: Box<[u8; RECORD]>,
}

impl Tls {
    /// Resolves once the relay has proved that it is `name`.
    pub(super) async fn connect(
        tcp: TcpStream,
        name: &str,
        trust: Trust,
    ) -> Result<Self, TransportError> {
        let name =
            ServerName::try_from(name.to_owned()).map_err(|_| TransportError::RelayUnsupported)?;
        let connector = TlsConnector::from(Arc::new(config(trust)?));
        let _ = tcp.set_nodelay(true);

        // Windows may look on the Internet whether the certificate is still
        // valid, for seconds, and blocks the thread meanwhile. It must not be
        // this one, which has a session to attend to.
        let runtime = Handle::current();
        // Dropped, and so resolved, if nobody waits for this any more.
        let (_waiting, given_up) = oneshot::channel::<()>();
        let handshake = tokio::task::spawn_blocking(move || {
            runtime.block_on(async {
                tokio::select! {
                    biased;
                    _ = given_up => Err(TransportError::RelayUnreachable),
                    result = connector.connect(name, tcp) => result.map_err(|e| reason(&e)),
                }
            })
        });
        let stream = handshake
            .await
            .map_err(|_| TransportError::RelayUnreachable)??;
        Ok(Self {
            stream: Mutex::new(stream),
            writing: tokio::sync::Mutex::new(Limit {
                measured_at: None,
                bytes: 0,
            }),
            reading: tokio::sync::Mutex::new(Reading {
                splitter: Splitter::default(),
                buffer: Box::new([0; RECORD]),
            }),
        })
    }

    pub(super) fn local_addr(&self) -> io::Result<SocketAddr> {
        self.stream().get_ref().0.local_addr()
    }

    /// Resolves when Windows has taken the whole message.
    pub(super) async fn send(&self, message: &[u8]) -> io::Result<()> {
        let mut limit = self.writing.lock().await;
        limit.update(self.stream().get_ref().0);
        // By TCP, ChannelData is filled up to a multiple of 4.
        let mut message = message.to_vec();
        message.resize(message.len().next_multiple_of(4), 0);
        let mut written = 0;
        while written < message.len() {
            let rest = &message[written..];
            written += poll_fn(|cx| Pin::new(&mut *self.stream()).poll_write(cx, rest)).await?;
        }
        poll_fn(|cx| Pin::new(&mut *self.stream()).poll_flush(cx)).await
    }

    /// The next message. None is lost if the future is dropped.
    pub(super) async fn receive(&self) -> io::Result<Vec<u8>> {
        let mut reading = self.reading.lock().await;
        let Reading { splitter, buffer } = &mut *reading;
        loop {
            let next = splitter.next();
            if let Some(message) = next.map_err(|_| io::ErrorKind::InvalidData)? {
                return Ok(message);
            }
            let mut buffer = ReadBuf::new(&mut buffer[..]);
            poll_fn(|cx| Pin::new(&mut *self.stream()).poll_read(cx, &mut buffer)).await?;
            if buffer.filled().is_empty() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            splitter.push(buffer.filled());
        }
    }

    /// Held only during one call that does not wait.
    fn stream(&self) -> MutexGuard<'_, TlsStream<TcpStream>> {
        self.stream.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Limit {
    /// Windows keeps what has been sent until it is acknowledged in the same
    /// place as what waits to be sent, and only the total can be limited. So
    /// the limit follows how much TCP lets be on its way.
    fn update(&mut self, socket: &TcpStream) {
        let now = Instant::now();
        if self.measured_at.is_some_and(|at| now - at < MEASURE_EVERY) {
            return;
        }
        self.measured_at = Some(now);
        let bytes = window(socket).min(MOST_IN_FLIGHT) + BACKLOG;
        if bytes != self.bytes
            && SockRef::from(socket)
                .set_send_buffer_size(bytes as usize)
                .is_ok()
        {
            self.bytes = bytes;
        }
    }
}

/// How many bytes can be on their way at once: what the network seems to stand
/// and the relay has room for. If Windows does not say, a common value.
fn window(socket: &TcpStream) -> u32 {
    let version = 0_u32;
    let mut info = TCP_INFO_v0::default();
    let mut written = 0;
    // SAFETY: the socket is open while it is borrowed, the sizes are those of
    // the variables, and they outlive the call, which is not overlapped.
    let result = unsafe {
        WSAIoctl(
            SOCKET(socket.as_raw_socket() as usize),
            SIO_TCP_INFO,
            Some((&raw const version).cast()),
            size_of::<u32>() as u32,
            Some((&raw mut info).cast()),
            size_of::<TCP_INFO_v0>() as u32,
            &mut written,
            None,
            None,
        )
    };
    if result == 0 && written as usize >= size_of::<TCP_INFO_v0>() {
        info.Cwnd.min(info.SndWnd)
    } else {
        64 * 1024
    }
}

fn config(trust: Trust) -> Result<ClientConfig, TransportError> {
    // The reason to deprecate it is that a recording could be deciphered by the
    // quantum computers of the future. It would show credentials long expired
    // and packets still encrypted by DTLS. The alternative, `aws-lc-rs`, would
    // be a second library of cryptography, as `turn` already needs this one.
    #[expect(deprecated, reason = "only lacks post-quantum algorithms")]
    let provider = Arc::new(ring::default_provider());
    let verifier = verifier(trust, provider.clone()).map_err(|_| TransportError::RelayUntrusted)?;
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| TransportError::RelayUntrusted)?
        // Its name is about replacing the default one, which needs a list of
        // authorities. This one uses those of Windows.
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

#[cfg(not(feature = "test-net"))]
fn verifier(
    Trust {}: Trust,
    provider: Arc<tokio_rustls::rustls::crypto::CryptoProvider>,
) -> Result<Verifier, tokio_rustls::rustls::Error> {
    Verifier::new(provider)
}

#[cfg(feature = "test-net")]
fn verifier(
    trust: Trust,
    provider: Arc<tokio_rustls::rustls::crypto::CryptoProvider>,
) -> Result<Verifier, tokio_rustls::rustls::Error> {
    match trust.authority {
        Some(authority) => Verifier::new_with_extra_roots([authority.into()], provider),
        None => Verifier::new(provider),
    }
}

fn reason(e: &io::Error) -> TransportError {
    let tls = e.get_ref().and_then(|e| e.downcast_ref());
    match tls {
        Some(tokio_rustls::rustls::Error::InvalidCertificate(_)) => TransportError::RelayUntrusted,
        _ => TransportError::RelayUnreachable,
    }
}
