//! Sign-in files, commands and log records: the refusals by line and the codec round trip.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::input_log_codec::{Dec, Enc};
use crate::input_log_codec_ext::{decode_signin_command, encode_signin_command};
use crate::signin::{
    parse_preferences, parse_registry, parse_signin, Preferences, SignInAction, SignInCommand,
    SignInRequest, MAX_CONTROLLERS, MAX_PREFERENCE_BYTES, MAX_REGISTRY_BYTES,
};

fn name(text: &str) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[..text.len()].copy_from_slice(text.as_bytes());
    out
}

fn registry() -> crate::signin::ControllerRegistry {
    parse_registry(b"controller ALPHA\ncontroller BRAVO\n").unwrap()
}

// Derivation: comments and blank lines are skipped, two names are read in order and the digest is
// that of the bytes; every other form is refused at its own line number.
// REQ: OA-FLT-066
#[test]
fn a_registry_is_strict_text_refused_by_line() {
    let ok = parse_registry(b"# who\n\ncontroller ALPHA\ncontroller B2\n").unwrap();
    assert_eq!(ok.names(), [name("ALPHA"), name("B2")]);
    assert!(ok.contains(&name("B2")));
    assert!(!ok.contains(&name("B3")));
    assert_eq!(
        ok.sha256(),
        oa_sha256::sha256(b"# who\n\ncontroller ALPHA\ncontroller B2\n")
    );
    let refused = |text: &str| parse_registry(text.as_bytes()).unwrap_err();
    assert!(
        refused("controller ALPHA\ncontroller ALPHA\n").starts_with("controller registry line 2:")
    );
    assert!(refused("controller alpha\n").starts_with("controller registry line 1:"));
    assert!(refused("controller TOOLONGNAME\n").starts_with("controller registry line 1:"));
    assert!(refused("\n\nuser ALPHA\n").starts_with("controller registry line 3:"));
    assert!(refused("controller\n").starts_with("controller registry line 1:"));
    assert!(refused("controller A B\n").starts_with("controller registry line 1:"));
    assert!(refused("").contains("no controller"));
    assert!(refused("# only a comment\n").contains("no controller"));
    assert!(parse_registry(&[0xff, 0xfe]).is_err());
    assert!(parse_registry(&vec![b'#'; MAX_REGISTRY_BYTES + 1]).is_err());
    // The most is allowed and one more is refused at its line.
    let many = |count: usize| {
        (0..count)
            .map(|i| format!("controller C{i}\n"))
            .collect::<String>()
    };
    assert_eq!(
        parse_registry(many(MAX_CONTROLLERS).as_bytes())
            .unwrap()
            .names()
            .len(),
        MAX_CONTROLLERS
    );
    let over = parse_registry(many(MAX_CONTROLLERS + 1).as_bytes()).unwrap_err();
    assert!(over.starts_with(&format!(
        "controller registry line {}:",
        MAX_CONTROLLERS + 1
    )));
}

// Derivation: each setting is taken once; a file written by to_text reads back to itself; every
// other key (a safety setting among them), a setting before a controller, a repeated block or
// setting, an unregistered controller and an out-of-range value is refused at its line.
// REQ: OA-FLT-066
#[test]
fn a_preference_file_reads_back_and_refuses_anything_else_by_line() {
    let registry = registry();
    let text = "# kept\ncontroller ALPHA\nbrightness 80\nprofile 100 600\nrange 90\ncentre 410000000 -870000000\n\ncontroller BRAVO\nbrightness 70\n";
    let file = parse_preferences(text.as_bytes(), &registry).unwrap();
    let alpha = file.get(&name("ALPHA")).unwrap();
    assert_eq!(alpha.brightness_pct, Some(80));
    assert_eq!(alpha.profile, Some((100, 600)));
    assert_eq!(alpha.range_nm, Some(90));
    assert_eq!(alpha.centre, Some((410_000_000, -870_000_000)));
    assert_eq!(file.get(&name("BRAVO")).unwrap().range_nm, None);
    assert!(file.get(&name("CHARLIE")).is_none());
    let again = parse_preferences(file.to_text().as_bytes(), &registry).unwrap();
    assert_eq!(again, file);
    assert!(parse_preferences(b"", &registry)
        .unwrap()
        .get(&name("ALPHA"))
        .is_none());
    let refused = |text: &str| parse_preferences(text.as_bytes(), &registry).unwrap_err();
    for (text, line) in [
        ("brightness 80\n", 1),
        ("controller ALPHA\nfrozen 1\n", 2),
        ("controller ALPHA\nconflict_alert off\n", 2),
        ("controller ALPHA\nbrightness 80\nbrightness 70\n", 3),
        ("controller ALPHA\ncontroller ALPHA\n", 2),
        ("controller ZULU\n", 1),
        ("controller ALPHA\nbrightness 101\n", 2),
        ("controller ALPHA\nbrightness 65\n", 2),
        ("controller ALPHA\nbrightness 77\n", 2),
        ("controller ALPHA\nbrightness many\n", 2),
        ("controller ALPHA\nrange 0\n", 2),
        ("controller ALPHA\nrange 1001\n", 2),
        ("controller ALPHA\ncentre 1\n", 2),
        ("controller ALPHA\nprofile 100\n", 2),
        ("controller ALPHA\nprofile 0 0\n", 2),
    ] {
        let reason = refused(text);
        assert!(
            reason.starts_with(&format!("preference file line {line}:")),
            "{text:?} gave {reason}"
        );
    }
    assert!(parse_preferences(&[0xff], &registry).is_err());
    assert!(parse_preferences(&vec![b'#'; MAX_PREFERENCE_BYTES + 1], &registry).is_err());
}

