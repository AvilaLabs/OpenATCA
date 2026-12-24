//! Track entries, departure release and auto-acquisition areas at the operated console (row w4-34,
//! OA-TRK-455 to 459, OA-FLT-086): the refusal of an aircraft another position owns, the audit
//! record of each entry, and a session rebuilt from its input log.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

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
        "oa-regional-console-track-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn snapshot() -> PathBuf {
    let path = temp_path("snapshot");
    fs::write(
        &path,
        oa_airspace::core::snapshot::encode(&synthetic_model().unwrap()).unwrap(),
    )
    .unwrap();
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

fn session(script: &str, snapshot: &Path, acq: Option<&Path>) -> Result<Run, String> {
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
        acquisition_file: acq,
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

fn rows(journal: &str, prefix: &str) -> Vec<String> {
    console_rows(journal)
        .into_iter()
        .filter(|r| r.starts_with(prefix))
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

fn cleanup(run: &Run) {
    let evidence = PathBuf::from(format!("{}.evidence", run.log.display()));
    let _ = fs::remove_file(&run.log);
    let _ = fs::remove_file(evidence);
    let _ = fs::remove_dir_all(&run.output);
}

fn journal_lines(journal: &str, word: &str) -> Vec<String> {
    journal
        .lines()
        .filter(|l| l.starts_with(word))
        .map(str::to_owned)
        .collect()
}

fn replay(run: &Run, snap: &Path, files: &ConsoleFiles<'_>) -> Result<String, String> {
    let evidence = PathBuf::from(format!("{}.evidence", run.log.display()));
    replay_input_log_with_files(
        &run.log,
        &ModelSource::Snapshot(snap.to_path_buf()),
        Some(&evidence),
        None,
        files,
    )
}

// Derivation: ABC101 is owned by SECTOR1 (unit 1). Unit 2 is refused every aircraft entry on it,
// each refusal audited; unit 1 takes a suspend and a drop. The chain holds one record for each of
// the five entries that reached it, and the log replays to the same evidence.
// REQ: OA-TRK-456
#[test]
fn another_positions_aircraft_is_refused_and_the_owner_is_taken_and_audited() {
    let snap = snapshot();
    let script =
        "NEXT\nNEXT\nACTOR 2\nSELECT ABC101\nTRACK DROP\nTRACK SUSPEND\nDEPARTURE RELEASE\n\
                  ACTOR 1\nSELECT ABC101\nTRACK SUSPEND\nTRACK DROP\nNEXT\nQUIT\n";
    let run = session(script, &snap, None).unwrap();
    let refused = journal_lines(&run.journal, "REFUSAL");
    let owned: Vec<_> = refused
        .iter()
        .filter(|l| l.contains("another position owns the aircraft"))
        .collect();
    assert_eq!(owned.len(), 3, "{refused:?}");
    let taken: Vec<String> = console_rows(&run.journal)
        .into_iter()
        .filter(|r| r.starts_with("TRACK UNIT 1") || r.starts_with("TRACK DROPPED"))
        .collect();
    assert_eq!(taken.len(), 2, "{taken:?}\n{refused:?}");
    assert!(
        taken[0].starts_with("TRACK UNIT 1 SUSPEND ABC101 AUDIT"),
        "{taken:?}"
    );
    assert!(
        taken[1].starts_with("TRACK DROPPED BY POSITION 1 ABC101 AUDIT"),
        "{taken:?}"
    );
    let chain = entry_chain(&run);
    assert_eq!(chain.matches("TRK-V1").count(), 5, "{chain}");
    assert_eq!(chain.matches("result\trefused").count(), 3, "{chain}");
    let report = replay(&run, &snap, &ConsoleFiles::default()).expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    cleanup(&run);
    let _ = fs::remove_file(&snap);
}

// Derivation: a track entry with no actor, no selection or a selection that went with the frame is
// refused in words, and no track entry reaches the chain.
// REQ: OA-TRK-456
#[test]
fn an_entry_with_no_actor_or_no_selection_is_refused_before_the_chain() {
    let snap = snapshot();
    let run = session(
        "NEXT\nNEXT\nTRACK DROP\nACTOR 1\nTRACK DROP\nSELECT ABC101\nNEXT\nTRACK DROP\nQUIT\n",
        &snap,
        None,
    )
    .unwrap();
    let refused = journal_lines(&run.journal, "REFUSAL");
    assert!(
        refused
            .iter()
            .any(|l| l.contains("TRACK requires an ACTOR")),
        "{refused:?}"
    );
    assert_eq!(
        refused
            .iter()
            .filter(|l| l.contains("TRACK requires a selected flight"))
            .count(),
        2,
        "{refused:?}"
    );
    assert_eq!(entry_chain(&run).matches("TRK-V1").count(), 0);
    cleanup(&run);
    let _ = fs::remove_file(&snap);
}

// Derivation: a release is made for a flight that waits to depart. ABC101's plan is active, so the
// release is taken; a second is refused; a withdraw ends it; a withdraw again is refused.
// REQ: OA-FLT-086
#[test]
fn a_departure_release_is_taken_once_and_withdrawn() {
    let snap = snapshot();
    let run = session(
        "NEXT\nNEXT\nACTOR 1\nSELECT ABC101\nDEPARTURE RELEASE\nDEPARTURE RELEASE\n\
         DEPARTURE WITHDRAW\nDEPARTURE WITHDRAW\nQUIT\n",
        &snap,
        None,
    )
    .unwrap();
    let taken = rows(&run.journal, "TRACK UNIT 1");
    assert_eq!(taken.len(), 2, "{taken:?}");
    assert!(
        taken[0].starts_with("TRACK UNIT 1 RELEASE ABC101"),
        "{taken:?}"
    );
    assert!(
        taken[1].starts_with("TRACK UNIT 1 WITHDRAW ABC101"),
        "{taken:?}"
    );
    let refused = journal_lines(&run.journal, "REFUSAL");
    assert!(
        refused.iter().any(|l| l.contains("already released")),
        "{refused:?}"
    );
    assert!(
        refused
            .iter()
            .any(|l| l.contains("no release to change or withdraw")),
        "{refused:?}"
    );
    assert!(replay(&run, &snap, &ConsoleFiles::default()).is_ok());
    cleanup(&run);
    let _ = fs::remove_file(&snap);
}

// Derivation: with an area file only the aircraft inside an area begin tracks. The synthetic scene
// flies at 41.0, -87.0 and east; an area far away takes none of it, so no flight is selectable;
// an area around the scene takes all of it and the frames are those of a run with no file.
// REQ: OA-TRK-459
#[test]
fn an_area_file_gates_acquisition_and_is_part_of_the_replay() {
    let snap = snapshot();
    let around = area_file(
        "AREA HERE 40.5,-87.5 40.5,-86.5 41.5,-86.5 41.5,-87.5\nAREA OTHER 10,10 10,11 11,11\n",
    );
    let far = area_file("AREA FAR 10,10 10,11 11,11\n");
    let plain = session("NEXT\nNEXT\nNEXT\nQUIT\n", &snap, None).unwrap();
    let inside = session("NEXT\nNEXT\nNEXT\nQUIT\n", &snap, Some(&around)).unwrap();
    assert_eq!(frames(&plain.output), frames(&inside.output));
    let outside = session("NEXT\nNEXT\nNEXT\nQUIT\n", &snap, Some(&far)).unwrap();
    assert_ne!(frames(&plain.output), frames(&outside.output));
    // The controller turns an area off and on, and the last one on cannot be turned off.
    let run = session(
        "NEXT\nNEXT\nACTOR 1\nACQ OTHER OFF\nACQ HERE OFF\nACQ OTHER ON\nACQ NOPE ON\nQUIT\n",
        &snap,
        Some(&around),
    )
    .unwrap();
    let taken = rows(&run.journal, "TRACK UNIT 1");
    assert_eq!(taken.len(), 2, "{taken:?}");
    assert_eq!(taken[0], "TRACK UNIT 1 AREA OTHER OFF AUDIT 3");
    let refused = journal_lines(&run.journal, "REFUSAL");
    assert!(
        refused.iter().any(|l| l.contains("last area on")),
        "{refused:?}"
    );
    assert!(
        refused.iter().any(|l| l.contains("no area of that name")),
        "{refused:?}"
    );
    // The replay under the same file matches; under none, or another, it is refused.
    let same = ConsoleFiles {
        acquisition_file: Some(&around),
        ..ConsoleFiles::default()
    };
    assert!(replay(&run, &snap, &same).is_ok());
    assert!(replay(&run, &snap, &ConsoleFiles::default()).is_err());
    let other = ConsoleFiles {
        acquisition_file: Some(&far),
        ..ConsoleFiles::default()
    };
    assert!(replay(&run, &snap, &other).is_err());
    // A malformed file stops the start with its line.
    let bad = area_file("AREA A 1,1 2,2\n");
    let err = session("NEXT\nQUIT\n", &snap, Some(&bad)).err().unwrap();
    assert!(
        err.contains("file line 1: an area needs at least 3 vertices"),
        "{err}"
    );
    for r in [&plain, &inside, &outside, &run] {
        cleanup(r);
    }
    for f in [&snap, &around, &far, &bad] {
        let _ = fs::remove_file(f);
    }
}

// Derivation: a coast track is for a flight not in surveillance (JO 7110.65 5-13-8). ABC101 is
// tracked, so its coast is refused in words, and a callsign no live flight holds is refused; neither
// reaches the chain as a taken entry, and nothing is held back from the aircraft's reports.
// REQ: OA-TRK-457
#[test]
fn a_coast_entry_for_a_tracked_flight_or_an_unknown_callsign_is_refused() {
    let snap = snapshot();
    let bad = session(
        "NEXT\nACTOR 1\nTRACK COAST ABC101 41.0,-87.0 60 0\nQUIT\n",
        &snap,
        None,
    );
    assert!(bad.err().unwrap().contains("age of 0 to 7200 seconds"));
    let run = session(
        "NEXT\nNEXT\nACTOR 1\nTRACK COAST ABC101 41.0,-87.0 60 360\nTRACK COAST ZZZ999 41.0,-87.0 60 360\nQUIT\n",
        &snap,
        None,
    )
    .unwrap();
    let refused = journal_lines(&run.journal, "REFUSAL");
    assert!(
        refused
            .iter()
            .any(|l| l.contains("the flight is in surveillance")),
        "{refused:?}"
    );
    assert!(
        refused
            .iter()
            .any(|l| l.contains("no live flight has that callsign")),
        "{refused:?}"
    );
    assert!(rows(&run.journal, "TRACK UNIT 1").is_empty());
    assert!(replay(&run, &snap, &ConsoleFiles::default()).is_ok());
    cleanup(&run);
    let _ = fs::remove_file(&snap);
}
