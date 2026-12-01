//! Tests of the rules the TFMS flight table applies to a row: the re-check of a link made by text,
//! a replaced time dropping its old type, a time ahead of the frame, a contradicted acid, what
//! the decoders were unsure of and a document lost whole. Every identifier and time is made up;
//! only the element structure follows `docs/TFMS_SURVEY.md`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use common::*;
use oa_feed::Kind;
use oa_replay::tfms::tcol;
use oa_replay::{
    doubt_total, errors_total, new_pipeline, process_frame, tfms_linked_by, tfms_slot_of, ErrKind,
    FeedKind, Pipeline, PipelineConfig, LINK_ACID, LINK_NONE, LINK_PLAN,
};
use oa_tfms::rows::flag;

const SVC: &str = "urn:us:gov:dot:faa:atm:tfm:tfmdataservice";
const FD: &str = "urn:us:gov:dot:faa:atm:tfm:flightdata";
const FCM: &str = "urn:us:gov:dot:faa:atm:tfm:flightdatacommonmessages";
const CORE: &str = "urn:us:gov:dot:faa:atm:tfm:tfmdatacoreelements";

/// 2030-01-02T00:00:00Z, Unix ms.
const D30: i64 = 1_893_542_400_000;
const MS_NS: i64 = 1_000_000;
/// Replay time (ns) of `h:m:s` on 2030-01-02.
fn at(h: i64, m: i64, s: i64) -> i64 {
    (D30 + ((h * 60 + m) * 60 + s) * 1000) * MS_NS
}
/// ISO text of `h:m:s` on 2030-01-02.
fn ts(h: i64, m: i64, s: i64) -> String {
    format!("2030-01-02T{h:02}:{m:02}:{s:02}Z")
}

fn wrap_flight(msgs: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="no"?><ds:tfmDataService xmlns:ds="{SVC}" xmlns="{SVC}" xmlns:fdm="{FD}" xmlns:nxce="{CORE}" xmlns:nxcm="{FCM}"><fltdOutput>{msgs}</fltdOutput></ds:tfmDataService>"#
    )
}

/// One departure message for flight reference `fref`, aircraft `acid`, from KTAA to KTBB, with an
/// optional 10-character `gufi`, sent at `src` and giving an estimated arrival `eta` and an actual
/// departure `etd`.
fn departure(
    fref: u32,
    acid: &str,
    gufi: Option<&str>,
    src: (i64, i64, i64),
    eta: (i64, i64, i64),
    etd: (i64, i64, i64),
) -> String {
    let g = gufi.map_or(String::new(), |g| format!("<nxce:gufi>{g}</nxce:gufi>"));
    let q = format!(
        r#"<nxcm:qualifiedAircraftId aircraftCategory="JET" userCategory="COMMERCIAL"><nxce:aircraftId>{acid}</nxce:aircraftId><nxce:computerId><nxce:facilityIdentifier>KZXX</nxce:facilityIdentifier><nxce:idNumber>123</nxce:idNumber></nxce:computerId>{g}<nxce:departurePoint><nxce:airport>KTAA</nxce:airport></nxce:departurePoint><nxce:arrivalPoint><nxce:airport>KTBB</nxce:airport></nxce:arrivalPoint></nxcm:qualifiedAircraftId>"#
    );
    format!(
        r#"<fdm:fltdMessage acid="{acid}" airline="TST" arrArpt="KTBB" cdmPart="false" depArpt="KTAA" fdTrigger="HCS_TRACK_MSG" flightRef="{fref}" major="TST" sensitivity="A" sourceFacility="KZXX" sourceTimeStamp="{}" msgType="departureInformation"><fdm:departureInformation><nxcm:flightAircraftSpecs equipmentQualifier="L">C172</nxcm:flightAircraftSpecs><nxcm:ncsmFlightTimeData><nxcm:eta etaType="ESTIMATED" timeValue="{}"/><nxcm:etd etdType="ACTUAL" timeValue="{}"/></nxcm:ncsmFlightTimeData>{q}<nxcm:timeOfArrival estimated="true">{}</nxcm:timeOfArrival><nxcm:timeOfDeparture estimated="false">{}</nxcm:timeOfDeparture></fdm:departureInformation></fdm:fltdMessage>"#,
        ts(src.0, src.1, src.2),
        ts(eta.0, eta.1, eta.2),
        ts(etd.0, etd.1, etd.2),
        ts(eta.0, eta.1, eta.2 + 30),
        ts(etd.0, etd.1, etd.2 + 30)
    )
}

