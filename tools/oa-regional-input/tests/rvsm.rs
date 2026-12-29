//! The text row of an RVSM statement.
#![allow(clippy::unwrap_used)]

use oa_regional_input::input::parse_event_line as parse;
use oa_regional_input::recordings::serialize_recorded_events;

// REQ: OA-CA-008
#[test]
fn an_rvsm_line_parses_round_trips_and_a_bad_one_is_refused() {
    for value in ["0", "1", "-"] {
        let line = format!("v1\t2000000000\t1000000000\t7\tFLIGHT\t00000000000000000000000000000001\t000000\tZAU\tFLIGHT\tRVSM\t{value}");
        let event = parse(&line).unwrap();
        let serialized = serialize_recorded_events(&[event]).unwrap();
        let row = serialized.split_terminator('\n').nth(1).unwrap();
        assert!(row.ends_with(&format!("\tRVSM\t{value}")), "{row}");
        assert_eq!(parse(row).unwrap(), event);
        assert!(parse(&line.replace("RVSM\t", "RVSM\t2")).is_err());
    }
}
