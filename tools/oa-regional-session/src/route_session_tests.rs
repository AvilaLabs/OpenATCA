//! The route conformance through the real session: normalized rows go into the runtime, the flight
//! plan and its route amendments reach the real route store, and the alert is read from the text
//! the scope draws (OA-FLT-062, OA-DSP-126). No observed track, route source or store is made by
//! hand.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::entry_audit::Stamp;
use crate::input::NormalizedEvent;
use crate::input_log::{apply_with, InputSide, LogInput, LogReader, LoggedSession};
use crate::route_conform::RouteConformSetup;
use crate::runtime::{
    regional_adaptation_sha256, regional_enable_route_conform, regional_new, regional_step,
    regional_text_rows_for_test, RegionalRuntime,
};
use crate::surveillance::SurveillanceConfig;
use crate::ReceiptBatch;
use oa_airspace::core::model;
use oa_display::core::safety::{FeedState, FeedStatus};

const SECOND: i64 = 1_000_000_000;
/// The filed route of every flight: FIXA to FIXB, along 41.0 N from 87.0 W to 85.0 W.
const ROUTE_A: &str = "FIX:FIXA:K1:1:- DCT:FIXB:K1:1:-";
/// Passes through FIXC, 41.5 N 86.0 W, where the first aircraft stands.
const ROUTE_THROUGH_C: &str = "FIX:FIXA:K1:1:- DCT:FIXC:K1:1:- DCT:FIXB:K1:1:-";
/// The same line as [`ROUTE_A`], filed the other way round: a new route, no nearer the aircraft.
const ROUTE_A_REVERSED: &str = "FIX:FIXB:K1:1:- DCT:FIXA:K1:1:-";
/// The 1 NM limit in millimetres.
const LIMIT_MM: u32 = 1_852_000;
/// The library's largest limit, 100 km, over the 55.6 km the first aircraft is off its route.
const WIDE_MM: u32 = 100_000_000;

fn setup() -> RouteConformSetup {
    RouteConformSetup {
        limit_mm: LIMIT_MM,
        raise_after: 2,
        clear_after: 2,
        gap_s: 600,
        work_cap: 100,
    }
}

/// The synthetic adaptation with a third fix, FIXC, 41.5 N 86.0 W.
fn model_with_fixc() -> model::Model {
    let mut model = crate::cli::synthetic_model().unwrap();
    let intern = |model: &mut model::Model, text: &str| {
        let raw = model.strings.offsets.len() - 1;
        let index = model::StrIx::new(u32::try_from(raw).unwrap());
        model.strings.text.push_str(text);
        model
            .strings
            .offsets
            .push(u32::try_from(model.strings.text.len()).unwrap());
        index
    };
    let ident = intern(&mut model, "FIXC");
    let region = intern(&mut model, "K1");
    model.points.kind.push(model::point_kind::FIX);
    model.points.lat.push(415_000_000);
    model.points.lon.push(-860_000_000);
    model.points.elev_ft.push(model::ELEV_NONE);
    model.points.ident.push(ident);
    model.points.alt_ident.push(model::StrIx::NONE);
    model.points.region.push(region);
    model.points.scope.push(model::StrIx::NONE);
    model.points.name.push(model::StrIx::NONE);
    for (column, value) in [
        (0, false),
        (1, false),
        (2, true),
        (3, false),
        (4, false),
        (5, false),
        (6, false),
    ] {
        let target = match column {
            0 => &mut model.points.src_nasr,
            1 => &mut model.points.src_cifp,
            2 => &mut model.points.in_area,
            3 => &mut model.points.cls_b,
            4 => &mut model.points.cls_c,
            5 => &mut model.points.cls_d,
            _ => &mut model.points.cls_e,
        };
        model::bit_push(target, value);
    }
    model
}

fn runtime() -> RegionalRuntime {
    let model = model_with_fixc();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    let config = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 180.0,
    };
    regional_new(model, oa_sha256::sha256(&bytes), *b"ZAU1", config).unwrap()
}

