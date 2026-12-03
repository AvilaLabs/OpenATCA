//! The input-log codec for controller-entry records, the NAM peer (configuration, local events,
//! received messages) and the quarantine handoff, byte for byte: every variant and inner enum
//! value with its tag written by hand, each text, label and count bound at the limit and one
//! over, and an unknown tag, a truncated record and trailing bytes refused.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::input_log::{Evidence, InputSide};
use crate::input_log_codec::{CodecError, Dec, Enc};
use crate::input_log_codec_tests::{check, refuses, seq, B};
use crate::input_log_more::{
    apply_nam_local, apply_nam_peer, chain_text, decode_ack, decode_entry, decode_nam_config,
    decode_nam_local, decode_nam_receive, digest_text, encode_ack, encode_entry, encode_nam_config,
    encode_nam_local, encode_nam_receive, EntryLog, EntryLogResult, NamLocalEvent, NamReceive,
    QuarantineAck,
};
use crate::nam_flight::NamFlightContext;
use oa_airspace::core::route::{FixIdentity, Label};
use oa_airspace::shell::route_parse::MagneticVariationSource;
use oa_display::interaction::{FlightIdentity, Intent, Prior};
use oa_flight::FlightKey;
use oa_nam::session::{self, Config};
use oa_nam::{Facility, Kind, MsgId, Profile, ALL_KINDS};
use oa_quarantine::{InputIdentity, InputSource};
use std::collections::BTreeSet;

/// No wildcard: a new prior does not compile until it is listed here.
fn prior_slot(prior: Option<Prior>) -> usize {
    match prior {
        None => 0,
        Some(Prior::None) => 1,
        Some(Prior::Altitude(_)) => 2,
        Some(Prior::Unit(_)) => 3,
        Some(Prior::Other) => 4,
    }
}

/// No wildcard: a new entry result does not compile until it is listed here.
fn result_slot(result: &EntryLogResult) -> usize {
    match result {
        EntryLogResult::Accepted => 0,
        EntryLogResult::Refused(_) => 1,
        EntryLogResult::Expired => 2,
        EntryLogResult::Undone => 3,
    }
}

/// No wildcard: a new NAM local event does not compile until it is listed here.
fn local_slot(event: &NamLocalEvent) -> usize {
    match event {
        NamLocalEvent::Activate => 0,
        NamLocalEvent::Deactivate => 1,
        NamLocalEvent::ConnectionLost => 2,
        NamLocalEvent::Tick => 3,
        NamLocalEvent::SendAtm(_) => 4,
        NamLocalEvent::SendResponse { .. } => 5,
    }
}

/// No wildcard: a new profile does not compile until it is listed here.
fn profile_slot(profile: Profile) -> usize {
    match profile {
        Profile::Core => 0,
        Profile::EramAttachment2 => 1,
        Profile::RevE => 2,
    }
}

/// No wildcard: a new quarantine source does not compile until it is listed here.
fn source_slot(source: InputSource) -> usize {
    match source {
        InputSource::FlightData => 0,
        InputSource::Surveillance => 1,
        InputSource::Adaptation => 2,
    }
}

const PROFILES: [(Profile, u8); 3] = [
    (Profile::Core, 0),
    (Profile::EramAttachment2, 1),
    (Profile::RevE, 2),
];

/// The tag of a NAM message kind is its place in this list, the log's contract.
const KINDS: [Kind; 26] = [
    Kind::Fpl,
    Kind::Dla,
    Kind::Chg,
    Kind::Est,
    Kind::Cnl,
    Kind::Cpl,
    Kind::Mod,
    Kind::Abi,
    Kind::Mis,
    Kind::Irq,
    Kind::Irs,
    Kind::Trq,
    Kind::Trs,
    Kind::Asm,
    Kind::Rti,
    Kind::Rtu,
    Kind::Rla,
    Kind::Rta,
    Kind::Poi,
    Kind::Pla,
    Kind::Poa,
    Kind::Poj,
    Kind::Toc,
    Kind::Aoc,
    Kind::Lam,
    Kind::Lrm,
];

fn text(b: B, s: &[u8]) -> B {
    b.u32(u32::try_from(s.len()).unwrap()).raw(s)
}

