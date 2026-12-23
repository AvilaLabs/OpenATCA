//! The in-trail wake check and its cue through the CLI path to a file (OA-DSP-155 to OA-DSP-158):
//! off, a run is the run it was; on, the digest of the file is the log's first record, shows in the
//! run settings, a cue is drawn for a pair with types and the alert log is written, a pair with no
//! type is said on the track-loss row, and a replay with another file or none is refused by name.
//! The pairs, their reasons and the log are in the unit tests of `wake_session`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::{
    replay_input_log, run_session_with_radar, ModelSource, MsawSource, RegionalCliProfile,
    RegionalSessionOptions, SessionInput,
};
use oa_regional_session::input_log_file::evidence_path;
use oa_regional_session::wake_session::{parse_config, WakeConfig};
use oa_runway::plane::{plane_new, to_geo, Local};
use oa_track_core::to_e7;
use std::path::{Path, PathBuf};

const SECOND: i64 = 1_000_000_000;
/// One final with its threshold at 41.3 N 86.0 W, flying west (270 degrees true), 19 km long.
const FILE: &str = "caution_margin_m 926\nfinal 27 lat_e7=413000000 lon_e7=-860000000 course_mdeg=270000 length_m=19000 half_width_m=500 floor_ft=0 ceiling_ft=20000\n";
/// An accuracy group the tracker takes as a good position.
const GOOD_POSITION: &str = "\tACCURACY\t3000\t-\t0\tOK";
/// A388 then B738 needs 7.0 NM (12,964 m); the caution margin of the file is 926 m.
const REQUIRED_M: f64 = 12_964.0;

fn config(text: &str) -> WakeConfig {
    parse_config(text.as_bytes()).unwrap()
}

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-wake-session-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(wake: Option<WakeConfig>) -> RegionalSessionOptions {
    RegionalSessionOptions {
        profile: RegionalCliProfile::Default,
        recorded_hour: None,
        review_view: None,
        display: Default::default(),
        route_conform: None,
        crda: None,
        mci: None,
        code_bank: None,
        sua: None,
        wake,
        separation: None,
    }
}

/// The position `distance_m` back along the final, as 1e-7 degrees.
fn place(distance_m: f64) -> (i32, i32) {
    let plane = plane_new(41.3, -86.0).unwrap();
    let geo = to_geo(
        &plane,
        Local {
            east_m: distance_m,
            north_m: 0.0,
        },
    )
    .unwrap();
    (to_e7(geo.lat_deg).unwrap(), to_e7(geo.lon_deg).unwrap())
}

/// Two aircraft on the final for six cutoffs, the leader at 3,000 m and the follower
/// `REQUIRED_M + extra_m` behind it. Each has a flight; with `types` the leader is an A388 and the
/// follower a B738, and without it neither states a type.
fn rows(extra_m: f64, types: bool) -> String {
    let mut text = String::from("OA-RS\t1\n");
    let mut n = 0;
    let aircraft = [
        (1_u128, 0xABC101_u32, 3_000.0, "A388"),
        (2, 0xABC102, 3_000.0 + REQUIRED_M + extra_m, "B738"),
    ];
    for second in 1..=6_i64 {
        let t = second * SECOND;
        // The surveillance rows of a cutoff, then its flight rows: equal times are ordered by kind.
        for (gufi, address, distance, _) in aircraft {
            let (lat, lon) = place(distance);
            n += 1;
            text.push_str(&format!(
                "v1\t{t}\t{t}\t{n}\tSURVEILLANCE\t{gufi:032X}\t{address:06X}\tZAU1\tPOS\t{lat}\t{lon}\t10000\t0\t0\t0\tCALLSIGN\tABC{gufi:03}{GOOD_POSITION}\n"
            ));
        }
        if second == 1 {
            for (gufi, address, _, ty) in aircraft {
                let mut body = vec![
                    format!("FLIGHT\tPLAN\tPLAN{gufi:08}\t2"),
                    "FLIGHT\tADDRESS".to_owned(),
                ];
                if types {
                    body.push(format!("FLIGHT\tTYPE\t{ty}"));
                }
                for body in body {
                    n += 1;
                    text.push_str(&format!(
                        "v1\t{t}\t{t}\t{n}\tFLIGHT\t{gufi:032X}\t{address:06X}\tZAU1\t{body}\n"
                    ));
                }
            }
        }
    }
    text
}

