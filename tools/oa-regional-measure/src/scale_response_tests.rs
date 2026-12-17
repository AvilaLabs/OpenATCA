#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::scale_load::{LoadSpec, LoadVariant};

fn sample(kind: Kind, wait_ns: u64, compute_ns: u64, seen: bool) -> Sample {
    Sample {
        kind,
        wait_ns,
        compute_ns,
        present_ns: 0,
        seen,
        shown: "ROW".to_owned(),
        expected: if seen { "ROW" } else { "OTHER" }.to_owned(),
        why: if seen {
            ""
        } else {
            "the row said something else"
        }
        .to_owned(),
        inputs: Vec::new(),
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
        audit_records: 3,
        scope: (1200, 604),
        native: (1920, 1080),
        samples,
        steps: Vec::new(),
        redraws: (0, 0),
        digests_after: false,
        settles: Vec::new(),
        digest_failures: 0,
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
            present_median_ns: 0,
            screen_median_ns: 100 + FLIP_BOUND_NS,
            screen_p95_ns: 190 + FLIP_BOUND_NS,
            screen_p99_ns: 200 + FLIP_BOUND_NS,
            screen_max_ns: 200 + FLIP_BOUND_NS,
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

// A display of the given size draws the scope at the same size; with none, the 1200x604 scope
// sits in a 1,920x1,080 frame.
// REQ: OA-REG-089
#[test]
fn a_display_size_is_the_scope_size_and_none_is_the_default_scope_in_the_default_frame() {
    let mut c = config(5, 2, 1000);
    assert_eq!(c.sizes(), ((1200, 604), (1920, 1080)));
    c.native = Some((3840, 2160));
    assert_eq!(c.sizes(), ((3840, 2160), (3840, 2160)));
    let mut r = report(Vec::new());
    r.scope = (3840, 2160);
    r.native = (3840, 2160);
    let text = r.text();
    assert!(text.contains("native 3840x2160\tlimit_p95_ms"));
    assert!(text.contains("\nscope\t3840x2160\n"));
}

// REQ: OA-REG-080
#[test]
fn the_text_lists_the_cutoff_step_and_the_stages_it_held() {
    let mut r = report(vec![sample(Kind::Query, 1, 2, true)]);
    let mut stages = [0u64; crate::stage_clock::STAGE_COUNT];
    stages[7] = 3_000_000;
    r.steps = vec![(10_000_000, stages), (20_000_000, stages)];
    let text = r.text();
    assert!(
        text.contains("\nstep\tp50_ms\t10.000\tp95_ms\t20.000\tmax_ms\t20.000"),
        "{text}"
    );
    assert!(
        text.contains("\nstep_stage\tdigest\tp50_ms\t3.000\tp95_ms\t3.000"),
        "{text}"
    );
    assert_eq!(text.matches("\nstep_stage").count(), 1, "{text}");
    assert!(!report(vec![sample(Kind::Query, 1, 2, true)])
        .text()
        .contains("\nstep"));
}

// REQ: OA-REG-080
#[test]
fn the_text_lists_what_each_input_of_a_command_cost() {
    let mut s = sample(Kind::DisplayOnly, 1, 2, true);
    s.inputs = vec![
        InputCost {
            total_ns: 7_000_000,
            rows_ns: 1_000_000,
            declutter_ns: 2_000_000,
            raster_ns: 3_000_000,
            brightness_ns: 4_000_000,
            digest_ns: 5_000_000,
        },
        InputCost::default(),
    ];
    let text = report(vec![s]).text();
    assert!(
        text.contains("\ninput\tdisplay-only\t0\t0\t7.000\t1.000\t2.000\t3.000\t4.000\t5.000"),
        "{text}"
    );
    assert!(
        text.contains("\ninput\tdisplay-only\t0\t1\t0.000\t0.000\t0.000\t0.000\t0.000\t0.000"),
        "{text}"
    );
}

// REQ: OA-REG-080
#[test]
fn the_text_lists_a_command_not_seen_and_says_so_in_the_result() {
    let ok = report(vec![sample(Kind::Query, 1_500_000, 2_250_000, true)]).text();
    assert!(
        ok.contains(
            "query\t1\t0\t3.750\t3.750\t3.750\t1.500\t2.250\t0.000\t20.416\t20.416\t20.416"
        ),
        "{ok}"
    );
    assert!(ok.contains("setup_median_ms\t2.500"));
    assert!(ok.contains("resolution_ns 1"));
    assert!(ok.ends_with("result\tevery command's pixels were seen"));
    let bad = report(vec![sample(Kind::Refused, 1, 2, false)]).text();
    assert!(bad.contains("not_seen\t1"), "{bad}");
    assert!(
        bad.contains(
            "not seen\trefused\tthe row said something else\tshown \"ROW\"\texpected \"OTHER\""
        ),
        "{bad}"
    );
    assert!(ok.contains("audit_records\t3"));
    assert!(ok
        .contains("flip_bound_ms\t16.666\trefresh_hz 60\tnative 1920x1080\tlimit_p95_ms\t250.000"));
    assert!(ok.contains("\nscope\t1200x604\n"));
    assert!(ok.contains("is for a refused entry"));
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
    let row = |changed| {
        Ok(Observed {
            shown: "ROW".to_owned(),
            row_changed: changed,
            tool_drawn: None,
        })
    };
    let late = time_command(
        Kind::Query,
        "ROW",
        Instant::now() - Duration::from_millis(50),
        || row(false),
    )
    .unwrap();
    assert!(late.wait_ns >= 50_000_000, "{late:?}");
    assert!(!late.seen);
    assert_eq!(late.shown, "ROW");
    assert_eq!(late.why, "the pixels did not change");
    let before = Instant::now();
    let ahead = time_command(
        Kind::Audited,
        "ROW",
        before + Duration::from_millis(20),
        || row(true),
    )
    .unwrap();
    assert!(ahead.seen);
    assert!(before.elapsed() >= Duration::from_millis(20));
    assert_eq!(ahead.total_ns(), ahead.wait_ns + ahead.compute_ns);
    let failed = time_command(Kind::Query, "ROW", Instant::now(), || Err("no".to_owned()));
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
        native: None,
        digests_after: false,
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-response-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    dir
}

// Every redraw of a small scale load, the cutoff steps and the commands, is compared with a draw of
// the whole list: the same pixels, the same digest. Most command redraws draw a band.
// REQ: OA-DSP-142
#[test]
fn every_redraw_of_a_small_run_equals_the_whole_draw_and_all_but_the_first_draw_a_band() {
    crate::scale_run::set_check_redraws(true);
    let dir = scratch("check");
    let report = measure(&config(60, 16, 40), &dir);
    crate::scale_run::set_check_redraws(false);
    let _ = std::fs::remove_dir_all(&dir);
    let report = report.unwrap();
    assert_eq!(report.exit_code(), 0);
    let (bands, wholes) = report.redraws;
    // Only the first draw of a session is the whole list; every redraw after it draws the rows
    // that changed, whether a console row, a mark, or the cutoff step's moved traffic.
    assert!(bands >= 32, "{bands} bands, {wholes} whole");
    assert_eq!(wholes, 1, "{bands} bands, {wholes} whole");
}

/// The bytes of a file the test's own run wrote, through the guarded open.
fn read_bytes(path: &std::path::Path) -> Vec<u8> {
    use std::io::Read;
    let mut bytes = Vec::new();
    oa_sealed::open(path)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

// The same run with the digests of the commands' redraws taken after the frame is shown writes
// the log and the evidence file it writes with them taken at once: the same bytes.
// REQ: OA-DSP-142
#[test]
fn a_run_with_the_digests_taken_after_the_flip_writes_the_same_log_and_evidence() {
    let mut files = Vec::new();
    for (name, after) in [("now", false), ("after", true)] {
        let mut cfg = config(20, 8, 40);
        cfg.digests_after = after;
        let dir = scratch(name);
        let report = measure(&cfg, &dir).unwrap();
        assert_eq!(report.digests_after, after);
        assert_eq!(report.exit_code(), 0);
        assert_eq!(report.digest_failures, 0);
        // One settle for each of the eight commands.
        assert_eq!(report.settles.len(), if after { 8 } else { 0 });
        assert_eq!(
            report.text().contains("settled_after_the_flip\tcommands 8"),
            after
        );
        let log = dir.join("session.oalog");
        files.push((
            read_bytes(&log),
            read_bytes(&crate::input_log_file::evidence_path(&log)),
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
    assert!(files[0].1.len() > 1000);
    assert_eq!(files[0], files[1]);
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
    let load = ScaleLoad::new(config(20, 8, 40).run.load).addresses();
    let pair = format!(
        "CA_SUPPRESS {:08X} {:08X} REFUSED: no open conflict alert between those tracks; check the two ids",
        load[0], load[1]
    );
    assert_eq!(report.samples[3].shown, pair);
    assert_eq!(report.samples[3].expected, pair);
    // Both audited commands, though the session refused them, are on the entry audit chain.
    assert_eq!(report.audit_records, 2);
    // Each seen command's frame was copied toward the screen, and the screen time is the whole
    // time to the pixels, that copy and the flip bound, no less.
    for s in &report.samples {
        assert!(s.present_ns > 0, "{s:?}");
        assert_eq!(s.screen_ns(), s.total_ns() + s.present_ns + FLIP_BOUND_NS);
    }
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

fn ok_text(kind: Kind, text: &str, changed: bool, tool: Option<bool>) -> (bool, String) {
    let observed = Observed {
        shown: text.to_owned(),
        row_changed: changed,
        tool_drawn: tool,
    };
    judge(kind, text, &observed)
}

// Derivation: a command is seen only when all three hold, tested in the order the code asks them:
// the text equals the expected text exactly (one character more or less is another text), the
// pixels changed, and for the tool entry alone the tool was drawn; `None` and `Some(false)` both
// mean it was not.
// REQ: OA-REG-080
#[test]
fn a_command_is_seen_only_with_the_exact_text_changed_pixels_and_for_a_tool_the_tool_drawn() {
    assert_eq!(
        ok_text(Kind::Query, "HOLDS 0", true, None),
        (true, String::new())
    );
    assert_eq!(
        ok_text(Kind::DisplayOnly, "RBL SET", true, Some(true)),
        (true, String::new())
    );
    let said = (false, "the row said something else".to_owned());
    let same = (false, "the pixels did not change".to_owned());
    let tool = (false, "the tool was not drawn".to_owned());
    let wrong = |kind, shown: &str| {
        judge(
            kind,
            "HOLDS 0",
            &Observed {
                shown: shown.to_owned(),
                row_changed: true,
                tool_drawn: Some(true),
            },
        )
    };
    assert_eq!(wrong(Kind::Query, "HOLDS 00"), said);
    assert_eq!(wrong(Kind::Query, "HOLDS "), said);
    assert_eq!(wrong(Kind::Query, "holds 0"), said);
    assert_eq!(ok_text(Kind::Query, "HOLDS 0", false, None), same);
    assert_eq!(ok_text(Kind::Refused, "R", false, None), same);
    assert_eq!(ok_text(Kind::DisplayOnly, "RBL SET", true, None), tool);
    assert_eq!(
        ok_text(Kind::DisplayOnly, "RBL SET", true, Some(false)),
        tool
    );
    // A tool that was not drawn with unchanged pixels is reported for the pixels first.
    assert_eq!(
        ok_text(Kind::DisplayOnly, "RBL SET", false, Some(false)),
        same
    );
    // Another kind needs no tool.
    assert_eq!(
        ok_text(Kind::Audited, "A", true, Some(false)),
        (true, String::new())
    );
}

// Derivation: 4 intervals take the four kinds once each. With the tool entry not applied the row
// still says "RBL SET" and the pixels still change (the row), but the tool is missing, so only the
// display-only command is not seen and the run exits 1; the other three are seen.
// REQ: OA-REG-080
#[test]
fn a_tool_that_is_not_drawn_is_not_seen_through_the_real_console_and_exits_non_zero() {
    let dir = scratch("tool");
    let report = measure_with(&config(20, 4, 40), &dir, Fault::ToolNotApplied).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let seen: Vec<bool> = report.samples.iter().map(|s| s.seen).collect();
    assert_eq!(seen, [true, true, false, true]);
    assert_eq!(report.samples[2].shown, "RBL SET");
    assert_eq!(report.samples[2].why, "the tool was not drawn");
    assert_eq!((report.not_seen(), report.exit_code()), (1, 1));
    assert!(report
        .text()
        .contains("not seen\tdisplay-only\tthe tool was not drawn\tshown \"RBL SET\""));
}

// Derivation: the query slot is given the refused line, so the real console draws the parser's
// reason, "ACTOR must be 1 or 2", and not the list; the pixels do change, the text is not the
// expected "HOLDS 0", so that one command is not seen and is listed with the text it got.
// REQ: OA-REG-080
#[test]
fn an_unexpected_text_is_not_seen_through_the_real_console_and_exits_non_zero() {
    let dir = scratch("text");
    let fault = Fault::Line(Kind::Query, "ACTOR 7");
    let report = measure_with(&config(20, 4, 40), &dir, fault).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let seen: Vec<bool> = report.samples.iter().map(|s| s.seen).collect();
    assert_eq!(seen, [false, true, true, true]);
    assert_eq!(report.samples[0].shown, "ACTOR must be 1 or 2");
    assert_eq!(report.samples[0].expected, "HOLDS 0");
    assert_eq!((report.not_seen(), report.exit_code()), (1, 1));
    assert!(report
        .text()
        .contains("shown \"ACTOR must be 1 or 2\"\texpected \"HOLDS 0\""));
}

// REQ: OA-REG-088
#[test]
fn the_screen_time_adds_the_copy_and_exactly_one_refresh_period_to_the_time_to_the_pixels() {
    assert_eq!(REFRESH_HZ, 60);
    assert_eq!(FLIP_BOUND_NS, 16_666_666);
    let mut s = sample(Kind::Query, 4, 6, true);
    s.present_ns = 30;
    assert_eq!(s.total_ns(), 10);
    assert_eq!(s.screen_ns(), 40 + FLIP_BOUND_NS);
    // The percentiles of the screen time are over the screen times, not the sums of percentiles:
    // 20 samples whose copy time falls as the time to the pixels rises.
    let samples: Vec<Sample> = (1..=20)
        .map(|k| {
            let mut s = sample(Kind::Query, 0, k, true);
            s.present_ns = 21 - k;
            s
        })
        .collect();
    let q = stats(&samples, Kind::Query);
    assert_eq!((q.p95_ns, q.max_ns), (19, 20));
    assert_eq!(q.screen_p95_ns, 21 + FLIP_BOUND_NS);
    assert_eq!(q.screen_p99_ns, 21 + FLIP_BOUND_NS);
    assert_eq!(q.screen_max_ns, 21 + FLIP_BOUND_NS);
    assert_eq!(q.present_median_ns, 10);
}

// REQ: OA-REG-088
#[test]
fn the_copy_into_the_native_frame_is_the_consoles_own_and_a_native_frame_that_is_too_small_is_refused(
) {
    let frame = vec![9u8; 800 * 600 * 4];
    let mut native = vec![1u8; NATIVE_WIDTH as usize * NATIVE_HEIGHT as usize * 4];
    crate::measure_access::centre_into_native(
        &frame,
        (800, 600),
        &mut native,
        NATIVE_WIDTH,
        NATIVE_HEIGHT,
    )
    .unwrap();
    // The frame's first pixel lands at column 560, row 240 of the native frame; its surround is
    // cleared and the pixel before it is not the frame's.
    let at = |x: usize, y: usize| native[(y * NATIVE_WIDTH as usize + x) * 4];
    assert_eq!(at(560, 240), 9);
    assert_eq!(at(559, 240), 0);
    assert_eq!(at(1359, 839), 9);
    assert_eq!(at(1360, 839), 0);
    assert_eq!(at(560, 239), 0);
    assert_eq!(at(0, 0), 0);
    let mut small = vec![0u8; 700 * 500 * 4];
    assert!(
        crate::measure_access::centre_into_native(&frame, (800, 600), &mut small, 700, 500)
            .is_err()
    );
}

// Derivation: the first slot is one period after the instant it is taken from, and slot `k` is `k`
// periods after the first.
// REQ: OA-REG-080
#[test]
fn the_slots_are_one_period_after_the_start_and_a_period_apart() {
    let now = Instant::now();
    let period = Duration::from_millis(250);
    let first = first_slot(now, period);
    assert_eq!(first - now, period);
    assert_eq!(slot_at(first, period, 0), first);
    assert_eq!(
        slot_at(first, period, 3) - first,
        Duration::from_millis(750)
    );
}

// Derivation: with a 1 ms interval the cutoff step of a 20 aircraft scope outlasts a tenth of it, so
// every cutoff after the first begins late and is counted.
// REQ: OA-REG-080
#[test]
fn a_cutoff_that_begins_over_a_tenth_of_the_period_late_is_counted() {
    let dir = scratch("late");
    let report = measure(&config(20, 4, 1), &dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(report.late_cutoffs >= 1, "{}", report.late_cutoffs);
    assert!(report.late_cutoffs <= 4);
}

// Derivation: the setup clears the tools before a display-only command only, and writes the
// "READY" row before each command; each redraw is counted once, as a band but the first draw. The
// cutoff steps and the commands redraw: of 8 intervals, a step in each, a setup row in each, a clear
// in the 2 display-only ones, and the commands' own: a row each, and the tool entry's own redraw
// in the 2 display-only ones, which is 28; the 3 warmup steps and the session's first draw make 32.
// REQ: OA-REG-080
#[test]
fn the_setup_clears_the_tools_before_a_display_only_command_only() {
    let dir = scratch("setup");
    let report = measure(&config(20, 8, 40), &dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let (bands, wholes) = report.redraws;
    assert_eq!(wholes, 1);
    assert_eq!(bands + wholes, 32, "{bands}");
}

// Derivation: with the digests left to after the flip and every one made to fail, each frame a
// command held is counted failed: a row each for the 6 commands that are not tool entries and two
// frames each for the 2 that are.
// REQ: OA-DSP-142
#[test]
fn every_digest_that_fails_after_the_flip_is_counted() {
    let dir = scratch("fail");
    let mut cfg = config(20, 8, 40);
    cfg.digests_after = true;
    let report = measure_with(&cfg, &dir, Fault::DigestsFail).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(report.digest_failures, 10);
    assert_eq!(report.settles.len(), 8);
}

// Derivation: a tool entry draws to the aircraft on the scope and needs one; every other kind
// types its own line, which a fault for that kind alone replaces.
// REQ: OA-REG-080
#[test]
fn the_line_of_a_kind_names_the_scope_aircraft_for_a_tool_and_a_fault_replaces_its_kind_only() {
    let line = |kind, fault, target| command_line(kind, fault, target, (0x1A, 0x2B));
    assert_eq!(
        line(Kind::DisplayOnly, Fault::None, Some(0xABC)).unwrap(),
        "RBL ABC 42.0,-86.0"
    );
    assert!(line(Kind::DisplayOnly, Fault::None, None).is_err());
    assert_eq!(line(Kind::Query, Fault::None, None).unwrap(), "HOLDS");
    assert_eq!(line(Kind::Refused, Fault::None, None).unwrap(), "ACTOR 7");
    assert_eq!(
        line(Kind::Audited, Fault::None, Some(1)).unwrap(),
        "CA_SUPPRESS 2B"
    );
    let fault = Fault::Line(Kind::Query, "ACTOR 7");
    assert_eq!(line(Kind::Query, fault, None).unwrap(), "ACTOR 7");
    assert_eq!(line(Kind::Refused, fault, None).unwrap(), "ACTOR 7");
    assert_eq!(line(Kind::Audited, fault, None).unwrap(), "CA_SUPPRESS 2B");
    assert_eq!(
        line(Kind::DisplayOnly, fault, Some(0xABC)).unwrap(),
        "RBL ABC 42.0,-86.0"
    );
}
