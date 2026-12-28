use std::fmt::Debug;
use std::num::NonZeroU16;

use nx_protocol::*;
use proptest::collection::vec;
use proptest::prelude::*;
use serde::Serialize;
use serde::de::DeserializeOwned;

fn cursor_shape(w: u16, h: u16) -> ControlMessage {
    ControlMessage::CursorShape {
        slot: CURSOR_SLOTS - 1,
        w,
        h,
        hot_x: w.saturating_sub(1),
        hot_y: h.saturating_sub(1),
        rgba: vec![0xff; usize::from(w) * usize::from(h) * 4],
    }
}

fn ice() -> IceServer {
    IceServer {
        urls: vec!["turn:relay.example:3478?transport=udp".into()],
        username: "user".into(),
        credential: "s3cret-credential".into(),
    }
}

fn answer() -> Answer {
    Answer {
        offer: 1,
        sdp: "v=0 fingerprint".into(),
        permissions: Permissions {
            view: true,
            control: false,
        },
    }
}

fn check_signal<T: Serialize + DeserializeOwned + PartialEq + Debug>(values: &[T]) {
    for v in values {
        assert_eq!(&decode_signal::<T>(&encode(v)).unwrap(), v);
    }
}

fn check_channel<T: Serialize + DeserializeOwned + PartialEq + Debug>(values: &[T]) {
    for v in values {
        assert_eq!(&decode_channel::<T>(&encode(v)).unwrap(), v);
    }
}

fn json(v: &impl Serialize) -> serde_json::Value {
    serde_json::from_slice(&encode(v)).unwrap()
}

#[test]
fn round_trips_every_variant() {
    check_signal(&[
        ToServer::HostRegister {
            version: PROTOCOL_VERSION,
        },
        ToServer::TechJoin {
            version: PROTOCOL_VERSION,
            token: "t".into(),
            session_id: "4821".into(),
        },
        ToServer::Relay {
            payload: vec![0, 1, 254, 255],
        },
        ToServer::Resume {
            resume_token: "r".into(),
        },
        ToServer::Leave,
    ]);
    check_signal(&[
        FromServer::Registered {
            session_id: "4821".into(),
            expires_in_s: 600,
            resume_token: "r".into(),
        },
        FromServer::Joined {
            resume_token: "r".into(),
            ice: vec![ice()],
        },
        FromServer::PeerJoined {
            technician: "Ana Núñez".into(),
            ice: vec![],
        },
        FromServer::Relay { payload: vec![] },
        FromServer::PeerLeft,
    ]);
    check_signal(
        &[
            ErrorCode::BadCode,
            ErrorCode::Expired,
            ErrorCode::Busy,
            ErrorCode::RateLimited,
            ErrorCode::Unauthorized,
            ErrorCode::Version,
            ErrorCode::Malformed,
        ]
        .map(|code| FromServer::Error { code }),
    );
    check_signal(&[ice()]);
    check_signal(&[answer()]);
    check_channel(&[
        InputEvent::MouseMove { x: 0, y: u16::MAX },
        InputEvent::MouseButton {
            button: 4,
            down: true,
        },
        InputEvent::Wheel {
            dx: i16::MIN,
            dy: i16::MAX,
        },
        InputEvent::Key {
            scancode: 0x1c,
            extended: true,
            down: false,
        },
        InputEvent::ReleaseAll,
    ]);
    check_channel(&[
        ControlMessage::Cursor {
            x: 1,
            y: 2,
            visible: false,
            slot: CURSOR_SLOTS - 1,
            screen_w: NonZeroU16::MAX,
        },
        cursor_shape(32, 16),
        ControlMessage::ScreenProtected(true),
        ControlMessage::ScreenProtected(false),
        ControlMessage::InputRefused { refused: true },
        ControlMessage::Stats {
            fps: 60,
            hardware: true,
            relayed: false,
        },
    ]);
    check_channel(
        &[
            EndReason::ClientFinished,
            EndReason::TechnicianFinished,
            EndReason::Rejected,
            EndReason::ConnectionLost,
            EndReason::Security,
            EndReason::ScreenUnavailable,
            EndReason::InputUnavailable,
        ]
        .map(|reason| ControlMessage::End { reason }),
    );
}

