//! An agent that only pretends, to see every view without a server or a
//! technician: `NX_DEMO=1`, and only in debug builds.

use std::time::Duration;

use nx_agent::{AgentCommand, AgentEvent};
use nx_protocol::EndReason;
use tokio::sync::mpsc;
use tokio::time::sleep;

use crate::desk::Agent;

/// Gives a code and, some seconds later, somebody who asks to connect.
/// `NX_DEMO_NAME` is who, and `NX_DEMO_END` why each session ends by itself.
pub fn agent() -> Option<Agent> {
    std::env::var_os("NX_DEMO")?;
    let (commands_tx, commands) = mpsc::channel(32);
    let (events, events_rx) = mpsc::channel(32);
    tokio::spawn(pretend(commands, events));
    Some((commands_tx, events_rx))
}

async fn pretend(
    mut commands: mpsc::Receiver<AgentCommand>,
    events: mpsc::Sender<AgentEvent>,
) -> Option<()> {
    let technician = std::env::var("NX_DEMO_NAME").unwrap_or_else(|_| "Marcos Rivas".into());
    let end = match std::env::var("NX_DEMO_END").as_deref() {
        Ok("security") => Some(EndReason::Security),
        Ok("lost") => Some(EndReason::ConnectionLost),
        _ => None,
    };
    let mut request = 0;
    loop {
        while commands.recv().await? != AgentCommand::NewCode {}
        let code = AgentEvent::Code {
            display: "4821 9035 1167".into(),
            expires_in_s: 600,
        };
        events.send(code).await.ok()?;
        sleep(Duration::from_secs(6)).await;
        request += 1;
        let asked = AgentEvent::ConsentRequested {
            request,
            technician: technician.clone(),
        };
        events.send(asked).await.ok()?;
        let permissions = loop {
            match commands.recv().await? {
                AgentCommand::Accept { permissions, .. } => break Some(permissions),
                AgentCommand::Reject { .. } => break None,
                _ => {}
            }
        };
        let mut reason = EndReason::Rejected;
        if let Some(permissions) = permissions {
            sleep(Duration::from_secs(3)).await;
            let started = AgentEvent::Started {
                technician: technician.clone(),
                permissions,
            };
            events.send(started).await.ok()?;
            reason = tokio::select! {
                Some(reason) = by_itself(end, &events) => reason,
                () = finished(&mut commands) => EndReason::ClientFinished,
            };
            sleep(Duration::from_secs(1)).await;
        }
        events.send(AgentEvent::Ended(reason)).await.ok()?;
    }
}

async fn by_itself(end: Option<EndReason>, events: &mpsc::Sender<AgentEvent>) -> Option<EndReason> {
    let end = end?;
    sleep(Duration::from_secs(5)).await;
    if end == EndReason::ConnectionLost {
        events.send(AgentEvent::Reconnecting).await.ok()?;
        sleep(Duration::from_secs(10)).await;
    }
    Some(end)
}

async fn finished(commands: &mut mpsc::Receiver<AgentCommand>) {
    while !matches!(commands.recv().await, Some(AgentCommand::Finish) | None) {}
}