fn prior_table() -> [(Option<Prior>, Vec<u8>); 5] {
    [
        (None, vec![0]),
        (Some(Prior::None), vec![1]),
        (
            Some(Prior::Altitude(-300)),
            B::default().u8(2).i32(-300).done(),
        ),
        (Some(Prior::Unit(9)), B::default().u8(3).u32(9).done()),
        (Some(Prior::Other), vec![4]),
    ]
}

fn entry(prior: Option<Prior>, new_value: Option<Prior>, result: EntryLogResult) -> EntryLog {
    EntryLog {
        actor_unit: 3,
        identity: FlightIdentity {
            gufi: seq(1),
            aircraft_address: 0x0A0B_0C0D,
            centre: *b"ZAU1",
            plan_id: seq(30),
        },
        intent: Intent::OfferHandoff(7),
        prior,
        new_value,
        result,
        time_ns: 111,
        wall_ms: -222,
        monotonic_ns: 333,
    }
}

fn entry_bytes(prior: &[u8], new_value: &[u8], result: &[u8]) -> Vec<u8> {
    B::default()
        .u32(3)
        .raw(&seq::<16>(1))
        .u32(0x0A0B_0C0D)
        .raw(b"ZAU1")
        .raw(&seq::<12>(30))
        .u8(4)
        .u32(7)
        .raw(prior)
        .raw(new_value)
        .raw(result)
        .u64(111)
        .i64(-222)
        .u64(333)
        .done()
}

fn enc_entry(e: &mut Enc, v: &EntryLog) {
    encode_entry(e, v).unwrap();
}

// REQ: OA-REG-078
#[test]
fn every_prior_and_entry_result_has_its_exact_bytes() {
    let table = prior_table();
    assert_eq!(
        table
            .iter()
            .map(|(p, _)| prior_slot(*p))
            .collect::<BTreeSet<_>>(),
        (0..5).collect()
    );
    let results = [
        (EntryLogResult::Accepted, vec![0]),
        (
            EntryLogResult::Refused("no".into()),
            B::default().u8(1).u32(2).raw(b"no").done(),
        ),
        (EntryLogResult::Expired, vec![2]),
        (EntryLogResult::Undone, vec![3]),
    ];
    assert_eq!(
        results
            .iter()
            .map(|(r, _)| result_slot(r))
            .collect::<BTreeSet<_>>(),
        (0..4).collect()
    );
    for (i, (prior, prior_bytes)) in table.iter().enumerate() {
        let (new_value, new_bytes) = &table[(i + 2) % 5];
        let (result, result_bytes) = &results[i % 4];
        let value = entry(*prior, *new_value, result.clone());
        let bytes = entry_bytes(prior_bytes, new_bytes, result_bytes);
        check(&value, &bytes, enc_entry, decode_entry);
    }
    for (result, result_bytes) in &results {
        let value = entry(None, Some(Prior::Other), result.clone());
        check(
            &value,
            &entry_bytes(&[0], &[4], result_bytes),
            enc_entry,
            decode_entry,
        );
    }
}

// REQ: OA-REG-078
#[test]
fn entry_unknown_tags_and_the_text_bound_are_exact() {
    let ok = entry_bytes(&[0], &[0], &[0]);
    // Behind the result come the three 8-byte times; before it the two priors.
    let head = ok.len() - 24 - 3;
    let mut bad = ok.clone();
    bad[head] = 5;
    refuses(&bad, decode_entry, CodecError::UnknownTag("prior", 5));
    let mut bad = ok.clone();
    bad[head + 1] = 5;
    refuses(&bad, decode_entry, CodecError::UnknownTag("prior", 5));
    let mut bad = ok.clone();
    bad[head + 2] = 4;
    refuses(
        &bad,
        decode_entry,
        CodecError::UnknownTag("entry result", 4),
    );
    // 4096 bytes of refusal text pass; 4097 are refused on the way out and on the way in.
    let at_limit = "x".repeat(4096);
    let value = entry(None, None, EntryLogResult::Refused(at_limit.clone()));
    let bytes = entry_bytes(
        &[0],
        &[0],
        &text(B::default().u8(1), at_limit.as_bytes()).done(),
    );
    check(&value, &bytes, enc_entry, decode_entry);
    let over = entry(None, None, EntryLogResult::Refused("x".repeat(4097)));
    assert_eq!(
        encode_entry(&mut Enc::new(), &over),
        Err(CodecError::BadValue("text length"))
    );
    let header = entry_bytes(&[0], &[0], &B::default().u8(1).u32(4097).done());
    refuses(
        &header[..header.len() - 24],
        decode_entry,
        CodecError::BadValue("text length"),
    );
    let header = entry_bytes(&[0], &[0], &B::default().u8(1).u32(4096).done());
    refuses(
        &header[..header.len() - 24],
        decode_entry,
        CodecError::Truncated,
    );
    let not_utf8 = entry_bytes(&[0], &[0], &B::default().u8(1).u32(1).u8(0xFF).done());
    refuses(&not_utf8, decode_entry, CodecError::BadValue("text"));
}

