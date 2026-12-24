//! Special use airspace status at the operated console (OA-DSP-136, OA-DSP-136): `--sua-file FILE`,
//! `SUA area ACTIVE|INACTIVE`, the refusals a controller gets word for word, the audit record of
//! each, the outlines drawn for active areas, and a session rebuilt from its input log and the same
//! file. Off, a session is the session it was.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_airspace::core::model::{self, Model};
use oa_regional_session::cli::{synthetic_model, ModelSource};
use oa_regional_session::operator::{
    replay_input_log_with_files, run_script_session_with_files, ConsoleFiles,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_path(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "oa-regional-console-sua-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Adds one special use volume of four geodesic corners.
fn add_area(m: &mut Model, designation: &str, stratum: u8, time: u8, corners: [(i32, i32); 4]) {
    let intern = |m: &mut Model, text: &str| {
        let raw = u32::try_from(m.strings.offsets.len() - 1).unwrap();
        m.strings.text.push_str(text);
        m.strings
            .offsets
            .push(u32::try_from(m.strings.text.len()).unwrap());
        model::StrIx::new(raw)
    };
    let facility = intern(m, designation);
    let name = intern(m, &format!("{designation} AREA"));
    let start = u32::try_from(m.segments.via.len()).unwrap();
    for (lat, lon) in corners {
        m.segments.via.push(model::via::GEODESIC);
        m.segments.lat.push(lat);
        m.segments.lon.push(lon);
        m.segments.arc_lat.push(model::POS_NONE);
        m.segments.arc_lon.push(model::POS_NONE);
        m.segments.radius_m.push(0);
        m.segments.bearing_cdeg.push(model::NONE_U16);
    }
    let b = &mut m.boundaries;
    b.source.push(model::boundary_source::CIFP_UR);
    b.stratum.push(stratum);
    b.edge_interp.push(model::edge_interp::PER_SEGMENT);
    b.multiple.push(b'A');
    b.facility.push(facility);
    b.name.push(name);
    b.floor_ft.push(0);
    b.ceiling_ft.push(18_000);
    b.vertices.push(model::Span {
        start: model::VertexIx::new(0),
        len: 0,
    });
    b.segs.push(model::Span {
        start: model::SegIx::new(start),
        len: 4,
    });
    b.time_code.push(time);
    b.level.push(model::level::UNKNOWN);
    model::bit_push(&mut b.floor_agl, false);
    model::bit_push(&mut b.ceiling_agl, false);
    model::bit_push(&mut b.incomplete, false);
}

/// The synthetic adaptation with two special use areas near its centre (41.0, -87.0): a continuous
/// restricted area and a part-time warning area.
fn snapshot() -> PathBuf {
    let mut m = synthetic_model().unwrap();
    let square = |lat: i32, lon: i32| {
        let d = 1_000_000;
        [
            (lat - d, lon - d),
            (lat - d, lon + d),
            (lat + d, lon + d),
            (lat + d, lon - d),
        ]
    };
    add_area(
        &mut m,
        "3401A",
        model::stratum::SUA_RESTRICTED,
        model::time_code::CONTINUOUS,
        square(410_000_000, -870_000_000),
    );
    add_area(
        &mut m,
        "100",
        model::stratum::SUA_WARNING,
        model::time_code::PART_TIME,
        square(412_000_000, -868_000_000),
    );
    let path = temp_path("snapshot");
    fs::write(&path, oa_airspace::core::snapshot::encode(&m).unwrap()).unwrap();
    path
}

fn area_file(text: &str) -> PathBuf {
    let path = temp_path("areas");
    fs::write(&path, text).unwrap();
    path
}

struct Run {
    journal: String,
    output: PathBuf,
    log: PathBuf,
}

fn session(script: &str, snapshot: &Path, sua: Option<&Path>) -> Result<Run, String> {
    // The frames of two runs are compared, whatever the load of the machine was in each.
    oa_regional_session::host_faults::set_thread_frame_time(Some(1_000_000));
    let input = temp_path("input");
    fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        &input,
    )
    .unwrap();
    let script_path = temp_path("script");
    fs::write(&script_path, script).unwrap();
    let output = temp_path("out");
    let log = temp_path("log");
    let files = ConsoleFiles {
        sua_file: sua,
        ..ConsoleFiles::default()
    };
    let result = run_script_session_with_files(
        &input,
        &output,
        &ModelSource::Snapshot(snapshot.to_path_buf()),
        &script_path,
        Some(&log),
        None,
        &files,
    );
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&script_path);
    result?;
    let journal = fs::read_to_string(output.join("operator.tsv")).unwrap();
    Ok(Run {
        journal,
        output,
        log,
    })
}

