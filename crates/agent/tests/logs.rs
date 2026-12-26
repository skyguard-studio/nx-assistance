//! Alone in its binary because it takes over the process's logs.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::*;
use nx_agent::*;
use nx_protocol::*;
use nx_trust::Kind;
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
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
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

/// The parts of an SDP that tell who is who and where.
fn telling(sdp: &str) -> impl Iterator<Item = &str> {
    let markers = ["a=fingerprint:sha-256 ", "a=ice-pwd:", "a=candidate:"];
    let lines = sdp.lines();
    lines.filter_map(move |line| markers.iter().find_map(|m| line.strip_prefix(m)))
}

/// Two copies at every level: what the filter lets through, and everything, to
/// know that the secrets were really there to be caught.
#[tokio::test(start_paused = true)]
async fn logs_contain_no_secret() {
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
                    .with_filter(nx_agent::log_filter(LevelFilter::TRACE)),
            )
            .with(
                layer()
                    .with_ansi(false)
                    .with_writer(move || everything_writer.clone()),
            ),
    )
    .unwrap();

    // A whole session, with a wrong code, a cut and a screen that ends it.
    let server = RealServer::start().await;
    let mut agent = Agent::start(server.address());
    agent.ask(AgentCommand::NewCode).await;
    let shown = agent.event().await;
    let AgentEvent::Code { display: code, .. } = shown.clone() else {
        panic!("expected a code");
    };
    let mut technician = Technician::join(&server, ANA, &wrong(&code)).await;
    technician.send(Kind::Offer, b"an offer").await;
    technician.open().await.unwrap_err();
    technician.wire.send(&ToServer::Leave).await;
    real_pause(Duration::from_millis(50)).await;

    let mut technician = Technician::join(&server, ANA, &code).await;
    let mut media = Media::new().await;
    technician.send(Kind::Offer, media.offer.as_bytes()).await;
    let asked = agent.event().await;
    let AgentEvent::ConsentRequested { request, .. } = asked else {
        panic!("expected a request");
    };
    agent.accept(request, true).await;
    let answer = technician.answer().await;
    media.connect(&answer.sdp);
    let started = agent.event().await;
    media.wait_open().await;
    let key = InputEvent::Key {
        scancode: 51_234,
        extended: false,
        down: true,
    };
    media.send("input", &key);
    let journal = agent.journal.clone();
    until("the key arrives", || journal.all() == [key]).await;
    media.still_sees().await;
    server.task.abort();
    technician.wire.closed().await;
    agent.ask(AgentCommand::Finish).await;
    media.told().await;
    let ended = agent.event().await;
    for event in [shown, asked, started, ended] {
        tracing::info!(target: "nx_agent", ?event, "as an app could do");
    }

    let (ours, everything) = (ours.text(), everything.text());
    for expected in ["nx_agent", "ClientFinished", "a technician"] {
        assert!(ours.contains(expected), "{expected:?} is missing: {ours}");
    }
    // As it travels: the 9 bytes before the SDP do not shift its base64.
    let sent = STANDARD.encode(&media.offer.as_bytes()[..300]);
    assert!(everything.contains(&sent));
    assert!(!ours.contains(&sent));
    for library in ["str0m", "turn", "stun"] {
        for level in ["TRACE", "DEBUG", " INFO"] {
            let mark = format!("{level} {library}");
            assert!(!ours.contains(&mark), "{mark}");
        }
    }
    assert!(everything.contains("DEBUG str0m"));

    let (id, secret) = code.split_once(' ').unwrap();
    let digits = secret.replace(' ', "");
    let mut secrets = vec![
        code.as_bytes().to_vec(),
        secret.as_bytes().to_vec(),
        format!("{id}{digits}").into_bytes(),
        digits.into_bytes(),
        b"51234".to_vec(),
        encode(&key),
        b"Ana".to_vec(),
        ANA.as_bytes().to_vec(),
        // The images are made of this.
        vec![0xaa; 16],
    ];
    for sdp in [&media.offer, &answer.sdp] {
        let telling: Vec<_> = telling(sdp).map(|t| t.as_bytes().to_vec()).collect();
        assert!(telling.len() >= 3, "{sdp}");
        secrets.extend(telling);
    }
    for secret in secrets {
        for form in forms(&secret) {
            assert!(!ours.contains(&form), "{form:?} is in the logs");
        }
    }
}
