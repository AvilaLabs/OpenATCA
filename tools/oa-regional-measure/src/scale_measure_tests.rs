//! Recovery time (OA-REG-079) and input response (OA-REG-080) at 5,000 and 10,000 synthetic
//! aircraft. The release measurements run on GitHub (the lane workflow with `release`, `ignored`
//! and the filter `scale_measure`), print one line each to stderr, which the test harness does not
//! capture, and assert only correctness, never a time. A debug run measures the same path at 50.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::scale_load::{LoadSpec, LoadVariant};
use crate::scale_recovery::{self, RecoveryReport};
use crate::scale_response::{self, ResponseConfig, ResponseReport, KINDS};
use crate::scale_run::RunConfig;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

/// The release measurements time the machine; one at a time, so they do not time each other.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The CPU model, logical cores and RAM of the machine, as one tab-separated run of `key=value`.
fn machine() -> String {
    let text = |path: &str| oa_sealed::read_to_string(path).map_err(|e| e.to_string());
    let cpu = text("/proc/cpuinfo").map_or_else(
        |why| format!("unknown ({why})"),
        |t| {
            crate::scale_run::cpu_name(&t)
                .unwrap_or_else(|| "unknown (no processor name)".to_owned())
        },
    );
    let ram_kb = text("/proc/meminfo").map_or_else(
        |why| format!("unknown ({why})"),
        |t| {
            t.lines()
                .find_map(|l| l.strip_prefix("MemTotal:"))
                .and_then(|r| r.trim().strip_suffix("kB"))
                .map_or_else(
                    || "unknown (no MemTotal line)".to_owned(),
                    |n| n.trim().to_owned(),
                )
        },
    );
    let cores = std::thread::available_parallelism().map_or(0, usize::from);
    format!("cpu={cpu}\tcores={cores}\tram_kb={ram_kb}")
}

fn recovery_line(r: &RecoveryReport, machine: &str) -> String {
    format!(
        "scale-measure\trecovery\tvariant={}\taircraft={}\tsession_seconds={}\trecords={}\t\
         log_bytes={}\tlive_ns={}\treplay_wall_ns={}\tfresh_process={}\treplay_setup_ns={}\t\
         replay_run_ns={}\tspeed_milli={}\tfirst_frame_ns={}\tfirst_frame_note={}\tmatches={}\t{machine}",
        r.variant,
        r.aircraft,
        r.session_seconds,
        r.recorded.records,
        r.recorded.log_bytes,
        r.recorded.live_ns,
        r.replay_wall_ns,
        r.fresh_process,
        r.child.setup_ns,
        r.child.replay_ns,
        r.speed_milli().map_or("unknown".to_owned(), |m| m.to_string()),
        r.first_frame_ns.map_or("unknown".to_owned(), |n| n.to_string()),
        r.first_frame_note,
        r.matches(),
    )
}

