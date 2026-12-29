//! Temporary credentials for the relay of Cloudflare, which gives them to
//! whoever has the key.
//!
//! <https://developers.cloudflare.com/realtime/turn/generate-credentials/>

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use hyper::Request;
use hyper::client::conn::http1;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, HOST, USER_AGENT};
use hyper_util::rt::TokioIo;
use nx_protocol::IceServer;
use rustls_platform_verifier::Verifier;
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{self, ClientConfig};

use crate::config::CloudflareKey;
use crate::ice::CREDENTIALS_LAST;
use crate::limits::CLOUDFLARE_WITHIN;

const API: &str = "rtc.live.cloudflare.com";
/// Of its answer, which takes about 1 kB. Both PCs get part of it, in messages
/// that are limited too.
const MAX_ANSWER_BYTES: usize = 16 * 1024;

pub struct Cloudflare {
    key: CloudflareKey,
    way: Way,
}

enum Way {
    Tls(TlsConnector),
    /// The other end of each connection goes to the test.
    #[cfg(test)]
    Simulated(tokio::sync::mpsc::UnboundedSender<tokio::io::DuplexStream>),
}

/// Why there are no credentials. Each one is a line of the summary of the logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Silent,
    /// The key is not good, or was deleted.
    Refused,
    /// It says something that is not in its documentation.
    Unexpected,
}

impl Failure {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Silent => "cloudflare does not answer",
            Self::Refused => "cloudflare refuses the key",
            Self::Unexpected => "cloudflare answers something else",
        }
    }
}

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<S: AsyncRead + AsyncWrite + Unpin + Send> Stream for S {}

#[derive(Deserialize)]
struct Answer {
    #[serde(rename = "iceServers")]
    ice_servers: Vec<Entry>,
}

/// Those of STUN have neither a user nor a password.
#[derive(Deserialize)]
struct Entry {
    urls: Vec<String>,
    username: Option<String>,
    credential: Option<String>,
}

impl Cloudflare {
    /// Fails if this machine has no list of certificate authorities.
    pub fn new(key: CloudflareKey) -> Result<Self, rustls::Error> {
        let way = Way::Tls(TlsConnector::from(Arc::new(tls_config()?)));
        Ok(Self { key, way })
    }

    /// New credentials, for one side of one session.
    pub async fn servers(&self) -> Result<Vec<IceServer>, Failure> {
        timeout(CLOUDFLARE_WITHIN, self.ask())
            .await
            .unwrap_or(Err(Failure::Silent))
    }

    async fn ask(&self) -> Result<Vec<IceServer>, Failure> {
        let request = Request::post(format!(
            "/v1/turn/keys/{}/credentials/generate-ice-servers",
            self.key.key_id
        ))
        .header(HOST, API)
        .header(USER_AGENT, crate::PROGRAM)
        .header(AUTHORIZATION, format!("Bearer {}", self.key.secret))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(format!(
            "{{\"ttl\":{}}}",
            CREDENTIALS_LAST.as_secs()
        )))
        .expect("the key was checked when reading the configuration");

        let stream = TokioIo::new(self.connect().await?);
        let (mut sender, connection) = http1::handshake(stream)
            .await
            .map_err(|_| Failure::Silent)?;
        let exchange = async {
            let answer = sender
                .send_request(request)
                .await
                .map_err(|_| Failure::Silent)?;
            match answer.status().as_u16() {
                201 => {}
                401 | 403 | 404 => return Err(Failure::Refused),
                _ => return Err(Failure::Unexpected),
            }
            let body = to_bytes(Body::new(answer.into_body()), MAX_ANSWER_BYTES);
            read(&body.await.map_err(|_| Failure::Unexpected)?).ok_or(Failure::Unexpected)
        };
        tokio::select! {
            answer = exchange => answer,
            // It carries the bytes. How it ends, the exchange hears of.
            never = async {
                let _ = connection.await;
                std::future::pending().await
            } => never,
        }
    }

    async fn connect(&self) -> Result<Box<dyn Stream>, Failure> {
        match &self.way {
            Way::Tls(connector) => {
                let tcp = TcpStream::connect((API, 443))
                    .await
                    .map_err(|_| Failure::Silent)?;
                let name = ServerName::try_from(API).expect("it is a name");
                let tls = connector.connect(name, tcp).await;
                Ok(Box::new(tls.map_err(|_| Failure::Silent)?))
            }
            #[cfg(test)]
            Way::Simulated(connections) => {
                let (near, far) = tokio::io::duplex(1024);
                connections.send(far).map_err(|_| Failure::Silent)?;
                Ok(Box::new(near))
            }
        }
    }
}

