//! The signaling server: it introduces two PCs by a 4-digit id and passes
//! opaque messages between them.
//!
//! The PCs do not trust it. They authenticate each other end to end with the
//! other 8 digits of the code, which never reach it. It is exposed to the
//! Internet, so it does not trust them either: everything that arrives is
//! limited in size, number and time, and nothing of it is written to the logs.
//!
//! It speaks plain HTTP. In production a proxy with TLS on the same machine
//! stands in front of it.

#[cfg(feature = "cloudflare")]
mod cloudflare;
mod config;
mod ice;
mod limits;
mod rooms;
mod ws;

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::routing::get;
use axum::{Extension, Router};
use hyper::server::conn::http1;
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::{MissedTickBehavior, interval, timeout};
use tracing::{info, level_filters::LevelFilter};
use tracing_subscriber::filter::Targets;

#[cfg(feature = "cloudflare")]
pub use config::CloudflareKey;
pub use config::{Account, Config, ConfigError, Coturn, Relay};
pub use limits::Limits;

use ice::Source;
use limits::{HTTP_WITHIN, MAX_HTTP_BYTES};
use ws::Hub;

/// How it introduces itself to Cloudflare.
#[cfg(feature = "cloudflare")]
const PROGRAM: &str = concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"));

#[derive(Debug)]
pub enum ServerError {
    /// The listener does not know its address.
    Listener(io::Error),
    /// The address is not of this machine, and the configuration does not say
    /// that this is intended.
    NotLoopback,
    /// This machine has nothing to check the certificate of Cloudflare with.
    #[cfg(feature = "cloudflare")]
    NoAuthorities,
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Listener(error) => write!(f, "no se puede escuchar: {error}"),
            Self::NotLoopback => ConfigError::NotLoopback.fmt(f),
            #[cfg(feature = "cloudflare")]
            Self::NoAuthorities => f.write_str(
                "no están los certificados del sistema, que hacen falta para hablar con Cloudflare (paquete ca-certificates)",
            ),
        }
    }
}

impl std::error::Error for ServerError {}

/// Serves `GET /ws` and `GET /health` until the future is dropped, which also
/// closes every socket.
pub async fn serve(mut cfg: Config, listener: TcpListener) -> Result<(), ServerError> {
    let address = listener.local_addr().map_err(ServerError::Listener)?;
    check_address(address, &cfg)?;
    let relay = Source::new(cfg.relay.take())?;

    let max_sockets = cfg.limits.sockets;
    let sockets = Arc::new(Semaphore::new(max_sockets));
    let (_running, watch_running) = watch::channel(());
    let hub = Arc::new(Hub::new(cfg, relay, watch_running));
    let app = Router::new()
        .route("/ws", get(ws::upgrade))
        .route("/health", get(|| async { "ok" }))
        .with_state(hub.clone());

    info!("started");
    let mut connections = JoinSet::new();
    let mut second = interval(Duration::from_secs(1));
    second.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut minute = interval(Duration::from_secs(60));
    minute.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(_) => {
                    // Such as no files left: trying again at once would spin.
                    hub.count("accept failed");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            Some(_) = connections.join_next() => continue,
            _ = second.tick() => {
                hub.every_second();
                continue;
            }
            _ = minute.tick() => {
                hub.every_minute(max_sockets - sockets.available_permits());
                continue;
            }
        };

        // There is nothing to tell to those who do not fit.
        let Ok(permit) = sockets.clone().try_acquire_owned() else {
            hub.count("too many sockets");
            continue;
        };
        let Some(admission) = hub.admit(peer.ip(), permit) else {
            hub.count("too many sockets of one client");
            continue;
        };
        let service = TowerToHyperService::new(app.clone().layer(Extension(admission)));
        connections.spawn(async move {
            let connection = http1::Builder::new()
                .keep_alive(false)
                .max_buf_size(MAX_HTTP_BYTES)
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades();
            // It ends when the WebSocket begins, so this does not limit those.
            let _ = timeout(HTTP_WITHIN, connection).await;
        });
    }
}

/// The only logs that may be written: those of this crate. The WebSocket
/// library writes whole messages, tokens included, at the `trace` level.
pub fn log_filter(level: LevelFilter) -> Targets {
    Targets::new().with_target(env!("CARGO_CRATE_NAME"), level)
}

fn check_address(address: SocketAddr, cfg: &Config) -> Result<(), ServerError> {
    if address.ip().is_loopback() || cfg.allow_public_listen {
        Ok(())
    } else {
        Err(ServerError::NotLoopback)
    }
}

/// # Panics
///
/// If the system gives no random numbers: nothing here is safe without them.
fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system gives random numbers");
    bytes
}

fn random_hex<const N: usize>() -> String {
    random::<N>().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serve_also_refuses_public_addresses() {
        let public = "192.0.2.1:80".parse().unwrap();
        let mut cfg = Config::default();
        assert!(check_address(public, &cfg).is_err());
        assert!(check_address("127.0.0.1:80".parse().unwrap(), &cfg).is_ok());
        cfg.allow_public_listen = true;
        assert!(check_address(public, &cfg).is_ok());
    }
}