fn response_line(r: &ResponseReport, machine: &str) -> String {
    let mut line = format!(
        "scale-measure\tresponse\tvariant={}\taircraft={}\tintervals={}\tperiod_ms={}\t\
         clock_resolution_ns={}\tlate_cutoffs={}\tsetup_median_ns={}\taudit_records={}\tnot_seen={}",
        r.variant,
        r.aircraft,
        r.intervals,
        r.period_ms,
        r.clock_resolution_ns,
        r.late_cutoffs,
        r.setup_median_ns,
        r.audit_records,
        r.not_seen(),
    );
    for s in r.stats() {
        let kind = s.kind.name();
        line.push_str(&format!(
            "\t{kind}_count={}\t{kind}_not_seen={}\t{kind}_median_ns={}\t{kind}_p95_ns={}\t\
             {kind}_max_ns={}\t{kind}_wait_median_ns={}\t{kind}_compute_median_ns={}",
            s.count,
            s.not_seen,
            s.median_ns,
            s.p95_ns,
            s.max_ns,
            s.wait_median_ns,
            s.compute_median_ns,
        ));
    }
    format!("{line}\t{machine}")
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-scale-measure-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn run_config(aircraft: usize, warmup_s: u32, seconds: u32, render: bool) -> RunConfig {
    RunConfig {
        load: LoadSpec {
            seed: 7,
            aircraft,
            variant: LoadVariant::Conus,
        },
        seconds,
        warmup_s,
        render,
        msaw: false,
        ca_reference: false,
    }
}

/// Both measurements at `aircraft`; the replay runs in the live run's process, as `--recovery` does.
fn measure_both(
    aircraft: usize,
    recovery_s: (u32, u32),
    intervals: u32,
    period_ms: u64,
) -> (RecoveryReport, ResponseReport) {
    let dir = scratch(&format!("recovery-{aircraft}"));
    let mut spawn = |log: &Path| {
        let before = Instant::now();
        let child = scale_recovery::replay_child(LoadVariant::Conus, log);
        let wall = u64::try_from(before.elapsed().as_nanos()).unwrap_or(u64::MAX);
        Ok((child, wall))
    };
    std::fs::create_dir_all(&dir).unwrap();
    let recovery = scale_recovery::measure(
        &run_config(aircraft, recovery_s.0, recovery_s.1, false),
        &dir,
        false,
        &mut spawn,
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    let dir = scratch(&format!("response-{aircraft}"));
    std::fs::create_dir_all(&dir).unwrap();
    // Hold limits are required of the caller; these two only let the console take its commands.
    let config = ResponseConfig {
        run: run_config(aircraft, 10.min(recovery_s.0), intervals, true),
        period_ms,
        holds: oa_hold::Config {
            efc_warn_ns: 600_000_000_000,
            max_efc_ahead_ns: 7_200_000_000_000,
        },
        native: None,
        digests_after: false,
    };
    let response = scale_response::measure(&config, &dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (recovery, response)
}

// Derivation: the two texts are the first lines x86 and ARM kernels write; ARM writes no model name.
// REQ: OA-REG-079
#[test]
fn the_processor_name_is_read_on_x86_and_on_arm() {
    use crate::scale_run::cpu_name;
    let x86 = "processor\t: 0\nmodel\t\t: 1\nmodel name\t: Example CPU 9: 2.0GHz\n";
    assert_eq!(cpu_name(x86).as_deref(), Some("Example CPU 9: 2.0GHz"));
    let arm = "processor\t: 0\nCPU implementer\t: 0x41\nCPU part\t: 0xd49\n";
    assert_eq!(
        cpu_name(arm).as_deref(),
        Some("ARM implementer 0x41 part 0xd49")
    );
    assert_eq!(cpu_name("processor\t: 0\nCPU part\t: 0xd49\n"), None);
}

// Derivation: 50 aircraft for 2 s of warm-up and 3 s measured are 5 logged cutoffs, so 5 records
// and 5 session seconds; 8 intervals take each of the four kinds twice, 8 samples, every one seen.
// REQ: OA-REG-079
// REQ: OA-REG-080
#[test]
fn scale_measure_runs_both_measurements_at_a_small_size() {
    let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (recovery, response) = measure_both(50, (2, 3), 8, 40);
    assert!(recovery.matches(), "{}", recovery.child.answer);
    assert_eq!((recovery.aircraft, recovery.recorded.records), (50, 5));
    assert_eq!(response.samples.len(), 8);
    assert_eq!(response.not_seen(), 0);
    let machine = machine();
    for field in ["cpu=", "\tcores=", "\tram_kb="] {
        assert!(machine.contains(field), "{machine}");
    }
    assert!(
        !machine.contains("unknown") || cfg!(not(target_os = "linux")),
        "{machine}"
    );
    let line = recovery_line(&recovery, &machine);
    assert_eq!(line.lines().count(), 1);
    assert!(line.starts_with(
        "scale-measure\trecovery\tvariant=conus\taircraft=50\tsession_seconds=5\trecords=5\t"
    ));
    assert!(line.contains("\tmatches=true\t"), "{line}");
    let line = response_line(&response, &machine);
    assert_eq!(line.lines().count(), 1);
    assert!(line.starts_with(
        "scale-measure\tresponse\tvariant=conus\taircraft=50\tintervals=8\tperiod_ms=40\t"
    ));
    assert!(line.contains("\tnot_seen=0\t"), "{line}");
    for kind in KINDS {
        assert!(
            line.contains(&format!("\t{}_count=2\t{0}_not_seen=0\t", kind.name())),
            "{line}"
        );
    }
}

// A measurement: the lane workflow with `release`, `ignored` and the filter `scale_measure`.
// 60 session seconds of recovery (10 warm-up, 50 measured) and 60 one-second intervals of response.
// REQ: OA-REG-079
// REQ: OA-REG-080
#[test]
#[ignore = "GitHub lane, 5,000 and 10,000 aircraft"]
fn scale_measure_at_five_thousand_and_ten_thousand_aircraft() {
    let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let machine = machine();
    for aircraft in [5_000, 10_000] {
        let (recovery, response) = measure_both(aircraft, (10, 50), 60, 1_000);
        let mut err = std::io::stderr();
        let _ = writeln!(err, "{}", recovery_line(&recovery, &machine));
        let _ = writeln!(err, "{}", response_line(&response, &machine));
        assert!(recovery.matches(), "{aircraft}: {}", recovery.child.answer);
        assert_eq!(recovery.exit_code(), 0);
        assert_eq!(response.not_seen(), 0, "{aircraft}: {}", response.text());
        assert_eq!(response.exit_code(), 0);
    }
}
