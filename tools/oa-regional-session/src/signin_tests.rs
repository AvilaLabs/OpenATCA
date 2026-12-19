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
    crate::signin::apply_for_test(
        &mut s,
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
    crate::signin::apply_for_test(&mut s, &cur, &offer(1_000)).unwrap();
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
        .contains("timed out; enter RELIEF 1 BRAVO again"));
    assert!(plan_for_test(&s, &cur, &offer(1_001 + RELIEF_TIMEOUT_NS)).is_ok());
    assert!(plan_for_test(&s, &cur, &accept(1_000 + RELIEF_TIMEOUT_NS)).is_ok());
    assert_eq!(s.held_by(1), Some(name("ALPHA")));
}

// Derivation: tag 3 was an immediate relief in the logs written before the offer and accept. This
// build never writes it and refuses to read it, by name, so an old log is not replayed as an
// accept; the accept has tag 6 and the other tags are as they were.
// REQ: OA-FLT-067
#[test]
fn the_retired_tag_three_is_refused_by_name_and_the_accept_takes_tag_six() {
    let make = |request| SignInCommand {
        principal: 1,
        time_ns: 5,
        request,
    };
    let mut enc = Enc::new();
    encode_signin_command(
        &mut enc,
        &make(SignInRequest::ReliefAccept {
            incoming: name("BRAVO"),
            restore: None,
        }),
    );
    // The tag follows the principal (8 bytes) and the time (8 bytes).
    assert_eq!(enc.bytes[16], 6);
    // A record as the old encoder wrote it: tag 3, the incoming name, the restore.
    let mut old = enc.bytes.clone();
    old[16] = 3;
    let error = decode_signin_command(&mut Dec::new(&old)).unwrap_err();
    assert_eq!(
        error,
        crate::input_log_codec::CodecError::RetiredTag("sign-in request", 3)
    );
    let text = error.text();
    assert!(text.contains("sign-in request tag 3 is retired"), "{text}");
    // Only the tags written are read: 0 to 2, 4 to 6; 7 is unknown, not retired.
    for tag in [7u8, 255] {
        let mut other = enc.bytes.clone();
        other[16] = tag;
        assert_eq!(
            decode_signin_command(&mut Dec::new(&other)).unwrap_err(),
            crate::input_log_codec::CodecError::UnknownTag("sign-in request", tag)
        );
    }
    assert_eq!(
        decode_signin_command(&mut Dec::new(&enc.bytes))
            .unwrap()
            .request,
        SignInRequest::ReliefAccept {
            incoming: name("BRAVO"),
            restore: None
        }
    );
}

// Derivation: an offer without a briefing is refused after the checks that do not need one, so an
// empty position still says it is empty, and with a position held it says the briefing was not
// built; nothing is offered either way.
// REQ: OA-FLT-067
#[test]
fn an_offer_without_a_briefing_is_refused_after_the_other_checks() {
    use crate::signin::{plan_for_test, BRIEF_NOT_BUILT, NO_BRIEFING};
    let cur = Preferences::default();
    let offer = |incoming: &str, digest| SignInCommand {
        principal: 1,
        time_ns: 10,
        request: SignInRequest::ReliefOffer {
            incoming: name(incoming),
            brief_sha256: digest,
        },
    };
    let empty = crate::signin::SignInSession::new(&registry());
    assert_eq!(
        plan_for_test(&empty, &cur, &offer("BRAVO", NO_BRIEFING)).unwrap_err(),
        "no controller is signed in at unit 1 to relieve; use SIGNIN"
    );
    let held = session_at("ALPHA");
    assert_eq!(
        plan_for_test(&held, &cur, &offer("ALPHA", NO_BRIEFING)).unwrap_err(),
        "ALPHA already holds unit 1"
    );
    assert_eq!(
        plan_for_test(&held, &cur, &offer("BRAVO", NO_BRIEFING)).unwrap_err(),
        BRIEF_NOT_BUILT
    );
    assert!(plan_for_test(&held, &cur, &offer("BRAVO", [1; 32])).is_ok());
}

// Derivation: BRIEF takes a unit of 1 or 2 and a page of 1 or more, nothing else.
// REQ: OA-FLT-067
#[test]
fn brief_parses_a_unit_and_a_page() {
    assert_eq!(
        parse_signin(&["BRIEF", "2", "13"]),
        Some(Ok(SignInAction::ReliefBrief { unit: 2, page: 13 }))
    );
    for bad in [
        &["BRIEF"][..],
        &["BRIEF", "1"],
        &["BRIEF", "3", "1"],
        &["BRIEF", "1", "0"],
        &["BRIEF", "1", "-1"],
        &["BRIEF", "1", "x"],
        &["BRIEF", "1", "1", "1"],
    ] {
        assert!(matches!(parse_signin(bad), Some(Err(_))), "{bad:?}");
    }
}

// Derivation: the largest record the family writes is a relief acceptance by unit 2 with the
// longest controller names and a restored set of every preference at its widest, and as a refusal
// the longest refusal text. A row of the outbox holds each of them.
// REQ: OA-REG-116
#[test]
fn the_largest_command_the_family_accepts_fits_a_row_of_the_outbox() {
    let a = crate::alert_control::AlertControlAudit {
        audit_log: std::path::PathBuf::from("/nonexistent/never-opened.log"),
        checkpoint: oa_audit_core::genesis(),
        registry: oa_audit_core::parse_principal_registry(
            b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\toperate\n",
        )
        .unwrap(),
    };
    let command = SignInCommand {
        principal: 2,
        time_ns: i64::MAX,
        request: SignInRequest::ReliefAccept {
            incoming: *b"ABCDEFGH",
            restore: None,
        },
    };
    let event = crate::signin::refusal_event(&a, &command, &"x".repeat(400)).unwrap();
    assert!(crate::entry_pending::Queued::from_event(&event, Some(u64::MAX), None).is_ok());
}
