//! What travels between this PC and the relay: STUN messages and ChannelData.
//! None of it is trusted.

use std::net::SocketAddr;

use stun::agent::TransactionId;
use stun::attributes::ATTR_CHANNEL_NUMBER;
use stun::message::{
    BINDING_REQUEST, BINDING_SUCCESS, CLASS_INDICATION, CLASS_REQUEST, Getter, METHOD_CHANNEL_BIND,
    METHOD_DATA, METHOD_REFRESH, Message, is_message,
};
use stun::xoraddr::XorMappedAddress;
use turn::proto::chandata::ChannelData;
use turn::proto::data::Data;
use turn::proto::peeraddr::PeerAddress;

use crate::socket::LARGEST_PACKET;

/// Bytes of the largest message that is accepted: the largest packet that the
/// transport takes, and what a relay adds around it.
pub(super) const LARGEST_MESSAGE: usize = LARGEST_PACKET + 128;

/// The same for both kinds: it has the type and the length.
const HEADER: usize = 4;
/// What the length of a STUN message leaves out.
const STUN_HEADER: usize = 20;

/// The stream does not have messages any more, or never did.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Desynchronized;

/// Finds the messages in a stream, which keeps no trace of where each ends.
#[derive(Default)]
pub(super) struct Splitter {
    received: Vec<u8>,
    /// Bytes to come that belong to a message too large to accept.
    to_skip: usize,
}

impl Splitter {
    pub(super) fn push(&mut self, received: &[u8]) {
        let skipped = self.to_skip.min(received.len());
        self.to_skip -= skipped;
        self.received.extend_from_slice(&received[skipped..]);
    }

    /// The next whole message, without padding. What is stored never goes
    /// beyond one message and what was pushed last.
    pub(super) fn next(&mut self) -> Result<Option<Vec<u8>>, Desynchronized> {
        while let Some(&[first, _, high, low]) = self.received.first_chunk::<HEADER>() {
            let said = usize::from(u16::from_be_bytes([high, low]));
            let length = match first >> 6 {
                0 => STUN_HEADER + said,
                1 => HEADER + said,
                _ => return Err(Desynchronized),
            };
            // Over TCP, ChannelData is filled up to a multiple of 4. STUN
            // messages always measure one.
            let padded = length.next_multiple_of(4);
            if length > LARGEST_MESSAGE {
                let here = padded.min(self.received.len());
                self.received.drain(..here);
                self.to_skip = padded - here;
                continue;
            }
            if self.received.len() < padded {
                break;
            }
            let message = self.received[..length].to_vec();
            self.received.drain(..padded);
            return Ok(Some(message));
        }
        Ok(None)
    }

    #[cfg(test)]
    fn stored(&self) -> usize {
        self.received.len()
    }
}

/// What the client of `turn` can be given.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// Not a word of it: it stops for ever after a message that it does not
    /// expect.
    Discard,
    Deliver,
    /// The relay answered to a change of the allocation.
    DeliverRefresh,
}

/// `channels` are those that the client asked for.
pub(super) fn judge(message: &[u8], channels: &[u16]) -> Verdict {
    if !is_message(message) {
        let known = ChannelData::is_channel_data(message)
            && channels.contains(&u16::from_be_bytes([message[0], message[1]]));
        return if known {
            Verdict::Deliver
        } else {
            Verdict::Discard
        };
    }
    let Some(message) = decode(message) else {
        return Verdict::Discard;
    };
    let acceptable = match (message.typ.class, message.typ.method) {
        (CLASS_REQUEST, _) => false,
        (CLASS_INDICATION, METHOD_DATA) => {
            PeerAddress::default().get_from(&message).is_ok()
                && Data::default().get_from(&message).is_ok()
        }
        (CLASS_INDICATION, _) => true,
        (_, METHOD_REFRESH) => return Verdict::DeliverRefresh,
        _ => true,
    };
    if acceptable {
        Verdict::Deliver
    } else {
        Verdict::Discard
    }
}

/// The channel that a message of the client asks for, if it is about that.
pub(super) fn requested_channel(message: &[u8]) -> Option<u16> {
    // The type of the request. Most messages are video and end here.
    if message.get(..2) != Some(&[0, 9]) {
        return None;
    }
    let message = decode(message)?;
    if message.typ.method != METHOD_CHANNEL_BIND {
        return None;
    }
    let value = message.get(ATTR_CHANNEL_NUMBER).ok()?;
    value
        .first_chunk()
        .map(|number| u16::from_be_bytes(*number))
}

/// Asks a relay which address it sees this PC with. It needs no credentials.
pub(crate) struct Question {
    pub(crate) message: Vec<u8>,
    transaction: TransactionId,
}

impl Question {
    pub(crate) fn new() -> Self {
        let transaction = TransactionId::new();
        let mut message = Message::new();
        let built = message.build(&[Box::new(transaction), Box::new(BINDING_REQUEST)]);
        built.expect("it has nothing that may be too long");
        Self {
            message: message.raw,
            transaction,
        }
    }

    /// What it says, if it is an answer to this question.
    pub(crate) fn answer(&self, message: &[u8]) -> Option<SocketAddr> {
        let message = decode(message)?;
        if message.typ != BINDING_SUCCESS || message.transaction_id != self.transaction {
            return None;
        }
        let mut seen = XorMappedAddress::default();
        seen.get_from(&message).ok()?;
        Some(SocketAddr::new(seen.ip, seen.port))
    }
}

