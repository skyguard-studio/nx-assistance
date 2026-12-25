//! From the shared code to a pair of keys, one per direction.

use std::fmt;

use hkdf::Hkdf;
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use zeroize::{Zeroize, Zeroizing};

use crate::code::AccessCode;
use crate::sealed::{Key, SecureChannel, TrustError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The client's PC, which created the code.
    Host,
    Technician,
}

/// Half of a PAKE run. It serves for one attempt.
pub struct Handshake {
    role: Role,
    state: Spake2<Ed25519Group>,
}

impl Handshake {
    /// Returns the message for the other end, which reveals nothing about the
    /// secret.
    ///
    /// # Panics
    ///
    /// If the system gives no random numbers, inside `spake2`.
    pub fn start(role: Role, code: &AccessCode) -> (Self, Vec<u8>) {
        let password = Password::new(code.secret.digits());
        let host = Identity::new(format!("nx-host/1/{}", code.session_id).as_bytes());
        let tech = Identity::new(format!("nx-tech/1/{}", code.session_id).as_bytes());
        let (state, message) = match role {
            Role::Host => Spake2::start_a(&password, &host, &tech),
            Role::Technician => Spake2::start_b(&password, &host, &tech),
        };
        (Self { role, state }, message)
    }

    /// Success does not mean that the codes match: with another code the keys
    /// differ, and the first message fails to open.
    pub fn finish(self, peer: &[u8]) -> Result<SecureChannel, TrustError> {
        let shared = self
            .state
            .finish(peer)
            .map_err(|_| TrustError::InvalidMessage)?;
        let (from_host, from_tech) = derive_keys(&Zeroizing::new(shared));
        Ok(match self.role {
            Role::Host => SecureChannel::new(self.role, from_host, from_tech),
            Role::Technician => SecureChannel::new(self.role, from_tech, from_host),
        })
    }
}

impl fmt::Debug for Handshake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handshake")
            .field("role", &self.role)
            .finish_non_exhaustive()
    }
}

/// The keys for what the Host sends and for what the Technician sends.
fn derive_keys(shared: &[u8]) -> (Key, Key) {
    let (mut extracted, hkdf) = Hkdf::<Sha256>::extract(None, shared);
    extracted.as_mut_slice().zeroize();
    let expand = |info: &[u8]| {
        let mut key = Zeroizing::new(vec![0; 32]);
        hkdf.expand(info, &mut key)
            .expect("HKDF-SHA256 can give 32 bytes");
        key
    };
    (expand(b"nx-trust/1 host"), expand(b"nx-trust/1 tech"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sealed::Kind;

    #[test]
    fn each_direction_has_its_own_key() {
        let (from_host, from_tech) = derive_keys(&[7; 32]);
        assert_ne!(from_host, from_tech);
        assert_ne!(*from_host, [0; 32]);
    }

    /// Two of our own ends would agree on any identities, right or wrong.
    #[test]
    fn identities_and_sides_are_the_documented_ones() {
        let code = AccessCode::parse("4821 9035 1167").unwrap();
        let password = Password::new(b"90351167");
        let host = Identity::new(b"nx-host/1/4821");
        let tech = Identity::new(b"nx-tech/1/4821");

        let (a, from_a) = Spake2::<Ed25519Group>::start_a(&password, &host, &tech);
        let (b, from_b) = Handshake::start(Role::Technician, &code);
        let (from_host, from_tech) = derive_keys(&a.finish(&from_b).unwrap());
        let mut host = SecureChannel::new(Role::Host, from_host, from_tech);
        let mut tech = b.finish(&from_a).unwrap();
        host.open(&tech.seal(Kind::Offer, b"").unwrap()).unwrap();
        tech.open(&host.seal(Kind::Answer, b"").unwrap()).unwrap();
    }
}
