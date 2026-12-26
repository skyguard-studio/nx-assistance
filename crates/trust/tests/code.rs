use std::time::{Duration, Instant};

use nx_trust::*;
use proptest::prelude::*;

#[test]
fn accepts_spaces_and_dashes() {
    let code = AccessCode::parse(" 4821 9035-1167 ").unwrap();
    assert_eq!(code.session_id, "4821");
    assert_eq!(code.display(), "4821 9035 1167");
}

#[test]
fn accepts_what_pasting_adds() {
    for input in [
        "482190351167",
        "4821\u{a0}9035\u{202f}1167\r\n",
        "4821\u{2011}9035\u{2013}1167",
        "4821\u{2014}9035\u{2212}1167",
        "\u{feff}4821\t9035\u{200b}1167",
        "\u{202a}4821 9035 1167\u{202c}",
        "4-8-2-1-9-0-3-5-1-1-6-7",
    ] {
        let code = AccessCode::parse(input).unwrap();
        assert_eq!(code.display(), "4821 9035 1167", "{input:?}");
    }
}

#[test]
fn rejects_wrong_length_and_letters() {
    for input in [
        "",
        " - ",
        "4821 9035 116",
        "4821 9035 11678",
        "4821 9035 116a",
        "4821 9035 1167a",
        "4821.9035.1167",
        "4821_9035_1167",
        "+4821 9035 1167",
        // Digits, but not ASCII ones.
        "4821 9035 116\u{0667}",
        "4821 9035 116\u{ff17}",
    ] {
        assert_eq!(
            AccessCode::parse(input).unwrap_err(),
            CodeError::Malformed,
            "{input:?}"
        );
    }
}

#[test]
fn display_groups_by_four() {
    let code = AccessCode::parse("482190351167").unwrap();
    assert_eq!(code.display(), "4821 9035 1167");
}

#[test]
fn debug_never_shows_secret() {
    let code = AccessCode::parse("4821 9035 1167").unwrap();
    assert_eq!(format!("{:?}", code.secret), "***");
    for text in [format!("{code:?}"), format!("{code:#?}")] {
        assert!(text.contains("4821") && text.contains("***"), "{text}");
        assert!(!text.contains("9035") && !text.contains("1167"), "{text}");
    }
}

#[test]
fn generates_a_code_that_parses_back() {
    let code = AccessCode::generate("0042").unwrap();
    assert_eq!(code.session_id, "0042");
    let shown = code.display();
    assert_eq!(shown.len(), 14);
    assert_eq!(AccessCode::parse(&shown).unwrap().display(), shown);
}

#[test]
fn generated_secrets_vary_in_every_digit() {
    let codes: Vec<Vec<u8>> = (0..100)
        .map(|_| AccessCode::generate("4821").unwrap().display().into_bytes())
        .collect();
    for i in (5..9).chain(10..14) {
        assert!(codes.iter().any(|c| c[i] != codes[0][i]), "position {i}");
    }
}

#[test]
fn session_id_from_the_server_must_be_four_ascii_digits() {
    for id in [
        "",
        "482",
        "48211",
        "48a1",
        "48 1",
        " 4821",
        "4821\n",
        "-821",
        "\u{0664}\u{0668}\u{0662}\u{0661}",
        // Four bytes, two characters.
        "\u{e9}\u{e9}",
    ] {
        assert_eq!(
            AccessCode::generate(id).unwrap_err(),
            CodeError::InvalidSessionId,
            "{id:?}"
        );
    }
}

#[test]
fn fourth_attempt_is_blocked() {
    let now = Instant::now();
    let mut guard = CodeGuard::new(now);
    for _ in 0..3 {
        assert_eq!(guard.begin_attempt(now), Ok(()));
    }
    for _ in 0..300 {
        assert_eq!(guard.begin_attempt(now), Err(CodeError::TooManyAttempts));
    }
}

#[test]
fn code_expires_at_ten_minutes() {
    let start = Instant::now();
    let mut guard = CodeGuard::new(start);
    let at = |ms| start + Duration::from_millis(ms);
    assert_eq!(guard.begin_attempt(at(599_000)), Ok(()));
    assert_eq!(guard.begin_attempt(at(599_999)), Ok(()));
    assert_eq!(guard.begin_attempt(at(600_000)), Err(CodeError::Expired));
    assert_eq!(guard.begin_attempt(at(900_000)), Err(CodeError::Expired));
}

#[test]
fn code_is_single_use() {
    let now = Instant::now();
    let mut guard = CodeGuard::new(now);
    guard.begin_attempt(now).unwrap();
    assert_eq!(guard.succeeded(), Ok(()));
    assert_eq!(guard.begin_attempt(now), Err(CodeError::Used));
}

/// Two negotiations of one code may be open at once, but only one wins.
#[test]
fn only_one_negotiation_can_succeed() {
    let now = Instant::now();
    let mut guard = CodeGuard::new(now);
    guard.begin_attempt(now).unwrap();
    guard.begin_attempt(now).unwrap();
    assert_eq!(guard.succeeded(), Ok(()));
    for _ in 0..2 {
        assert_eq!(guard.succeeded(), Err(CodeError::Used));
    }
}

#[test]
fn checking_says_what_an_attempt_would_and_counts_none() {
    let start = Instant::now();
    let late = start + CodeGuard::LIFETIME;
    let mut guard = CodeGuard::new(start);
    for _ in 0..10 {
        assert_eq!(guard.check(start), Ok(()));
        assert_eq!(guard.check(late), Err(CodeError::Expired));
    }
    for _ in 0..3 {
        guard.begin_attempt(start).unwrap();
    }
    assert_eq!(guard.check(late), Err(CodeError::TooManyAttempts));
    guard.succeeded().unwrap();
    assert_eq!(guard.check(late), Err(CodeError::Used));
}

#[test]
fn guard_reports_used_then_attempts_then_expired() {
    let start = Instant::now();
    let late = start + Duration::from_secs(600);
    let mut guard = CodeGuard::new(start);
    for _ in 0..3 {
        guard.begin_attempt(start).unwrap();
    }
    assert_eq!(guard.begin_attempt(late), Err(CodeError::TooManyAttempts));
    guard.succeeded().unwrap();
    assert_eq!(guard.begin_attempt(late), Err(CodeError::Used));
}

#[test]
fn a_time_before_the_start_does_not_panic() {
    let start = Instant::now();
    let mut guard = CodeGuard::new(start + Duration::from_secs(5));
    assert_eq!(guard.begin_attempt(start), Ok(()));
}

proptest! {
    #[test]
    fn parse_never_panics(input in ".*") {
        let _ = AccessCode::parse(&input);
    }

    #[test]
    fn generate_accepts_only_four_digits(id in "[0-9a]{0,6}|.{4}") {
        let valid = id.len() == 4 && id.bytes().all(|b| b.is_ascii_digit());
        prop_assert_eq!(AccessCode::generate(&id).is_ok(), valid);
    }

    #[test]
    fn separators_never_change_the_code(
        digits in "[0-9]{12}",
        seps in proptest::collection::vec("[ \u{a0}\u{2010}-]{0,2}", 13),
    ) {
        let mut input = seps[12].clone();
        for (digit, sep) in digits.chars().zip(&seps) {
            input.push(digit);
            input.push_str(sep);
        }
        let shown = AccessCode::parse(&input).unwrap().display();
        prop_assert_eq!(shown.replace(' ', ""), digits);
    }
}