fn decode(raw: &[u8]) -> Option<Message> {
    let mut message = Message::new();
    message.raw = raw.to_vec();
    message.decode().ok()?;
    Some(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stun(body: usize) -> Vec<u8> {
        let mut message = vec![0x01, 0x03, 0, body as u8, 0x21, 0x12, 0xa4, 0x42];
        message.extend((0..12 + body).map(|n| n as u8));
        message
    }

    fn channel_data(length: usize) -> Vec<u8> {
        let mut message = vec![0x40, 0x01];
        message.extend((length as u16).to_be_bytes());
        message.extend((0..length).map(|n| n as u8));
        message
    }

    fn padded(mut message: Vec<u8>) -> Vec<u8> {
        message.resize(message.len().next_multiple_of(4), 0);
        message
    }

    fn split(stream: &[u8], chunk: usize) -> Vec<Vec<u8>> {
        let mut splitter = Splitter::default();
        let mut found = Vec::new();
        for received in stream.chunks(chunk) {
            splitter.push(received);
            while let Some(message) = splitter.next().unwrap() {
                found.push(message);
            }
        }
        found
    }

    #[test]
    fn splits_coalesced_and_partial_messages() {
        // The second one needs 3 bytes of padding.
        let messages = [stun(12), channel_data(1001), stun(0)];
        let stream: Vec<u8> = messages.iter().cloned().flat_map(padded).collect();
        for chunk in [1, 7, 1000, stream.len()] {
            assert_eq!(split(&stream, chunk), messages, "in chunks of {chunk}");
        }
    }

    #[test]
    fn empty_messages_are_messages_too() {
        let stream = [channel_data(0), stun(0)].concat();
        assert_eq!(split(&stream, 3), [channel_data(0), stun(0)]);
    }

    #[test]
    fn messages_too_large_are_skipped_without_storing_them() {
        let largest = channel_data(LARGEST_MESSAGE - 4);
        let mut splitter = Splitter::default();
        for length in [LARGEST_MESSAGE - 3, usize::from(u16::MAX)] {
            for received in padded(channel_data(length)).chunks(500) {
                splitter.push(received);
                assert_eq!(splitter.next(), Ok(None));
                assert!(splitter.stored() <= 500);
            }
            splitter.push(&largest);
            assert_eq!(splitter.next(), Ok(Some(largest.clone())));
        }
    }

    #[test]
    fn a_stream_of_something_else_is_an_error() {
        for first in [0x80, 0xc0, 0xff] {
            let mut splitter = Splitter::default();
            splitter.push(&[first, 0, 0, 0]);
            assert_eq!(splitter.next(), Err(Desynchronized));
        }
    }

    fn message(kind: [u8; 2], body: &[u8]) -> Vec<u8> {
        let mut message = kind.to_vec();
        message.extend((body.len() as u16).to_be_bytes());
        message.extend([0x21, 0x12, 0xa4, 0x42]);
        message.extend([7; 12]);
        message.extend(body);
        message
    }

    #[test]
    fn only_what_the_client_expects_is_delivered() {
        let mut data = channel_data(5);
        assert_eq!(judge(&data, &[0x4001]), Verdict::Deliver);
        assert_eq!(judge(&data, &[0x4000]), Verdict::Discard, "unknown channel");
        data.pop();
        assert_eq!(judge(&data, &[0x4001]), Verdict::Discard, "cut short");

        let peer = [0, 0x12, 0, 8, 0, 1, 1, 1, 1, 1, 1, 1];
        let contents = [0, 0x13, 0, 1, 9, 0, 0, 0];
        let indication = message([0, 0x17], &[peer.as_slice(), &contents].concat());
        for (message, expected) in [
            (message([1, 3], &[]), Verdict::Deliver),
            (message([1, 0x13], &[]), Verdict::Deliver),
            (indication, Verdict::Deliver),
            (message([1, 4], &[]), Verdict::DeliverRefresh),
            (message([1, 0x14], &[]), Verdict::DeliverRefresh),
            (message([0, 1], &[]), Verdict::Discard),
            (message([0, 0x17], &[]), Verdict::Discard),
            (message([0, 0x17], &peer), Verdict::Discard),
            (message([0, 0x17], &contents), Verdict::Discard),
            (message([1, 3], &[0, 9, 0xff, 0xff]), Verdict::Discard),
            (vec![0; 20], Verdict::Discard),
            (vec![], Verdict::Discard),
        ] {
            assert_eq!(judge(&message, &[]), expected, "{message:?}");
        }
    }

    #[test]
    fn channels_are_learnt_from_the_requests() {
        let number = [0, 0x0c, 0, 4, 0x40, 2, 0, 0];
        assert_eq!(requested_channel(&message([0, 9], &number)), Some(0x4002));
        assert_eq!(requested_channel(&message([0, 9], &[])), None);
        assert_eq!(requested_channel(&message([0, 8], &number)), None);
        assert_eq!(requested_channel(&channel_data(4)), None);
        assert_eq!(requested_channel(&[]), None);
    }
}
