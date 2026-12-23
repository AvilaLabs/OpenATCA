//! Radar rows in a session's input (R3): the session computes the same with and without them,
//! publishes per-sensor counts and feed state each frame, and refuses a wrong site table before
//! it creates any output.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod common;
use common::RunCopiedBinary;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use oa_asterix::cat048::{Cat048, FlightLevel048, Polar, Trd048};
use oa_asterix::{encode_block, ms_to_time128, Block, Mode3a, SourceId};
use oa_regional_session::radar_input::{serialize_row, RadarRow, SITES_HEADER};

static CLI_PROCESS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

const SITES: &str = "sac\tsic\tname\tlat_deg\tlon_deg\theight_m\tperiod_s\tcoverage_nm\tbias_range_m\tbias_az_deg\n1\t0\t\t41.00000\t-87.00000\t30.0\t1\t200\t0.000\t0.00000\n1\t1\tORD\t41.50000\t-87.50000\t30.0\t1\t60\t0.000\t0.00000\n";

fn scratch(tag: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("oa-radar-{tag}-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    dir
}

fn block(sac: u8, sic: u8, time_ns: i64, rho: u16, code: Option<(u16, bool)>) -> Vec<u8> {
    let ms = u32::try_from(time_ns / 1_000_000).unwrap();
    let rec = Cat048 {
        source: SourceId { sac, sic },
        time_of_day: Some(ms_to_time128(ms)),
        descriptor: Some(Trd048 {
            typ: 2,
            simulated: true,
            ..Trd048::default()
        }),
        polar: Some(Polar { rho, theta: 4000 }),
        mode3a: code.map(|(code, garbled)| Mode3a {
            code,
            garbled,
            ..Mode3a::default()
        }),
        flight_level: Some(FlightLevel048 {
            not_validated: false,
            garbled: false,
            raw: 400,
        }),
        ..Cat048::default()
    };
    encode_block(&Block::Cat048(vec![rec])).unwrap()
}

fn marker_row(t: i64, sac: u8, sic: u8) -> String {
    let ms = u32::try_from(t / 1_000_000).unwrap();
    let rec = oa_asterix::cat034::Cat034 {
        source: SourceId { sac, sic },
        message_type: 1,
        time_of_day: Some(ms_to_time128(ms)),
        ..Default::default()
    };
    serialize_row(&RadarRow {
        receipt_ns: t,
        sac,
        sic,
        block: encode_block(&Block::Cat034(vec![rec])).unwrap(),
    })
}

fn radar_row(t: i64, sac: u8, sic: u8, rho: u16, code: Option<(u16, bool)>) -> String {
    serialize_row(&RadarRow {
        receipt_ns: t,
        sac,
        sic,
        block: block(sac, sic, t, rho, code),
    })
}

const BASE: &str = include_str!("../examples/synthetic-session.tsv");

/// The base recording with radar rows placed among its receipt groups (1 s to 8 s): after the
/// events at 1 s (at 1.5 s), at the same receipt as the events at 2 s (the tie), a garbled
/// code, an unknown source, and one after the last frame.
fn v2_text(digest: &str) -> String {
    v2_text_with(digest, &[])
}

/// As [`v2_text`], with `more` radar rows among the others, in receipt order.
fn v2_text_with(digest: &str, more: &[String]) -> String {
    let mut radar = vec![
        radar_row(1_500_000_000, 1, 0, 3000, Some((0o1200, false))),
        marker_row(1_500_000_000, 1, 0),
        radar_row(2_000_000_000, 1, 1, 900, Some((0o7777, true))),
        marker_row(2_000_000_000, 1, 1),
        radar_row(2_000_000_000, 1, 0, 3001, None),
        radar_row(4_500_000_000, 1, 0, 3002, None),
        marker_row(4_500_000_000, 1, 0),
        radar_row(5_000_000_000, 9, 9, 3000, None),
        radar_row(60_000_000_000, 1, 1, 900, None),
    ];
    radar.extend_from_slice(more);
    radar.sort_by_key(|r| radar_receipt(r));
    let mut out = format!("OA-RS\t2\nRADAR_SITES\t{digest}\tsites.tsv\n");
    let mut pending = radar.iter().peekable();
    for line in BASE.lines().skip(1) {
        let receipt: i64 = line.split('\t').nth(1).unwrap().parse().unwrap();
        // Radar rows strictly before an ordinary row come first; those at its receipt follow
        // the ordinary rows of that receipt.
        while let Some(r) = pending.next_if(|r| radar_receipt(r) < receipt) {
            out.push_str(r);
            out.push('\n');
        }
        out.push_str(line);
        out.push('\n');
    }
    for r in pending {
        out.push_str(r);
        out.push('\n');
    }
    out
}

fn radar_receipt(row: &str) -> i64 {
    row.split('\t').nth(1).unwrap().parse().unwrap()
}

fn digest() -> String {
    oa_sha256::to_hex(&oa_sha256::sha256(SITES.as_bytes()))
}

fn install(root: &Path) -> PathBuf {
    let exe = root.join("oa-regional-session");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &exe).unwrap();
    exe
}

