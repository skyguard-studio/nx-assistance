//! The access code and the rules that limit its use.

use std::fmt;
use std::time::{Duration, Instant};

use zeroize::{Zeroize, Zeroizing};

const ID_DIGITS: usize = 4;
const SECRET_DIGITS: usize = 8;
const SECRETS: u32 = 100_000_000;

const MAX_ATTEMPTS: u8 = 3;

/// Why a code cannot be used. It never quotes the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeError {
    /// The text is not 12 digits with separators.
    Malformed,
    /// The server gave a session id that is not 4 digits.
    InvalidSessionId,
    /// The system gave no random numbers.
    NoRandomness,
    Expired,
    TooManyAttempts,
    Used,
}

impl fmt::Display for CodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "malformed code",
            Self::InvalidSessionId => "invalid session id",
            Self::NoRandomness => "no system randomness",
            Self::Expired => "code expired",
            Self::TooManyAttempts => "too many attempts",
            Self::Used => "code already used",
        })
    }
}

impl std::error::Error for CodeError {}

/// The 8 digits that never leave the PC, as ASCII.
pub struct Secret(Zeroizing<Vec<u8>>);

impl Secret {
    pub(crate) fn digits(&self) -> &[u8] {
        &self.0
    }

    fn random() -> Result<Self, CodeError> {
        let mut random = Zeroizing::new([0; 4]);
        loop {
            getrandom::fill(random.as_mut_slice()).map_err(|_| CodeError::NoRandomness)?;
            if let Some(secret) = Self::from_random(u32::from_le_bytes(*random)) {
                return Ok(secret);
            }
        }
    }

    /// Refuses the values above the last whole multiple of [`SECRETS`]: they
    /// would make the lowest secrets more likely than the others.
    fn from_random(mut random: u32) -> Option<Self> {
        if random >= u32::MAX / SECRETS * SECRETS {
            return None;
        }
        let mut digits = Zeroizing::new(vec![0; SECRET_DIGITS]);
        for digit in digits.iter_mut().rev() {
            *digit = b'0' + (random % 10) as u8;
            random /= 10;
        }
        random.zeroize();
        Some(Self(digits))
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

#[derive(Debug)]
pub struct AccessCode {
    /// The 4 digits that the server uses to find the session.
    pub session_id: String,
    pub secret: Secret,
}

impl AccessCode {
    /// Creates the secret for a session id that the server assigned.
    pub fn generate(session_id: &str) -> Result<Self, CodeError> {
        if session_id.len() != ID_DIGITS || !session_id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(CodeError::InvalidSessionId);
        }
        Ok(Self {
            session_id: session_id.to_owned(),
            secret: Secret::random()?,
        })
    }

    /// Reads a code typed or pasted by the technician. Spaces, dashes and
    /// the invisible marks of copied text may be anywhere. Only ASCII digits
    /// count.
    pub fn parse(input: &str) -> Result<Self, CodeError> {
        let mut session_id = String::with_capacity(ID_DIGITS);
        // With its final capacity, so that growing never leaves a copy behind.
        let mut secret = Zeroizing::new(Vec::with_capacity(SECRET_DIGITS));
        for c in input.chars().filter(|&c| !is_separator(c)) {
            if !c.is_ascii_digit() || secret.len() == SECRET_DIGITS {
                return Err(CodeError::Malformed);
            }
            if session_id.len() < ID_DIGITS {
                session_id.push(c);
            } else {
                secret.push(c as u8);
            }
        }
        if secret.len() != SECRET_DIGITS {
            return Err(CodeError::Malformed);
        }
        Ok(Self {
            session_id,
            secret: Secret(secret),
        })
    }

    /// The whole code, secret included, to show it to the client.
    pub fn display(&self) -> String {
        let mut shown = String::with_capacity(self.session_id.len() + 2 + SECRET_DIGITS);
        shown.push_str(&self.session_id);
        for (i, &digit) in self.secret.digits().iter().enumerate() {
            if i % 4 == 0 {
                shown.push(' ');
            }
            shown.push(char::from(digit));
        }
        shown
    }
}

/// Spaces and dashes of any kind, and the invisible marks that chat apps and
/// word processors add when text is copied.
fn is_separator(c: char) -> bool {
    c.is_whitespace()
        || matches!(c,
            '-' | '\u{2010}'..='\u{2015}' | '\u{2212}'
            | '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// The rules that the client's PC applies to its own code, without relying on
/// the server: 10 minutes, one use and three attempts.
#[derive(Debug)]
pub struct CodeGuard {
    created: Instant,
    attempts: u8,
    used: bool,
}

impl CodeGuard {
    /// How long after its creation a code serves to begin an attempt.
    pub const LIFETIME: Duration = Duration::from_secs(10 * 60);

    pub fn new(now: Instant) -> Self {
        Self {
            created: now,
            attempts: 0,
            used: false,
        }
    }

    /// Whether another attempt could begin now. It counts nothing.
    ///
    /// When several errors apply, it gives the first of `Used`,
    /// `TooManyAttempts` and `Expired`: that someone tried wrong codes must not
    /// be hidden by the passing of time.
    pub fn check(&self, now: Instant) -> Result<(), CodeError> {
        if self.used {
            return Err(CodeError::Used);
        }
        if self.attempts >= MAX_ATTEMPTS {
            return Err(CodeError::TooManyAttempts);
        }
        if now.saturating_duration_since(self.created) >= Self::LIFETIME {
            return Err(CodeError::Expired);
        }
        Ok(())
    }

    /// Counts an attempt when it begins, so that abandoning it is not free. It
    /// fails as [`check`](Self::check) says.
    ///
    /// An attempt that began in time may end after the code expires.
    pub fn begin_attempt(&mut self, now: Instant) -> Result<(), CodeError> {
        self.check(now)?;
        self.attempts += 1;
        Ok(())
    }

    /// The technician proved to know the code, which no longer serves.
    ///
    /// It fails with `Used` the second time: of two negotiations of one code,
    /// the one that gets the error must be dropped.
    pub fn succeeded(&mut self) -> Result<(), CodeError> {
        if self.used {
            return Err(CodeError::Used);
        }
        self.used = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_secret_is_equally_likely() {
        let digits = |random| Secret::from_random(random).map(|s| s.digits().to_vec());
        assert_eq!(digits(0).unwrap(), b"00000000");
        assert_eq!(digits(1_234_567).unwrap(), b"01234567");
        assert_eq!(digits(100_000_001).unwrap(), b"00000001");
        // 42 whole rounds of the 100 million secrets, and nothing of the 43rd.
        assert_eq!(digits(4_199_999_999).unwrap(), b"99999999");
        assert_eq!(digits(4_200_000_000), None);
        assert_eq!(digits(u32::MAX), None);
    }
}