fn pl() -> Pipeline {
    new_pipeline(PipelineConfig {
        checkpoint_ns: 86_400 * NS,
        ..PipelineConfig::default()
    })
    .unwrap()
}

fn feed(p: &mut Pipeline, f: FeedKind, t: i64, xml: &str) {
    process_frame(p, f, Kind::Message, t, xml.as_bytes());
}

fn err(p: &Pipeline, k: ErrKind) -> u64 {
    p.errors[k as usize]
}

/// An SFDPS flight with GUFI number `n`, flight-plan identifier `plan`, KTAA to KTBB.
fn sfdps_flight(p: &mut Pipeline, n: u32, call: &str, plan: &str, t: i64) {
    let m = sf(n, 1000).call(call).plan(plan).dep("KTAA").arr("KTBB");
    feed(p, FeedKind::Sfdps, t, &sf_doc(&[m]));
}

/// One `departure` message for flight reference `fref` sent at `src`, with the ETA at `eta` (hours,
/// minutes, seconds of the day).
fn dep(
    fref: u32,
    acid: &str,
    gufi: Option<&str>,
    src: (i64, i64, i64),
    eta: (i64, i64, i64),
) -> String {
    wrap_flight(&departure(fref, acid, gufi, src, eta, (2, 0, 0)))
}

/// `xml` without the first element that starts with `open` and ends at the next `/>`.
fn without(xml: &str, open: &str) -> String {
    let i = xml.find(open).unwrap();
    let j = i + xml[i..].find("/>").unwrap() + 2;
    format!("{}{}", &xml[..i], &xml[j..])
}

fn toa_flag(p: &Pipeline, s: usize) -> u16 {
    (p.tfms.flags[s] >> flag::TOA_EST) & 3
}

// REQ: OA-TFMS-031
#[test]
fn a_link_made_by_text_is_checked_again_when_the_flight_gets_an_identifier() {
    let mut p = pl();
    sfdps_flight(&mut p, 1, "TST1", "KA000001AB", at(3, 0, 0));
    sfdps_flight(&mut p, 2, "TST2", "KA000002AB", at(3, 0, 1));
    let send = |p: &mut Pipeline, fref, acid, gufi, s| {
        feed(
            p,
            FeedKind::Tfms,
            at(3, 1, s),
            &dep(fref, acid, gufi, (3, 1, s), (5, 0, 0)),
        );
    };
    let kind = |p: &Pipeline, fref| {
        let s = tfms_slot_of(&p.tfms, fref).unwrap();
        (p.tfms.link_kind[s], p.tfms.link[s])
    };
    // 7001 has no identifier and names flight 1 by acid and airports. Expected: a text link.
    send(&mut p, 7001, "TST1", None, 1);
    assert_eq!(kind(&p, 7001), (LINK_ACID, gufi(1)));
    // Its identifier then arrives and is flight 1's flight-plan identifier. Expected: the text
    // link becomes an identifier link; nothing disagrees.
    send(&mut p, 7001, "TST1", Some("KA000001AB"), 2);
    assert_eq!(kind(&p, 7001), (LINK_PLAN, gufi(1)));
    assert_eq!(p.tfms.stats.link_text_disagree, 0);
    // 7002 is text-linked to flight 2, then gets an identifier that names no flight while flight
    // 2 holds a different one. Expected: the link is dropped and counted; nothing replaces it.
    send(&mut p, 7002, "TST2", None, 3);
    assert_eq!(kind(&p, 7002).0, LINK_ACID);
    send(&mut p, 7002, "TST2", Some("KA000009ZZ"), 4);
    assert_eq!(kind(&p, 7002).0, LINK_NONE);
    assert_eq!(p.tfms.stats.link_text_disagree, 1);
    // 7003 is text-linked to flight 2, then gets flight 1's identifier. Expected: the link to
    // flight 2 is dropped and counted, and the identifier link to flight 1 is made.
    send(&mut p, 7003, "TST2", None, 5);
    assert_eq!(kind(&p, 7003), (LINK_ACID, gufi(2)));
    send(&mut p, 7003, "TST2", Some("KA000001AB"), 6);
    assert_eq!(kind(&p, 7003), (LINK_PLAN, gufi(1)));
    assert_eq!(p.tfms.stats.link_text_disagree, 2);
    // Counted apart: two identifier links and no text link now, and the report says so.
    assert_eq!(
        (
            tfms_linked_by(&p.tfms, LINK_PLAN),
            tfms_linked_by(&p.tfms, LINK_ACID)
        ),
        (2, 0)
    );
    let line = oa_replay::report::summary(&p, 0, 0);
    assert!(
        line.contains("tfms links by_identifier=2 by_text=0 text_link_disagree=2"),
        "{line}"
    );
}