// REQ: OA-FLT-066
#[test]
fn the_sign_in_words_are_read_or_left_to_the_other_commands() {
    let alpha = name("ALPHA");
    assert_eq!(
        parse_signin(&["SIGNIN", "1", "ALPHA"]),
        Some(Ok(SignInAction::SignIn {
            unit: 1,
            controller: alpha
        }))
    );
    assert_eq!(
        parse_signin(&["SIGNOUT", "2"]),
        Some(Ok(SignInAction::SignOut { unit: 2 }))
    );
    assert_eq!(
        parse_signin(&["RELIEF", "2", "ALPHA"]),
        Some(Ok(SignInAction::Relief {
            unit: 2,
            controller: alpha
        }))
    );
    assert_eq!(parse_signin(&["NEXT"]), None);
    assert_eq!(parse_signin(&[]), None);
    for words in [
        &["SIGNIN", "3", "ALPHA"][..],
        &["SIGNIN", "0", "ALPHA"],
        &["SIGNIN", "x", "ALPHA"],
        &["SIGNIN", "1", "alpha"],
        &["SIGNIN", "1"],
        &["SIGNOUT"],
        &["SIGNOUT", "1", "ALPHA"],
        &["RELIEF", "1"],
        &["RELIEF", "1", "ALPHA", "X"],
    ] {
        assert!(matches!(parse_signin(words), Some(Err(_))), "{words:?}");
    }
}

fn round(command: SignInCommand) {
    let mut enc = Enc::new();
    encode_signin_command(&mut enc, &command);
    let mut dec = Dec::new(&enc.bytes);
    assert_eq!(decode_signin_command(&mut dec).unwrap(), command);
    dec.finish().unwrap();
    // Every strict prefix is refused rather than read short.
    for cut in 0..enc.bytes.len() {
        let mut short = Dec::new(&enc.bytes[..cut]);
        assert!(decode_signin_command(&mut short).is_err(), "cut {cut}");
    }
}

// Derivation: every request kind, with and without preferences, reads back as written; a request
// tag that is not one, and an absent setting that carries bytes, are refused.
// REQ: OA-FLT-066
#[test]
fn the_log_record_round_trips_and_refuses_what_it_did_not_write() {
    let full = Preferences {
        brightness_pct: Some(80),
        profile: Some((100, 600)),
        range_nm: Some(90),
        centre: Some((410_000_000, -870_000_000)),
    };
    let make = |request| SignInCommand {
        principal: 1,
        time_ns: 5_000_000_000,
        request,
    };
    round(make(SignInRequest::Config { sha256: [7; 32] }));
    round(make(SignInRequest::SignOut));
    round(make(SignInRequest::SignIn {
        controller: name("ALPHA"),
        restore: None,
    }));
    round(make(SignInRequest::SignIn {
        controller: name("ALPHA"),
        restore: Some(full),
    }));
    round(make(SignInRequest::SignIn {
        controller: name("ALPHA"),
        restore: Some(Preferences::default()),
    }));
    round(make(SignInRequest::ReliefAccept {
        incoming: name("BRAVO"),
        restore: Some(full),
    }));
    round(make(SignInRequest::ReliefOffer {
        incoming: name("BRAVO"),
        brief_sha256: [9; 32],
    }));
    round(make(SignInRequest::ReliefCancel));
    let mut enc = Enc::new();
    encode_signin_command(&mut enc, &make(SignInRequest::SignOut));
    let mut bad = enc.bytes.clone();
    *bad.last_mut().unwrap() = 9;
    assert!(decode_signin_command(&mut Dec::new(&bad)).is_err());
    // An absent brightness whose byte is not zero is not what the encoder writes.
    let mut enc = Enc::new();
    encode_signin_command(
        &mut enc,
        &make(SignInRequest::SignIn {
            controller: name("A"),
            restore: Some(Preferences::default()),
        }),
    );
    let mut tampered = enc.bytes.clone();
    *tampered.last_mut().unwrap() = 1;
    assert!(decode_signin_command(&mut Dec::new(&tampered)).is_err());
}

