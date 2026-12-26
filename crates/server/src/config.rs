//! What the server needs to start: `config.toml` or, in tests, code.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::{fmt, fs, io};

use argon2::password_hash::{Ident, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{ARGON2ID_IDENT, Algorithm, Argon2, Params};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;

use crate::limits::Limits;
use crate::random;

const MAX_NAME_CHARS: usize = 64;
/// What `config.example.toml` has where a value must be written.
const PLACEHOLDER: &str = "CAMBIAR";

#[derive(Debug, Clone)]
pub struct Config {
    pub listen: SocketAddr,
    /// Accept an address that other PCs can reach. There is no TLS here, so in
    /// production only the proxy of the same machine should reach the server.
    pub allow_public_listen: bool,
    /// Take the client's address from the last entry of `X-Forwarded-For` when
    /// the connection comes from this machine.
    pub trust_forwarded_for: bool,
    pub accounts: Vec<Account>,
    pub relay: Option<Relay>,
    pub limits: Limits,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: default_listen(),
            allow_public_listen: false,
            trust_forwarded_for: false,
            accounts: Vec::new(),
            relay: None,
            limits: Limits::default(),
        }
    }
}

/// A Technician's test account.
#[derive(Clone)]
pub struct Account {
    name: String,
    token_hash: String,
}

/// The coturn server that both PCs may use.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relay {
    pub urls: Vec<String>,
    /// `static-auth-secret` of coturn.
    pub secret: String,
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Account")
            .field("name", &self.name)
            .field("token_hash", &"***")
            .finish()
    }
}

impl fmt::Debug for Relay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Relay")
            .field("urls", &self.urls)
            .field("secret", &"***")
            .finish()
    }
}

/// Why the configuration cannot be used. It never quotes the file, which holds
/// secrets; the parser's own messages do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    Unreadable(io::ErrorKind),
    Syntax { line: usize },
    AccountName,
    TokenHash,
    RepeatedAccount,
    Relay,
    NotLoopback,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(kind) => write!(f, "no se pudo leer la configuración ({kind})"),
            Self::Syntax { line } => {
                write!(f, "la configuración tiene un error en la línea {line}")
            }
            Self::AccountName => write!(
                f,
                "el nombre de una cuenta está vacío, pasa de {MAX_NAME_CHARS} caracteres o tiene caracteres no válidos"
            ),
            Self::TokenHash => f.write_str("el token_hash de una cuenta no es un hash Argon2id"),
            Self::RepeatedAccount => f.write_str("hay dos cuentas con el mismo nombre"),
            Self::Relay => f.write_str(
                "en [relay] hacen falta el secreto de coturn y direcciones turn: o turns:",
            ),
            Self::NotLoopback => f.write_str(
                "listen no es una dirección de este equipo; para aceptarla hace falta allow_public_listen = true",
            ),
        }
    }
}

impl std::error::Error for ConfigError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default = "default_listen")]
    listen: SocketAddr,
    #[serde(default)]
    allow_public_listen: bool,
    #[serde(default)]
    trust_forwarded_for: bool,
    #[serde(default)]
    accounts: Vec<AccountEntry>,
    relay: Option<Relay>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountEntry {
    name: String,
    token_hash: String,
}

fn default_listen() -> SocketAddr {
    (Ipv4Addr::LOCALHOST, 8080).into()
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(|e| ConfigError::Unreadable(e.kind()))?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let file: File = toml::from_str(text).map_err(|e| {
            let at = e.span().map_or(0, |span| span.start).min(text.len());
            let before = &text.as_bytes()[..at];
            ConfigError::Syntax {
                line: before.iter().filter(|&&b| b == b'\n').count() + 1,
            }
        })?;
        if !file.listen.ip().is_loopback() && !file.allow_public_listen {
            return Err(ConfigError::NotLoopback);
        }

        let mut accounts: Vec<Account> = Vec::new();
        for entry in file.accounts {
            if accounts.iter().any(|a| a.name == entry.name) {
                return Err(ConfigError::RepeatedAccount);
            }
            accounts.push(Account::new(entry.name, entry.token_hash)?);
        }
        if file.relay.as_ref().is_some_and(|relay| !relay.is_usable()) {
            return Err(ConfigError::Relay);
        }

        Ok(Self {
            listen: file.listen,
            allow_public_listen: file.allow_public_listen,
            trust_forwarded_for: file.trust_forwarded_for,
            accounts,
            relay: file.relay,
            limits: Limits::default(),
        })
    }
}

impl Relay {
    fn is_usable(&self) -> bool {
        !self.secret.is_empty()
            && !self.secret.contains(PLACEHOLDER)
            && !self.urls.is_empty()
            && self.urls.iter().all(|url| {
                (url.starts_with("turn:") || url.starts_with("turns:"))
                    && !url.contains(PLACEHOLDER)
            })
    }
}

impl Account {
    /// `token_hash` is a PHC string, `$argon2id$v=19$...`.
    pub fn new(name: String, token_hash: String) -> Result<Self, ConfigError> {
        let length = name.chars().count();
        if name.trim().is_empty() || length > MAX_NAME_CHARS || name.chars().any(char::is_control) {
            return Err(ConfigError::AccountName);
        }
        if !is_argon2id(&token_hash) {
            return Err(ConfigError::TokenHash);
        }
        Ok(Self { name, token_hash })
    }