fn run(exe: &Path, args: &[&str], input: &Path, out: &Path) -> std::process::Output {
    let mut command = Command::new(exe);
    command
        .args(args)
        .arg("--input")
        .arg(input)
        .arg("--out")
        .arg(out);
    if args.first() == Some(&"run") {
        // The base recording holds controller entries, which a run records on a chain.
        command
            .arg("--entry-audit")
            .arg(out.with_extension("entry-audit"));
    }
    command.output_retrying().unwrap()
}

// REQ: OA-REG-021, OA-REG-065
#[test]
fn the_ordinary_rows_of_a_radar_recording_are_the_base_recording_byte_for_byte() {
    // The tie rule of the fixture: the radar rows at 2 s follow the ordinary rows of 2 s.
    let text = v2_text(&digest());
    let lines: Vec<&str> = text.lines().collect();
    let pos = |f: &str| lines.iter().rposition(|l| l.contains(f)).unwrap();
    assert!(pos("RADAR\t2000000000\t1\t1") > pos("\t2000000000\t2000000000\t4\tSURVEILLANCE"));
    let side =
        oa_regional_session::radar_input::split(&text, |_| Ok(SITES.as_bytes().to_vec())).unwrap();
    assert_eq!(side.core_text(), BASE);
    assert_eq!(side.row_count(), 9);
    let _ = SITES_HEADER;
}