/// Numbers the rows of one run, so every row's sequence is its own.
struct Rows(u64);

impl Rows {
    fn row(
        &mut self,
        t: i64,
        source: &str,
        flight: u128,
        address: u32,
        body: &str,
    ) -> NormalizedEvent {
        self.0 += 1;
        crate::test_texts::parse(&format!(
            "v1\t{t}\t{t}\t{}\t{source}\t{flight:032X}\t{address:06X}\tZAU1\t{body}",
            self.0
        ))
        .expect("valid synthetic row")
    }

    fn position(
        &mut self,
        t: i64,
        flight: u128,
        address: u32,
        lat: i32,
        lon: i32,
    ) -> NormalizedEvent {
        self.row(
            t,
            "SURVEILLANCE",
            flight,
            address,
            &format!("POS\t{lat}\t{lon}\t10000\t0\t0\t0\tCALLSIGN\tABC10{flight}"),
        )
    }

    /// The five flight-data rows that make a flight with a plan, an address, a callsign, an
    /// assigned altitude and an owner.
    fn flight(&mut self, t: i64, flight: u128, address: u32) -> Vec<NormalizedEvent> {
        let plan = format!("PLAN0000000{flight}");
        let mut out = Vec::new();
        for body in [
            format!("FLIGHT\tPLAN\t{plan}\t2"),
            "FLIGHT\tADDRESS".into(),
            format!("FLIGHT\tIDENTITY_PARTIAL\tABC10{flight}\t-\t-"),
            "FLIGHT\tASSIGNED\t12000".into(),
            "FLIGHT\tOWNER\tSECTOR1".into(),
        ] {
            out.push(self.row(t, "FLIGHT", flight, address, &body));
        }
        out
    }

    /// A filed route, or an amendment when the flight already has one.
    fn filed(&mut self, t: i64, flight: u128, address: u32, route: &str) -> NormalizedEvent {
        let plan = format!("PLAN0000000{flight}");
        self.row(
            t,
            "ROUTE",
            flight,
            address,
            &format!("FILED_ROUTE\t{plan}\tFIXB\t{route}"),
        )
    }
}

const ONE: (u128, u32) = (1, 0xabc101);
const TWO: (u128, u32) = (2, 0xabc102);
/// Flight 1 stands at FIXC, 30 NM north of its filed route; flight 2 stands on that route.
const ONE_AT: (i32, i32) = (415_000_000, -860_000_000);
const TWO_AT: (i32, i32) = (410_000_000, -860_000_000);

fn batch(second: i64, mut events: Vec<NormalizedEvent>) -> ReceiptBatch {
    ReceiptBatch {
        route_text: crate::test_texts::compact(&mut events),
        receipt_ns: second * SECOND,
        source_clock_regressions: 0,
        events,
    }
}

/// What the scope says of the route conformance on one cutoff: every text row that has the word `RTE` or
/// `ROUTE CHECK` in it, in drawing order (the data block tag and the status strip lines).
fn route_rows(rows: &[String]) -> Vec<String> {
    rows.iter()
        .filter(|row| row.split(' ').any(|word| word == "RTE") || row.contains("ROUTE CHECK"))
        .cloned()
        .collect()
}