    /// An account with a new random token of 256 bits. Only its hash is kept,
    /// so the token has to be shown now.
    pub fn create(name: String) -> Result<(Self, String), ConfigError> {
        let token = URL_SAFE_NO_PAD.encode(random::<32>());
        let salt = SaltString::encode_b64(&random::<16>()).expect("16 bytes are a valid salt");
        let hash = Argon2::default()
            .hash_password(token.as_bytes(), &salt)
            .expect("the default parameters are valid")
            .to_string();
        Ok((Self::new(name, hash)?, token))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The lines for `config.toml`.
    pub fn to_toml(&self) -> String {
        format!(
            "[[accounts]]\nname = {}\ntoken_hash = {}\n",
            toml::Value::from(self.name.as_str()),
            toml::Value::from(self.token_hash.as_str()),
        )
    }

    /// Slow on purpose: never call it on an async thread.
    pub(crate) fn accepts(&self, token: &str) -> bool {
        PasswordHash::new(&self.token_hash).is_ok_and(|hash| {
            Argon2::default()
                .verify_password(token.as_bytes(), &hash)
                .is_ok()
        })
    }
}

fn is_argon2id(hash: &str) -> bool {
    const ID: Ident = ARGON2ID_IDENT;
    debug_assert_eq!(Algorithm::Argon2id.ident(), ID);
    PasswordHash::new(hash).is_ok_and(|hash| {
        hash.algorithm == ID
            && hash.salt.is_some()
            && hash.hash.is_some()
            && Params::try_from(&hash).is_ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "$argon2id$v=19$m=8,t=1,p=1$c2FsdHNhbHRzYWx0$MTIzNDU2Nzg5MDEyMzQ1Ng";

    fn with(relay_secret: &str, hash: &str) -> String {
        format!(
            "[[accounts]]\nname = \"Ana\"\ntoken_hash = \"{hash}\"\n\n\
             [relay]\nurls = [\"turn:relay.example:3478?transport=udp\"]\nsecret = \"{relay_secret}\"\n"
        )
    }

    #[test]
    fn reads_accounts_and_relay() {
        let config = Config::parse(&with("s3creto", HASH)).unwrap();
        assert_eq!(config.accounts[0].name(), "Ana");
        assert_eq!(config.relay.unwrap().secret, "s3creto");
        assert!(config.listen.ip().is_loopback());
        assert!(!config.trust_forwarded_for);
        assert!(Config::parse("").unwrap().relay.is_none());
    }

    #[test]
    fn the_example_needs_to_be_filled_in() {
        let example = include_str!("../../../deploy/server/config.example.toml");
        assert_eq!(Config::parse(example).unwrap_err(), ConfigError::TokenHash);
        let filled = example
            .replace("CAMBIAR_HASH", HASH)
            .replace("CAMBIAR_DOMINIO", "relay.example");
        assert_eq!(Config::parse(&filled).unwrap_err(), ConfigError::Relay);
        let filled = filled.replace("CAMBIAR_SECRETO", "s3creto");
        let config = Config::parse(&filled).unwrap();
        assert!(config.listen.ip().is_loopback());
        assert!(!config.allow_public_listen);
    }

    #[test]
    fn a_public_address_has_to_be_asked_for() {
        for address in ["0.0.0.0:80", "[::]:80", "192.0.2.1:80"] {
            let listen = format!("listen = \"{address}\"\n");
            assert_eq!(
                Config::parse(&listen).unwrap_err(),
                ConfigError::NotLoopback
            );
            assert!(Config::parse(&format!("{listen}allow_public_listen = true")).is_ok());
        }
        assert!(Config::parse("listen = \"[::1]:80\"").is_ok());
    }

    #[test]
    fn only_argon2id_hashes_are_accepted() {
        for bad in [
            "",
            "un-token-en-claro",
            &HASH.replace("argon2id", "argon2i"),
            "$argon2id$v=19$m=8,t=1,p=1$c2FsdHNhbHRzYWx0",
            "$argon2id$v=19$m=1,t=0,p=1$c2FsdHNhbHRzYWx0$MTIzNDU2Nzg5MDEyMzQ1Ng",
        ] {
            assert_eq!(
                Account::new("Ana".into(), bad.into()).unwrap_err(),
                ConfigError::TokenHash,
                "{bad}"
            );
        }
        for name in ["", " ", "a\nb", &"a".repeat(65)] {
            assert!(Account::new(name.into(), HASH.into()).is_err());
        }
    }

    #[test]
    fn secrets_are_neither_in_debug_nor_in_errors() {
        const SECRET: &str = "s3creto-de-coturn";
        let good = with(SECRET, HASH);
        let shown = format!("{:?}", Config::parse(&good).unwrap());
        assert!(shown.contains("Ana") && shown.contains("***"));
        assert!(!shown.contains(SECRET) && !shown.contains("argon2id"));

        for (bad, line) in [
            (good.replace("secret = \"", "secret = "), 7),
            (good.replace("secret =", "secreto ="), 5),
            (
                good.replace("\"s3creto-de-coturn\"", "[\"s3creto-de-coturn\"]"),
                7,
            ),
        ] {
            let error = Config::parse(&bad).unwrap_err();
            let shown = format!("{error} {error:?}");
            assert!(!shown.contains("s3creto"), "{shown}");
            assert!(matches!(error, ConfigError::Syntax { .. }), "{shown}");
            if line == 7 {
                assert_eq!(error, ConfigError::Syntax { line });
            }
        }
    }

    #[test]
    fn a_new_account_works_and_its_token_is_not_kept() {
        let (account, token) = Account::create("Ana \"la jefa\"".into()).unwrap();
        assert_eq!(token.len(), 43);
        assert!(account.accepts(&token));
        assert!(!account.accepts(&token[1..]));
        assert!(!account.to_toml().contains(&token));

        let config = Config::parse(&account.to_toml()).unwrap();
        assert_eq!(config.accounts[0].name(), "Ana \"la jefa\"");
        assert!(config.accounts[0].accepts(&token));
    }
}
