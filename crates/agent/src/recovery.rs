//! A session without a connection, until its technician comes back or the time is
//! over. Nothing is captured meanwhile, and nothing is down.

use std::future::pending;

use nx_protocol::{EndReason, FromServer};
use nx_transport::{Ending, HostEvent, HostPeer};
use tokio::time::{Instant, sleep_until};
use tracing::{info, warn};

use crate::AgentEvent;
use crate::limits::*;
use crate::live::{Accepting, Cut, Offer, Session};

/// What is being done with the last offer.
enum Attempt {
    /// There has been none, or it came to nothing.
    Nothing,
    Accepting {
        work: Accepting,
        /// Of the offer.
        number: u64,
    },
    /// The technician has the answer.
    Connecting(HostPeer),
}

enum News {
    Finish,
    Server(Option<FromServer>),
    Accepted(Result<(HostPeer, String), EndReason>),
    Connection(Option<HostEvent>),
    /// Nothing, but time passes.
    Time,
}

impl Attempt {
    fn new(session: &Session, offer: Offer) -> Self {
        Self::Accepting {
            number: offer.number,
            work: session.accept(offer),
        }
    }

    /// None is lost if the future is dropped.
    async fn next(&mut self) -> News {
        match self {
            Self::Nothing => pending().await,
            Self::Accepting { work, .. } => News::Accepted(work.await),
            Self::Connecting(peer) => News::Connection(peer.next_event().await),
        }
    }
}

impl Session<'_> {
    /// Waits for the technician, who has to offer itself through the server with
    /// the same key. It returns the new connection, already made, and whether it
    /// goes through a relay.
    pub async fn recover(&mut self, cut: Cut) -> Result<(HostPeer, bool), EndReason> {
        if let Some(signal) = &self.detour.signal {
            // Whatever cut the connection may have cut this one too.
            signal.check();
        }
        self.app.tell_or_finish(AgentEvent::Reconnecting).await?;
        let mut attempt = match cut.offer {
            Some(offer) => Attempt::new(self, offer),
            None => Attempt::Nothing,
        };
        loop {
            let has_answer = matches!(attempt, Attempt::Connecting(_));
            if self.detour.signal.is_none() && !has_answer {
                warn!("the server was lost too");
                return Err(EndReason::ConnectionLost);
            }
            let news = tokio::select! {
                () = self.app.finished() => News::Finish,
                message = self.detour.next() => News::Server(message),
                news = attempt.next() => news,
                () = sleep_until(cut.until.min(Instant::now() + LOOK_AGAIN_AFTER)) => News::Time,
            };
            // Before the news: they may have come while this PC was suspended.
            if Instant::now() >= cut.until && !matches!(news, News::Finish) {
                info!("the technician did not come back");
                return Err(EndReason::ConnectionLost);
            }
            match news {
                News::Finish => return Err(EndReason::ClientFinished),
                News::Server(message) => {
                    if let Some(offer) = self.detour.hear(message)? {
                        // The technician has given up the one before, if any.
                        attempt = Attempt::new(self, offer);
                    }
                }
                News::Accepted(result) => {
                    let Attempt::Accepting { number, .. } = attempt else {
                        unreachable!("only that one gives it");
                    };
                    attempt = match result {
                        Ok((peer, sdp)) => {
                            self.answer(number, sdp)?;
                            Attempt::Connecting(peer)
                        }
                        Err(EndReason::Security) => return Err(EndReason::Security),
                        // There may be no network yet. There will be more offers.
                        Err(_) => Attempt::Nothing,
                    };
                }
                News::Connection(Some(HostEvent::Connected { relayed })) => {
                    if let Attempt::Connecting(peer) = attempt {
                        info!("the technician is back");
                        return Ok((peer, relayed));
                    }
                }
                // Somebody else answered in the technician's place.
                News::Connection(Some(HostEvent::Disconnected(Ending::WrongKey))) => {
                    return Err(EndReason::Security);
                }
                News::Connection(Some(HostEvent::Disconnected(Ending::Lost)) | None) => {
                    attempt = Attempt::Nothing;
                }
                News::Connection(Some(_)) | News::Time => {}
            }
        }
    }
}