fn config(retries: Option<u32>, profile: Profile) -> Config {
    let mut c = session::default_config(Facility(*b"KZMP"), Facility(*b"CZWG"));
    c.asm_idle_ms = 1001;
    c.asm_response_ms = 1002;
    c.irs_timeout_ms = 1003;
    c.trs_timeout_ms = 1004;
    c.max_irq_retries = retries;
    c.irq_retry_same_number = true;
    c.response_timeout_ms = 1005;
    c.max_resends = 6;
    c.inactive_ignores_irq = true;
    c.profile = profile;
    c
}

fn config_bytes(retries: Option<u32>, profile_tag: u8) -> Vec<u8> {
    B::default()
        .raw(b"KZMP")
        .raw(b"CZWG")
        .u64(1001)
        .u64(1002)
        .u64(1003)
        .u64(1004)
        .u8(u8::from(retries.is_some()))
        .u32(retries.unwrap_or(0))
        .u8(1)
        .u64(1005)
        .u8(6)
        .u8(1)
        .u8(profile_tag)
        .done()
}

// REQ: OA-REG-078
#[test]
fn nam_config_and_every_profile_have_exact_bytes() {
    assert_eq!(
        PROFILES
            .map(|(p, _)| profile_slot(p))
            .into_iter()
            .collect::<BTreeSet<_>>(),
        (0..3).collect()
    );
    for (profile, tag) in PROFILES {
        for retries in [Some(12), None] {
            check(
                &config(retries, profile),
                &config_bytes(retries, tag),
                encode_nam_config,
                decode_nam_config,
            );
        }
    }
    let mut bad = config_bytes(None, 0);
    let last = bad.len() - 1;
    bad[last] = 3;
    refuses(
        &bad,
        decode_nam_config,
        CodecError::UnknownTag("NAM profile", 3),
    );
}

// REQ: OA-REG-078
#[test]
fn every_nam_local_event_and_message_kind_has_its_exact_bytes() {
    assert_eq!(KINDS, ALL_KINDS);
    let reference = MsgId {
        sender: Facility(*b"KZMP"),
        receiver: Facility(*b"CZWG"),
        number: 812,
    };
    let mut rows = vec![
        (NamLocalEvent::Activate, vec![0]),
        (NamLocalEvent::Deactivate, vec![1]),
        (NamLocalEvent::ConnectionLost, vec![2]),
        (NamLocalEvent::Tick, vec![3]),
    ];
    for (tag, kind) in KINDS.iter().enumerate() {
        let tag = u8::try_from(tag).unwrap();
        rows.push((NamLocalEvent::SendAtm(*kind), vec![4, tag]));
        rows.push((
            NamLocalEvent::SendResponse {
                kind: *kind,
                reference,
            },
            B::default()
                .u8(5)
                .u8(tag)
                .raw(b"KZMP")
                .raw(b"CZWG")
                .u16(812)
                .done(),
        ));
    }
    assert_eq!(
        rows.iter()
            .map(|(e, _)| local_slot(e))
            .collect::<BTreeSet<_>>(),
        (0..6).collect()
    );
    for (event, bytes) in rows {
        let expect = B::default().raw(&bytes).u64(123_456).done();
        check(
            &(event, 123_456),
            &expect,
            |e, (v, now)| encode_nam_local(e, v, *now),
            decode_nam_local,
        );
    }
    refuses(
        &[6],
        decode_nam_local,
        CodecError::UnknownTag("NAM local event", 6),
    );
    refuses(
        &[4, 26],
        decode_nam_local,
        CodecError::UnknownTag("NAM kind", 26),
    );
    refuses(
        &[5, 26],
        decode_nam_local,
        CodecError::UnknownTag("NAM kind", 26),
    );
}

