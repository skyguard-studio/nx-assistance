//! Which server introduces both PCs. It is fixed when compiling, with the variable
//! `NX_SERVER`, so that nobody can point the program to another one.

use nx_signal::ServerAddress;
use tracing::warn;

/// `None` if this build has none, or if it is malformed: then nobody can connect,
/// and the program says so.
pub fn address() -> Option<ServerAddress> {
    // To try things out, never in what is given to anybody.
    #[cfg(debug_assertions)]
    if let Ok(text) = std::env::var("NX_SERVER") {
        return parse(&text);
    }
    option_env!("NX_SERVER").and_then(parse)
}

fn parse(text: &str) -> Option<ServerAddress> {
    ServerAddress::parse(text)
        .inspect_err(|error| warn!(%error, "no server"))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_malformed_address_is_the_same_as_none() {
        assert!(parse("wss://assistance.example/ws").is_some());
        for bad in ["", "assistance.example", "ws://assistance.example"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }
}
