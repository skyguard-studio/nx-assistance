//! How much of the server one client may use, and what is remembered for it.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

/// Below the 1,024 files that Linux lets a process open by default.
pub const MAX_SOCKETS: usize = 900;
/// An office with several technicians shares one address.
pub const MAX_SOCKETS_PER_IP: usize = 32;

/// From the TCP connection to the end of the HTTP exchange.
pub const HTTP_WITHIN: Duration = Duration::from_secs(10);
/// Largest request line and headers.
pub const MAX_HTTP_BYTES: usize = 16 * 1024;
pub const FIRST_MESSAGE_WITHIN: Duration = Duration::from_secs(10);
/// A socket that is in no room, since its room ended or since it last tried to
/// enter one. Enough to ask for a new code or to correct a wrong one.
pub const WITHOUT_ROOM: Duration = Duration::from_secs(60);
/// Proxies usually close what is silent for 60 s.
pub const PING_EVERY: Duration = Duration::from_secs(20);
pub const PONG_WITHIN: Duration = Duration::from_secs(10);
pub const WRITE_WITHIN: Duration = Duration::from_secs(10);

pub const RATE_WINDOW: Duration = Duration::from_secs(60);
pub const JOINS_PER_TECHNICIAN: usize = 10;
pub const JOINS_PER_IP: usize = 20;
pub const REGISTRATIONS_PER_IP: usize = 10;
/// Every PC of an office comes back at once after a cut.
pub const RESUMES_PER_IP: usize = 60;
/// Addresses or technicians remembered by each limit.
pub const MAX_RATE_KEYS: usize = 10_000;

/// Messages, pings and pongs from one socket in each [`FRAMES_WINDOW`]. The
/// WebSocket library does not tell of the parts of an unfinished message, so
/// those are not counted. They cost only processor time, in proportion to what
/// the client sends: the size of the message is limited anyway.
pub const MAX_FRAMES: u32 = 300;
pub const FRAMES_WINDOW: Duration = Duration::from_secs(10);

/// Each hash takes about 19 MiB and one processor.
pub const MAX_HASHES: usize = 4;
/// How long a token waits for its turn to be checked.
pub const HASH_WITHIN: Duration = Duration::from_secs(5);

/// How long Cloudflare has to give credentials. With the time that a token takes
/// to be checked it has to fit in the 10 s that the applications wait for.
#[cfg(feature = "cloudflare")]
pub const CLOUDFLARE_WITHIN: Duration = Duration::from_secs(3);

/// The limits that depend on the machine or that tests have to reach.
#[derive(Debug, Clone)]
pub struct Limits {
    pub sockets: usize,
    pub sockets_per_ip: usize,
    pub ping_every: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            sockets: MAX_SOCKETS,
            sockets_per_ip: MAX_SOCKETS_PER_IP,
            ping_every: PING_EVERY,
        }
    }
}

/// What counts as one client: an IPv4 address or an IPv6 /64, which is the
/// least that a provider gives to one customer.
pub fn client_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() >> 64 << 64)),
        v4 => v4,
    }
}

/// At most `max` attempts per key in any [`RATE_WINDOW`]. Refused attempts do
/// not count, so whoever insists is not locked out for ever.
pub struct Rate<K> {
    max: usize,
    max_keys: usize,
    attempts: HashMap<K, VecDeque<Instant>>,
}

impl<K: Hash + Eq + Clone> Rate<K> {
    pub fn new(max: usize) -> Self {
        Self {
            max,
            max_keys: MAX_RATE_KEYS,
            attempts: HashMap::new(),
        }
    }

    pub fn allow(&mut self, key: K, now: Instant) -> bool {
        if !self.attempts.contains_key(&key) && self.attempts.len() >= self.max_keys {
            self.make_space(now);
        }
        let attempts = self.attempts.entry(key).or_default();
        while attempts.front().is_some_and(|&at| is_old(at, now)) {
            attempts.pop_front();
        }
        if attempts.len() >= self.max {
            return false;
        }
        attempts.push_back(now);
        true
    }