// REQ: OA-REG-021, OA-REG-020, OA-REG-065
#[test]
fn a_session_computes_the_same_with_radar_rows_and_publishes_radar_frames() {
    let _serial = CLI_PROCESS_LOCK.lock().unwrap();
    let root = scratch("same");
    let exe = install(&root);
    let v1 = root.join("base.tsv");
    fs::write(&v1, BASE).unwrap();
    let v2_dir = root.join("with");
    fs::create_dir(&v2_dir).unwrap();
    let v2 = v2_dir.join("radar.tsv");
    fs::write(&v2, v2_text(&digest())).unwrap();
    fs::write(v2_dir.join("sites.tsv"), SITES).unwrap();

    let (a, b) = (root.join("a"), root.join("b"));
    for (input, out) in [(&v1, &a), (&v2, &b)] {
        let r = run(&exe, &["run", "--synthetic-model"], input, out);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    }
    // Every frame, picture and report the base run wrote, the radar run wrote identically.
    let mut compared = 0;
    let mut differing = 0;
    for entry in fs::read_dir(&a).unwrap() {
        let name = entry.unwrap().file_name();
        let n = name.to_string_lossy().to_string();
        if matches!(n.as_str(), "manifest.tsv" | "COMPLETE" | "settings.tsv") {
            continue;
        }
        // A radar whose north markers stop for more than three of its 1 s scans is a lost feed
        // named by its site: from 6 s, when ORD (last marker at 2 s) is lost, a frame carries
        // its line and the files made of it differ. No frame before then does.
        let from = n
            .strip_prefix("frame-")
            .and_then(|rest| rest.get(..4))
            .and_then(|digits| digits.parse::<u32>().ok());
        if from.is_some_and(|second| second >= 6) {
            if fs::read(a.join(&name)).unwrap() != fs::read(b.join(&name)).unwrap() {
                differing += 1;
            }
            continue;
        }
        assert_eq!(
            fs::read(a.join(&name)).unwrap(),
            fs::read(b.join(&name)).unwrap(),
            "{n}"
        );
        compared += 1;
    }
    assert!(compared > 10, "{compared}");
    assert!(
        differing > 0,
        "the lost radar is published, so the frames from 6 s differ"
    );
    // The radar run has one more file; the settings differ by the radar lines alone.
    let extra: Vec<String> = fs::read_dir(&b)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .filter(|n| !a.join(n).exists())
        .collect();
    assert_eq!(extra, ["radar-frames.tsv"]);
    let sa = fs::read_to_string(a.join("settings.tsv")).unwrap();
    let sb = fs::read_to_string(b.join("settings.tsv")).unwrap();
    let radar_lines = format!(
        "radar_sites_sha256\t{}\nradar_rows\t9\nradar_use\tCOUNTED_NOT_TRACKED\n",
        digest()
    );
    assert_eq!(sb.replace(&radar_lines, ""), sa);
    assert_ne!(sb, sa);
    // The manifest binds the whole file (radar rows included) and the radar table; the marker
    // binds the manifest.
    let m = fs::read_to_string(b.join("manifest.tsv")).unwrap();
    let frames = fs::read(b.join("radar-frames.tsv")).unwrap();
    assert!(m.contains(&format!(
        "input_sha256\t{}\n",
        oa_sha256::to_hex(&oa_sha256::sha256(&fs::read(&v2).unwrap()))
    )));
    assert!(m.contains(&format!(
        "radar_frames\tradar-frames.tsv\t{}\n",
        oa_sha256::to_hex(&oa_sha256::sha256(&frames))
    )));
    assert_eq!(
        fs::read_to_string(b.join("COMPLETE")).unwrap().trim(),
        oa_sha256::to_hex(&oa_sha256::sha256(m.as_bytes()))
    );
    assert!(!fs::read_to_string(a.join("manifest.tsv"))
        .unwrap()
        .contains("radar"));

    // The frame table: state lines on change, per-sensor totals each minute, a totals line per
    // frame, final per-sensor totals and a trailer.
    let table = String::from_utf8(frames).unwrap();
    let lines: Vec<Vec<&str>> = table.lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(lines[0].join("\t"), "OA_REGIONAL_RADAR_FRAMES\t2");
    let of = |kind: &str| -> Vec<&Vec<&str>> { lines.iter().filter(|l| l[0] == kind).collect() };
    // Per sensor the states run UP then LOST; the markers were last at 4.5 s (1/0) and 2 s
    // (1/1), each lost three periods later. Up is first written at the 2 s frame.
    for (sic, last_marker) in [("0", "4500000000"), ("1", "2000000000")] {
        let mine: Vec<&Vec<&str>> = of("S")
            .into_iter()
            .filter(|l| l[3] == "1" && l[4] == sic)
            .collect();
        let states: Vec<&str> = mine.iter().map(|l| l[5]).collect();
        assert_eq!(states, ["UP", "LOST"], "sensor 1/{sic}");
        assert_eq!(mine[0][2], "2000000000");
        assert_eq!(mine[1][6], last_marker);
    }
    // Every frame has its totals line, and none counts a row after the last frame: the 60 s
    // radar row of 1/1 and the 9/9 row are not in any frame line.
    let frames_seen = of("F");
    assert!(frames_seen.len() >= 6);
    let last = frames_seen[frames_seen.len() - 1];
    assert_eq!(last[3], "2");
    assert_eq!(
        last[7], "7",
        "rows seen at the last frame: 5 of 1/0 and 2 of 1/1"
    );
    // Final per-sensor totals: 1/0 has 5 rows (3 plots, 2 markers), 1/1 has 3 (2 plots, a
    // garbled code dropped on one, 1 marker).
    let t = of("T");
    assert_eq!(t.len(), 2);
    assert_eq!(t[0][3..9], ["1", "0", "5", "3", "2", "0"]);
    assert_eq!(t[1][3..9], ["1", "1", "3", "2", "1", "0"]);
    assert_eq!(t[1][19], "1"); // mode_a_unusable
                               // Trailer: 9 radar rows; the 60 s row is after the last frame, the 9/9 row names no site.
    let end = table.lines().last().unwrap();
    assert_eq!(
        end.split('\t').collect::<Vec<_>>()[2..],
        ["9", "1", "1", "2", "0"]
    );
    fs::remove_dir_all(root).unwrap();
}