// REQ: OA-TFMS-032
#[test]
fn a_time_a_row_replaces_takes_its_type_and_flag_or_none() {
    let mut p = pl();
    let first = dep(7001, "TST1", None, (3, 0, 0), (5, 0, 0));
    feed(&mut p, FeedKind::Tfms, at(3, 0, 0), &first);
    let s = tfms_slot_of(&p.tfms, 7001).unwrap();
    // The fixture's ETA is ESTIMATED (code 1), its ETD ACTUAL (code 2), its arrival time is
    // flagged as an estimate (TRUE, 2) and its departure time as not (FALSE, 1).
    assert_eq!((p.tfms.eta_type[s], p.tfms.etd_type[s]), (1, 2));
    assert_eq!(toa_flag(&p, s), flag::TRUE);
    // A later row with no ETA and no arrival time leaves the held values, and their types.
    let bare = without(&first, "<nxcm:eta ");
    let bare = bare.replace(&ts(3, 0, 0), &ts(3, 1, 0));
    let bare = {
        let i = bare.find("<nxcm:timeOfArrival").unwrap();
        let j =
            i + bare[i..].find("</nxcm:timeOfArrival>").unwrap() + "</nxcm:timeOfArrival>".len();
        format!("{}{}", &bare[..i], &bare[j..])
    };
    feed(&mut p, FeedKind::Tfms, at(3, 1, 0), &bare);
    assert_eq!(p.tfms.rows[s], 2);
    assert_eq!((p.tfms.eta_type[s], toa_flag(&p, s)), (1, flag::TRUE));
    // A later row that replaces the ETA and the arrival time and carries neither type nor flag.
    // Expected: the ETA type and the arrival flag are unknown (0), not the old ones; the ETD, which
    // the row replaces with its own type, takes that type.
    let plain = dep(7001, "TST1", None, (3, 2, 0), (6, 0, 0))
        .replace(" etaType=\"ESTIMATED\"", "")
        .replace(" estimated=\"true\"", "");
    feed(&mut p, FeedKind::Tfms, at(3, 2, 0), &plain);
    assert_eq!(p.tfms.times[s][tcol::ETA], D30 + 6 * 3_600_000);
    assert_eq!(p.tfms.eta_type[s], 0);
    assert_eq!(toa_flag(&p, s), flag::ABSENT);
    assert_eq!(p.tfms.etd_type[s], 2);
}

