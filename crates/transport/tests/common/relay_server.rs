//! Relays on 127.0.0.1: the server of the `turn` crate, which only speaks UDP,
//! and what puts TLS and a slow network in front of it.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

use nx_protocol::IceServer;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream, UdpSocket};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig as TlsConfig;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use turn::auth::{AuthHandler, generate_auth_key};
use turn::relay::relay_none::RelayAddressGeneratorNone;
use turn::server::Server;
use turn::server::config::{ConnConfig, ServerConfig};
use webrtc_util::vnet::net::Net;

pub const USERNAME: &str = "the-username";
pub const CREDENTIAL: &str = "the-credential";
const LOCALHOST: &str = "127.0.0.1:0";

struct OneUser;

impl AuthHandler for OneUser {
    fn auth_handle(
        &self,
        username: &str,
        realm: &str,
        _: SocketAddr,
    ) -> Result<Vec<u8>, turn::Error> {
        if username != USERNAME {
            return Err(turn::Error::ErrNoSuchUser);
        }
        Ok(generate_auth_key(username, realm, CREDENTIAL))
    }
}

/// A relay by UDP.
pub struct Relay {
    pub address: SocketAddr,
    server: Server,
}

impl Relay {
    pub async fn start() -> Self {
        let socket = UdpSocket::bind(LOCALHOST).await.unwrap();
        let address = socket.local_addr().unwrap();
        let server = Server::new(ServerConfig {
            conn_configs: vec![ConnConfig {
                conn: Arc::new(socket),
                relay_addr_generator: Box::new(RelayAddressGeneratorNone {
                    address: "127.0.0.1".into(),
                    net: Arc::new(Net::new(None)),
                }),
            }],
            realm: "nx".into(),
            auth_handler: Arc::new(OneUser),
            channel_bind_timeout: Duration::ZERO,
            alloc_close_notify: None,
        })
        .await
        .unwrap();
        Self { address, server }
    }

    pub fn ice(&self) -> IceServer {
        ice(format!("turn:{}?transport=udp", self.address))
    }

    pub async fn allocations(&self) -> usize {
        self.server.get_allocations_info(None).await.unwrap().len()
    }
}

pub fn ice(url: String) -> IceServer {
    IceServer {
        urls: vec![url],
        username: USERNAME.into(),
        credential: CREDENTIAL.into(),
    }
}

/// The certificate of a server, and that of the authority that signed it.
pub struct Identity {
    pub authority: &'static [u8],
    config: Arc<TlsConfig>,
}

impl Identity {
    pub fn of(name: &str) -> Self {
        let mut authority = CertificateParams::new(Vec::new()).unwrap();
        // With the same name as the server's, that one would look self-signed.
        let name_of_it = &mut authority.distinguished_name;
        name_of_it.push(DnType::CommonName, "test authority");
        authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        authority.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let authority_key = KeyPair::generate().unwrap();
        let root = authority.self_signed(&authority_key).unwrap();
        let issuer = Issuer::new(authority, authority_key);

        let key = KeyPair::generate().unwrap();
        let certificate = Self::params(name).signed_by(&key, &issuer).unwrap();
        // The tests need it for as long as they run.
        let authority = Box::leak(root.der().to_vec().into_boxed_slice());
        Self::with(certificate.der().clone(), &key, authority)
    }

    pub fn self_signed(name: &str) -> Self {
        let key = KeyPair::generate().unwrap();
        let certificate = Self::params(name).self_signed(&key).unwrap();
        Self::with(certificate.der().clone(), &key, &[])
    }

    fn params(name: &str) -> CertificateParams {
        let mut params = CertificateParams::new(vec![name.to_owned()]).unwrap();
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params
    }

    fn with(certificate: CertificateDer<'static>, key: &KeyPair, ca: &'static [u8]) -> Self {
        let key = PrivatePkcs8KeyDer::from(key.serialize_der());
        #[expect(deprecated, reason = "the same one as the client")]
        let provider = Arc::new(ring::default_provider());
        let config = TlsConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key.into())
            .unwrap();
        Self {
            authority: ca,
            config: Arc::new(config),
        }
    }
}

