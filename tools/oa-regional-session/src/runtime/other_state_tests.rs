//! The quarantine queue, the rows set aside, the counts and the host's notices of a session, read
//! back and taken further (OA-REG-152).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::host_faults::{HostNotice, CLASS_STANDBY};
use crate::runtime::state_part::entry_state::tests::{read, runtime, step, written};
use crate::runtime::{
    regional_console_overlay, regional_refuse_row, regional_rejected_rows,
    regional_set_host_notice, regional_set_log_behind, regional_set_log_stopped, RegionalFrame,
};

fn original() -> RegionalRuntime {
    let mut runtime = runtime();
    step(&mut runtime, 1, true, &[]);
    regional_refuse_row(&mut runtime, 7, crate::input::InputError::BadVersion).unwrap();
    let notice = HostNotice {
        class: CLASS_STANDBY,
        value: 1,
    };
    regional_set_host_notice(&mut runtime, notice).unwrap();
    regional_console_overlay(&mut runtime, "HELLO").unwrap();
    regional_set_log_stopped(&mut runtime, Some(2));
    regional_set_log_behind(&mut runtime, Some(3));
    runtime
}

fn said(runtime: &RegionalRuntime, frame: &RegionalFrame) -> String {
    format!(
        "{:?}\n{:?}\n{:?}",
        frame.flights,
        regional_rejected_rows(runtime),
        runtime.host_faults,
    )
}

// REQ: OA-REG-152
#[test]
fn a_session_with_a_row_set_aside_read_back_says_the_same_from_then_on() {
    let mut live = original();
    assert_eq!(live.pending_row_count, 1);
    let bytes = written(&live);
    let mut back = runtime();
    read(&mut back, &bytes).unwrap();
    assert_eq!(written(&back), bytes);
    assert_eq!(back.pending_row_first, live.pending_row_first);
    for n in 0..40 {
        let second = 2 + 3 * n;
        let frame = step(&mut live, second, false, &[]);
        let expected = said(&live, &frame);
        let frame = step(&mut back, second, false, &[]);
        assert_eq!(said(&back, &frame), expected, "cutoff {n}");
    }
    // Read from the surveillance by the last cutoff, as in the entries' test.
    back.last_automation = live.last_automation;
    assert_eq!(written(&back), written(&live));
}

// REQ: OA-REG-152
#[test]
fn bytes_of_the_rest_that_do_not_fit_are_refused_by_field() {
    let refused = |change: fn(&mut RegionalRuntime)| {
        let mut from = original();
        change(&mut from);
        let bytes = written(&from);
        read(&mut runtime(), &bytes).unwrap_err()
    };
    let field = CodecError::BadValue;
    assert_eq!(
        refused(|r| r.console_text = "X".repeat(MAX_OPERATOR_CONSOLE_BYTES + 1)),
        field("console_text")
    );
    assert_eq!(
        refused(|r| {
            let row = RejectedRow {
                line: 1,
                kind: crate::input::InputError::BadVersion,
            };
            r.rejected_rows = vec![row; MAX_REJECTED_ROWS + 1];
        }),
        field("rejected_rows")
    );
    assert_eq!(
        refused(|r| {
            r.session = Default::default();
            r.session
                .choose(crate::training::SessionMode::Training)
                .unwrap();
        }),
        field("session.mode")
    );
}