    pub fn forget_old(&mut self, now: Instant) {
        self.attempts
            .retain(|_, attempts| attempts.back().is_some_and(|&at| !is_old(at, now)));
    }

    /// Forgets the key that has been quiet the longest. Refusing new keys
    /// instead would let whoever has many addresses lock everybody out, and
    /// with that many addresses this limit does not stop them anyway.
    fn make_space(&mut self, now: Instant) {
        self.forget_old(now);
        if self.attempts.len() < self.max_keys {
            return;
        }
        let quietest = self
            .attempts
            .iter()
            .min_by_key(|(_, attempts)| attempts.back().copied())
            .map(|(key, _)| key.clone());
        if let Some(key) = quietest {
            self.attempts.remove(&key);
        }
    }
}

fn is_old(at: Instant, now: Instant) -> bool {
    now.duration_since(at) >= RATE_WINDOW
}

/// Open sockets of each client.
#[derive(Clone)]
pub struct Slots {
    max: usize,
    used: Arc<Mutex<HashMap<IpAddr, usize>>>,
}

/// One open socket. Dropping it frees the place.
pub struct Slot {
    key: IpAddr,
    used: Arc<Mutex<HashMap<IpAddr, usize>>>,
}

impl Slots {
    pub fn new(max: usize) -> Self {
        Self {
            max,
            used: Arc::default(),
        }
    }

    pub fn take(&self, ip: IpAddr) -> Option<Slot> {
        let key = client_key(ip);
        let mut used = self.used.lock().unwrap();
        let count = used.get(&key).copied().unwrap_or(0);
        if count >= self.max {
            return None;
        }
        used.insert(key, count + 1);
        Some(Slot {
            key,
            used: self.used.clone(),
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut used = self.used.lock().unwrap();
        if let Some(count) = used.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                used.remove(&self.key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn the_window_slides() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut rate = Rate::new(2);
        assert!(rate.allow("a", at(0)));
        assert!(rate.allow("a", at(30)));
        assert!(!rate.allow("a", at(59)));
        assert!(rate.allow("b", at(59)));
        assert!(rate.allow("a", at(60)));
        assert!(!rate.allow("a", at(61)));
        assert!(rate.allow("a", at(90)));
    }

    #[test]
    fn remembers_a_bounded_number_of_keys() {
        let start = Instant::now();
        let mut rate = Rate::new(1);
        rate.max_keys = 3;
        for key in 0..100 {
            assert!(rate.allow(key, start + Duration::from_millis(key)));
            assert!(rate.attempts.len() <= 3);
        }
        // The most recent ones are those that stay limited.
        assert!(!rate.allow(99, start + Duration::from_secs(1)));
        rate.forget_old(start + Duration::from_secs(120));
        assert!(rate.attempts.is_empty());
    }

    #[test]
    fn ipv6_counts_by_64_and_mapped_ipv4_as_ipv4() {
        assert_eq!(
            client_key(ip("2001:db8:1:2:3:4:5:6")),
            client_key(ip("2001:db8:1:2:ffff::1"))
        );
        assert_ne!(
            client_key(ip("2001:db8:1:2::1")),
            client_key(ip("2001:db8:1:3::1"))
        );
        assert_eq!(client_key(ip("::ffff:192.0.2.1")), ip("192.0.2.1"));
        assert_ne!(client_key(ip("192.0.2.1")), client_key(ip("192.0.2.2")));
    }

    #[test]
    fn slots_are_given_back_and_forgotten() {
        let slots = Slots::new(2);
        let first = slots.take(ip("192.0.2.1")).unwrap();
        let _second = slots.take(ip("192.0.2.1")).unwrap();
        assert!(slots.take(ip("192.0.2.1")).is_none());
        let other = slots.take(ip("192.0.2.2")).unwrap();
        drop(first);
        assert!(slots.take(ip("192.0.2.1")).is_some());
        drop(other);
        assert_eq!(slots.used.lock().unwrap().len(), 1);
    }
}