fn run_rows(dir: &Path, wake: Option<WakeConfig>, text: &str) -> PathBuf {
    let log = dir.join("input.oalog");
    run_session_with_radar(
        SessionInput {
            bytes: text.as_bytes(),
            radar: None,
            input_log: Some(&log),
            entry_audit: None,
            weather: None,
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        options(wake),
        None,
    )
    .expect("logged session runs");
    log
}

fn evidence(log: &Path) -> Vec<String> {
    String::from_utf8(oa_sealed::read(evidence_path(log)).unwrap())
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn replay(log: &Path, wake: Option<WakeConfig>) -> Result<String, String> {
    replay_input_log(
        log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(wake),
        Some(&evidence_path(log)),
    )
}

/// A rendered frame as (width, height, pixel bytes).
fn pixels(dir: &Path, n: usize) -> (usize, usize, Vec<u8>) {
    let bytes = oa_sealed::read(dir.join("out").join(format!("frame-{n:04}.ppm"))).unwrap();
    let mut at = 0;
    let mut fields = Vec::new();
    while fields.len() < 4 {
        let end = at
            + bytes[at..]
                .iter()
                .position(|b| b.is_ascii_whitespace())
                .unwrap();
        fields.push(String::from_utf8(bytes[at..end].to_vec()).unwrap());
        at = end + 1;
    }
    (
        fields[1].parse().unwrap(),
        fields[2].parse().unwrap(),
        bytes[at..].to_vec(),
    )
}

/// The pixels that differ between two runs' cutoff `n`, as (x, y).
fn changed(a: &Path, b: &Path, n: usize) -> Vec<(usize, usize)> {
    let (w, h, pa) = pixels(a, n);
    let (_, _, pb) = pixels(b, n);
    let mut out = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 3;
            if pa[i..i + 3] != pb[i..i + 3] {
                out.push((x, y));
            }
        }
    }
    out
}

/// The track-loss row's lines.
fn on_row(&(_, y): &(usize, usize)) -> bool {
    (244..=257).contains(&y)
}

// With the config, the digest of the file is the log's first record and the run's settings name
// it and each final; without it the settings and the log say nothing of the wake check.
// REQ: OA-DSP-155
#[test]
fn the_digest_is_the_first_record_and_the_settings_name_the_file() {
    let (on, off) = (temp("on"), temp("off"));
    let c = config(FILE);
    let live_on = evidence(&run_rows(&on, Some(c), &rows(500.0, true)));
    let live_off = evidence(&run_rows(&off, None, &rows(500.0, true)));
    assert!(live_on[0].contains(&format!("wake config {}", oa_sha256::to_hex(&c.sha256()))));
    assert_eq!(live_on.len(), live_off.len() + 1);
    let settings =
        String::from_utf8(oa_sealed::read(on.join("out").join("settings.tsv")).unwrap()).unwrap();
    assert!(settings.contains(&format!(
        "wake_config_sha256\t{}\nwake_caution_margin_m\t926\nwake_finals\t1\nwake_final_1\t27 lat_e7=413000000 ",
        oa_sha256::to_hex(&c.sha256())
    )));
    let off_settings =
        String::from_utf8(oa_sealed::read(off.join("out").join("settings.tsv")).unwrap()).unwrap();
    assert!(!off_settings.contains("wake"));
    assert!(!off.join("out").join("wake-alerts.tsv").exists());
    let _ = std::fs::remove_dir_all(&on);
    let _ = std::fs::remove_dir_all(&off);
}

// The replay with the same file matches the live evidence, frame for frame. A replay given another
// file, or none, is refused by name, at the first record.
// REQ: OA-DSP-155, OA-REG-078
#[test]
fn a_replay_with_the_same_file_matches_and_another_file_or_none_is_refused_by_name() {
    let dir = temp("replay");
    let c = config(FILE);
    let log = run_rows(&dir, Some(c), &rows(500.0, true));
    let report = replay(&log, Some(c)).expect("the same file replays");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let other = config(&FILE.replace("caution_margin_m 926", "caution_margin_m 927"));
    let error = replay(&log, Some(other)).unwrap_err();
    assert!(
        error.contains(&format!(
            "wake config {} is not the one the log was written under, {}; start with the config the log was written under",
            oa_sha256::to_hex(&other.sha256()),
            oa_sha256::to_hex(&c.sha256())
        )),
        "{error}"
    );
    let error = replay(&log, None).unwrap_err();
    assert!(
        error.contains(&format!(
            "the log was written under wake config {} and this session was given none",
            oa_sha256::to_hex(&c.sha256())
        )),
        "{error}"
    );
    // A log written without a wake config has no record 36: a session given one refuses it, naming
    // that (the frames would have no cues).
    let plain_dir = temp("replay-plain");
    let plain = run_rows(&plain_dir, None, &rows(500.0, true));
    let error = replay(&plain, Some(c)).unwrap_err();
    assert!(
        error.contains("the log has no wake config record; the log was written without one"),
        "{error}"
    );
    assert!(replay(&plain, None).is_ok());
    let _ = std::fs::remove_dir_all(&plain_dir);
    let _ = std::fs::remove_dir_all(&dir);
}