fn label<const N: usize>(start: u8, len: u8) -> Label<N> {
    Label {
        bytes: seq(start),
        len,
    }
}

fn variation(epoch: bool) -> (MagneticVariationSource, Vec<u8>) {
    let source = MagneticVariationSource {
        reference: FixIdentity {
            ident: label::<12>(1, 5),
            region: label::<4>(20, 4),
            scope: label::<12>(30, 12),
            class: 3,
        },
        variation_cdeg: -1234,
        epoch: epoch.then(|| "2025".to_owned()),
        document: "WMM".to_owned(),
        locator: "row 9".to_owned(),
    };
    let b = B::default()
        .raw(&seq::<12>(1))
        .u8(5)
        .raw(&seq::<4>(20))
        .u8(4)
        .raw(&seq::<12>(30))
        .u8(12)
        .u8(3)
        .raw(&(-1234i16).to_le_bytes())
        .u8(u8::from(epoch));
    let b = text(b, if epoch { b"2025" } else { b"" });
    let b = text(text(b, b"WMM"), b"row 9");
    (source, b.done())
}

fn context() -> (NamFlightContext, Vec<u8>) {
    let context = NamFlightContext {
        key: FlightKey {
            gufi: u128::from_le_bytes(seq(0)),
            callsign: seq(20),
            dep: seq(30),
            arr: seq(50),
            kind: 7,
        },
        route_key: oa_flight::trajectory::FlightKey {
            gufi: seq(60),
            aircraft_address: 0x1122_3344,
            centre: seq(80),
            plan_id: seq(90),
        },
        plan_id: seq(100),
        centre: seq(110),
        plan_status: 4,
        source_ns: -5,
        receipt_ns: 6,
        response_number: 321,
    };
    let bytes = B::default()
        .raw(&seq::<16>(0))
        .raw(&seq::<8>(20))
        .raw(&seq::<12>(30))
        .raw(&seq::<12>(50))
        .u8(7)
        .raw(&seq::<16>(60))
        .u32(0x1122_3344)
        .raw(&seq::<4>(80))
        .raw(&seq::<12>(90))
        .raw(&seq::<12>(100))
        .raw(&seq::<4>(110))
        .u8(4)
        .i64(-5)
        .i64(6)
        .u16(321)
        .done();
    (context, bytes)
}

fn receive(
    frame: Vec<u8>,
    profile: Profile,
    variations: Vec<MagneticVariationSource>,
) -> NamReceive {
    NamReceive {
        frame,
        now_ms: 99,
        context: context().0,
        variations,
        profile,
    }
}

/// The bytes of a message up to its variation count, and the count after it.
fn receive_head(frame: &[u8], profile_tag: u8) -> B {
    let b = B::default()
        .u32(u32::try_from(frame.len()).unwrap())
        .raw(frame)
        .u64(99);
    b.raw(&context().1).u8(profile_tag)
}

fn enc_receive(e: &mut Enc, v: &NamReceive) {
    encode_nam_receive(e, v).unwrap();
}

// REQ: OA-REG-078
#[test]
fn nam_received_messages_have_exact_bytes_for_every_profile() {
    let (v1, v1_bytes) = variation(true);
    let (v2, v2_bytes) = variation(false);
    for (profile, tag) in PROFILES {
        let value = receive(b"frame!".to_vec(), profile, vec![v1.clone(), v2.clone()]);
        let bytes = receive_head(b"frame!", tag)
            .u32(2)
            .raw(&v1_bytes)
            .raw(&v2_bytes)
            .done();
        check(&value, &bytes, enc_receive, decode_nam_receive);
    }
    let bare = receive(vec![], Profile::Core, vec![]);
    check(
        &bare,
        &receive_head(b"", 0).u32(0).done(),
        enc_receive,
        decode_nam_receive,
    );
    let mut bad = receive_head(b"", 3).u32(0).done();
    refuses(
        &bad,
        decode_nam_receive,
        CodecError::UnknownTag("NAM profile", 3),
    );
    bad = receive_head(b"", 0).u32(0).done();
    bad[0] = 1;
    refuses(&bad, decode_nam_receive, CodecError::Truncated);
}

