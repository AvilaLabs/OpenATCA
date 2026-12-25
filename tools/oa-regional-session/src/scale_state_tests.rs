#![allow(clippy::unwrap_used)]

use super::*;
use crate::scale_load::{LoadSpec, LoadVariant};
use std::io::Write;

fn config(aircraft: usize) -> RunConfig {
    RunConfig {
        load: LoadSpec {
            seed: 7,
            aircraft,
            variant: LoadVariant::Conus,
        },
        seconds: 0,
        warmup_s: 0,
        render: false,
        msaw: false,
        ca_reference: false,
    }
}

// Derivation: at a small load the state is read into a new runtime and writes the same bytes, and
// the printed lines name what was measured.
// REQ: OA-REG-156
#[test]
fn the_state_of_the_load_is_measured_and_read_back() {
    let cost = state_at(&config(60), 12).unwrap();
    assert!(cost.same && cost.bytes > 0);
    assert!(
        cost.text().contains("\nstate_same\ttrue"),
        "{}",
        cost.text()
    );
}

// The figures at the national load, for a release build on a runner: written to the error stream
// past the test harness, which would keep them.
// REQ: OA-REG-156
#[test]
#[ignore = "a measurement of the national load; dispatch it in release"]
fn the_state_at_the_national_load() {
    for aircraft in [7_000, 10_000] {
        // The first state of a session is taken behind its 301st cutoff.
        let cost = state_at(&config(aircraft), 301).unwrap();
        let mut out = std::io::stderr().lock();
        writeln!(out, "{}", cost.text()).unwrap();
        assert!(cost.same);
    }
}
