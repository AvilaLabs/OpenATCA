//! Meter rows through a whole session. Made-up streams only.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use super::rest_state_encode;
use crate::input::{parse_event_line, NormalizedEvent};
use crate::meter::{held, meter_decode, meter_encode, MeterTable};
use crate::runtime::regional_step;
use crate::runtime::transaction_tests::alert_control_tests::chained;
use crate::session::ReceiptBatch;
use oa_display_interface as dif;
use oa_field_codec::{Dec, Enc};

const S: i64 = 1_000_000_000;

const HEAD: &str = "FLIGHT\t00000000000000000000000000000007\t000000\tZAU1";

fn event(second: i64, sequence: u64, rest: &str) -> NormalizedEvent {
    let at = second * S;
    let line = format!("v1\t{at}\t{at}\t{sequence}\t{rest}");
    parse_event_line(&line).expect("row")
}

fn meter_line(sta: &str, eta: &str, frozen: &str) -> String {
    let none = "0".repeat(32);
    format!(
        "FLIGHT\t{none}\t000000\tZAU1\tMETER\tZAU\tSET\tPLAN00000007\tAAA7\tORD\tDEN\tFIXAA\t\
         FIXAA\t{sta}\t{eta}\t{frozen}"
    )
}

fn step(runtime: &mut crate::runtime::RegionalRuntime, second: i64, events: Vec<NormalizedEvent>) {
    let batch = ReceiptBatch {
        receipt_ns: second * S,
        source_clock_regressions: 0,
        events,
        route_text: Default::default(),
    };
    regional_step(runtime, &batch).expect("cutoff");
}

// Derivation: the rows go in as lines of the normalized input, beside the flight's own rows, and
// come out in the frame. A row of the same cutoff as the plan finds it. The log's bytes give the
// same event, and the state taken and read by a new session, as a restart and a standby do, gives
// the same table.
// REQ: OA-REG-162
#[test]
fn a_meter_row_reaches_the_frame_the_log_and_the_state() {
    let mut f = chained();
    let plan = event(100, 1, &format!("{HEAD}\tFLIGHT\tPLAN\tPLAN00000007\t2"));
    let identity = event(
        100,
        2,
        &format!("{HEAD}\tFLIGHT\tIDENTITY\tAAA7\tKORD\tKDEN"),
    );
    let meter = event(100, 3, &meter_line("5000", "4940", "YES"));
    step(&mut f.runtime, 100, vec![plan, identity, meter]);
    let (held, counts) = held(&f.runtime.meter);
    assert_eq!((held.len(), counts.applied), (1, 1));
    assert_eq!(held[0].key.gufi, 7);
    let frame = f.runtime.presentation_frame().expect("a frame");
    let record = frame
        .overlays
        .iter()
        .find(|o| o.kind == dif::OVERLAY_METER_TIME)
        .expect("a meter record");
    assert_eq!((record.a, record.b), (5_000, 60));
    assert_eq!(
        record.state,
        dif::METER_FROZEN | dif::METER_POINT_IS_METER_FIX
    );

    let mut enc = Enc::new();
    let texts = Default::default();
    crate::input_log_codec::encode_event(&mut enc, &meter, &texts).expect("encoded");
    let mut dec = Dec::new(&enc.bytes);
    let mut read_texts = Default::default();
    let read = crate::input_log_codec::decode_event(&mut dec, &mut read_texts).expect("read");
    assert_eq!(read, meter);

    let mut written = Enc::new();
    meter_encode(&f.runtime.meter, &mut written);
    let mut fresh = MeterTable::default();
    let mut dec = Dec::new(&written.bytes);
    meter_decode(&mut fresh, 64, &mut dec).expect("read");
    let mut again = Enc::new();
    meter_encode(&fresh, &mut again);
    assert_eq!(again.bytes, written.bytes);
}

// Derivation: a row for a flight the session does not hold changes nothing but its count. The
// surveillance keeps what it heard of the flight feed as it was: its bytes are those of a session
// given no row, where a flight row in the meter row's place would move them.
// REQ: OA-REG-159
#[test]
fn a_meter_row_alone_is_counted_and_is_no_word_of_the_flight_feed() {
    let heard = |events| {
        let mut f = chained();
        step(&mut f.runtime, 100, events);
        let mut enc = Enc::new();
        rest_state_encode(&f.runtime.surveillance, &mut enc).expect("encoded");
        (held(&f.runtime.meter).1.unmatched, enc.bytes)
    };
    let (unmatched, with) = heard(vec![event(100, 1, &meter_line("5000", "-", "-"))]);
    let (_, without) = heard(Vec::new());
    assert_eq!(unmatched, 1);
    assert_eq!(with, without);
}

// Derivation: a flight that is cancelled in a cutoff with no meter row leaves the list in that
// cutoff: a list with a flight that is over is wrong, however quiet the publication.
// REQ: OA-REG-160
#[test]
fn a_flight_that_is_over_leaves_the_list_with_no_meter_row() {
    let mut f = chained();
    let plan = event(100, 1, &format!("{HEAD}\tFLIGHT\tPLAN\tPLAN00000007\t2"));
    let identity = event(
        100,
        2,
        &format!("{HEAD}\tFLIGHT\tIDENTITY\tAAA7\tKORD\tKDEN"),
    );
    let meter = event(100, 3, &meter_line("5000", "4940", "YES"));
    step(&mut f.runtime, 100, vec![plan, identity, meter]);
    step(&mut f.runtime, 101, Vec::new());
    assert_eq!(held(&f.runtime.meter).0.len(), 1);
    let cancel = event(102, 4, &format!("{HEAD}\tFLIGHT\tCANCEL"));
    step(&mut f.runtime, 102, vec![cancel]);
    assert!(held(&f.runtime.meter).0.is_empty());
}
