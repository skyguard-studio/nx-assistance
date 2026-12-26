//! Who is with whom, and what each one is told. It knows nothing of sockets:
//! each PC is a [`Link`], the queue of what is to be sent to it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use nx_protocol::{ErrorCode, FromServer, IceServer};
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;

use crate::{random, random_hex};

/// A room without a technician. The Host counts the same 10 minutes.
pub const ROOM_LASTS: Duration = Duration::from_secs(10 * 60);
/// How long a lost connection may take to come back.
pub const RESUME_WITHIN: Duration = Duration::from_secs(30);
/// Messages between the same two PCs, in both directions.
pub const MAX_RELAYED: u32 = 2_000;
/// Messages waiting to be written to one socket.
pub const MAX_OUTGOING: usize = 64;
/// What waits for a PC that lost its connection.
pub const MAX_WAITING: usize = 32;
pub const MAX_WAITING_BYTES: usize = 256 * 1024;

const IDS: u16 = 10_000;

/// One connected PC.
#[derive(Clone)]
pub struct Link {
    pub id: u64,
    outgoing: mpsc::Sender<FromServer>,
    cut: Arc<Notify>,
}

impl Link {
    pub fn new(id: u64) -> (Self, mpsc::Receiver<FromServer>) {
        let (outgoing, queue) = mpsc::channel(MAX_OUTGOING);
        let cut = Arc::default();
        (Self { id, outgoing, cut }, queue)
    }

    /// Queues a message. If the PC does not read as fast as it is written to,
    /// its connection is cut: a negotiation with gaps is of no use.
    pub fn send(&self, message: FromServer) -> Result<(), Lost> {
        self.outgoing.try_send(message).map_err(|_| {
            self.cut();
            Lost
        })
    }

    fn cut(&self) {
        self.cut.notify_one();
    }

    /// Waits until this connection has to be closed.
    pub async fn is_cut(&self) {
        self.cut.notified().await;
    }
}

/// The message did not fit, so that PC is no longer in the session.
#[derive(Debug)]
pub struct Lost;

/// The two PCs have relayed more than any negotiation needs.
#[derive(Debug, PartialEq, Eq)]
pub struct TooManyMessages;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Host,
    Technician,
}

impl Side {
    fn other(self) -> Self {
        match self {
            Self::Host => Self::Technician,
            Self::Technician => Self::Host,
        }
    }
}

/// The place of a PC in a room, which outlives its connection for a while.
struct Seat {
    presence: Presence,
    resume_token: String,
}

enum Presence {
    Here(Link),
    /// Messages are kept instead of dropped because the other PC does not know
    /// that this one is away, and nobody would send them again.
    Away {
        until: Instant,
        waiting: Vec<FromServer>,
        bytes: usize,
    },
}

impl Seat {
    fn deliver(&mut self, message: FromServer) -> Result<(), Lost> {
        match &mut self.presence {
            Presence::Here(link) => link.send(message),
            Presence::Away { waiting, bytes, .. } => {
                if let FromServer::Relay { payload } = &message {
                    *bytes += payload.len();
                }
                if waiting.len() >= MAX_WAITING || *bytes > MAX_WAITING_BYTES {
                    return Err(Lost);
                }
                waiting.push(message);
                Ok(())
            }
        }
    }

    fn is_gone(&self, now: Instant) -> bool {
        matches!(self.presence, Presence::Away { until, .. } if until <= now)
    }
}

struct Room {
    expires: Instant,
    host: Seat,
    technician: Option<Seat>,
    relayed: u32,
}

impl Room {
    fn seat(&mut self, side: Side) -> Option<&mut Seat> {
        match side {
            Side::Host => Some(&mut self.host),
            Side::Technician => self.technician.as_mut(),
        }
    }
}

type Place = (u16, Side);

#[derive(Default)]
pub struct Rooms {
    rooms: HashMap<u16, Room>,
    /// Where each connection and each resume token belong. Every seat has one
    /// token, and a connection only while it is not away.
    links: HashMap<u64, Place>,
    tokens: HashMap<String, Place>,
}

impl Rooms {
    pub fn len(&self) -> usize {
        self.rooms.len()
    }

    /// Opens a room, or answers `Busy` if every id is taken.
    pub fn register(&mut self, link: &Link, now: Instant) -> Result<(), ErrorCode> {
        self.expire(now);
        let id = self.free_id().ok_or(ErrorCode::Busy)?;
        let place = (id, Side::Host);
        let host = self.seat(link, place);
        let resume_token = host.resume_token.clone();
        self.rooms.insert(
            id,
            Room {
                expires: now + ROOM_LASTS,
                host,
                technician: None,
                relayed: 0,
            },
        );
        self.tell(
            place,
            FromServer::Registered {
                session_id: format!("{id:04}"),
                expires_in_s: ROOM_LASTS.as_secs() as u32,
                resume_token,
            },
        );
        Ok(())
    }