// REQ: OA-REG-008
#[test]
fn a_wrong_malformed_or_duplicate_site_table_refuses_the_session_before_any_output() {
    let _serial = CLI_PROCESS_LOCK.lock().unwrap();
    let root = scratch("refuse");
    let exe = install(&root);
    let dup = format!("{SITES}1\t0\t\t41.00000\t-87.00000\t30.0\t1\t200\t0.000\t0.00000\n");
    let cases: [(&str, String, &str); 4] = [
        (
            "wrong digest",
            SITES.replace("ORD", "ORX"),
            "digest differs",
        ),
        ("malformed", "not a table".to_owned(), "line 1"),
        ("duplicate", dup, "repeats SAC/SIC 1/0"),
        ("missing", String::new(), "radar site table"),
    ];
    for (i, (why, table, expect)) in cases.iter().enumerate() {
        let dir = root.join(format!("c{i}"));
        fs::create_dir(&dir).unwrap();
        let named = match *why {
            "wrong digest" | "missing" => digest(),
            _ => oa_sha256::to_hex(&oa_sha256::sha256(table.as_bytes())),
        };
        let input = dir.join("radar.tsv");
        fs::write(&input, v2_text(&named)).unwrap();
        if *why != "missing" {
            fs::write(dir.join("sites.tsv"), table).unwrap();
        }
        let out = dir.join("out");
        let r = run(&exe, &["run", "--synthetic-model"], &input, &out);
        assert!(!r.status.success(), "{why}");
        let err = String::from_utf8_lossy(&r.stderr);
        assert!(err.contains(expect), "{why}: {err}");
        assert!(!out.exists(), "{why}: no partial output");
    }
    fs::remove_dir_all(root).unwrap();
}

// REQ: OA-REG-021
#[test]
fn input_staging_reports_the_same_and_adds_the_radar_totals() {
    let _serial = CLI_PROCESS_LOCK.lock().unwrap();
    let root = scratch("stage");
    let exe = install(&root);
    let v1 = root.join("base.tsv");
    fs::write(&v1, BASE).unwrap();
    let dir = root.join("with");
    fs::create_dir(&dir).unwrap();
    let v2 = dir.join("radar.tsv");
    fs::write(&v2, v2_text(&digest())).unwrap();
    fs::write(dir.join("sites.tsv"), SITES).unwrap();
    let (a, b) = (root.join("a"), root.join("b"));
    for (input, out) in [(&v1, &a), (&v2, &b)] {
        let r = run(&exe, &["stage"], input, out);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    }
    assert_eq!(
        fs::read(a.join("session-report.tsv")).unwrap(),
        fs::read(b.join("session-report.tsv")).unwrap()
    );
    let totals = fs::read_to_string(b.join("radar-input.tsv")).unwrap();
    let lines: Vec<&str> = totals.lines().collect();
    assert_eq!(lines[0], "OA_REGIONAL_RADAR_INPUT\t1");
    // Sensor 1/0 sent 3 rows (all plots), 1/1 sent 2 (a garbled code dropped), and one row names
    // no site.
    assert_eq!(
        lines[2].split('\t').collect::<Vec<_>>()[..4],
        ["1", "0", "5", "3"]
    );
    assert_eq!(
        lines[3].split('\t').collect::<Vec<_>>()[..4],
        ["1", "1", "3", "2"]
    );
    assert_eq!(lines[3].split('\t').nth(16), Some("1"));
    assert_eq!(lines[4], "END\t9\t1");
    fs::remove_dir_all(root).unwrap();
}

// A radar row that does not parse is set aside by its line and the run goes on: the first frame's
// strip names it, the staged report lists it, and every other picture and the radar frames match
// the run without it.
// REQ: OA-REG-072
#[test]
fn a_bad_radar_row_is_set_aside_and_the_session_goes_on() {
    let _serial = CLI_PROCESS_LOCK.lock().unwrap();
    let root = scratch("aside");
    let exe = install(&root);
    let clean_text = v2_text(&digest());
    // The bad row goes right after the sites row, which is line 2, so it is line 3.
    let (head, tail) = clean_text.split_once("sites.tsv\n").unwrap();
    let dirty_text = format!("{head}sites.tsv\nRADAR\tx\t1\t0\taabbcc\n{tail}");
    let mut outs = Vec::new();
    for (name, text) in [
        ("clean", clean_text.as_str()),
        ("dirty", dirty_text.as_str()),
    ] {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("sites.tsv"), SITES).unwrap();
        fs::write(dir.join("radar.tsv"), text).unwrap();
        let out = root.join(format!("{name}-out"));
        let r = run(
            &exe,
            &["run", "--synthetic-model"],
            &dir.join("radar.tsv"),
            &out,
        );
        assert!(
            r.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&r.stderr)
        );
        let staged = root.join(format!("{name}-stage"));
        let r = run(&exe, &["stage"], &dir.join("radar.tsv"), &staged);
        assert!(
            r.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&r.stderr)
        );
        outs.push((out, staged));
    }
    let first = fs::read_to_string(outs[1].0.join("frame-0001.txt")).unwrap();
    assert!(first.contains("REFUSED LINE 3 INPUT INVALID"), "{first}");
    let report = fs::read_to_string(outs[1].1.join("session-report.tsv")).unwrap();
    assert!(report.contains("rows_set_aside\t1\nrow_set_aside\t3\tRadarBadRow\n"));
    let mut compared = 0;
    for entry in fs::read_dir(&outs[0].0).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().to_string();
        if (name.ends_with(".ppm") && name != "frame-0001.ppm") || name == "radar-frames.tsv" {
            assert_eq!(
                fs::read(outs[0].0.join(&name)).unwrap(),
                fs::read(outs[1].0.join(&name)).unwrap(),
                "{name}"
            );
            compared += 1;
        }
    }
    assert_eq!(compared, 10);
    assert_eq!(
        fs::read(outs[0].1.join("radar-input.tsv")).unwrap(),
        fs::read(outs[1].1.join("radar-input.tsv")).unwrap()
    );
    fs::remove_dir_all(root).unwrap();
}