#[test]
fn wire_format_is_tagged_camel_case_with_base64() {
    assert_eq!(
        json(&ToServer::TechJoin {
            version: 1,
            token: "t".into(),
            session_id: "4821".into(),
        }),
        serde_json::json!({"type": "techJoin", "version": 1, "token": "t", "sessionId": "4821"})
    );
    assert_eq!(
        json(&FromServer::Relay {
            payload: b"hola".to_vec()
        }),
        serde_json::json!({"type": "relay", "payload": "aG9sYQ=="})
    );
    assert_eq!(
        json(&ControlMessage::ScreenProtected(true)),
        serde_json::json!({"type": "screenProtected", "protected": true})
    );
    assert_eq!(
        json(&ControlMessage::InputRefused { refused: true }),
        serde_json::json!({"type": "inputRefused", "refused": true})
    );
    assert_eq!(
        json(&ControlMessage::End {
            reason: EndReason::ConnectionLost
        }),
        serde_json::json!({"type": "end", "reason": "connectionLost"})
    );
    assert_eq!(
        json(&answer()),
        serde_json::json!({
            "offer": 1, "sdp": "v=0 fingerprint",
            "permissions": {"view": true, "control": false}
        })
    );
    assert_eq!(
        json(&cursor_shape(1, 2)),
        serde_json::json!({
            "type": "cursorShape", "slot": 63, "w": 1, "h": 2,
            "hotX": 0, "hotY": 1, "rgba": "//////////8="
        })
    );
    assert_eq!(
        json(&ControlMessage::Cursor {
            x: 1,
            y: u16::MAX,
            visible: true,
            slot: 5,
            screen_w: NonZeroU16::new(1920).unwrap()
        }),
        serde_json::json!({
            "type": "cursor", "x": 1, "y": 65535, "visible": true, "slot": 5, "screenW": 1920
        })
    );
}

