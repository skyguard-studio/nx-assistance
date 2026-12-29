//! Temporary credentials for the relay. Those of coturn (`use-auth-secret`) are
//! made here.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, Mac};
use nx_protocol::IceServer;
use sha1::Sha1;

#[cfg(feature = "cloudflare")]
use crate::cloudflare::{Cloudflare, Failure};
use crate::config::{Coturn, Relay};
use crate::{ServerError, random_hex};

/// Longer than any session: it is not known whether coturn renews one whose
/// credentials have expired, and Cloudflare ends it.
pub const CREDENTIALS_LAST: Duration = Duration::from_secs(12 * 60 * 60);

/// Where they come from.
pub enum Source {
    /// There is no relay.
    Nowhere,
    Coturn(Coturn),
    #[cfg(feature = "cloudflare")]
    Cloudflare(Cloudflare),
}

impl Source {
    pub fn new(relay: Option<Relay>) -> Result<Self, ServerError> {
        Ok(match relay {
            None => Self::Nowhere,
            Some(Relay::Coturn(coturn)) => Self::Coturn(coturn),
            #[cfg(feature = "cloudflare")]
            Some(Relay::Cloudflare(key)) => {
                Self::Cloudflare(Cloudflare::new(key).map_err(|_| ServerError::NoAuthorities)?)
            }
        })
    }

    /// Credentials for one side of one session, or why there are none, for the
    /// logs. Without a relay there is nothing to give, and that is no failure.
    pub async fn servers(&self) -> Result<Vec<IceServer>, &'static str> {
        match self {
            Self::Nowhere => Ok(Vec::new()),
            Self::Coturn(coturn) => Ok(vec![server(coturn)]),
            #[cfg(feature = "cloudflare")]
            Self::Cloudflare(cloudflare) => cloudflare.servers().await.map_err(Failure::reason),
        }
    }
}

fn server(coturn: &Coturn) -> IceServer {
    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        + CREDENTIALS_LAST;
    let username = format!("{}:{}", expires.as_secs(), random_hex::<16>());
    let credential = credential(&coturn.secret, &username);
    IceServer {
        urls: coturn.urls.clone(),
        username,
        credential,
    }
}

/// SHA-1 is what coturn requires. HMAC does not need it to resist collisions.
fn credential(secret: &str, username: &str) -> String {
    let mut mac =
        Hmac::<Sha1>::new_from_slice(secret.as_bytes()).expect("HMAC takes keys of any length");
    mac.update(username.as_bytes());
    STANDARD.encode(mac.finalize().into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_matches_openssl() {
        // printf '%s' '1700000000:prueba' | openssl dgst -sha1 -hmac 'secreto de prueba' -binary | base64
        assert_eq!(
            credential("secreto de prueba", "1700000000:prueba"),
            "6hWcwXz5cN5AO465TUIoRWiB638="
        );
    }

    #[test]
    fn each_call_gives_other_credentials_for_12_hours() {
        let coturn = Coturn {
            urls: vec!["turn:relay.example:3478?transport=udp".into()],
            secret: "secreto de prueba".into(),
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let first = server(&coturn);
        let second = server(&coturn);
        assert_ne!(first.username, second.username);
        assert_ne!(first.credential, second.credential);
        assert_eq!(first.urls, coturn.urls);

        let (expires, id) = first.username.split_once(':').unwrap();
        let lasts = expires.parse::<u64>().unwrap() - now.as_secs();
        assert!((43_200..43_260).contains(&lasts));
        assert_eq!(id.len(), 32);
    }
}