// A line number the session reports is a line of the file the technician holds: an ordinary row
// after radar rows is named by its place in the version-2 file, not in the text without the radar
// rows, in the run's strip, the staged report and a stopping message.
// REQ: OA-REG-072
#[test]
fn a_bad_ordinary_row_after_radar_rows_is_named_by_its_file_line() {
    let _serial = CLI_PROCESS_LOCK.lock().unwrap();
    let root = scratch("fileline");
    let exe = install(&root);
    let clean = v2_text(&digest());
    let mut lines: Vec<&str> = clean.lines().collect();
    // Radar rows come before and between the ordinary rows, and three lines follow the bad row.
    let at = lines.len() - 3;
    assert!(
        lines[..at]
            .iter()
            .filter(|l| l.starts_with("RADAR\t"))
            .count()
            >= 4
    );
    lines.insert(at, "bad");
    let file_line = at + 1;
    // The first ordinary row again, long after its receipt: the order break stops the stage.
    let late = BASE.lines().nth(1).unwrap();
    for (name, row, stops) in [("aside", "bad", false), ("stop", late, true)] {
        let mut file = lines.clone();
        file[at] = row;
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("sites.tsv"), SITES).unwrap();
        fs::write(dir.join("radar.tsv"), file.join("\n") + "\n").unwrap();
        let input = dir.join("radar.tsv");
        let staged = run(
            &exe,
            &["stage"],
            &input,
            &root.join(format!("{name}-stage")),
        );
        if stops {
            let stderr = String::from_utf8_lossy(&staged.stderr);
            assert!(!staged.status.success());
            assert!(
                stderr.contains(&format!("receipt time moved backward at line {file_line};")),
                "{stderr}"
            );
            continue;
        }
        assert!(staged.status.success());
        let report = fs::read_to_string(
            root.join(format!("{name}-stage"))
                .join("session-report.tsv"),
        )
        .unwrap();
        assert!(
            report.contains(&format!("row_set_aside\t{file_line}\tBadFieldCount\n")),
            "{report}"
        );
        let out = root.join(format!("{name}-out"));
        let r = run(&exe, &["run", "--synthetic-model"], &input, &out);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        let strips: String = fs::read_dir(&out)
            .unwrap()
            .filter_map(|e| {
                let p = e.unwrap().path();
                p.extension().is_some_and(|x| x == "txt").then_some(p)
            })
            .map(|p| fs::read_to_string(p).unwrap())
            .collect();
        assert!(
            strips.contains(&format!("REFUSED LINE {file_line} INPUT INVALID")),
            "no strip names line {file_line}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

// A recording with radar, run with `--radar-fusion`, is fused: the settings say so, the radar
// frames are still published, the input log carries the radar setup and rows and replays, and
// without the option the same recording runs as it did (R4, OA-REG-098).
// REQ: OA-REG-098
#[test]
fn radar_fusion_is_an_option_of_a_radar_recording_and_leaves_the_default_run_alone() {
    let _serial = CLI_PROCESS_LOCK.lock().unwrap();
    let root = scratch("fusion");
    let exe = install(&root);
    let dir = root.join("with");
    fs::create_dir(&dir).unwrap();
    let v2 = dir.join("radar.tsv");
    fs::write(&v2, v2_text(&digest())).unwrap();
    fs::write(dir.join("sites.tsv"), SITES).unwrap();
    let v1 = root.join("base.tsv");
    fs::write(&v1, BASE).unwrap();

    let plain = root.join("plain");
    let r = run(&exe, &["run", "--synthetic-model"], &v2, &plain);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    assert!(fs::read_to_string(plain.join("settings.tsv"))
        .unwrap()
        .contains("radar_use\tCOUNTED_NOT_TRACKED\n"));

    for (flags, word) in [
        (&["--radar-fusion"][..], "FUSED_REGISTRATION_OFF"),
        (
            &["--radar-fusion", "--radar-registration"][..],
            "FUSED_REGISTRATION_ON",
        ),
    ] {
        let out = root.join(word);
        let log = root.join(format!("{word}.log"));
        let mut args = vec!["run", "--synthetic-model"];
        args.extend_from_slice(flags);
        args.push("--input-log");
        let log_text = log.to_string_lossy().to_string();
        args.push(&log_text);
        let r = run(&exe, &args, &v2, &out);
        assert!(
            r.status.success(),
            "{word}: {}",
            String::from_utf8_lossy(&r.stderr)
        );
        let settings = fs::read_to_string(out.join("settings.tsv")).unwrap();
        assert!(
            settings.contains(&format!("radar_use\t{word}\n")),
            "{settings}"
        );
        assert!(out.join("radar-frames.tsv").exists());
        // The log holds the setup record (tag 34) and a radar record (tag 35).
        let bytes = fs::read(&log).unwrap();
        assert!(bytes.len() > 40);
    }

    // Registration needs fusion, and fusion needs a recording with radar.
    let out = root.join("bad1");
    let r = run(
        &exe,
        &["run", "--synthetic-model", "--radar-registration"],
        &v2,
        &out,
    );
    assert!(!r.status.success());
    assert!(!out.exists());
    let out = root.join("bad2");
    let r = run(
        &exe,
        &["run", "--synthetic-model", "--radar-fusion"],
        &v1,
        &out,
    );
    assert!(!r.status.success());
    assert!(String::from_utf8_lossy(&r.stderr).contains("needs a version-2 recording"));
    assert!(!out.exists());
    fs::remove_dir_all(root).unwrap();
}

// A radar session knows a radar's loss from the rows it is given (JO 7110.65 13-1-16). The same
// recording with ORD's north markers kept to 8 s gives the same frames as the one where they stop
// at 2 s until the radar is lost (from 6 s, three 1 s scans on), and different ones from then on;
// the session was told nothing but the rows (the log replay is drilled in the input-log radar tests).
// REQ: OA-DIF-037, OA-DIF-040
#[test]
fn a_fusion_session_shows_a_radar_lost_when_its_markers_stop_from_the_rows_alone() {
    let _serial = CLI_PROCESS_LOCK.lock().unwrap();
    let root = scratch("lostfusion");
    let exe = install(&root);
    let kept: Vec<String> = (3..=8)
        .map(|second| marker_row(second * 1_000_000_000, 1, 1))
        .collect();
    let mut outs = Vec::new();
    for (name, more) in [("stops", Vec::new()), ("kept", kept)] {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        let input = dir.join("radar.tsv");
        fs::write(&input, v2_text_with(&digest(), &more)).unwrap();
        fs::write(dir.join("sites.tsv"), SITES).unwrap();
        let out = root.join(format!("{name}-out"));
        let log = root.join(format!("{name}.log"));
        let log_text = log.to_string_lossy().to_string();
        let args = [
            "run",
            "--synthetic-model",
            "--radar-fusion",
            "--input-log",
            &log_text,
        ];
        let r = run(&exe, &args, &input, &out);
        assert!(
            r.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&r.stderr)
        );
        outs.push(out);
    }
    let image =
        |out: &Path, second: u32| fs::read(out.join(format!("frame-{second:04}.ppm"))).unwrap();
    for second in [3, 4, 5] {
        assert_eq!(
            image(&outs[0], second),
            image(&outs[1], second),
            "{second} s"
        );
    }
    for second in [7, 8] {
        assert_ne!(
            image(&outs[0], second),
            image(&outs[1], second),
            "{second} s"
        );
    }
    fs::remove_dir_all(root).unwrap();
}