// REQ: OA-TFMS-033
#[test]
fn a_tfms_time_over_300_seconds_ahead_of_the_frame_is_refused_and_raises_nothing() {
    let now = at(3, 0, 0);
    // One frame at 03:00:00 in a pipeline of its own for each stamp. Expected: 03:05:00 (300 s
    // ahead) and 03:04:59 (299 s) apply; 03:05:01 (301 s) is refused and counted.
    let probe = |src: (i64, i64, i64)| {
        let mut p = pl();
        feed(
            &mut p,
            FeedKind::Tfms,
            now,
            &dep(7001, "TST1", None, src, (5, 0, 0)),
        );
        p
    };
    for (src, applied) in [((3, 5, 0), true), ((3, 4, 59), true), ((3, 5, 1), false)] {
        let p = probe(src);
        assert_eq!(tfms_slot_of(&p.tfms, 7001).is_some(), applied, "{src:?}");
        assert_eq!(
            p.tfms.stats.source_time_future,
            u64::from(!applied),
            "{src:?}"
        );
        assert_eq!(
            err(&p, ErrKind::SourceTimeFuture),
            u64::from(!applied),
            "{src:?}"
        );
        assert_eq!(
            p.rows_applied[FeedKind::Tfms as usize],
            u64::from(applied),
            "{src:?}"
        );
    }
    // A refused row raises no held newest time. Flight 7010 is held at 03:00:00; a row 404 s ahead
    // is refused; a row stamped 03:00:10 then applies and is not out of order, and the held
    // newest time is that of the row that applied.
    let mut q = pl();
    feed(
        &mut q,
        FeedKind::Tfms,
        now,
        &dep(7010, "TST1", None, (3, 0, 0), (5, 0, 0)),
    );
    feed(
        &mut q,
        FeedKind::Tfms,
        now,
        &dep(7010, "TST1", None, (3, 6, 44), (5, 0, 0)),
    );
    feed(
        &mut q,
        FeedKind::Tfms,
        now,
        &dep(7010, "TST1", None, (3, 0, 10), (6, 0, 0)),
    );
    let s = tfms_slot_of(&q.tfms, 7010).unwrap();
    assert_eq!(
        (q.tfms.stats.source_time_future, q.tfms.stats.out_of_order),
        (1, 0)
    );
    assert_eq!(q.tfms.last_src_ms[s], D30 + 3 * 3_600_000 + 10_000);
    assert_eq!(q.tfms.times[s][tcol::ETA], D30 + 6 * 3_600_000);
}

// REQ: OA-RPL-041
#[test]
fn a_tfms_row_that_contradicts_the_acid_is_refused_and_identity_alone_is_not() {
    let mut p = pl();
    feed(
        &mut p,
        FeedKind::Tfms,
        at(3, 0, 0),
        &dep(7001, "TST1", Some("KA000001AB"), (3, 0, 0), (5, 0, 0)),
    );
    let s = tfms_slot_of(&p.tfms, 7001).unwrap();
    let held = (
        p.tfms.times[s][tcol::ETA],
        p.tfms.rows[s],
        p.tfms.last_src_ms[s],
    );
    // Another acid on the same flight reference, with new times. Expected: refused whole, one
    // conflict and one refusal counted, nothing held changes.
    feed(
        &mut p,
        FeedKind::Tfms,
        at(3, 1, 0),
        &dep(7001, "TST9", Some("KA000001AB"), (3, 1, 0), (7, 0, 0)),
    );
    assert_eq!(
        (p.tfms.stats.conflict_refused, p.tfms.stats.conflicts),
        (1, 1)
    );
    assert_eq!(err(&p, ErrKind::ConflictRefused), 1);
    assert_eq!(
        (
            p.tfms.times[s][tcol::ETA],
            p.tfms.rows[s],
            p.tfms.last_src_ms[s]
        ),
        held
    );
    assert_eq!(&p.tfms.acid[s][..5], b"TST1\0");
    // A row of identity alone (no times, status or fixes) with the other acid is applied as
    // before: the conflict is counted, the held acid is kept.
    let mut bare = dep(7001, "TST9", Some("KA000001AB"), (3, 2, 0), (7, 0, 0));
    for open in ["<nxcm:eta ", "<nxcm:etd "] {
        bare = without(&bare, open);
    }
    for tag in ["timeOfArrival", "timeOfDeparture"] {
        let i = bare.find(&format!("<nxcm:{tag}")).unwrap();
        let end = format!("</nxcm:{tag}>");
        let j = i + bare[i..].find(&end).unwrap() + end.len();
        bare = format!("{}{}", &bare[..i], &bare[j..]);
    }
    feed(&mut p, FeedKind::Tfms, at(3, 2, 0), &bare);
    assert_eq!(
        (p.tfms.stats.conflict_refused, p.tfms.stats.conflicts),
        (1, 2)
    );
    assert_eq!(p.tfms.rows[s], held.1 + 1);
    assert_eq!(&p.tfms.acid[s][..5], b"TST1\0");
}

