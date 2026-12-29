//! Where the server is, and a WebSocket to it.

use std::fmt;
use std::sync::Arc;

use nx_protocol::{ErrorCode, MAX_SIGNAL_BYTES};
use rustls_platform_verifier::Verifier;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::crypto::{CryptoProvider, ring};
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{self, ClientConfig};
use tokio_tungstenite::tungstenite::ClientRequestBuilder;
use tokio_tungstenite::tungstenite::http::Uri;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{WebSocketStream, client_async_with_config};

use crate::limits::CONNECT_WITHIN;
use crate::line::Server;

/// The address of the server: `wss://host/path`, or `ws://` only for
/// `127.0.0.1`, to try things out.
///
/// The connection goes to the host that was checked, not to what another
/// reading of the text could give.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerAddress {
    uri: Uri,
    secure: bool,
    host: String,
    port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressError {
    /// It is not `wss://host`, with a port and a path if need be.
    Malformed,
    /// Only `wss://` protects the way to another PC.
    Insecure,
}

impl fmt::Display for AddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "malformed server address",
            Self::Insecure => "the server address must begin with wss://",
        })
    }
}

impl std::error::Error for AddressError {}

impl ServerAddress {
    pub fn parse(text: &str) -> Result<Self, AddressError> {
        let uri: Uri = text.parse().map_err(|_| AddressError::Malformed)?;
        let secure = match uri.scheme_str() {
            Some("wss") => true,
            Some("ws") => false,
            _ => return Err(AddressError::Malformed),
        };
        let authority = uri.authority().ok_or(AddressError::Malformed)?.as_str();
        let host = uri.host().unwrap_or_default().to_owned();
        // Nothing but a port may go with the host, such as a user name that
        // looks like one.
        let port = match authority.strip_prefix(&host) {
            _ if host.is_empty() => None,
            Some("") => Some(if secure { 443 } else { 80 }),
            Some(rest) => rest.strip_prefix(':').and_then(|port| port.parse().ok()),
            None => None,
        };
        let port = port
            .filter(|port| *port != 0)
            .ok_or(AddressError::Malformed)?;
        if !secure && host != "127.0.0.1" {
            return Err(AddressError::Insecure);
        }
        Ok(Self {
            uri,
            secure,
            host,
            port,
        })
    }
}

/// Why there is no connection to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalError {
    Unreachable,
    /// It has no valid certificate for its name.
    Untrusted,
    Refused(ErrorCode),
    /// It does not follow the protocol.
    Unexpected,
}

impl fmt::Display for SignalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable => f.write_str("the server does not answer"),
            Self::Untrusted => f.write_str("the server has no valid certificate"),
            Self::Refused(code) => write!(f, "the server refused: {code:?}"),
            Self::Unexpected => f.write_str("the server does not follow the protocol"),
        }
    }
}

pub(crate) trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<S: AsyncRead + AsyncWrite + Unpin + Send> Stream for S {}

pub(crate) type Socket = WebSocketStream<Box<dyn Stream>>;

pub(crate) async fn connect(server: &Server) -> Result<Socket, SignalError> {
    let address = &server.address;
    let connect = async {
        let host = address.host.trim_matches(['[', ']']);
        let tcp = TcpStream::connect((host, address.port))
            .await
            .map_err(|_| SignalError::Unreachable)?;
        let _ = tcp.set_nodelay(true);
        let stream: Box<dyn Stream> = if address.secure {
            Box::new(encrypt(tcp, host, server).await?)
        } else {
            Box::new(tcp)
        };
        let config = WebSocketConfig::default()
            .read_buffer_size(8 * 1024)
            .max_message_size(Some(MAX_SIGNAL_BYTES))
            .max_frame_size(Some(MAX_SIGNAL_BYTES));
        let request = ClientRequestBuilder::new(address.uri.clone())
            .with_header("User-Agent", server.program);
        client_async_with_config(request, stream, Some(config))
            .await
            .map(|(socket, _)| socket)
            .map_err(|_| SignalError::Unreachable)
    };
    timeout(CONNECT_WITHIN, connect)
        .await
        .unwrap_or(Err(SignalError::Unreachable))
}