/// `None` if there is no relay in it that the applications can use.
fn read(answer: &[u8]) -> Option<Vec<IceServer>> {
    let answer: Answer = serde_json::from_slice(answer).ok()?;
    let servers: Vec<_> = answer
        .ice_servers
        .into_iter()
        .filter_map(|entry| {
            let urls: Vec<_> = entry.urls.into_iter().filter(|url| is_used(url)).collect();
            Some(IceServer {
                urls: (!urls.is_empty()).then_some(urls)?,
                username: entry.username?,
                credential: entry.credential?,
            })
        })
        .collect();
    (!servers.is_empty()).then_some(servers)
}

/// The two ways that `nx-transport` knows, UDP and TLS. The browser of the
/// technician would try the others too, and take longer to be ready.
fn is_used(url: &str) -> bool {
    (url.starts_with("turn:") && url.ends_with("?transport=udp"))
        || (url.starts_with("turns:") && url.ends_with("?transport=tcp"))
}

/// The same as in `nx-signal`. On Linux, where this runs, the authorities are
/// those of the package `ca-certificates`.
fn tls_config() -> Result<ClientConfig, rustls::Error> {
    // The reason to deprecate it is that a recording could be deciphered by the
    // quantum computers of the future. These credentials last 12 hours, and the
    // key can be replaced long before.
    #[expect(deprecated, reason = "only lacks post-quantum algorithms")]
    let provider = Arc::new(ring::default_provider());
    let verifier = Verifier::new(provider.clone())?;
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        // Its name is about replacing the default one, which needs a list of
        // authorities. This one uses those of the system.
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

#[cfg(test)]
pub mod tests {
    use std::sync::Mutex;

    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
    use tokio::sync::mpsc;
    use tokio::time::Instant;

    use super::*;

    /// The requests that arrived, as they were written.
    pub type Requests = Arc<Mutex<Vec<String>>>;

    /// A Cloudflare that answers what the test says to each request, by its
    /// number, or keeps silent.
    pub fn simulated(
        answer: impl Fn(usize) -> Option<String> + Send + 'static,
    ) -> (Cloudflare, Requests) {
        let (connections, mut arrivals) = mpsc::unbounded_channel::<DuplexStream>();
        let requests = Requests::default();
        let seen = requests.clone();
        tokio::spawn(async move {
            let mut silent = Vec::new();
            while let Some(mut stream) = arrivals.recv().await {
                let request = read_request(&mut stream).await;
                let n = {
                    let mut seen = seen.lock().unwrap();
                    seen.push(request);
                    seen.len()
                };
                match answer(n) {
                    // Whoever asked may have left.
                    Some(answer) => drop(stream.write_all(answer.as_bytes()).await),
                    None => silent.push(stream),
                }
            }
        });
        let key = CloudflareKey {
            key_id: "clave1".into(),
            secret: "k1secreto".into(),
        };
        let way = Way::Simulated(connections);
        (Cloudflare { key, way }, requests)
    }

    async fn read_request(stream: &mut (impl AsyncRead + Unpin)) -> String {
        let mut request = Vec::new();
        // The body is an object without others inside.
        while !request.ends_with(b"}") {
            assert_ne!(stream.read_buf(&mut request).await.unwrap(), 0);
        }
        String::from_utf8(request).unwrap()
    }

    pub fn http(status: &str, body: &str) -> String {
        let length = body.len();
        format!("HTTP/1.1 {status}\r\ncontent-length: {length}\r\n\r\n{body}")
    }

    /// As in the documentation, with the credentials of that number.
    pub fn credentials(n: usize) -> String {
        let body = r#"{"iceServers": [
            {"urls": ["stun:stun.cloudflare.com:3478", "stun:stun.cloudflare.com:443"]},
            {"urls": [
                "turn:turn.cloudflare.com:3478?transport=udp",
                "turn:turn.cloudflare.com:3478?transport=tcp",
                "turns:turn.cloudflare.com:5349?transport=tcp",
                "turn:turn.cloudflare.com:443?transport=udp",
                "turn:turn.cloudflare.com:80?transport=tcp",
                "turns:turn.cloudflare.com:443?transport=tcp"
            ], "username": "usuario-N", "credential": "clave-N"}
        ]}"#;
        http("201 Created", &body.replace("-N", &format!("-{n}")))
    }

    #[tokio::test(start_paused = true)]
    async fn asks_as_documented_and_keeps_what_the_applications_use() {
        let (cloudflare, requests) = simulated(|n| Some(credentials(n)));
        let servers = cloudflare.servers().await.unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(
            servers[0].urls,
            [
                "turn:turn.cloudflare.com:3478?transport=udp",
                "turns:turn.cloudflare.com:5349?transport=tcp",
                "turn:turn.cloudflare.com:443?transport=udp",
                "turns:turn.cloudflare.com:443?transport=tcp",
            ]
        );
        assert_eq!(servers[0].username, "usuario-1");
        assert_eq!(servers[0].credential, "clave-1");

        let requests = requests.lock().unwrap();
        let (head, body) = requests[0].split_once("\r\n\r\n").unwrap();
        let mut lines = head.lines();
        assert_eq!(
            lines.next().unwrap(),
            "POST /v1/turn/keys/clave1/credentials/generate-ice-servers HTTP/1.1"
        );
        let headers: Vec<_> = lines.collect();
        for header in [
            "host: rtc.live.cloudflare.com",
            "authorization: Bearer k1secreto",
            "content-type: application/json",
            "content-length: 13",
        ] {
            assert!(headers.contains(&header), "{header} is not in {headers:?}");
        }
        assert_eq!(body, r#"{"ttl":43200}"#);
    }

    #[tokio::test(start_paused = true)]
    async fn whatever_goes_wrong_ends_in_time() {
        let only_stun = r#"{"iceServers": [{"urls": ["stun:stun.cloudflare.com:3478"]}]}"#;
        let only_tcp = r#"{"iceServers": [
            {"urls": ["turn:a.example:80?transport=tcp"], "username": "a", "credential": "b"}
        ]}"#;
        let too_long = format!("{}{}", " ".repeat(MAX_ANSWER_BYTES), only_tcp);
        let cut = credentials(1).replace("content-length: ", "content-length: 9");
        for (answer, failure) in [
            (http("401 Unauthorized", ""), Failure::Refused),
            (http("403 Forbidden", "no"), Failure::Refused),
            (http("404 Not Found", ""), Failure::Refused),
            (http("500 Internal Server Error", ""), Failure::Unexpected),
            (http("302 Found", ""), Failure::Unexpected),
            (http("201 Created", ""), Failure::Unexpected),
            (http("201 Created", "{}"), Failure::Unexpected),
            (http("201 Created", only_stun), Failure::Unexpected),
            (http("201 Created", only_tcp), Failure::Unexpected),
            (http("201 Created", &too_long), Failure::Unexpected),
            (cut, Failure::Unexpected),
            ("hola\r\n\r\n".into(), Failure::Silent),
            (String::new(), Failure::Silent),
        ] {
            let shown = answer.chars().take(60).collect::<String>();
            let (cloudflare, _) = simulated(move |_| Some(answer.clone()));
            let start = Instant::now();
            assert_eq!(cloudflare.servers().await, Err(failure), "{shown}");
            assert!(start.elapsed().is_zero(), "{shown}");
        }

        let (silent, _) = simulated(|_| None);
        let start = Instant::now();
        assert_eq!(silent.servers().await, Err(Failure::Silent));
        assert_eq!(start.elapsed(), CLOUDFLARE_WITHIN);
    }

    #[test]
    fn this_machine_has_authorities() {
        assert!(tls_config().is_ok());
    }
}