// A pair with types gets a cue: pixels outside the track-loss row change, and the row says only
// that the rows state no velocity. In an alert the log has the start, in a clear pair it has none.
// REQ: OA-DSP-157, OA-DSP-158
#[test]
fn a_cue_is_drawn_for_a_pair_with_types_and_an_alert_is_in_the_log() {
    let (clear, caution, alert, off) =
        (temp("clear"), temp("caution"), temp("alert"), temp("none"));
    run_rows(&off, None, &rows(0.0, true));
    for (dir, extra) in [(&clear, 3_000.0), (&caution, 400.0), (&alert, -400.0)] {
        run_rows(dir, Some(config(FILE)), &rows(extra, true));
        let diff = changed(dir, &off, 6);
        assert!(!diff.is_empty(), "{extra}: the cue is drawn");
        assert!(
            diff.iter().any(|p| !on_row(p)),
            "{extra}: pixels of the cue itself"
        );
        // The rows state no velocity, so the row says PREDICTION NO VELOCITY 1 and only that
        // (OA-DSP-158): it is drawn, and it is the same in every state.
        assert!(
            diff.iter().any(on_row),
            "{extra}: the row says there is no velocity"
        );
    }
    assert!(!changed(&clear, &caution, 6).iter().any(on_row));
    assert!(!changed(&caution, &alert, 6).iter().any(on_row));
    // The states differ from one another.
    assert!(!changed(&clear, &caution, 6).is_empty());
    assert!(!changed(&caution, &alert, 6).is_empty());
    let alerts = |dir: &Path| {
        String::from_utf8(oa_sealed::read(dir.join("out").join("wake-alerts.tsv")).unwrap())
            .unwrap()
    };
    let head = "OA_REGIONAL_WAKE_ALERTS\t2\ntime_ns\tfinal\tfollower\tleader\tevent\tend_reason\tgap_m\trequired_m\tbasis\n";
    assert_eq!(alerts(&clear), head);
    assert_eq!(alerts(&caution), head);
    let log = alerts(&alert);
    let lines: Vec<&str> = log.lines().collect();
    // One start, however many cutoffs it lasts; the run ends with the alert in force.
    assert_eq!(lines.len(), 3, "{log}");
    let fields: Vec<&str> = lines[2].split('\t').collect();
    assert_eq!(&fields[1..6], ["27", "ABC102", "ABC101", "START", "-"]);
    assert_eq!(fields[7], "12964.0");
    assert_eq!(fields[8], "NOW");
    assert!((fields[6].parse::<f64>().unwrap() - (REQUIRED_M - 400.0)).abs() < 0.2);
    let manifest =
        String::from_utf8(oa_sealed::read(alert.join("out").join("manifest.tsv")).unwrap())
            .unwrap();
    assert!(manifest.contains(&format!(
        "wake_alerts\twake-alerts.tsv\t{}\n",
        oa_sha256::to_hex(&oa_sha256::sha256(log.as_bytes()))
    )));
    for dir in [&clear, &caution, &alert, &off] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// A pair whose flights state no type is given no cue and the row says so; nothing else of the frame
// changes. The aircraft is never read as small.
// REQ: OA-DSP-156, OA-DSP-158
#[test]
fn a_pair_with_no_type_is_said_on_the_row_and_has_no_cue() {
    let (on, off) = (temp("notype-on"), temp("notype-off"));
    let text = rows(-400.0, false);
    run_rows(&on, Some(config(FILE)), &text);
    run_rows(&off, None, &text);
    let diff = changed(&on, &off, 6);
    assert!(!diff.is_empty(), "the status row says so");
    assert!(
        diff.iter().all(on_row),
        "no cue is drawn: {:?}",
        &diff[..diff.len().min(20)]
    );
    let log = String::from_utf8(oa_sealed::read(on.join("out").join("wake-alerts.tsv")).unwrap())
        .unwrap();
    assert_eq!(log.lines().count(), 2, "no alert without a cue");
    for dir in [&on, &off] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// A replay from the log draws the same frames, cue included.
// REQ: OA-DSP-157, OA-REG-078
#[test]
fn a_replay_draws_the_same_frames_with_a_cue() {
    let dir = temp("replay-cue");
    let c = config(FILE);
    let log = run_rows(&dir, Some(c), &rows(-400.0, true));
    let report = replay(&log, Some(c)).expect("the same file replays");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let _ = std::fs::remove_dir_all(&dir);
}
