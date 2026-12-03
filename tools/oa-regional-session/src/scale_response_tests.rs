#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::scale_load::{LoadSpec, LoadVariant};

fn sample(kind: Kind, wait_ns: u64, compute_ns: u64, seen: bool) -> Sample {
    Sample {
        kind,
        wait_ns,
        compute_ns,
        seen,
        shown: "ROW".to_owned(),
    }
}

fn report(samples: Vec<Sample>) -> ResponseReport {
    ResponseReport {
        variant: "conus",
        aircraft: 500,
        intervals: 4,
        period_ms: 1000,
        clock_resolution_ns: 1,
        late_cutoffs: 0,
        setup_median_ns: 2_500_000,
        samples,
    }
}

// Derivation: 20 seen queries with totals 10, 20, ..., 200 (ns), each a fifth waiting: waits
// 2, 4, ..., 40 and computes 8, 16, ..., 160. Nearest rank: the median is rank ceil(20 * 50 / 100)
// = 10, so total 100, wait 20, compute 80; p95 is rank ceil(20 * 95 / 100) = 19, so 190; the max
// is 200. A 21st query that was not seen, with a huge time, is counted and left out of the times.
// REQ: OA-REG-080
#[test]
fn the_figures_of_a_kind_are_exact_and_a_command_not_seen_is_counted_not_timed() {
    let mut samples: Vec<Sample> = (1..=20)
        .map(|k| sample(Kind::Query, 2 * k, 8 * k, true))
        .collect();
    samples.push(sample(Kind::Query, 9_000_000_000, 9_000_000_000, false));
    samples.push(sample(Kind::Audited, 7, 3, true));
    let query = stats(&samples, Kind::Query);
    assert_eq!(
        query,
        KindStats {
            kind: Kind::Query,
            count: 21,
            not_seen: 1,
            median_ns: 100,
            p95_ns: 190,
            max_ns: 200,
            wait_median_ns: 20,
            compute_median_ns: 80,
        }
    );
    let audited = stats(&samples, Kind::Audited);
    assert_eq!(
        (
            audited.count,
            audited.not_seen,
            audited.median_ns,
            audited.p95_ns,
            audited.max_ns
        ),
        (1, 0, 10, 10, 10)
    );
    let none = stats(&samples, Kind::Refused);
    assert_eq!(
        (none.count, none.not_seen, none.median_ns, none.max_ns),
        (0, 0, 0, 0)
    );
}

// REQ: OA-REG-080
#[test]
fn the_exit_code_is_one_for_a_command_not_seen_and_for_a_run_that_measured_nothing() {
    let seen = report(vec![sample(Kind::Query, 1, 2, true)]);
    assert_eq!((seen.not_seen(), seen.exit_code()), (0, 0));
    let missing = report(vec![
        sample(Kind::Query, 1, 2, true),
        sample(Kind::DisplayOnly, 1, 2, false),
    ]);
    assert_eq!((missing.not_seen(), missing.exit_code()), (1, 1));
    assert_eq!(report(Vec::new()).exit_code(), 1);
}

// REQ: OA-REG-080
#[test]
fn the_text_lists_a_command_not_seen_and_says_so_in_the_result() {
    let ok = report(vec![sample(Kind::Query, 1_500_000, 2_250_000, true)]).text();
    assert!(
        ok.contains("query\t1\t0\t3.750\t3.750\t3.750\t1.500\t2.250"),
        "{ok}"
    );
    assert!(ok.contains("setup_median_ms\t2.500"));
    assert!(ok.contains("resolution_ns 1"));
    assert!(ok.ends_with("result\tevery command's pixels were seen"));
    let bad = report(vec![sample(Kind::Refused, 1, 2, false)]).text();
    assert!(bad.contains("not_seen\t1"), "{bad}");
    assert!(bad.contains("not seen\trefused\tshown \"ROW\""), "{bad}");
    assert!(bad.contains("NOT SEEN"));
}

// REQ: OA-REG-080
#[test]
fn milliseconds_print_truncated_to_the_microsecond() {
    assert_eq!(millis_text(1_234_567), "1.234");
    assert_eq!(millis_text(999), "0.000");
    assert_eq!(millis_text(1000), "0.001");
    assert_eq!(millis_text(12_000_000_000), "12000.000");
}

// Derivation: splitmix64 from seed 0 begins 0xE220A8397B1DCDAF (the published reference value).
// REQ: OA-REG-080
#[test]
fn the_draw_is_the_reference_sequence_and_stays_inside_the_interval() {
    let mut draw = Draw::new(0);
    assert_eq!(draw.next_u64(), 0xE220_A839_7B1D_CDAF);
    let mut a = Draw::new(20_261_201);
    let mut b = Draw::new(20_261_201);
    let mut c = Draw::new(20_261_202);
    let first: Vec<u64> = (0..50).map(|_| a.offset_ns(1_000_000_000)).collect();
    let again: Vec<u64> = (0..50).map(|_| b.offset_ns(1_000_000_000)).collect();
    let other: Vec<u64> = (0..50).map(|_| c.offset_ns(1_000_000_000)).collect();
    assert_eq!(first, again);
    assert_ne!(first, other);
    assert!(first.iter().all(|&o| o < 1_000_000_000));
    assert_eq!(Draw::new(5).offset_ns(0), 0);
}

