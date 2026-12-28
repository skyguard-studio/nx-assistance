use nx_trust::*;
use proptest::collection::vec;
use proptest::prelude::*;

const CODE: &str = "4821 9035 1167";
const OFFER: &[u8] = b"v=0 a=fingerprint:sha-256 AA:BB offer";
const ANSWER: &[u8] = b"v=0 a=fingerprint:sha-256 CC:DD answer";

fn code(text: &str) -> AccessCode {
    AccessCode::parse(text).unwrap()
}

/// Host and technician channels after exchanging PAKE messages.
fn channels(host_code: &str, tech_code: &str) -> (SecureChannel, SecureChannel) {
    let (host, from_host) = Handshake::start(Role::Host, &code(host_code));
    let (tech, from_tech) = Handshake::start(Role::Technician, &code(tech_code));
    (
        host.finish(&from_tech).unwrap(),
        tech.finish(&from_host).unwrap(),
    )
}

/// Channels where the Host has already opened the offer, and so may seal.
fn confirmed() -> (SecureChannel, SecureChannel) {
    let (mut host, mut tech) = channels(CODE, CODE);
    host.open(&tech.seal(Kind::Offer, OFFER).unwrap()).unwrap();
    (host, tech)
}

fn assert_closed(channel: &mut SecureChannel, valid: &[u8]) {
    assert_eq!(channel.open(valid).unwrap_err(), TrustError::Closed);
    assert_eq!(
        channel.seal(Kind::End, b"").unwrap_err(),
        TrustError::Closed
    );
}

#[test]
fn same_code_opens_offer_and_answer() {
    let (mut host, mut tech) = channels(CODE, CODE);
    let offer = tech.seal(Kind::Offer, OFFER).unwrap();
    assert_eq!(host.open(&offer).unwrap(), (Kind::Offer, OFFER.to_vec()));
    let answer = host.seal(Kind::Answer, ANSWER).unwrap();
    assert_eq!(tech.open(&answer).unwrap(), (Kind::Answer, ANSWER.to_vec()));
}

/// Some are lost on the way.
#[test]
fn both_ends_give_the_same_number_to_a_message() {
    let (mut host, mut tech) = channels(CODE, CODE);
    assert_eq!((tech.last_sent(), host.last_opened()), (0, 0));
    for arrives in [true, false, true] {
        let offer = tech.seal(Kind::Offer, OFFER).unwrap();
        if arrives {
            host.open(&offer).unwrap();
            assert_eq!(host.last_opened(), tech.last_sent());
        }
    }
    assert_eq!(host.last_opened(), 3);
}

#[test]
fn every_kind_and_an_empty_body_round_trip() {
    let (mut host, mut tech) = confirmed();
    for kind in [Kind::Offer, Kind::Answer, Kind::Rejected, Kind::End] {
        let msg = host.seal(kind, b"").unwrap();
        assert_eq!(tech.open(&msg).unwrap(), (kind, vec![]));
        let msg = tech.seal(kind, b"x").unwrap();
        assert_eq!(host.open(&msg).unwrap(), (kind, b"x".to_vec()));
    }
}

#[test]
fn wrong_secret_fails_to_open() {
    // One digit off, at each end of the secret.
    for wrong in ["4821 9035 1168", "4821 8035 1167"] {
        let (mut host, mut tech) = channels(CODE, wrong);
        let offer = tech.seal(Kind::Offer, OFFER).unwrap();
        assert_eq!(host.open(&offer).unwrap_err(), TrustError::InvalidMessage);
    }
}

#[test]
fn other_session_id_fails_to_open() {
    let (mut host, mut tech) = channels(CODE, "4822 9035 1167");
    let offer = tech.seal(Kind::Offer, OFFER).unwrap();
    assert_eq!(host.open(&offer).unwrap_err(), TrustError::InvalidMessage);
}

#[test]
fn swapped_sdp_is_detected() {
    let (mut host, mut tech) = channels(CODE, CODE);
    let mut offer = tech.seal(Kind::Offer, OFFER).unwrap();
    let at = offer
        .windows(OFFER.len())
        .position(|w| w == OFFER)
        .expect("the body travels in clear");
    offer[at + 27] ^= 1;
    assert_eq!(host.open(&offer).unwrap_err(), TrustError::InvalidMessage);
}

#[test]
fn changing_any_bit_or_length_is_detected() {
    let len = {
        let (_, mut tech) = channels(CODE, CODE);
        tech.seal(Kind::Offer, b"sdp").unwrap().len()
    };
    let alter = |change: &dyn Fn(&mut Vec<u8>)| {
        let (mut host, mut tech) = channels(CODE, CODE);
        let mut msg = tech.seal(Kind::Offer, b"sdp").unwrap();
        change(&mut msg);
        host.open(&msg).unwrap_err()
    };
    for i in 0..len {
        for bit in [0, 7] {
            let e = alter(&|m| m[i] ^= 1 << bit);
            assert_eq!(e, TrustError::InvalidMessage, "byte {i}");
        }
        assert_eq!(alter(&|m| m.truncate(i)), TrustError::InvalidMessage);
    }
    assert_eq!(alter(&|m| m.push(0)), TrustError::InvalidMessage);
    assert_eq!(alter(&|m| m.insert(0, 0)), TrustError::InvalidMessage);
}