// Derivation: the two new verbs take a unit (and a name for ACCEPT) and nothing more.
// REQ: OA-FLT-067
#[test]
fn accept_and_cancel_relief_parse_strictly() {
    assert_eq!(
        parse_signin(&["ACCEPT", "RELIEF", "2", "ALPHA"]),
        Some(Ok(SignInAction::ReliefAccept {
            unit: 2,
            controller: name("ALPHA")
        }))
    );
    assert_eq!(
        parse_signin(&["CANCEL", "RELIEF", "1"]),
        Some(Ok(SignInAction::ReliefCancel { unit: 1 }))
    );
    for bad in [
        &["ACCEPT", "RELIEF", "1"][..],
        &["ACCEPT", "RELIEF", "3", "A"],
        &["ACCEPT", "RELIEF", "1", "a"],
        &["CANCEL", "RELIEF"],
        &["CANCEL", "RELIEF", "1", "A"],
    ] {
        assert!(matches!(parse_signin(bad), Some(Err(_))), "{bad:?}");
    }
    assert_eq!(parse_signin(&["ACCEPT", "OTHER", "1"]), None);
}

fn session_at(holder: &str) -> crate::signin::SignInSession {
    let mut s = crate::signin::SignInSession::new(&registry());
    let cur = Preferences::default();
    s.test_apply(
        &cur,
        &SignInCommand {
            principal: 1,
            time_ns: 1,
            request: SignInRequest::SignIn {
                controller: name(holder),
                restore: None,
            },
        },
    )
    .unwrap();
    s
}

// Derivation: the offer is open at the offer time and for 300 s after, not one ns later; a
// replacement offer is refused while open and allowed once timed out; accept after the timeout is
// refused and changes nothing.
// REQ: OA-FLT-067
#[test]
fn an_offer_times_out_after_three_hundred_seconds() {
    use crate::signin::{plan_for_test, RELIEF_TIMEOUT_NS};
    let mut s = session_at("ALPHA");
    let cur = Preferences::default();
    let offer = |t| SignInCommand {
        principal: 1,
        time_ns: t,
        request: SignInRequest::ReliefOffer {
            incoming: name("BRAVO"),
            brief_sha256: [3; 32],
        },
    };
    let accept = |t| SignInCommand {
        principal: 1,
        time_ns: t,
        request: SignInRequest::ReliefAccept {
            incoming: name("BRAVO"),
            restore: None,
        },
    };
    s.test_apply(&cur, &offer(1_000)).unwrap();
    assert_eq!(
        s.relief_open(1, 1_000 + RELIEF_TIMEOUT_NS),
        Some((name("BRAVO"), 1_000 + RELIEF_TIMEOUT_NS))
    );
    assert_eq!(s.relief_open(1, 1_001 + RELIEF_TIMEOUT_NS), None);
    assert!(plan_for_test(&s, &cur, &offer(2_000))
        .unwrap_err()
        .contains("already offered"));
    assert!(plan_for_test(&s, &cur, &accept(1_001 + RELIEF_TIMEOUT_NS))
        .unwrap_err()
        .contains("timed out"));
    assert!(plan_for_test(&s, &cur, &offer(1_001 + RELIEF_TIMEOUT_NS)).is_ok());
    assert!(plan_for_test(&s, &cur, &accept(1_000 + RELIEF_TIMEOUT_NS)).is_ok());
    assert_eq!(s.held_by(1), Some(name("ALPHA")));
}