// Derivation: a command delivered 50 ms ago was taken at least 50 ms after delivery, so its wait
// is at least 50,000,000 ns; one delivered 20 ms ahead is waited for, so it is taken no earlier
// than its delivery. A command whose act reports unchanged pixels is a sample that was not seen,
// never an error and never dropped; an act that fails is the run's error.
// REQ: OA-REG-080
#[test]
fn a_command_is_timed_from_its_delivery_and_one_with_no_pixel_change_is_not_seen() {
    let late = time_command(
        Kind::Query,
        Instant::now() - Duration::from_millis(50),
        || Ok(("ROW".to_owned(), false)),
    )
    .unwrap();
    assert!(late.wait_ns >= 50_000_000, "{late:?}");
    assert!(!late.seen);
    assert_eq!(late.shown, "ROW");
    let before = Instant::now();
    let ahead = time_command(Kind::Audited, before + Duration::from_millis(20), || {
        Ok(("X".to_owned(), true))
    })
    .unwrap();
    assert!(ahead.seen);
    assert!(before.elapsed() >= Duration::from_millis(20));
    assert_eq!(ahead.total_ns(), ahead.wait_ns + ahead.compute_ns);
    let failed = time_command(Kind::Query, Instant::now(), || Err("no".to_owned()));
    assert_eq!(failed, Err("no".to_owned()));
}

// REQ: OA-REG-080
#[test]
fn each_listed_line_is_the_console_action_of_its_kind() {
    use crate::hold_console::HoldAction;
    use oa_display::core::ctl_tools::CtlCommand;
    assert_eq!(
        parse_action(&Kind::Query.line(1, 2)),
        Ok(Action::Hold(HoldAction::List))
    );
    assert_eq!(
        parse_action(&Kind::Refused.line(1, 2)),
        Err("ACTOR must be 1 or 2".to_owned())
    );
    assert!(matches!(
        parse_action(&Kind::DisplayOnly.line(1, 2)),
        Ok(Action::Ctl(CtlCommand::Line(..)))
    ));
    assert_eq!(
        parse_action(&Kind::Audited.line(1, 0xAB_CDEF)),
        Ok(Action::CaSuppress(0xAB_CDEF))
    );
    assert_eq!(
        KINDS.map(Kind::name),
        ["query", "refused", "display-only", "audited"]
    );
}

fn config(aircraft: usize, seconds: u32, period_ms: u64) -> ResponseConfig {
    ResponseConfig {
        run: RunConfig {
            load: LoadSpec {
                seed: 7,
                aircraft,
                variant: LoadVariant::Conus,
            },
            seconds,
            warmup_s: 3,
            render: true,
            msaw: false,
            ca_reference: false,
        },
        period_ms,
        holds: oa_hold::Config {
            efc_warn_ns: 600_000_000_000,
            max_efc_ahead_ns: 7_200_000_000_000,
        },
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-response-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    dir
}

// Derivation: 8 intervals take the four kinds twice each, in list order. Every command redraws
// the console row, so the pixels differ from the "READY n" row before it; the row texts are the
// console's own: the empty hold list is "HOLDS 0", the refusal is the parser's reason, a tool is
// "RBL SET", and the pair suppression names both addresses and a result.
// REQ: OA-REG-080
#[test]
fn a_small_run_measures_every_kind_and_sees_every_command_in_the_pixels() {
    let dir = scratch("small");
    let report = measure(&config(20, 8, 40), &dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(report.samples.len(), 8);
    for (n, s) in report.samples.iter().enumerate() {
        assert_eq!(s.kind, KINDS[n % 4]);
        assert!(s.seen, "{s:?}");
    }
    assert_eq!(report.exit_code(), 0);
    assert_eq!(report.samples[0].shown, "HOLDS 0");
    assert_eq!(report.samples[1].shown, "ACTOR must be 1 or 2");
    assert_eq!(report.samples[2].shown, "RBL SET");
    assert!(
        report.samples[3].shown.starts_with("CA_SUPPRESS "),
        "{:?}",
        report.samples[3]
    );
    assert!(
        report.samples[3].shown.contains(" ACCEPTED ")
            || report.samples[3].shown.contains(" REFUSED: ")
    );
    for s in report.stats() {
        assert_eq!((s.count, s.not_seen), (2, 0));
    }
}

// REQ: OA-REG-080
#[test]
fn a_run_with_no_intervals_no_period_or_one_aircraft_is_refused_with_its_reason() {
    let dir = scratch("refused");
    let cases = [
        (config(20, 0, 40), "intervals must be 1..=1500"),
        (config(20, 1_501, 40), "intervals must be 1..=1500"),
        (config(20, 4, 0), "the frame interval must be at least 1 ms"),
        (config(1, 4, 40), "the audited entry needs two aircraft"),
    ];
    for (c, reason) in cases {
        assert_eq!(measure(&c, &dir).err().as_deref(), Some(reason));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-080
#[test]
fn the_clock_resolution_is_a_positive_number_of_nanoseconds() {
    let r = clock_resolution_ns();
    assert!(r > 0 && r < 1_000_000, "{r}");
}