    /// Whatever is wrong with the id, the answer is `BadCode`.
    pub fn join(
        &mut self,
        link: &Link,
        session_id: &str,
        technician: &str,
        [host_ice, technician_ice]: [Vec<IceServer>; 2],
        now: Instant,
    ) -> Result<(), ErrorCode> {
        self.expire(now);
        let id = parse_id(session_id).ok_or(ErrorCode::BadCode)?;
        let room = self
            .rooms
            .get(&id)
            .filter(|room| now < room.expires)
            .ok_or(ErrorCode::BadCode)?;
        if room.technician.is_some() {
            return Err(ErrorCode::Busy);
        }

        let place = (id, Side::Technician);
        let seat = self.seat(link, place);
        let resume_token = seat.resume_token.clone();
        if let Some(room) = self.rooms.get_mut(&id) {
            room.technician = Some(seat);
            room.relayed = 0;
        }
        self.tell(
            place,
            FromServer::Joined {
                resume_token,
                ice: technician_ice,
            },
        );
        // It lost its seat already if it did not read what it was told.
        if self.links.contains_key(&link.id) {
            self.tell(
                (id, Side::Host),
                FromServer::PeerJoined {
                    technician: technician.to_owned(),
                    ice: host_ice,
                },
            );
        }
        Ok(())
    }

    /// Gives the seat of that token to this connection, even if the server has
    /// not noticed yet that the previous one is dead. The answer is the same
    /// as to `HostRegister` or `TechJoin`, and then comes what was waiting. An
    /// unknown, used or late token is `Expired`.
    pub fn resume(
        &mut self,
        link: &Link,
        resume_token: &str,
        technician_ice: Vec<IceServer>,
        now: Instant,
    ) -> Result<(), ErrorCode> {
        self.expire(now);
        let place = self.tokens.remove(resume_token).ok_or(ErrorCode::Expired)?;
        let seat = self.seat(link, place);
        let resume_token = seat.resume_token.clone();
        let room = self.rooms.get_mut(&place.0).ok_or(ErrorCode::Expired)?;
        let expires_in = room.expires.saturating_duration_since(now);
        let old = room.seat(place.1).ok_or(ErrorCode::Expired)?;
        let waiting = match std::mem::replace(old, seat).presence {
            Presence::Away { waiting, .. } => waiting,
            Presence::Here(old) => {
                self.links.remove(&old.id);
                old.cut();
                Vec::new()
            }
        };

        self.tell(
            place,
            match place.1 {
                Side::Host => FromServer::Registered {
                    session_id: format!("{:04}", place.0),
                    expires_in_s: expires_in.as_secs() as u32,
                    resume_token,
                },
                Side::Technician => FromServer::Joined {
                    resume_token,
                    ice: technician_ice,
                },
            },
        );
        for message in waiting {
            self.tell(place, message);
        }
        Ok(())
    }

    /// Passes a message to the other PC of the room. Without one it is dropped:
    /// that PC may have left while the message was on its way.
    pub fn relay(&mut self, link: u64, payload: Vec<u8>) -> Result<(), TooManyMessages> {
        let Some(&(id, side)) = self.links.get(&link) else {
            return Ok(());
        };
        let Some(room) = self.rooms.get_mut(&id) else {
            return Ok(());
        };
        if room.technician.is_none() {
            return Ok(());
        }
        if room.relayed >= MAX_RELAYED {
            return Err(TooManyMessages);
        }
        room.relayed += 1;
        self.tell((id, side.other()), FromServer::Relay { payload });
        Ok(())
    }

    /// The PC leaves on purpose, or is thrown out.
    pub fn leave(&mut self, link: u64, now: Instant) {
        if let Some(&place) = self.links.get(&link) {
            self.vacate(place);
            self.expire(now);
        }
    }

    /// The connection was lost. Nobody is told unless it does not come back.
    pub fn disconnected(&mut self, link: u64, now: Instant) {
        let Some((id, side)) = self.links.remove(&link) else {
            return;
        };
        if let Some(seat) = self.rooms.get_mut(&id).and_then(|room| room.seat(side)) {
            seat.presence = Presence::Away {
                until: now + RESUME_WITHIN,
                waiting: Vec::new(),
                bytes: 0,
            };
        }
    }