/// Resolves once the server has proved that it is `host`.
async fn encrypt(
    tcp: TcpStream,
    host: &str,
    server: &Server,
) -> Result<TlsStream<TcpStream>, SignalError> {
    let name = ServerName::try_from(host.to_owned()).map_err(|_| SignalError::Untrusted)?;
    let config = tls_config(server).map_err(|_| SignalError::Untrusted)?;
    let connector = TlsConnector::from(Arc::new(config));

    // Windows may look on the Internet whether the certificate is still valid,
    // for seconds, and blocks the thread meanwhile. It must not be one of the
    // app's.
    let runtime = Handle::current();
    // Dropped, and so resolved, if nobody waits for this any more.
    let (_waiting, given_up) = oneshot::channel::<()>();
    let handshake = tokio::task::spawn_blocking(move || {
        runtime.block_on(async {
            tokio::select! {
                biased;
                _ = given_up => Err(SignalError::Unreachable),
                result = connector.connect(name, tcp) => result.map_err(|e| {
                    match e.get_ref().and_then(|e| e.downcast_ref()) {
                        Some(rustls::Error::InvalidCertificate(_)) => SignalError::Untrusted,
                        _ => SignalError::Unreachable,
                    }
                }),
            }
        })
    });
    handshake.await.map_err(|_| SignalError::Unreachable)?
}

/// The same as for the relays, in `nx-transport`.
fn tls_config(server: &Server) -> Result<ClientConfig, rustls::Error> {
    // The reason to deprecate it is that a recording could be deciphered by the
    // quantum computers of the future. The server already sees all that goes
    // through here.
    #[expect(deprecated, reason = "only lacks post-quantum algorithms")]
    let provider = Arc::new(ring::default_provider());
    let verifier = verifier(server, provider.clone())?;
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        // Its name is about replacing the default one, which needs a list of
        // authorities. This one uses those of Windows.
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

#[cfg(not(feature = "test-net"))]
fn verifier(_: &Server, provider: Arc<CryptoProvider>) -> Result<Verifier, rustls::Error> {
    Verifier::new(provider)
}

#[cfg(feature = "test-net")]
fn verifier(server: &Server, provider: Arc<CryptoProvider>) -> Result<Verifier, rustls::Error> {
    match server.authority {
        Some(authority) => Verifier::new_with_extra_roots([authority.into()], provider),
        None => Verifier::new(provider),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tls_is_accepted_except_for_this_pc() {
        for good in [
            "wss://nx.example.com/ws",
            "wss://nx.example.com:8443/ws",
            "wss://localhost:1/ws",
            "wss://192.0.2.1/ws",
            "ws://127.0.0.1:8080/ws",
            "ws://127.0.0.1/ws",
        ] {
            assert!(ServerAddress::parse(good).is_ok(), "{good}");
        }
        for insecure in [
            "ws://nx.example.com/ws",
            "ws://127.0.0.1.example.com/ws",
            "ws://localhost:8080/ws",
            "ws://127.0.0.2:8080/ws",
            "ws://127.1/ws",
            "ws://2130706433/ws",
            "ws://0x7f000001/ws",
            "ws://0177.0.0.1/ws",
            "ws://127.0.0.1./ws",
            "ws://[::1]:8080/ws",
            "ws://[::ffff:127.0.0.1]/ws",
            "ws://192.0.2.1/ws",
            "ws://example.com/?127.0.0.1",
        ] {
            let result = ServerAddress::parse(insecure);
            assert_eq!(result, Err(AddressError::Insecure), "{insecure}");
        }
        for malformed in [
            "",
            "nx.example.com",
            "/ws",
            "https://nx.example.com/ws",
            "http://127.0.0.1/ws",
            "WS://127.0.0.1.example.com/ws",
            "wss:///ws",
            "wss://nx.example.com:/ws",
            "wss://nx.example.com:0/ws",
            "wss://nx.example.com:99999/ws",
            "ws://127.0.0.1:x/ws",
            "ws://127.0.0.1@example.com/ws",
            "ws://127.0.0.1:80@example.com/ws",
            "wss://user:password@nx.example.com/ws",
            "ws://127.0.0.1\\@example.com/ws",
            "ws://127.0.0.1 .example.com/ws",
        ] {
            let result = ServerAddress::parse(malformed);
            assert!(result.is_err(), "{malformed}");
        }
    }
}
