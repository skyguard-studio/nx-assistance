//! Alone in its binary because it takes over the process's logs.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::*;
use nx_protocol::*;
use tokio_tungstenite::tungstenite::Message;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::layer;
use tracing_subscriber::prelude::*;

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

/// The ways in which a log could hold these bytes.
fn forms(secret: &[u8]) -> Vec<String> {
    let hex: String = secret.iter().map(|b| format!("{b:02x}")).collect();
    let list = format!("{secret:?}");
    vec![
        String::from_utf8_lossy(secret).into_owned(),
        hex.to_uppercase(),
        hex,
        list.trim_matches(['[', ']']).to_owned(),
        STANDARD.encode(secret),
    ]
}

/// The WebSocket library writes whole messages at the `trace` level, so what
/// protects the logs is the filter of the server. The test keeps two copies at
/// every level: what the filter lets through, and everything, to know that the
/// secrets were really there to be caught.
#[tokio::test(start_paused = true)]
async fn logs_contain_no_payload_or_token() {
    let _frozen = freeze();
    let (ours, everything) = (Captured::default(), Captured::default());
    let (ours_writer, everything_writer) = (ours.clone(), everything.clone());
    tracing_log::LogTracer::init().unwrap();
    tracing::subscriber::set_global_default(
        tracing_subscriber::registry()
            .with(
                layer()
                    .with_ansi(false)
                    .with_writer(move || ours_writer.clone())
                    .with_filter(nx_server::log_filter(LevelFilter::TRACE)),
            )
            .with(
                layer()
                    .with_ansi(false)
                    .with_writer(move || everything_writer.clone()),
            ),
    )
    .unwrap();

    let server = start(config_with_relay()).await;
    let (mut host, id, first_token) = server.host().await;
    let mut technician = server.connect().await;
    let wrong = "token-equivocado";
    technician.join(wrong, &id).await;
    technician.refused().await;
    technician.join(ANA, &id).await;
    let FromServer::Joined { resume_token, ice } = technician.recv().await else {
        panic!("expected Joined");
    };
    let FromServer::PeerJoined { ice: host_ice, .. } = host.recv().await else {
        panic!("expected PeerJoined");
    };
    let payload = b"contenido retransmitido";
    technician.relay(payload).await;
    host.relayed().await;
    host.cut().await;
    let mut host = server.connect().await;
    host.resume(&first_token).await;
    let (_, second_token) = host.registered().await;
    let malformed = "{\"type\":\"relay\",\"payload\":\"mal formado\"}";
    host.send_raw(Message::text(malformed)).await;
    host.closed().await;
    technician.recv().await;
    // The summary of the minute.
    advance(61).await;
    let mut technician = server.connect().await;
    technician.join(BETO, "0000").await;
    technician.refused().await;
    server.task.abort();
    technician.closed().await;

    let (ours, everything) = (ours.text(), everything.text());
    assert!(ours.contains("nx_server"), "nothing was captured: {ours}");
    assert!(everything.contains("tungstenite"));
    assert!(everything.contains(ANA));

    for secret in [
        payload.as_slice(),
        b"mal formado",
        ANA.as_bytes(),
        BETO.as_bytes(),
        wrong.as_bytes(),
        RELAY_SECRET.as_bytes(),
        first_token.as_bytes(),
        second_token.as_bytes(),
        resume_token.as_bytes(),
        ice[0].credential.as_bytes(),
        host_ice[0].credential.as_bytes(),
        ice[0].username.as_bytes(),
        b"Ana",
    ] {
        for form in forms(secret) {
            assert!(!ours.contains(&form), "{form:?} is in the logs");
        }
    }
}