fn console_rows(journal: &str) -> Vec<String> {
    journal
        .lines()
        .filter(|line| line.starts_with("CONSOLE\t"))
        .map(|line| line.split('\t').nth(4).unwrap().to_owned())
        .collect()
}

fn sua_rows(journal: &str) -> Vec<String> {
    console_rows(journal)
        .into_iter()
        .filter(|r| r.starts_with("SUA"))
        .collect()
}

fn frames(output: &Path) -> Vec<Vec<u8>> {
    let mut names: Vec<_> = fs::read_dir(output)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("frame-") && n.ends_with(".ppm"))
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|n| fs::read(output.join(&n)).unwrap())
        .collect()
}

fn entry_chain(run: &Run) -> String {
    let bytes = fs::read(run.output.join("entry-audit.log")).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// How many pixels of an 800 by 600 frame are the area colour, green (0x665DC6).
fn outline_pixels(ppm: &[u8]) -> usize {
    ppm[ppm.len() - 800 * 600 * 3..]
        .chunks_exact(3)
        .filter(|p| p == &[0x66, 0x5D, 0xC6])
        .count()
}

fn cleanup(run: &Run) {
    let evidence = PathBuf::from(format!("{}.evidence", run.log.display()));
    let _ = fs::remove_file(&run.log);
    let _ = fs::remove_file(evidence);
    let _ = fs::remove_dir_all(&run.output);
}

// Derivation: with no area file the run draws no outline and keeps no record, and the frames are
// those of a run that typed nothing; SUA is refused for want of a file and the refusal is audited.
// REQ: OA-DSP-136
#[test]
fn without_the_file_nothing_is_drawn_and_the_command_is_refused() {
    let snap = snapshot();
    let plain = session("NEXT\nNEXT\nNEXT\nQUIT\n", &snap, None).unwrap();
    let asked = session(
        "NEXT\nNEXT\nACTOR 1\nSUA R-3401A ACTIVE\nNEXT\nQUIT\n",
        &snap,
        None,
    )
    .unwrap();
    assert_eq!(
        sua_rows(&asked.journal),
        ["SUA REFUSED: this run was given no special use area file"]
    );
    assert_eq!(frames(&plain.output), frames(&asked.output));
    assert!(frames(&plain.output).iter().all(|f| outline_pixels(f) == 0));
    let evidence = fs::read_to_string(format!("{}.evidence", plain.log.display())).unwrap();
    assert!(!evidence.contains("sua file"), "{evidence}");
    cleanup(&plain);
    cleanup(&asked);
    let _ = fs::remove_file(&snap);
}

// Derivation: the file carries both areas. R-3401A is continuous, so it starts active and is drawn
// from the first frame; W-100 is part-time and starts unknown, so it is not. SUA W-100 ACTIVE is
// the first entry (AUDIT 3, behind the session's start and the ACTOR), SUA R-3401A INACTIVE the second; after them
// the frame has W-100's outline and not R-3401A's.
// REQ: OA-DSP-136
#[test]
fn a_controller_sets_an_area_and_the_next_frame_follows() {
    let snap = snapshot();
    let file = area_file("# both areas of the adaptation\nALL\n");
    let plain = session("NEXT\nNEXT\nNEXT\nNEXT\nQUIT\n", &snap, Some(&file)).unwrap();
    let moved = session(
        "NEXT\nNEXT\nACTOR 1\nSUA W-100 ACTIVE\nSUA R-3401A INACTIVE\nNEXT\nNEXT\nQUIT\n",
        &snap,
        Some(&file),
    )
    .unwrap();
    assert_eq!(
        sua_rows(&moved.journal),
        [
            "SUA UNIT 1 W-100 ACTIVE (WAS UNKNOWN) AUDIT 3",
            "SUA UNIT 1 R-3401A INACTIVE (WAS ACTIVE) AUDIT 4 (OVERRIDES SOURCE)"
        ]
    );
    let (a, b) = (frames(&plain.output), frames(&moved.output));
    assert_eq!(a[..2], b[..2], "nothing moved before the commands");
    assert!(outline_pixels(&a[1]) > 0, "the continuous area is drawn");
    assert!(outline_pixels(&b[2]) > 0, "the area set active is drawn");
    assert_ne!(a[2], b[2]);
    let chain = entry_chain(&moved);
    assert_eq!(chain.matches("SUA-V1").count(), 2, "{chain}");
    assert!(chain.contains("area\tW-100\nrequest\tACTIVE"), "{chain}");
    assert!(chain.contains("before\tUNKNOWN"), "{chain}");
    // A replay from the log and the same file reaches the same frames and chain.
    let evidence = PathBuf::from(format!("{}.evidence", moved.log.display()));
    let same = ConsoleFiles {
        sua_file: Some(&file),
        ..ConsoleFiles::default()
    };
    let report = replay_input_log_with_files(
        &moved.log,
        &ModelSource::Snapshot(snap.clone()),
        Some(&evidence),
        None,
        &same,
    )
    .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    // Without the file, or with another, the replay is refused by name at its first record.
    let none = replay_input_log_with_files(
        &moved.log,
        &ModelSource::Snapshot(snap.clone()),
        Some(&evidence),
        None,
        &ConsoleFiles::default(),
    );
    assert!(none.is_err(), "a replay without the file must be refused");
    let other = area_file("R-3401A\n");
    let other_files = ConsoleFiles {
        sua_file: Some(&other),
        ..ConsoleFiles::default()
    };
    let wrong = replay_input_log_with_files(
        &moved.log,
        &ModelSource::Snapshot(snap.clone()),
        Some(&evidence),
        None,
        &other_files,
    );
    assert!(
        wrong.is_err(),
        "a replay under another file must be refused"
    );
    cleanup(&plain);
    cleanup(&moved);
    for f in [&snap, &file, &other] {
        let _ = fs::remove_file(f);
    }
}

// Derivation: an area the run does not carry, a name that is not one, and no actor are each
// refused. The first two reach the engine and are audited as refused commands; the last has no
// position to act for and is the console's own refusal.
// REQ: OA-DSP-136
#[test]
fn a_command_the_run_cannot_take_is_refused_in_words() {
    let snap = snapshot();
    let file = area_file("R-3401A INACTIVE\n");
    let run = session(
        "NEXT\nNEXT\nSUA R-3401A ACTIVE\nACTOR 1\nSUA R-9999 ACTIVE\nSUA W-100 ACTIVE\nSUA R-3401A ACTIVE\nQUIT\n",
        &snap,
        Some(&file),
    )
    .unwrap();
    assert_eq!(
        sua_rows(&run.journal),
        [
            "SUA requires an ACTOR; enter ACTOR 1 or ACTOR 2",
            "SUA REFUSED: R-9999 is not an area this run carries",
            "SUA REFUSED: W-100 is not an area this run carries",
            "SUA UNIT 1 R-3401A ACTIVE (WAS INACTIVE) AUDIT 6"
        ]
    );
    let chain = entry_chain(&run);
    assert_eq!(chain.matches("result\trefused").count(), 2, "{chain}");
    assert_eq!(chain.matches("ENTRY REFUSED").count(), 1, "{chain}");
    cleanup(&run);
    let _ = fs::remove_file(&snap);
    let _ = fs::remove_file(&file);
}

// Derivation: a file naming an area the model lacks, a bad name, a bad status and an empty file
// each stop the start with the reason, before any output is made.
// REQ: OA-DSP-136
#[test]
fn a_bad_area_file_stops_the_start_with_its_reason() {
    let snap = snapshot();
    let cases: [(&str, &str); 4] = [
        ("R-9999\n", "which the airspace model lacks"),
        ("r-3401a\n", "is not an area name"),
        ("R-3401A SOMETIMES\n", "is not ACTIVE, INACTIVE or UNKNOWN"),
        ("# nothing\n", "names no area"),
    ];
    for (text, reason) in cases {
        let file = area_file(text);
        let err = session("NEXT\nQUIT\n", &snap, Some(&file)).err().unwrap();
        assert!(err.contains(reason), "{text:?}: {err}");
        let _ = fs::remove_file(&file);
    }
    let _ = fs::remove_file(&snap);
}
