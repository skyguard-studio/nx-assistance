//! A simulated bad network. It exists only with the feature `test-net`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The simulated link drops what would wait longer than this in its queue. It
/// is as long as in badly configured home routers, so that keeping the delay
/// low is up to the sender.
const LONGEST_QUEUE: Duration = Duration::from_secs(1);
/// IPv4 and UDP headers, which also take up the link.
const HEADERS: usize = 28;

/// Network for tests and measurements. The default one alters nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct TestNet {
    /// Added in each direction.
    pub delay_ms: u32,
    /// Share of packets lost in each direction, from 0 to 100.
    pub loss_pct: f32,
    /// Capacity of each direction.
    pub rate_bps: Option<u32>,
    /// Use only 127.0.0.1, so that Windows does not ask about the firewall.
    pub loopback_only: bool,
    /// Offer no address but the relay's, as if none of the others worked.
    pub relay_only: bool,
    /// A certificate authority, in DER, to trust for the relay as well.
    pub relay_ca: Option<&'static [u8]>,
    /// While it is set nothing arrives, as with the cable out.
    pub cut: Option<&'static AtomicBool>,
}

/// One direction of the simulated network.
pub(crate) struct Link<T> {
    net: TestNet,
    rng: fastrand::Rng,
    /// When the link finishes sending what it already has.
    free_at: Option<Instant>,
    /// In order of arrival, with the time of each.
    travelling: VecDeque<(Instant, T)>,
}

impl<T> Link<T> {
    /// The same `seed` loses the same packets.
    pub(crate) fn new(net: TestNet, seed: u64) -> Self {
        Self {
            net,
            rng: fastrand::Rng::with_seed(seed),
            free_at: None,
            travelling: VecDeque::new(),
        }
    }

    pub(crate) fn push(&mut self, now: Instant, bytes: usize, packet: T) {
        if self.net.cut.is_some_and(|cut| cut.load(Ordering::Relaxed)) {
            return;
        }
        let mut sent_at = now;
        if let Some(rate) = self.net.rate_bps {
            let starts_at = self.free_at.map_or(now, |t| t.max(now));
            if starts_at - now > LONGEST_QUEUE {
                return;
            }
            let bits = ((bytes + HEADERS) * 8) as f64;
            sent_at = starts_at + Duration::from_secs_f64(bits / f64::from(rate.max(1)));
            self.free_at = Some(sent_at);
        }
        if self.rng.f32() * 100.0 < self.net.loss_pct {
            return;
        }
        let arrives_at = sent_at + Duration::from_millis(self.net.delay_ms.into());
        self.travelling.push_back((arrives_at, packet));
    }

    pub(crate) fn next_arrival(&self) -> Option<Instant> {
        self.travelling.front().map(|(at, _)| *at)
    }

    pub(crate) fn pop_arrived(&mut self, now: Instant) -> Option<T> {
        self.travelling
            .pop_front_if(|(at, _)| *at <= now)
            .map(|(_, packet)| packet)
    }

    /// Everything still on its way.
    pub(crate) fn drain(&mut self) -> impl Iterator<Item = T> + '_ {
        self.travelling.drain(..).map(|(_, packet)| packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn delay_and_rate_add_up() {
        let net = TestNet {
            delay_ms: 20,
            rate_bps: Some(1_000_000),
            ..TestNet::default()
        };
        let mut link = Link::new(net, 1);
        let start = Instant::now();
        // 1250 bytes with headers: 10 ms each at 1 Mbps.
        for n in 0..3 {
            link.push(start, 1250 - HEADERS, n);
        }
        assert_eq!(link.next_arrival(), Some(start + 30 * MS));
        assert_eq!(link.pop_arrived(start + 29 * MS), None);
        assert_eq!(link.pop_arrived(start + 40 * MS), Some(0));
        assert_eq!(link.pop_arrived(start + 40 * MS), Some(1));
        assert_eq!(link.pop_arrived(start + 40 * MS), None);
        assert_eq!(link.pop_arrived(start + 50 * MS), Some(2));
    }

    #[test]
    fn full_queue_drops() {
        let net = TestNet {
            rate_bps: Some(1_000_000),
            ..TestNet::default()
        };
        let mut link = Link::new(net, 1);
        let start = Instant::now();
        for n in 0..500 {
            link.push(start, 1250 - HEADERS, n);
        }
        // 1 s of queue at 10 ms each, plus the one that finds it exactly full.
        assert_eq!(link.travelling.len(), 101);
    }

    #[test]
    fn loses_the_given_share() {
        let net = TestNet {
            loss_pct: 2.0,
            ..TestNet::default()
        };
        let mut link = Link::new(net, 1);
        for n in 0..100_000 {
            link.push(Instant::now(), 100, n);
        }
        let lost = 100_000 - link.travelling.len();
        assert!((1_800..2_200).contains(&lost), "{lost} lost");
    }
}