// REQ: OA-TFMS-034
#[test]
fn what_the_decoders_were_unsure_of_is_counted_and_published() {
    let mut p = pl();
    // A TBFM message with a freeze word outside YES and NO, an element the decoder does not
    // know, and a free-text element it knows and does not store. Expected: one of each counted.
    let ms = 1000;
    let a = tb(ms, Some("KA000001AB"), "T00001")
        .sch("MFXA1", "MAYBE")
        .raw("<flt><aid>TST123</aid><a10>FREE TEXT</a10></flt>")
        .raw("<newsection/>");
    feed(
        &mut p,
        FeedKind::Tbfm,
        (DAY + ms) * 1_000_000,
        &tb_doc(ms, "ZTT", &[a]),
    );
    assert_eq!(err(&p, ErrKind::TbfmUnknownWord), 1);
    assert_eq!(err(&p, ErrKind::TbfmUnknownPath), 1);
    assert_eq!(err(&p, ErrKind::TbfmIgnoredPath), 1);
    // None of it is a refusal or a loss, and the totals say what the decoder doubted.
    assert_eq!(doubt_total(&p.errors), 3);
    assert_eq!(errors_total(&p.errors), 3);
    let line = oa_replay::report::summary(&p, 0, 0);
    for want in [
        "tbfm-unknown-word=1",
        "tbfm-unknown-path=1",
        "tbfm-ignored-path=1",
    ] {
        assert!(line.contains(want), "{want}: {line}");
    }
    // A TFMS message with an element the decoder does not know (in a pipeline of its own: the
    // clock does not follow a feed from 2026 to 2030). Its departure message also holds elements
    // the decoder knows and does not store; both are counted.
    let mut q = pl();
    let x = dep(7001, "TST1", None, (3, 0, 0), (5, 0, 0))
        .replace("<nxcm:eta ", "<nxcm:newThing/><nxcm:eta ");
    feed(&mut q, FeedKind::Tfms, at(3, 0, 0), &x);
    assert_eq!(err(&q, ErrKind::TfmsUnknownPath), 1);
    assert!(err(&q, ErrKind::TfmsIgnoredPath) >= 1);
    assert_eq!(errors_total(&q.errors), doubt_total(&q.errors));
    let line = oa_replay::report::summary(&q, 0, 0);
    assert!(line.contains("tfms-unknown-path=1"), "{line}");
}

// REQ: OA-RPL-047
#[test]
fn a_tfms_document_refused_for_a_full_text_table_counts_every_message_it_took() {
    let mut p = pl();
    // Three messages with 100,000 bytes of route text each: 300,000 bytes, over the 262,144-byte
    // text table. Expected: the document is refused whole, and three messages are counted lost
    // (not one document); nothing of it is applied.
    let big = "A".repeat(100_000);
    // A flight plan amendment is a message that may carry route text.
    let msg = |fref: u32, text: &str| {
        let d = departure(fref, "TST1", None, (3, 0, 0), (5, 0, 0), (2, 0, 0));
        let q0 = d.find("<nxcm:qualifiedAircraftId").unwrap();
        let q1 =
            d.find("</nxcm:qualifiedAircraftId>").unwrap() + "</nxcm:qualifiedAircraftId>".len();
        let head = &d[..d.find("<fdm:departureInformation>").unwrap()];
        format!(
            "{}<fdm:flightPlanAmendmentInformation><nxcm:ncsmRouteData><nxcm:routeOfFlight>{text}</nxcm:routeOfFlight></nxcm:ncsmRouteData>{}</fdm:flightPlanAmendmentInformation></fdm:fltdMessage>",
            head.replace("departureInformation", "flightPlanAmendmentInformation"),
            &d[q0..q1]
        )
    };
    let doc = wrap_flight(&[msg(7001, &big), msg(7002, &big), msg(7003, &big)].concat());
    feed(&mut p, FeedKind::Tfms, at(3, 0, 0), &doc);
    assert_eq!(err(&p, ErrKind::TfmsCapacity), 3);
    assert_eq!(p.tfms.slots.live, 0);
    assert_eq!(p.rows_applied[FeedKind::Tfms as usize], 0);
    // A document of one message refused the same way counts one.
    let one = wrap_flight(&msg(7001, &"A".repeat(300_000)));
    feed(&mut p, FeedKind::Tfms, at(3, 0, 5), &one);
    assert_eq!(err(&p, ErrKind::TfmsCapacity), 4);
}