// REQ: OA-REG-078
#[test]
fn nam_message_size_bounds_are_exact_on_the_way_out_and_in() {
    let size = Err(CodecError::BadValue("NAM message size"));
    let frame = |len: usize| receive(vec![7; len], Profile::Core, vec![]);
    let mut e = Enc::new();
    assert_eq!(encode_nam_receive(&mut e, &frame(65_536)), Ok(()));
    let again = decode_nam_receive(&mut Dec::new(&e.bytes)).unwrap();
    assert_eq!(again, frame(65_536));
    assert_eq!(encode_nam_receive(&mut Enc::new(), &frame(65_537)), size);
    let (v, _) = variation(false);
    let many = |count: usize| receive(vec![], Profile::Core, vec![v.clone(); count]);
    let mut e = Enc::new();
    assert_eq!(encode_nam_receive(&mut e, &many(4096)), Ok(()));
    assert_eq!(
        decode_nam_receive(&mut Dec::new(&e.bytes)).unwrap(),
        many(4096)
    );
    assert_eq!(encode_nam_receive(&mut Enc::new(), &many(4097)), size);
    // On the way in the frame length is checked before a byte of frame is read.
    refuses(
        &65_537u32.to_le_bytes(),
        decode_nam_receive,
        CodecError::BadValue("NAM frame"),
    );
    refuses(
        &65_536u32.to_le_bytes(),
        decode_nam_receive,
        CodecError::Truncated,
    );
    // The variation count likewise, before any variation.
    refuses(
        &receive_head(b"", 0).u32(4097).done(),
        decode_nam_receive,
        CodecError::BadValue("variation count"),
    );
    refuses(
        &receive_head(b"", 0).u32(4096).done(),
        decode_nam_receive,
        CodecError::Truncated,
    );
}

// REQ: OA-REG-078
#[test]
fn a_label_length_over_its_capacity_is_refused_and_the_capacity_is_accepted() {
    let (v, v_bytes) = variation(true);
    let head = receive_head(b"", 0).u32(1);
    let start = head.0.len();
    let good = head.raw(&v_bytes).done();
    assert_eq!(
        decode_nam_receive(&mut Dec::new(&good)).unwrap().variations,
        vec![v]
    );
    // Offsets of the three length bytes: ident 12, region after 13 + 4, scope after 18 + 12.
    for (offset, capacity) in [(12, 12), (17, 4), (30, 12)] {
        let mut full = good.clone();
        full[start + offset] = capacity;
        assert!(decode_nam_receive(&mut Dec::new(&full)).is_ok(), "{offset}");
        let mut over = good.clone();
        over[start + offset] = capacity + 1;
        refuses(
            &over,
            decode_nam_receive,
            CodecError::BadValue("label length"),
        );
    }
}

fn ack(source: InputSource, registry: Vec<u8>, reference: &str) -> QuarantineAck {
    QuarantineAck {
        identity: InputIdentity {
            source,
            source_instance: 513,
            item_id: 77,
        },
        principal: 51,
        time_ns: 24,
        manual_handoff_ref: reference.to_owned(),
        registry,
    }
}

fn ack_bytes(source_tag: u8, reference: &[u8], registry: &[u8]) -> Vec<u8> {
    let b = B::default().u8(source_tag).u16(513).u64(77).u64(51).u64(24);
    text(text(b, reference), registry).done()
}

fn enc_ack(e: &mut Enc, v: &QuarantineAck) {
    encode_ack(e, v).unwrap();
}