/// The amendments of a run: (second, flight, route text) filed on their cutoff.
type Amendments<'a> = &'a [(i64, (u128, u32), &'a str)];

/// The rows of one cutoff. Both flights are filed on [`ROUTE_A`] at second 1 and both stand
/// still. Surveillance rows come first, then flight data, then route rows: the order the session
/// takes a cutoff.
fn cutoff_events(rows: &mut Rows, second: i64, amendments: Amendments<'_>) -> Vec<NormalizedEvent> {
    let t = second * SECOND;
    let mut events = vec![
        rows.position(t, ONE.0, ONE.1, ONE_AT.0, ONE_AT.1),
        rows.position(t, TWO.0, TWO.1, TWO_AT.0, TWO_AT.1),
    ];
    if second == 1 {
        events.extend(rows.flight(t, ONE.0, ONE.1));
        events.extend(rows.flight(t, TWO.0, TWO.1));
        events.push(rows.filed(t, ONE.0, ONE.1, ROUTE_A));
        events.push(rows.filed(t, TWO.0, TWO.1, ROUTE_A));
    }
    for &(at, (flight, address), route) in amendments {
        if at == second {
            events.push(rows.filed(t, flight, address, route));
        }
    }
    events
}

/// What one cutoff showed: the route rows, every text row, the frame digest and the items set
/// aside.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Cutoff {
    rows: Vec<String>,
    all: Vec<String>,
    digest: [u8; 32],
    set_aside: usize,
    feeds: Vec<FeedStatus>,
}

/// One run through the runtime's own step, `seconds` cutoffs, with the route conformance on or
/// off.
fn run(amendments: Amendments<'_>, seconds: i64, on: bool) -> Vec<Cutoff> {
    let mut runtime = runtime();
    if on {
        regional_enable_route_conform(&mut runtime, setup()).unwrap();
    }
    let mut rows = Rows(0);
    let mut out = Vec::new();
    for second in 1..=seconds {
        let events = cutoff_events(&mut rows, second, amendments);
        let frame = regional_step(&mut runtime, &batch(second, events)).unwrap();
        out.push(Cutoff {
            rows: route_rows(&regional_text_rows_for_test(&runtime)),
            all: regional_text_rows_for_test(&runtime),
            digest: frame.surveillance.frame_sha256,
            set_aside: frame.quarantine.records.len(),
            feeds: frame.surveillance.feeds.clone(),
        });
    }
    out
}

/// The data block tag and the strip line of an aircraft with the alert raised.
fn raised() -> Vec<String> {
    vec!["RTE".to_owned(), "RTE ABC101".to_owned()]
}

fn ended() -> Vec<String> {
    vec!["RTE ENDED ABC101 ROUTE CHANGED".to_owned()]
}

fn same_rows(run: &[Cutoff], from: usize, to: usize, rows: &[String]) {
    for (second, cutoff) in run.iter().enumerate().take(to).skip(from - 1) {
        assert_eq!(cutoff.rows, rows, "cutoff {}", second + 1);
    }
}

// An aircraft 30 NM off its filed route has the alert from cutoff 3 (the first cutoff the track is
// confirmed and judged twice) and, with no amendment, keeps it to the end. Without the setting
// there is no route row at all.
// REQ: OA-FLT-062, OA-DSP-126
#[test]
fn a_judged_deviation_is_raised_through_the_real_store_and_stays_without_an_amendment() {
    let control = run(&[], 14, true);
    same_rows(&control, 1, 2, &[]);
    same_rows(&control, 3, 14, &raised());
    assert!(control.iter().all(|c| c.set_aside == 0));
    let off = run(&[], 14, false);
    same_rows(&off, 1, 14, &[]);
    assert_ne!(off[2].digest, control[2].digest, "the alert is drawn");
    assert_eq!(off[1].digest, control[1].digest);
}

// An amendment whose route passes through the aircraft ends the alert on the cutoff it arrives
// on, whichever cutoff that is; RTE ENDED ... ROUTE CHANGED is the only route row on that cutoff
// and none follows. The flight is then judged anew and is on its route.
// REQ: OA-FLT-062, OA-DSP-126
#[test]
fn an_amendment_through_the_aircraft_ends_the_alert_on_its_cutoff_and_says_so_once() {
    let control = run(&[], 14, true);
    for at in [4_i64, 8, 13] {
        let got = run(&[(at, ONE, ROUTE_THROUGH_C)], 14, true);
        let at = usize::try_from(at).unwrap();
        same_rows(&got, 1, 2, &[]);
        same_rows(&got, 3, at - 1, &raised());
        assert_eq!(
            got[at - 1].rows,
            ended(),
            "the cutoff of the amendment, {at}"
        );
        same_rows(&got, at + 1, 14, &[]);
        assert!(got.iter().all(|c| c.set_aside == 0));
        // Before the amendment the frames are the control's, byte for byte.
        for second in 0..at - 1 {
            assert_eq!(got[second], control[second], "cutoff {}", second + 1);
        }
    }
    // The amendment on cutoff 3, the cutoff the alert is first raised on: nothing is raised
    // after, and the line is shown on that cutoff or never.
    let early = run(&[(3, ONE, ROUTE_THROUGH_C)], 6, true);
    same_rows(&early, 4, 6, &[]);
}

// An amendment whose route is another text on the same line, no nearer the aircraft, ends the
// old alert with its line, on that cutoff, and the count starts over on the new route: the alert
// is raised again on the next cutoff. At no cutoff does an aircraft off its route show neither
// the alert nor the line that ended it.
// REQ: OA-FLT-062, OA-DSP-126
#[test]
fn an_amendment_that_still_misses_the_aircraft_ends_the_alert_with_its_line_and_raises_it_again() {
    let got = run(&[(8, ONE, ROUTE_A_REVERSED)], 14, true);
    same_rows(&got, 3, 7, &raised());
    assert_eq!(got[7].rows, ended());
    same_rows(&got, 9, 14, &raised());
    assert!(got.iter().all(|c| c.set_aside == 0));
    for (second, cutoff) in got.iter().enumerate().skip(2) {
        assert!(
            !cutoff.rows.is_empty(),
            "cutoff {} is not silent",
            second + 1
        );
    }
}

// An amendment that is refused (not a route) fences the flight's route: the flight is not judged
// against a doubtful route, so the alert is neither ended nor raised again, the refusal is shown
// on its cutoff beside it, and from the next cutoff the frames are the control's.
// REQ: OA-FLT-062
#[test]
fn a_refused_amendment_leaves_the_alert_standing_and_says_why() {
    let control = run(&[], 14, true);
    let got = run(&[(8, ONE, "THIS IS NOT A ROUTE")], 14, true);
    same_rows(&got, 3, 7, &raised());
    assert_eq!(
        got[7].rows,
        ["RTE", "RTE ABC101 | REFUSED PLAN00000001 ROUTE REFUSED"]
    );
    assert_eq!(got[7].set_aside, 1);
    same_rows(&got, 9, 14, &raised());
    for second in 8..14 {
        assert_eq!(got[second], control[second], "cutoff {}", second + 1);
    }
    assert!(got[8..].iter().all(|c| c.set_aside == 0));
}

// An amendment for the other flight changes nothing of this flight's alert: every cutoff shows
// the same route rows and the same scope text. The one difference is a true state that ends: the
// amendment is a message on the ROUTE feed (a feed is per source, not per flight), so the ROUTE
// feed, lost since cutoff 1 in the control, is live on cutoffs 8 and 9 and slow (2 s, the
// slow threshold, surveillance.rs feed state) on 10. A live feed has no state line, so the
// banner has one line fewer and its overflow row reads +4 instead of +5 on exactly those two
// cutoffs. The ROUTE line is among the lines hidden in that row (the banner shows the first
// lines that fit), so the row is the only place the difference shows.
// REQ: OA-FLT-062, OA-DSP-126
#[test]
fn an_amendment_for_another_flight_changes_nothing_of_this_flights_alert() {
    let control = run(&[], 14, true);
    let got = run(&[(8, TWO, ROUTE_A_REVERSED)], 14, true);
    let more = |rows: &[String]| -> Vec<String> {
        rows.iter()
            .filter(|row| row.ends_with("MORE STATES NOT SHOWN - REPORT TO TECHNICIAN"))
            .cloned()
            .collect()
    };
    let route_feed = |cutoff: &Cutoff| {
        let feed = cutoff
            .feeds
            .iter()
            .find(|f| f.name[..5] == *b"ROUTE")
            .unwrap();
        feed.state
    };
    for second in 0..14 {
        let (a, c) = (&got[second], &control[second]);
        let cutoff = second + 1;
        assert_eq!(a.rows, c.rows, "cutoff {cutoff}");
        assert_eq!(a.set_aside, 0);
        let others = |run: &Cutoff| {
            run.feeds
                .iter()
                .filter(|f| f.name[..5] != *b"ROUTE")
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(others(a), others(c), "cutoff {cutoff}");
        let (feed_a, feed_c) = (route_feed(a), route_feed(c));
        match cutoff {
            8 | 9 => {
                assert_eq!(feed_a, FeedState::Live, "cutoff {cutoff}");
                assert_eq!(
                    more(&c.all),
                    ["+5 MORE STATES NOT SHOWN - REPORT TO TECHNICIAN"],
                    "cutoff {cutoff}"
                );
                assert_eq!(
                    more(&a.all),
                    ["+4 MORE STATES NOT SHOWN - REPORT TO TECHNICIAN"],
                    "cutoff {cutoff}"
                );
                // Everything else on the scope is the same text.
                let swapped: Vec<String> = c
                    .all
                    .iter()
                    .map(|row| {
                        if row.ends_with("MORE STATES NOT SHOWN - REPORT TO TECHNICIAN") {
                            "+4 MORE STATES NOT SHOWN - REPORT TO TECHNICIAN".to_owned()
                        } else {
                            row.clone()
                        }
                    })
                    .collect();
                assert_eq!(a.all, swapped, "cutoff {cutoff}");
            }
            10 => {
                assert_eq!(feed_a, FeedState::Slow { age_ms: 2000 });
                assert_eq!(a.all, c.all, "cutoff {cutoff}");
            }
            _ => assert_eq!(a.all, c.all, "cutoff {cutoff}"),
        }
        if cutoff < 8 {
            assert_eq!(feed_a, feed_c, "cutoff {cutoff}");
        }
    }
    // From cutoff 11 the ROUTE feed is slow or lost on its age in both runs: slow until 5 s.
    assert_eq!(route_feed(&got[10]), FeedState::Slow { age_ms: 3000 });
    assert_eq!(route_feed(&got[12]), FeedState::Lost { age_ms: 5000 });
    assert_eq!(route_feed(&control[12]), FeedState::Lost { age_ms: 12000 });
}

/// One logged run: record 0 turns the route conformance on with `limit_mm`, then one cutoff for
/// each of `seconds`, with the amendment through the aircraft on cutoff 8. Returns the log's
/// bytes, each record's evidence line, and the route rows after each record.
fn logged_run(limit_mm: u32, seconds: i64) -> (Vec<u8>, Vec<String>, Vec<Vec<String>>) {
    let mut session = LoggedSession::new(runtime(), Vec::new(), 1_000, 64 << 20).unwrap();
    let mut rows = Rows(0);
    let mut lines = Vec::new();
    let mut shown = Vec::new();
    let mut inputs = vec![LogInput::EnableRouteConform(RouteConformSetup {
        limit_mm,
        ..setup()
    })];
    for second in 1..=seconds {
        let events = cutoff_events(&mut rows, second, &[(8, ONE, ROUTE_THROUGH_C)]);
        inputs.push(LogInput::Step {
            batch: batch(second, events),
            stamp: Stamp {
                wall_ms: 1_700_000_000_000 + second * 1_000,
                monotonic_ns: u64::try_from(second * SECOND).unwrap(),
            },
        });
    }
    for input in &inputs {
        let applied = session.apply(input).expect("the log takes the input");
        lines.push(applied.evidence.line());
        shown.push(route_rows(&regional_text_rows_for_test(&session.runtime)));
    }
    (session.into_log().into_inner(), lines, shown)
}

/// The log replayed into `runtime`, record by record: each record's evidence line and the route
/// rows after it.
fn replayed(mut runtime: RegionalRuntime, bytes: &[u8]) -> (Vec<String>, Vec<Vec<String>>) {
    let adaptation = regional_adaptation_sha256(&runtime);
    let mut reader = LogReader::new(bytes, &adaptation).unwrap();
    let mut side = InputSide::none();
    let (mut lines, mut shown) = (Vec::new(), Vec::new());
    while let Some((_, input)) = reader.next_record().unwrap() {
        lines.push(apply_with(&mut runtime, &mut side, &input).evidence.line());
        shown.push(route_rows(&regional_text_rows_for_test(&runtime)));
    }
    (lines, shown)
}

// A logged run in which the deviation is judged and alerted, and then ended by an amendment, is
// rebuilt from its log alone: every record gives the live evidence line (frame, pixel, state and
// alert digests) and the replayed scope shows the alert on the same cutoffs and the same ended
// line on its cutoff. The record that turns the feature on is the first of the log.
// REQ: OA-FLT-062, OA-REG-077
#[test]
fn a_logged_judged_deviation_replays_with_the_same_evidence_and_the_alert_on_the_same_cutoffs() {
    let (bytes, live_lines, live_rows) = logged_run(LIMIT_MM, 12);
    assert_eq!(live_lines[0], "done\troute conformance on");
    // Record n is cutoff n: the alert from cutoff 3 to 7, ended on 8, nothing after.
    let want = |record: usize| match record {
        0 | 1 | 2 | 9..=12 => Vec::new(),
        3..=7 => raised(),
        _ => ended(),
    };
    assert_eq!(live_rows.len(), 13);
    for (record, shown) in live_rows.iter().enumerate() {
        assert_eq!(shown, &want(record), "record {record}");
    }
    let (lines, rows) = replayed(runtime(), &bytes);
    assert_eq!(lines, live_lines);
    assert_eq!(rows, live_rows);
}

// A replay does not take the route settings from its caller: the log holds them. A runtime that
// already has the feature on with a different limit refuses the log's record by name, and the
// first frame where the judgement matters differs. A run with another limit written to its own
// log differs from the first at the frame the alert is raised on, and at no earlier record.
// REQ: OA-FLT-062, OA-REG-077
#[test]
fn a_replay_with_another_route_setting_is_refused_by_name_and_a_run_with_another_limit_differs() {
    let (bytes, live_lines, live_rows) = logged_run(LIMIT_MM, 12);
    // A caller that has turned it on first, with the widest limit, under which the aircraft is on route.
    let mut other = runtime();
    regional_enable_route_conform(
        &mut other,
        RouteConformSetup {
            limit_mm: WIDE_MM,
            ..setup()
        },
    )
    .unwrap();
    let (lines, rows) = replayed(other, &bytes);
    assert_eq!(lines[0], "refused\troute conformance is already on");
    assert_ne!(lines[0], live_lines[0]);
    assert_eq!(lines[1..3], live_lines[1..3]);
    assert_ne!(lines[3], live_lines[3], "cutoff 3 carries the alert");
    assert!(
        rows.iter().all(Vec::is_empty),
        "no alert under the widest limit"
    );
    assert_ne!(rows, live_rows);
    // The same rows run live with the widest limit: its log's first record gives the same
    // evidence line (the setting is not in it), the frames agree until the alert and differ there.
    let (_, wide_lines, wide_rows) = logged_run(WIDE_MM, 12);
    assert_eq!(wide_lines[0], live_lines[0]);
    assert_eq!(wide_lines[1..3], live_lines[1..3]);
    let first = (0..live_lines.len()).find(|&n| wide_lines[n] != live_lines[n]);
    assert_eq!(first, Some(3));
    assert!(wide_rows.iter().all(Vec::is_empty));
}
