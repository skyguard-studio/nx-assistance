//! A session without a connection, until its technician comes back or the time is
//! over. Nothing is captured meanwhile, and nothing is down.

use std::future::pending;
use std::mem::replace;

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
        self.app.tell_or_finish(AgentEvent::Reconnecting).await?;
        let mut attempt = match cut.offer {
            Some(offer) => Attempt::new(self, offer),
            None => Attempt::Nothing,
        };
        let back = self.wait_for_technician(&mut attempt, cut.until).await;
        // Nothing is left of it if it is the one that came back.
        self.give_up(attempt);
        back
    }

    /// Closes it apart, so that nobody has to wait for its relay to answer until
    /// the end of the session.
    fn give_up(&mut self, attempt: Attempt) {
        while self.given_up.try_join_next().is_some() {}
        self.given_up.spawn(async {
            let peer = match attempt {
                Attempt::Nothing => return,
                // It cannot be stopped in the middle, and takes 2 s at most.
                Attempt::Accepting { work, .. } => match work.await {
                    Ok((peer, _)) => peer,
                    Err(_) => return,
                },
                Attempt::Connecting(peer) => peer,
            };
            peer.close().await;
        });
    }

    async fn wait_for_technician(
        &mut self,
        attempt: &mut Attempt,
        until: Instant,
    ) -> Result<(HostPeer, bool), EndReason> {
        loop {
            let has_answer = matches!(*attempt, Attempt::Connecting(_));
            if self.detour.signal.is_none() && !has_answer {
                warn!("the server was lost too");
                return Err(EndReason::ConnectionLost);
            }
            let news = tokio::select! {
                () = self.app.finished() => News::Finish,
                message = self.detour.next() => News::Server(message),
                news = attempt.next() => news,
                () = sleep_until(until.min(Instant::now() + LOOK_AGAIN_AFTER)) => News::Time,
            };
            // Before the news: they may have come while this PC was suspended.
            if Instant::now() >= until && !matches!(news, News::Finish) {
                info!("the technician did not come back");
                return Err(EndReason::ConnectionLost);
            }
            match news {
                News::Finish => return Err(EndReason::ClientFinished),
                News::Server(message) => {
                    if let Some(offer) = self.detour.hear(message)? {
                        // The technician has given up the one before, if any.
                        let old = replace(attempt, Attempt::new(self, offer));
                        self.give_up(old);
                    }
                }
                News::Accepted(result) => {
                    // It is over, and must not be waited for again.
                    let Attempt::Accepting { number, .. } = replace(attempt, Attempt::Nothing)
                    else {
                        unreachable!("only that one gives it");
                    };
                    match result {
                        Ok((peer, sdp)) => {
                            *attempt = Attempt::Connecting(peer);
                            self.answer(number, sdp)?;
                        }
                        Err(EndReason::Security) => return Err(EndReason::Security),
                        // There may be no network yet. There will be more offers.
                        Err(_) => {}
                    }
                }
                News::Connection(Some(HostEvent::Connected { relayed })) => {
                    if let Attempt::Connecting(peer) = replace(attempt, Attempt::Nothing) {
                        info!("the technician is back");
                        return Ok((peer, relayed));
                    }
                }
                // Somebody else answered in the technician's place.
                News::Connection(Some(HostEvent::Disconnected(Ending::WrongKey))) => {
                    return Err(EndReason::Security);
                }
                News::Connection(Some(HostEvent::Disconnected(Ending::Lost)) | None) => {
                    // It has closed by itself.
                    *attempt = Attempt::Nothing;
                }
                News::Connection(Some(_)) | News::Time => {}
            }
        }
    }
}