    /// Ends what is over at this time. Called before anything that depends on
    /// it, and every second for the sake of those who are waiting.
    pub fn expire(&mut self, now: Instant) {
        let gone: Vec<Place> = self
            .rooms
            .iter()
            .flat_map(|(&id, room)| {
                let host = room.host.is_gone(now).then_some((id, Side::Host));
                let technician = room.technician.as_ref().is_some_and(|t| t.is_gone(now));
                [host, technician.then_some((id, Side::Technician))]
            })
            .flatten()
            .collect();
        for place in gone {
            self.vacate(place);
        }
        let expired: Vec<u16> = self
            .rooms
            .iter()
            .filter(|(_, room)| room.expires <= now && room.technician.is_none())
            .map(|(&id, _)| id)
            .collect();
        for id in expired {
            self.vacate((id, Side::Host));
        }
    }

    /// A new seat with a new token. The caller puts it in its room.
    fn seat(&mut self, link: &Link, place: Place) -> Seat {
        let resume_token = random_hex::<32>();
        self.links.insert(link.id, place);
        self.tokens.insert(resume_token.clone(), place);
        Seat {
            presence: Presence::Here(link.clone()),
            resume_token,
        }
    }

    /// Sends a message to one side, which loses its seat if it cannot take it.
    fn tell(&mut self, place: Place, message: FromServer) {
        let seat = self
            .rooms
            .get_mut(&place.0)
            .and_then(|room| room.seat(place.1));
        if let Some(seat) = seat
            && seat.deliver(message).is_err()
        {
            self.vacate(place);
        }
    }

    /// Empties a seat and tells the other side. Without a Host there is no room.
    fn vacate(&mut self, (id, side): Place) {
        match side {
            Side::Host => {
                let Some(room) = self.rooms.remove(&id) else {
                    return;
                };
                self.forget(&room.host);
                if let Some(mut technician) = room.technician {
                    self.forget(&technician);
                    // It has no seat left to lose if this does not fit.
                    let _ = technician.deliver(FromServer::PeerLeft);
                }
            }
            Side::Technician => {
                let seat = self
                    .rooms
                    .get_mut(&id)
                    .and_then(|room| room.technician.take());
                if let Some(seat) = seat {
                    self.forget(&seat);
                    self.tell((id, Side::Host), FromServer::PeerLeft);
                }
            }
        }
    }

    fn forget(&mut self, seat: &Seat) {
        self.tokens.remove(&seat.resume_token);
        if let Presence::Here(link) = &seat.presence {
            self.links.remove(&link.id);
        }
    }

    /// Any of the free ids, all equally likely.
    fn free_id(&self) -> Option<u16> {
        let free = usize::from(IDS).checked_sub(self.rooms.len())?;
        let skip = u64::from_le_bytes(random()).checked_rem(free as u64)?;
        (0..IDS)
            .filter(|id| !self.rooms.contains_key(id))
            .nth(skip as usize)
    }
}