/// The technician's app writes these by hand: see its `input.test.ts`.
#[test]
fn input_has_the_wire_format_of_the_technicians_app() {
    for (event, wire) in [
        (
            InputEvent::MouseMove { x: 1, y: u16::MAX },
            r#"{"type":"mouseMove","x":1,"y":65535}"#,
        ),
        (
            InputEvent::MouseButton {
                button: 2,
                down: true,
            },
            r#"{"type":"mouseButton","button":2,"down":true}"#,
        ),
        (
            InputEvent::Wheel { dx: 120, dy: -120 },
            r#"{"type":"wheel","dx":120,"dy":-120}"#,
        ),
        (
            InputEvent::Key {
                scancode: 0x48,
                extended: true,
                down: false,
            },
            r#"{"type":"key","scancode":72,"extended":true,"down":false}"#,
        ),
        (InputEvent::ReleaseAll, r#"{"type":"releaseAll"}"#),
    ] {
        assert_eq!(encode(&event), wire.as_bytes());
        assert_eq!(decode_channel(wire.as_bytes()), Ok(event));
    }
}

#[test]
fn rejects_oversized() {
    assert!(matches!(
        decode_channel::<InputEvent>(&vec![b' '; MAX_CHANNEL_BYTES + 1]),
        Err(DecodeError::TooLarge)
    ));
    assert!(matches!(
        decode_signal::<ToServer>(&vec![b' '; MAX_SIGNAL_BYTES + 1]),
        Err(DecodeError::TooLarge)
    ));
}

#[test]
fn accepts_messages_of_exactly_the_limit() {
    let mut b = encode(&ToServer::Leave);
    b.resize(MAX_CHANNEL_BYTES, b' ');
    assert_eq!(decode_channel::<ToServer>(&b), Ok(ToServer::Leave));
    b.resize(MAX_SIGNAL_BYTES, b' ');
    assert_eq!(decode_signal::<ToServer>(&b), Ok(ToServer::Leave));
}

#[test]
fn largest_cursor_fits() {
    let b = encode(&cursor_shape(48, 48));
    assert!(b.len() <= MAX_CHANNEL_BYTES);
    assert_eq!(decode_channel(&b), Ok(cursor_shape(48, 48)));
}

#[test]
fn rejects_invalid_cursor_shapes() {
    // Of 2 x 2.
    let shape = |slot, (hot_x, hot_y), bytes| ControlMessage::CursorShape {
        slot,
        w: 2,
        h: 2,
        hot_x,
        hot_y,
        rgba: vec![0; bytes],
    };
    let good = shape(CURSOR_SLOTS - 1, (1, 1), 16);
    assert_eq!(decode_channel(&encode(&good)), Ok(good));
    for bad in [
        cursor_shape(49, 1),
        cursor_shape(1, 49),
        cursor_shape(0, 0),
        cursor_shape(0, 1),
        cursor_shape(1, 0),
        shape(0, (0, 0), 15),
        shape(0, (0, 0), 17),
        shape(0, (2, 0), 16),
        shape(0, (0, 2), 16),
        shape(0, (u16::MAX, u16::MAX), 16),
        shape(CURSOR_SLOTS, (0, 0), 16),
        shape(u8::MAX, (0, 0), 16),
    ] {
        assert_eq!(
            decode_channel::<ControlMessage>(&encode(&bad)),
            Err(DecodeError::Malformed),
            "{bad:?}"
        );
    }
}

#[test]
fn rejects_positions_that_mean_nothing() {
    let decode = |slot: u32, screen_w: u32| {
        let position = format!(
            r#"{{"type":"cursor","x":0,"y":0,"visible":true,"slot":{slot},"screenW":{screen_w}}}"#
        );
        decode_channel::<ControlMessage>(position.as_bytes())
    };
    assert!(decode(63, 1).is_ok());
    // A slot that nobody keeps, or a screen without pixels.
    for (slot, screen_w) in [
        (64, 1),
        (255, 1),
        (256, 1),
        (u32::MAX, 1),
        (0, 0),
        (0, 65536),
    ] {
        assert_eq!(
            decode(slot, screen_w),
            Err(DecodeError::Malformed),
            "{slot}, {screen_w}"
        );
    }
}

#[test]
fn rejects_malformed_messages() {
    for bad in [
        &b""[..],
        b"{",
        b"null",
        br#"{"type":"unknown"}"#,
        br#"{"type":"relay","payload":"not base64!"}"#,
        br#"{"type":"relay","payload":[1,2]}"#,
    ] {
        assert_eq!(decode_signal::<ToServer>(bad), Err(DecodeError::Malformed));
    }
}

#[test]
fn deeply_nested_input_is_an_error() {
    let depth = MAX_CHANNEL_BYTES / 2;
    let b = format!(
        r#"{{"type":"releaseAll","x":{}{}}}"#,
        "[".repeat(depth - 32),
        "]".repeat(depth - 32)
    );
    assert_eq!(
        decode_channel::<InputEvent>(b.as_bytes()),
        Err(DecodeError::Malformed)
    );
}

#[test]
fn debug_never_shows_secrets() {
    let join = ToServer::TechJoin {
        version: 1,
        token: "s3cret-token".into(),
        session_id: "4821".into(),
    };
    let shown = format!("{join:?} {join:#?}");
    assert!(!shown.contains("s3cret"), "{shown}");
    assert!(shown.contains("4821"), "{shown}");

    let joined = FromServer::Joined {
        resume_token: "r".into(),
        ice: vec![ice()],
    };
    let shown = format!("{joined:?} {joined:#?}");
    assert!(!shown.contains("s3cret"), "{shown}");
    assert!(shown.contains("relay.example"), "{shown}");
}

#[test]
fn decode_error_does_not_echo_the_input() {
    let b = br#"{"type":"techJoin","version":"s3cret-token"}"#;
    let e = decode_signal::<ToServer>(b).unwrap_err();
    assert!(!format!("{e} {e:?}").contains("s3cret"));
}

proptest! {
    #[test]
    fn random_bytes_never_panic(b in vec(any::<u8>(), 0..4096)) {
        let _ = decode_signal::<ToServer>(&b);
        let _ = decode_channel::<InputEvent>(&b);
    }

    #[test]
    fn corrupted_messages_never_panic(at in any::<prop::sample::Index>(), byte in any::<u8>()) {
        for mut b in [
            encode(&cursor_shape(4, 4)),
            encode(&ControlMessage::ScreenProtected(true)),
            encode(&FromServer::Joined { resume_token: "r".into(), ice: vec![ice()] }),
        ] {
            let i = at.index(b.len());
            b[i] = byte;
            let _ = decode_signal::<FromServer>(&b);
            let _ = decode_channel::<ControlMessage>(&b);
        }
    }
}

/// Both the compact and the pretty `Debug` output.
fn shown(v: &impl Debug) -> String {
    format!("{v:?} {v:#?}")
}

#[test]
fn debug_never_shows_resume_tokens() {
    let token = || String::from("s3cret-resume");
    for text in [
        shown(&ToServer::Resume {
            resume_token: token(),
        }),
        shown(&FromServer::Registered {
            session_id: "4821".into(),
            expires_in_s: 600,
            resume_token: token(),
        }),
        shown(&FromServer::Joined {
            resume_token: token(),
            ice: vec![],
        }),
    ] {
        assert!(!text.contains("s3cret"), "{text}");
        assert!(text.contains("***"), "{text}");
    }
}

#[test]
fn debug_never_shows_keys() {
    let text = shown(&InputEvent::Key {
        scancode: 4660,
        extended: true,
        down: true,
    });
    assert!(!text.contains("4660") && !text.contains("1234"), "{text}");
    assert!(!text.contains("extended"), "{text}");
    assert!(text.contains("down: true"), "{text}");
}

#[test]
fn debug_never_shows_positions() {
    for text in [
        shown(&InputEvent::MouseMove { x: 4660, y: 4661 }),
        shown(&ControlMessage::Cursor {
            x: 4660,
            y: 4661,
            visible: true,
            slot: 7,
            screen_w: NonZeroU16::MIN,
        }),
    ] {
        assert!(!text.contains("466"), "{text}");
        assert!(!text.contains("123"), "{text}");
    }
}

#[test]
fn debug_shows_only_the_length_of_pixels_and_payloads() {
    let bytes = vec![171; 16];
    for text in [
        shown(&ControlMessage::CursorShape {
            slot: 1,
            w: 2,
            h: 2,
            hot_x: 0,
            hot_y: 0,
            rgba: bytes.clone(),
        }),
        shown(&ToServer::Relay {
            payload: bytes.clone(),
        }),
        shown(&FromServer::Relay { payload: bytes }),
    ] {
        assert!(!text.contains("171"), "{text}");
        assert!(text.contains("16 bytes"), "{text}");
    }
}

#[test]
fn debug_never_shows_the_sdp() {
    let text = format!("{:?}", answer());
    assert!(text.contains("15 bytes"), "{text}");
    assert!(!text.contains("fingerprint"), "{text}");
}
