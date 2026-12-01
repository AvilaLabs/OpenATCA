//! `OLD nn`: a block says how old the newest measurement of its track is once that age reaches
//! 30 s, independently of the tracker's coast state (OA-DSP-099).

use super::*;

const QUIET_ADDRESS: u32 = 0x000abc;
const BUSY_ADDRESS: u32 = 0x000def;

/// One report of `address` at `receipt_ns`, `sequence` strictly increasing within a batch.
fn report_event(receipt_ns: i64, sequence: u32, address: u32, callsign: &str) -> NormalizedEvent {
    parse_event_line(&format!(
        "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tSURVEILLANCE\t00000000000000000000000000000000\t{address:06x}\tZAU\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\t{callsign}\tACCURACY\t10000\t2000\t0\tOK"
    ))
    .expect("valid synthetic report")
}

/// The drawn tag rows after the quiet track reports at `quiet_seconds` only, while a second track
/// reports every second up to `until`. (A feed that goes wholly silent freezes the picture and
/// draws nothing, which is not what this tests.)
fn tag_rows_after(quiet_seconds: &[i64], until: i64) -> Vec<String> {
    let mut runtime = runtime_with_centre(*b"ZAU\0");
    for second in 1..=until {
        let receipt_ns = second * surveillance::SECOND_NS;
        let mut events = vec![report_event(receipt_ns, 1, BUSY_ADDRESS, "N999ZZ")];
        if quiet_seconds.contains(&second) {
            events.push(report_event(receipt_ns, 2, QUIET_ADDRESS, "N123AB"));
        }
        regional_step(
            &mut runtime,
            &ReceiptBatch {
                receipt_ns,
                source_clock_regressions: 0,
                events,
            },
        )
        .expect("one frame");
    }
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("runtime text rows")
        .into_iter()
        .map(|row| row.text)
        .filter(|text| oa_display::core::traffic::is_tag_line(text))
        .collect()
}

fn shows(rows: &[String], word: &str) -> bool {
    rows.iter().any(|row| row.split(' ').any(|w| w == word))
}

const FOUR_SECONDS: [i64; 4] = [1, 2, 3, 4];

// The quiet track's last report is at 4 s: at 33 s its age is 29 s and no mark shows; at 34 s it
// is exactly 30 s and its block reads `OLD 30`, after any `CST`. The busy track never has one.
// REQ: OA-DSP-099
#[test]
fn a_track_silent_for_thirty_seconds_shows_old_and_its_age() {
    let before = tag_rows_after(&FOUR_SECONDS, 33);
    assert!(
        !shows(&before, "OLD") && !shows(&before, "OLD?"),
        "{before:?}"
    );
    let at = tag_rows_after(&FOUR_SECONDS, 34);
    assert_eq!(
        at.iter().filter(|row| row.ends_with("OLD 30")).count(),
        1,
        "{at:?}"
    );
    assert_eq!(
        at.iter()
            .filter(|row| shows(&[(*row).clone()], "OLD"))
            .count(),
        1
    );
    assert!(!shows(&at, "OLD?"), "{at:?}");
}

// Tracks that keep reporting never show the mark.
// REQ: OA-DSP-099
#[test]
fn tracks_that_keep_reporting_never_show_old() {
    let all: Vec<i64> = (1..=40).collect();
    let rows = tag_rows_after(&all, 40);
    assert!(!shows(&rows, "OLD") && !shows(&rows, "OLD?"), "{rows:?}");
}