fn parse_id(text: &str) -> Option<u16> {
    (text.len() == 4 && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_ICE: [Vec<IceServer>; 2] = [Vec::new(), Vec::new()];

    struct Pc(Link, mpsc::Receiver<FromServer>);

    impl Pc {
        fn new(id: u64) -> Self {
            let (link, queue) = Link::new(id);
            Self(link, queue)
        }

        fn next(&mut self) -> Option<FromServer> {
            self.1.try_recv().ok()
        }

        fn registered(&mut self) -> (String, String) {
            match self.next() {
                Some(FromServer::Registered {
                    session_id,
                    resume_token,
                    ..
                }) => (session_id, resume_token),
                other => panic!("expected Registered, got {other:?}"),
            }
        }
    }

    /// Host 1 and technician 2 in the same room, with the Host's token.
    fn pair(rooms: &mut Rooms, now: Instant) -> (Pc, Pc, String) {
        let (mut host, mut technician) = (Pc::new(1), Pc::new(2));
        rooms.register(&host.0, now).unwrap();
        let (id, token) = host.registered();
        rooms.join(&technician.0, &id, "Ana", NO_ICE, now).unwrap();
        assert!(matches!(host.next(), Some(FromServer::PeerJoined { .. })));
        assert!(matches!(technician.next(), Some(FromServer::Joined { .. })));
        (host, technician, token)
    }

    fn assert_empty(rooms: &Rooms) {
        assert_eq!(
            (rooms.rooms.len(), rooms.links.len(), rooms.tokens.len()),
            (0, 0, 0)
        );
    }

    #[test]
    fn ids_never_repeat_and_run_out_with_an_answer() {
        let now = Instant::now();
        let mut rooms = Rooms::default();
        for link in 0..500 {
            let mut host = Pc::new(link);
            rooms.register(&host.0, now).unwrap();
            let (id, _) = host.registered();
            assert_eq!(parse_id(&id).map(|id| format!("{id:04}")), Some(id));
        }
        assert_eq!(rooms.len(), 500);
        // The rest directly, which is much faster.
        for id in 0..IDS {
            if !rooms.rooms.contains_key(&id) {
                let host = rooms.seat(&Pc::new(1_000 + u64::from(id)).0, (id, Side::Host));
                let expires = now + ROOM_LASTS;
                rooms.rooms.insert(
                    id,
                    Room {
                        expires,
                        host,
                        technician: None,
                        relayed: 0,
                    },
                );
            }
        }
        let mut late = Pc::new(u64::MAX);
        assert_eq!(rooms.register(&late.0, now), Err(ErrorCode::Busy));

        rooms.leave(77, now);
        rooms.register(&late.0, now).unwrap();
        late.registered();
        rooms.expire(now + ROOM_LASTS);
        assert_empty(&rooms);
    }

    #[test]
    fn nothing_is_left_behind() {
        let now = Instant::now();
        let mut rooms = Rooms::default();
        let (_host, _technician, _) = pair(&mut rooms, now);
        rooms.leave(1, now);
        assert_empty(&rooms);

        let (_host, _technician, token) = pair(&mut rooms, now);
        rooms.disconnected(1, now);
        let again = Pc::new(3);
        rooms.resume(&again.0, &token, vec![], now).unwrap();
        rooms.disconnected(2, now);
        rooms.disconnected(3, now);
        rooms.expire(now + RESUME_WITHIN);
        assert_empty(&rooms);
    }

    #[test]
    fn a_pair_outlives_the_clock_but_its_room_does_not() {
        let now = Instant::now();
        let mut rooms = Rooms::default();
        let (mut host, mut technician, _) = pair(&mut rooms, now);
        let later = now + ROOM_LASTS * 5;
        rooms.expire(later);
        rooms.relay(1, vec![1]).unwrap();
        assert_eq!(
            technician.next(),
            Some(FromServer::Relay { payload: vec![1] })
        );
        rooms.leave(2, later);
        assert_eq!(host.next(), Some(FromServer::PeerLeft));
        assert_empty(&rooms);
    }

    #[test]
    fn little_waits_for_whoever_is_away() {
        let now = Instant::now();
        for (size, fit) in [(1, MAX_WAITING), (MAX_WAITING_BYTES / 4, 4)] {
            let mut rooms = Rooms::default();
            let (_host, mut technician, token) = pair(&mut rooms, now);
            rooms.disconnected(1, now);
            for _ in 0..fit {
                rooms.relay(2, vec![0; size]).unwrap();
            }
            assert_eq!(technician.next(), None);
            // One more, and the session cannot go on without a gap.
            rooms.relay(2, vec![0; size]).unwrap();
            assert_eq!(technician.next(), Some(FromServer::PeerLeft));
            let again = Pc::new(3);
            assert_eq!(
                rooms.resume(&again.0, &token, vec![], now),
                Err(ErrorCode::Expired)
            );
            assert_empty(&rooms);
        }
    }

    #[test]
    fn whoever_is_away_learns_what_happened_in_order() {
        let now = Instant::now();
        let mut rooms = Rooms::default();
        let (_host, _technician, token) = pair(&mut rooms, now);
        let id = format!("{:04}", rooms.rooms.keys().next().unwrap());
        rooms.disconnected(1, now);
        rooms.relay(2, vec![1]).unwrap();
        rooms.leave(2, now);
        let second = Pc::new(3);
        rooms.join(&second.0, &id, "Beto", NO_ICE, now).unwrap();
        let mut again = Pc::new(4);
        rooms.resume(&again.0, &token, vec![], now).unwrap();
        again.registered();
        assert_eq!(again.next(), Some(FromServer::Relay { payload: vec![1] }));
        assert_eq!(again.next(), Some(FromServer::PeerLeft));
        assert!(matches!(
            again.next(),
            Some(FromServer::PeerJoined { technician, .. }) if technician == "Beto"
        ));
    }

    #[test]
    fn a_pair_relays_a_bounded_number_of_messages() {
        let now = Instant::now();
        let mut rooms = Rooms::default();
        let (mut host, mut technician, _) = pair(&mut rooms, now);
        for n in 0..MAX_RELAYED {
            let (from, to) = if n % 2 == 0 {
                (1, &mut technician)
            } else {
                (2, &mut host)
            };
            rooms.relay(from, vec![]).unwrap();
            assert!(to.next().is_some());
        }
        assert_eq!(rooms.relay(1, vec![]), Err(TooManyMessages));
        assert_eq!(technician.next(), None);
    }

    #[test]
    fn a_full_queue_costs_the_seat() {
        let now = Instant::now();
        let mut rooms = Rooms::default();
        let (host, mut technician, _) = pair(&mut rooms, now);
        for _ in 0..MAX_OUTGOING {
            rooms.relay(2, vec![]).unwrap();
        }
        assert_eq!(technician.next(), None);
        rooms.relay(2, vec![]).unwrap();
        assert_eq!(technician.next(), Some(FromServer::PeerLeft));
        assert_empty(&rooms);
        drop(host);
    }
}