/// Puts TLS in front of a relay.
pub struct TlsFront {
    pub address: SocketAddr,
    /// Bytes that somebody sent inside TLS.
    pub heard: Arc<AtomicUsize>,
}

impl TlsFront {
    /// It says `noise` before each message of the relay.
    pub async fn start(relay: SocketAddr, identity: &Identity, noise: &'static [u8]) -> Self {
        let listener = TcpListener::bind(LOCALHOST).await.unwrap();
        let address = listener.local_addr().unwrap();
        let acceptor = TlsAcceptor::from(identity.config.clone());
        let heard = Arc::new(AtomicUsize::new(0));
        let counter = heard.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let (acceptor, counter) = (acceptor.clone(), counter.clone());
                tokio::spawn(serve(client, acceptor, relay, counter, noise));
            }
        });
        Self { address, heard }
    }

    pub fn ice(&self) -> IceServer {
        tls_ice(self.address)
    }
}

pub fn tls_ice(address: SocketAddr) -> IceServer {
    ice(format!("turns:{address}?transport=tcp"))
}

async fn serve(
    client: TcpStream,
    acceptor: TlsAcceptor,
    relay: SocketAddr,
    heard: Arc<AtomicUsize>,
    noise: &'static [u8],
) {
    client.set_nodelay(true).unwrap();
    let Ok(client) = acceptor.accept(client).await else {
        return;
    };
    let (mut from_client, mut to_client) = tokio::io::split(client);
    let socket = Arc::new(UdpSocket::bind(LOCALHOST).await.unwrap());
    socket.connect(relay).await.unwrap();
    let incoming = socket.clone();
    let answers = tokio::spawn(async move {
        let mut buffer = [0; 4096];
        while let Ok(length) = incoming.recv(&mut buffer).await {
            let padded = length.next_multiple_of(4);
            buffer[length..padded].fill(0);
            let message = [noise, &buffer[..padded]].concat();
            if to_client.write_all(&message).await.is_err() {
                break;
            }
            let _ = to_client.flush().await;
        }
    });
    let mut message = vec![0; 4];
    while from_client.read_exact(&mut message[..4]).await.is_ok() {
        let body = usize::from(u16::from_be_bytes([message[2], message[3]]));
        // ChannelData says its length without the padding, and STUN without
        // the rest of its header.
        let rest = match message[0] >> 6 {
            0 => body + 16,
            1 => body.next_multiple_of(4),
            _ => panic!("neither STUN nor ChannelData"),
        };
        message.resize(4 + rest, 0);
        if from_client.read_exact(&mut message[4..]).await.is_err() {
            break;
        }
        heard.fetch_add(message.len(), Ordering::Relaxed);
        let _ = socket.send(&message).await;
    }
    answers.abort();
}

/// A network of `bits_per_second` towards `target`, without a limit back. It
/// stores next to nothing: what does not fit waits in the sender's PC.
pub async fn slow_network(target: SocketAddr, bits_per_second: Arc<AtomicU32>) -> SocketAddr {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(8192).unwrap();
    socket.bind(LOCALHOST.parse().unwrap()).unwrap();
    let listener = socket.listen(8).unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let bits_per_second = bits_per_second.clone();
            tokio::spawn(async move {
                let server = TcpStream::connect(target).await.unwrap();
                server.set_nodelay(true).unwrap();
                client.set_nodelay(true).unwrap();
                let (mut from_client, mut to_client) = client.into_split();
                let (mut from_server, mut to_server) = server.into_split();
                tokio::spawn(async move {
                    let _ = tokio::io::copy(&mut from_server, &mut to_client).await;
                });
                let mut buffer = [0; 1250];
                let mut free_at = tokio::time::Instant::now();
                while let Ok(length @ 1..) = from_client.read(&mut buffer).await {
                    let rate = bits_per_second.load(Ordering::Relaxed);
                    let seconds = (length * 8) as f64 / f64::from(rate);
                    // Timers are late by some ms, which must not slow it down.
                    let earliest = tokio::time::Instant::now() - Duration::from_millis(10);
                    free_at = free_at.max(earliest) + Duration::from_secs_f64(seconds);
                    tokio::time::sleep_until(free_at).await;
                    if to_server.write_all(&buffer[..length]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    address
}