#[test]
fn replayed_and_reflected_messages_fail() {
    let (mut host, mut tech) = channels(CODE, CODE);
    let offer = tech.seal(Kind::Offer, OFFER).unwrap();
    host.open(&offer).unwrap();
    assert_eq!(host.open(&offer).unwrap_err(), TrustError::InvalidMessage);
    assert_eq!(tech.open(&offer).unwrap_err(), TrustError::InvalidMessage);

    let (mut host, mut tech) = confirmed();
    let answer = host.seal(Kind::Answer, ANSWER).unwrap();
    assert_eq!(host.open(&answer).unwrap_err(), TrustError::InvalidMessage);
    tech.open(&answer).unwrap();
    assert_eq!(tech.open(&answer).unwrap_err(), TrustError::InvalidMessage);
}

#[test]
fn reordered_messages_fail() {
    let (mut host, mut tech) = confirmed();
    let first = tech.seal(Kind::Offer, b"1").unwrap();
    let second = tech.seal(Kind::Offer, b"2").unwrap();
    host.open(&second).unwrap();
    assert_eq!(host.open(&first).unwrap_err(), TrustError::InvalidMessage);
}

#[test]
fn a_lost_message_does_not_stop_later_ones() {
    let (mut host, mut tech) = confirmed();
    tech.seal(Kind::Offer, b"lost").unwrap();
    let end = tech.seal(Kind::End, b"").unwrap();
    assert_eq!(host.open(&end).unwrap().0, Kind::End);
}

#[test]
fn messages_of_another_attempt_with_the_same_code_fail() {
    let (_, mut old_tech) = channels(CODE, CODE);
    let old = old_tech.seal(Kind::Offer, OFFER).unwrap();
    let (mut host, _) = channels(CODE, CODE);
    assert_eq!(host.open(&old).unwrap_err(), TrustError::InvalidMessage);
}

#[test]
fn host_sends_nothing_until_it_opens_a_valid_message() {
    let (mut host, mut tech) = channels(CODE, CODE);
    for kind in [Kind::Offer, Kind::Answer, Kind::Rejected, Kind::End] {
        assert_eq!(host.seal(kind, b"").unwrap_err(), TrustError::HostMustWait);
    }
    // Asking too early is a caller's mistake, not an attack: it closes nothing.
    host.open(&tech.seal(Kind::Offer, OFFER).unwrap()).unwrap();
    let answer = host.seal(Kind::Answer, ANSWER).unwrap();
    tech.open(&answer).unwrap();
}

#[test]
fn an_invalid_message_does_not_let_the_host_send() {
    let (mut host, mut tech) = channels(CODE, "4821 0000 0000");
    host.open(&tech.seal(Kind::Offer, OFFER).unwrap())
        .unwrap_err();
    assert_eq!(
        host.seal(Kind::Rejected, b"").unwrap_err(),
        TrustError::Closed
    );
}

#[test]
fn a_failed_open_closes_the_channel_for_good() {
    let (mut host, mut tech) = confirmed();
    let to_host = tech.seal(Kind::End, b"").unwrap();
    let to_tech = host.seal(Kind::End, b"").unwrap();
    host.open(b"").unwrap_err();
    tech.open(&[0; 100]).unwrap_err();
    for _ in 0..2 {
        assert_closed(&mut host, &to_host);
        assert_closed(&mut tech, &to_tech);
    }
}

#[test]
fn a_replay_also_closes_the_channel() {
    let (mut host, mut tech) = channels(CODE, CODE);
    let offer = tech.seal(Kind::Offer, OFFER).unwrap();
    host.open(&offer).unwrap();
    host.open(&offer).unwrap_err();
    assert_closed(&mut host, &tech.seal(Kind::End, b"").unwrap());
}

#[test]
fn reflected_pake_message_gives_no_channel() {
    for role in [Role::Host, Role::Technician] {
        let (own, msg) = Handshake::start(role, &code(CODE));
        assert_eq!(own.finish(&msg).unwrap_err(), TrustError::InvalidMessage);
    }
}

/// The side byte is not authenticated by itself, so an attacker can fix it.
#[test]
fn reflected_pake_message_with_its_side_changed_is_useless() {
    let (host, from_host) = Handshake::start(Role::Host, &code(CODE));
    let (tech, from_tech) = Handshake::start(Role::Technician, &code(CODE));
    let mut reflected = from_tech.clone();
    reflected[0] = from_host[0];
    let mut tech = tech.finish(&reflected).unwrap();
    let mut host = host.finish(&from_tech).unwrap();

    let offer = tech.seal(Kind::Offer, OFFER).unwrap();
    assert_eq!(host.open(&offer).unwrap_err(), TrustError::InvalidMessage);
    assert_eq!(tech.open(&offer).unwrap_err(), TrustError::InvalidMessage);
}