// REQ: OA-REG-078
#[test]
fn every_quarantine_source_has_its_exact_tag() {
    let all = [
        (InputSource::FlightData, 1),
        (InputSource::Surveillance, 2),
        (InputSource::Adaptation, 3),
    ];
    assert_eq!(
        all.map(|(s, _)| source_slot(s))
            .into_iter()
            .collect::<BTreeSet<_>>(),
        (0..3).collect()
    );
    for (source, tag) in all {
        let value = ack(source, b"reg-bytes".to_vec(), "case-9");
        check(
            &value,
            &ack_bytes(tag, b"case-9", b"reg-bytes"),
            enc_ack,
            decode_ack,
        );
    }
    for bad in [0, 4] {
        let bytes = ack_bytes(bad, b"", b"");
        refuses(
            &bytes,
            decode_ack,
            CodecError::UnknownTag("quarantine source", bad),
        );
    }
}

// REQ: OA-REG-078
#[test]
fn quarantine_text_and_registry_bounds_are_exact() {
    let text_err = Err(CodecError::BadValue("text length"));
    let put = |value: QuarantineAck| encode_ack(&mut Enc::new(), &value);
    let at = "r".repeat(4096);
    let value = ack(InputSource::Adaptation, at.clone().into_bytes(), &at);
    check(
        &value,
        &ack_bytes(3, at.as_bytes(), at.as_bytes()),
        enc_ack,
        decode_ack,
    );
    assert_eq!(
        put(ack(InputSource::Adaptation, vec![], &"r".repeat(4097))),
        text_err
    );
    // Derivation: the registry's bound is the 64 KiB of its own parser, so 4,097 bytes, over a
    // text's bound, and 65,536 are kept, and 65,537 are refused.
    for len in [4097, 65_536] {
        let registry = vec![1u8; len];
        check(
            &ack(InputSource::Adaptation, registry.clone(), ""),
            &ack_bytes(3, b"", &registry),
            enc_ack,
            decode_ack,
        );
    }
    let registry_err = CodecError::BadValue("registry length");
    assert_eq!(
        put(ack(InputSource::Adaptation, vec![1; 65_537], "")),
        Err(registry_err.clone())
    );
    let head = B::default().u8(1).u16(1).u64(1).u64(1).u64(1);
    refuses(
        &head.u32(4097).done(),
        decode_ack,
        CodecError::BadValue("text length"),
    );
    let head = B::default().u8(1).u16(1).u64(1).u64(1).u64(1);
    refuses(&head.u32(4096).done(), decode_ack, CodecError::Truncated);
    let head = B::default().u8(1).u16(1).u64(1).u64(1).u64(1).u32(0);
    refuses(&head.u32(65_537).done(), decode_ack, registry_err);
    let head = B::default().u8(1).u16(1).u64(1).u64(1).u64(1).u32(0);
    refuses(&head.u32(65_536).done(), decode_ack, CodecError::Truncated);
}

// REQ: OA-REG-078
#[test]
fn the_evidence_texts_are_pinned() {
    // SHA-256 of the one byte "5", the Debug text of 5.
    assert_eq!(
        digest_text(&5u8),
        "ef2d127de37b942baad06145e54b0c619a1f22327b2ebbcfbec78f5564afe39d"
    );
    assert_ne!(digest_text(&5u8), digest_text(&6u8));
    let checkpoint = oa_audit_core::Checkpoint {
        count: 3,
        tail: seq(0),
    };
    assert_eq!(
        chain_text(&checkpoint),
        "chain=3:000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"
    );
    let mut side = InputSide::none();
    let event = NamLocalEvent::Tick;
    assert_eq!(
        apply_nam_local(&mut side, &event, 5).evidence,
        Evidence::Refused("no NAM peer was configured".into())
    );
    let config = session::default_config(Facility(*b"KZMP"), Facility(*b"CZWG"));
    assert_eq!(
        apply_nam_peer(&mut side, &config).evidence,
        Evidence::Done("nam peer configured".into())
    );
    let done = apply_nam_local(&mut side, &event, 5).evidence;
    // Anything but a done line shows itself in the failure.
    let digest = match &done {
        Evidence::Done(text) => text.strip_prefix("nam local ").unwrap(),
        other => &format!("{other:?}"),
    };
    assert_eq!(digest.len(), 64);
    assert!(digest.bytes().all(|c| c.is_ascii_hexdigit()));
}