#[test]
fn two_ends_with_the_same_role_do_not_connect() {
    let (a, _) = Handshake::start(Role::Technician, &code(CODE));
    let (_, from_b) = Handshake::start(Role::Technician, &code(CODE));
    assert_eq!(a.finish(&from_b).unwrap_err(), TrustError::InvalidMessage);
}

/// Alters the message that `victim` receives, and tells how it ends for the
/// victim when the other end sends its first sealed message.
fn attempt_with_altered_pake(
    victim: Role,
    change: &dyn Fn(&mut Vec<u8>),
) -> Result<(Kind, Vec<u8>), TrustError> {
    let (host, mut from_host) = Handshake::start(Role::Host, &code(CODE));
    let (tech, mut from_tech) = Handshake::start(Role::Technician, &code(CODE));
    match victim {
        Role::Host => {
            change(&mut from_tech);
            let mut tech = tech.finish(&from_host)?;
            let offer = tech.seal(Kind::Offer, OFFER)?;
            host.finish(&from_tech)?.open(&offer)
        }
        Role::Technician => {
            let mut host = host.finish(&from_tech)?;
            change(&mut from_host);
            let mut tech = tech.finish(&from_host)?;
            // The host seals nothing until this opens, so an error here means
            // that the technician never gets an answer.
            host.open(&tech.seal(Kind::Offer, OFFER)?)?;
            tech.open(&host.seal(Kind::Answer, ANSWER)?)
        }
    }
}

#[test]
fn altered_pake_messages_never_give_a_working_channel() {
    let invalid = Err(TrustError::InvalidMessage);
    for victim in [Role::Host, Role::Technician] {
        let attempt = |change: &dyn Fn(&mut Vec<u8>)| attempt_with_altered_pake(victim, change);
        assert!(attempt(&|_| ()).is_ok(), "{victim:?}");

        assert_eq!(attempt(&|m| m.clear()), invalid);
        assert_eq!(attempt(&|m| m.truncate(32)), invalid);
        assert_eq!(attempt(&|m| m.push(0)), invalid);
        // Small values of y, which include points of low order.
        for y in 0..4 {
            assert_eq!(attempt(&|m| (m[1..].fill(0), m[1] = y).1), invalid);
        }
        for i in 0..33 {
            for bit in [0, 7] {
                let altered = attempt(&|m| m[i] ^= 1 << bit);
                assert_eq!(altered, invalid, "{victim:?}, byte {i}");
            }
        }
    }
}

#[test]
fn handshakes_never_repeat_their_message() {
    let (_, a) = Handshake::start(Role::Host, &code(CODE));
    let (_, b) = Handshake::start(Role::Host, &code(CODE));
    assert_ne!(a, b);
}

#[test]
fn debug_shows_only_the_role() {
    let (handshake, _) = Handshake::start(Role::Host, &code(CODE));
    let (channel, _) = channels(CODE, CODE);
    assert_eq!(format!("{handshake:?}"), "Handshake { role: Host, .. }");
    assert_eq!(format!("{channel:?}"), "SecureChannel { role: Host, .. }");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn random_pake_messages_never_panic(
        mut msg in prop_oneof![vec(any::<u8>(), 0..70), vec(any::<u8>(), 33)],
        side in any::<bool>(),
    ) {
        if let (true, Some(first)) = (side, msg.first_mut()) {
            *first = Handshake::start(Role::Technician, &code(CODE)).1[0];
        }
        let _ = Handshake::start(Role::Host, &code(CODE)).0.finish(&msg);
    }

    #[test]
    fn random_messages_never_open(msg in vec(any::<u8>(), 0..200)) {
        let (mut host, mut tech) = channels(CODE, CODE);
        prop_assert_eq!(host.open(&msg).unwrap_err(), TrustError::InvalidMessage);
        prop_assert_eq!(tech.open(&msg).unwrap_err(), TrustError::InvalidMessage);
    }

    /// Whatever the server drops, repeats or reorders, what gets through is a
    /// growing sequence, and the first violation ends it.
    #[test]
    fn delivery_is_strictly_increasing(order in vec(0usize..6, 1..12)) {
        let (mut host, mut tech) = channels(CODE, CODE);
        let sent: Vec<_> = (0u8..6)
            .map(|i| tech.seal(Kind::Offer, &[i]).unwrap())
            .collect();
        let mut last = None;
        let mut closed = false;
        for i in order {
            let got = host.open(&sent[i]);
            if closed || last >= Some(i) {
                prop_assert!(got.is_err());
                closed = true;
            } else {
                prop_assert_eq!(got.unwrap(), (Kind::Offer, vec![i as u8]));
                last = Some(i);
            }
        }
    }
}
