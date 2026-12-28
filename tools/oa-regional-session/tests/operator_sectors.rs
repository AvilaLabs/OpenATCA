//! Sectors at the operated console: the commands a controller types, the refusals they get word
//! for word, the picture that follows the sectors a position holds, and a session rebuilt from its
//! input log and the same config file.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::ModelSource;
use oa_regional_session::operator::{
    parse_args, replay_input_log_with_sectors, run_script_session_with_sectors,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_path(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "oa-regional-console-sectors-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// The example recording's two flights are owned by SECTOR1; each unit holds its own sector.
const CONFIG: &str = "sector SECTOR1\nsector SECTOR2\nposition SECTOR1\nposition SECTOR2\n\
    assign SECTOR1 SECTOR1\nassign SECTOR2 SECTOR2\n";

fn config_file() -> PathBuf {
    let path = temp_path("config");
    fs::write(&path, CONFIG).unwrap();
    path
}

/// Runs `script` over the example recording; the journal of the session, the output and the log.
fn session(script: &str, config: Option<&Path>) -> (String, PathBuf, PathBuf) {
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
    run_script_session_with_sectors(
        &input,
        &output,
        &ModelSource::Synthetic,
        &script_path,
        Some(&log),
        None,
        config,
    )
    .expect("the console session runs");
    let journal = fs::read_to_string(output.join("operator.tsv")).unwrap();
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&script_path);
    (journal, output, log)
}

fn console_rows(journal: &str) -> Vec<String> {
    journal
        .lines()
        .filter(|line| line.starts_with("CONSOLE\t"))
        .map(|line| line.split('\t').nth(4).unwrap().to_owned())
        .collect()
}

fn cleanup(files: &[&Path], dir: &Path) {
    for file in files {
        let _ = fs::remove_file(file);
    }
    let _ = fs::remove_dir_all(dir);
}

fn frames(output: &Path) -> Vec<(String, Vec<u8>)> {
    let mut names: Vec<_> = fs::read_dir(output)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("frame-") && n.ends_with(".ppm"))
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|n| {
            let bytes = fs::read(output.join(&n)).unwrap();
            (n, bytes)
        })
        .collect()
}

// Derivation: both flights of the example are owned by SECTOR1, which unit 1 holds, so the plan of
// moving it to SECTOR2 has 2 flights, all given, and 2 now belong to SECTOR2. The first change is
// the first audited entry (AUDIT 3, behind the session's start and ACTOR 1). The undo is at the version the console saw (2) and is the next, so the sectors are at version 3. A repeated sector
// and an unknown one are refused and audited as entries 3 and 4.
// REQ: OA-FLT-063
#[test]
fn a_controller_lists_plans_moves_and_undoes_sectors_and_a_replay_agrees() {
    let config = config_file();
    let script = "NEXT\nNEXT\nACTOR 1\nSECTORS\nSECTORS PLAN MOVE SECTOR1 TO SECTOR2\n\
        SECTORS MOVE SECTOR1 TO SECTOR2\nSECTORS\nSECTORS UNDO\n\
        SECTORS MOVE SECTOR1,SECTOR1 TO SECTOR2\nSECTORS MOVE SECTOR9 TO SECTOR2\n\
        SECTORS MOVE SECTOR1 TO NOWHERE\nQUIT\n";
    let (journal, output, log) = session(script, Some(&config));
    let rows = console_rows(&journal);
    let sectors: Vec<_> = rows.iter().filter(|r| r.starts_with("SECTORS")).collect();
    // The console row holds 128 bytes: what does not fit is counted and every line is journaled.
    let expect = [
        "SECTORS V1 2 | SECTOR1 SECTOR1 V1 | SECTOR2 SECTOR2 V1",
        "SECTORS PLAN | FLIGHTS 2 GIVEN 2 OUTSIDE 0 NO OWNER 0 DOUBTFUL 0 | NOW SECTOR2 2 | HANDOFFS KEPT 0 NEED ACTION 0",
        "SECTORS MOVE ACCEPTED V2 AUDIT 3 | FLIGHTS 2 GIVEN 2 OUTSIDE 0 NO OWNER 0 DOUBTFUL 0 | NOW SECTOR2 2 | +1 MORE",
        "SECTORS V2 2 | SECTOR1 SECTOR2 V2 | SECTOR2 SECTOR2 V2",
        "SECTORS UNDO ACCEPTED V3 AUDIT 4 | FLIGHTS 2 GIVEN 2 OUTSIDE 0 NO OWNER 0 DOUBTFUL 0 | NOW SECTOR1 2 | +1 MORE",
        "SECTORS MOVE REFUSED: sector SECTOR1 is named twice; name each sector once",
        "SECTORS MOVE REFUSED: sector SECTOR9 is not registered; use a registered sector",
        "SECTORS MOVE REFUSED: the position is not registered; use a registered position",
    ];
    assert_eq!(sectors, expect.iter().collect::<Vec<_>>(), "{rows:#?}");
    assert!(journal.contains("SECTORLIST\t"));
    assert!(journal.contains("SECTORPLAN\t"));
    assert!(journal.contains("SECTORCHANGE\t6\tHANDOFFS KEPT 0 NEED ACTION 0\n"));
    // A replay from the log and the same config matches the live evidence; without the config it
    // differs at the first sector record.
    let evidence = PathBuf::from(format!("{}.evidence", log.display()));
    let report = replay_input_log_with_sectors(
        &log,
        &ModelSource::Synthetic,
        Some(&evidence),
        None,
        Some(&config),
    )
    .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let without =
        replay_input_log_with_sectors(&log, &ModelSource::Synthetic, Some(&evidence), None, None);
    assert!(without.unwrap_err().contains("differs"));
    cleanup(&[&log, &evidence, &config], &output);
}

// REQ: OA-FLT-063
#[test]
fn without_a_config_every_sector_command_is_refused_and_a_move_needs_an_actor_with_one() {
    let script = "NEXT\nNEXT\nACTOR 1\nSECTORS\nSECTORS PLAN MOVE A TO B\nSECTORS MOVE A TO B\n\
        SECTORS UNDO\nQUIT\n";
    let (journal, output, log) = session(script, None);
    let rows = console_rows(&journal);
    assert_eq!(
        rows.iter()
            .filter(|r| r.contains("sectors not configured; start with a sector config"))
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "sectors not configured; start with a sector config",
            "SECTORS PLAN REFUSED: sectors not configured; start with a sector config",
            "SECTORS MOVE REFUSED: sectors not configured; start with a sector config",
            "SECTORS UNDO REFUSED: sectors not configured; start with a sector config",
        ]
    );
    let config = config_file();
    let (journal2, output2, log2) = session(
        "NEXT\nNEXT\nSECTORS MOVE SECTOR1 TO SECTOR2\nQUIT\n",
        Some(&config),
    );
    assert!(journal2.contains("SECTORS requires an ACTOR; enter ACTOR 1 or ACTOR 2"));
    // A config with one position of any name: the position is typed by that name, and the row has
    // its number.
    let other = temp_path("other");
    fs::write(&other, "sector A\nposition P\nassign A P\n").unwrap();
    let (journal4, output4, log4) = session("NEXT\nNEXT\nACTOR P\nQUIT\n", Some(&other));
    assert!(console_rows(&journal4).iter().any(|r| r == "ACTOR 1"));
    for (l, o) in [(&log, &output), (&log2, &output2), (&log4, &output4)] {
        let evidence = PathBuf::from(format!("{}.evidence", l.display()));
        cleanup(&[l, &evidence], o);
    }
    cleanup(&[&config, &other], &output);
}

/// The sectors of [`CONFIG`] held by positions that carry other names.
const CONFIG_NAMED: &str = "sector SECTOR1\nsector SECTOR2\nposition POSA\nposition POS9\n\
    assign SECTOR1 POSA\nassign SECTOR2 POS9\n";

// Derivation: the console's position is the config's position of the actor's number, so a run
// under other position names draws every frame as the run whose positions are named as the two
// units, typed by number or by name, and neither draws the marks of a run with no config.
// REQ: OA-DSP-128
#[test]
fn a_console_scope_is_the_configs_position_of_the_actor_whatever_its_name() {
    let named = temp_path("named");
    fs::write(&named, CONFIG_NAMED).unwrap();
    let config = config_file();
    let by_number = "NEXT\nNEXT\nACTOR 1\nNEXT\nNEXT\nACTOR 2\nNEXT\nNEXT\nQUIT\n";
    let by_name = "NEXT\nNEXT\nACTOR POSA\nNEXT\nNEXT\nACTOR POS9\nNEXT\nNEXT\nQUIT\n";
    let plain = "NEXT\nNEXT\nNEXT\nNEXT\nNEXT\nNEXT\nQUIT\n";
    let (journal, renamed, renamed_log) = session(by_name, Some(&named));
    let (_, units, units_log) = session(by_number, Some(&config));
    let (_, base, base_log) = session(plain, None);
    let (r, u, b) = (frames(&renamed), frames(&units), frames(&base));
    assert_eq!((r.len(), u.len(), b.len()), (6, 6, 6));
    assert_eq!(r, u, "the names of the positions do not change the marks");
    assert_ne!(
        r[2..4],
        b[2..4],
        "and the scope of unit 1 draws its sectors"
    );
    let rows = console_rows(&journal);
    assert!(rows.iter().any(|row| row == "ACTOR 2"), "{rows:#?}");
    let evidence = PathBuf::from(format!("{}.evidence", renamed_log.display()));
    let report = replay_input_log_with_sectors(
        &renamed_log,
        &ModelSource::Synthetic,
        Some(&evidence),
        None,
        Some(&named),
    )
    .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    for (o, l) in [
        (&renamed, &renamed_log),
        (&units, &units_log),
        (&base, &base_log),
    ] {
        let evidence = PathBuf::from(format!("{}.evidence", l.display()));
        cleanup(&[l, &evidence], o);
    }
    cleanup(&[&config, &named], &base);
}

// Derivation: POS3 is the third position of a config of three, typed by its name; the move it
// enters is an audited entry, so the session's registry has principal 3, and moves ZAU27 to it.
// REQ: OA-FLT-094
#[test]
fn the_third_position_of_a_config_is_an_actor_of_the_session() {
    let three = temp_path("three");
    let text = "sector ZAU25\nsector ZAU26\nsector ZAU27\nposition POS1\nposition POS2\n\
        position POS3\nassign ZAU25 POS1\nassign ZAU26 POS1\nassign ZAU27 POS2\n";
    fs::write(&three, text).unwrap();
    let script = "NEXT\nNEXT\nACTOR POS3\nSECTORS MOVE ZAU27 TO POS3\nQUIT\n";
    let (journal, output, log) = session(script, Some(&three));
    let rows = console_rows(&journal);
    assert!(rows.iter().any(|row| row == "ACTOR 3"), "{rows:#?}");
    assert!(
        rows.iter()
            .any(|row| row.starts_with("SECTORS MOVE ACCEPTED V2 AUDIT ")),
        "{rows:#?}"
    );
    let evidence = PathBuf::from(format!("{}.evidence", log.display()));
    cleanup(&[&log, &evidence, &three], &output);
}

// Derivation: a replay given a config file with one more comment line has another digest; the
// first record of the log names the file the session ran under, so the replay is refused there, by
// the digests, and not only by later evidence.
// REQ: OA-FLT-063
#[test]
fn a_replay_given_another_sector_config_is_refused_by_name() {
    let config = config_file();
    let (_, output, log) = session("NEXT\nNEXT\nACTOR 1\nQUIT\n", Some(&config));
    let other = temp_path("other-config");
    fs::write(&other, format!("{CONFIG}# a comment\n")).unwrap();
    let evidence = PathBuf::from(format!("{}.evidence", log.display()));
    let error = replay_input_log_with_sectors(
        &log,
        &ModelSource::Synthetic,
        Some(&evidence),
        None,
        Some(&other),
    )
    .unwrap_err();
    assert!(
        error.contains("is not the one the log was written under"),
        "{error}"
    );
    // After the two rules, the start of the chain and that of the session.
    assert!(error.contains("record 4"), "{error}");
    cleanup(&[&log, &evidence, &config, &other], &output);
}

fn args(extra: &[&str]) -> Result<Option<PathBuf>, String> {
    let mut all: Vec<String> = [
        "--input",
        "i",
        "--out",
        "o",
        "--synthetic-model",
        "--script",
        "s",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    all.extend(extra.iter().map(|s| (*s).to_owned()));
    parse_args(&all).map(|o| o.sector_config)
}

// REQ: OA-FLT-063
#[test]
fn the_sector_config_is_one_file_named_once_and_a_bad_file_stops_the_run_by_line() {
    assert_eq!(args(&[]).unwrap(), None);
    assert_eq!(
        args(&["--sector-config", "sectors.txt"]).unwrap(),
        Some(PathBuf::from("sectors.txt"))
    );
    assert!(args(&["--sector-config", "a", "--sector-config", "b"]).is_err());
    assert_eq!(
        args(&["--sector-config"]).unwrap_err(),
        "--sector-config requires a value"
    );
    let bad = temp_path("bad");
    fs::write(&bad, "sector A\nsector A\n").unwrap();
    let input = temp_path("input");
    fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        &input,
    )
    .unwrap();
    let script = temp_path("script");
    fs::write(&script, "QUIT\n").unwrap();
    let output = temp_path("out");
    let error = run_script_session_with_sectors(
        &input,
        &output,
        &ModelSource::Synthetic,
        &script,
        None,
        None,
        Some(&bad),
    )
    .unwrap_err();
    assert!(
        error.ends_with(": sector config line 2: sector A is repeated; name each sector once")
            && error.starts_with(&bad.display().to_string()),
        "{error}"
    );
    cleanup(&[&bad, &input, &script], &output);
}

// Derivation: unit 1 is the position SECTOR1 and holds SECTOR1, which owns both flights, so with
// the config the picture marks them owned; after SECTOR1 moves to SECTOR2 the position holds no
// sector and they are marked not owned. The run with the move, the run without it and the run
// with no config agree on the frames before the owners are known and differ on the third, and a
// run with no config draws the frames it always did, whether or not ACTOR was typed.
// REQ: OA-DSP-128
#[test]
fn the_ownership_marks_follow_the_sectors_the_position_holds_and_no_config_changes_no_frame() {
    let nexts = |n: usize| "NEXT\n".repeat(n);
    let plain = format!("{}QUIT\n", nexts(6));
    let with_actor = format!("NEXT\nNEXT\nACTOR 1\n{}QUIT\n", nexts(4));
    let moved = format!(
        "NEXT\nNEXT\nACTOR 1\nSECTORS MOVE SECTOR1 TO SECTOR2\n{}QUIT\n",
        nexts(4)
    );
    let config = config_file();
    let (_, base, base_log) = session(&plain, None);
    let (_, actor_no_config, l1) = session(&with_actor, None);
    let (_, held, l2) = session(&with_actor, Some(&config));
    let (_, after_move, l3) = session(&moved, Some(&config));
    let base_frames = frames(&base);
    assert!(!base_frames.is_empty());
    assert_eq!(base_frames, frames(&actor_no_config));
    let held_frames = frames(&held);
    let moved_frames = frames(&after_move);
    assert_eq!(held_frames.len(), base_frames.len());
    assert_ne!(held_frames, base_frames, "a held sector draws as owned");
    // The first two frames come before the owners are corroborated and are the same in all runs;
    // the third is the first after the move, where the flights drawn owned are drawn not owned.
    assert_eq!(held_frames[..2], base_frames[..2]);
    assert_eq!(held_frames[..2], moved_frames[..2]);
    assert_ne!(
        held_frames[2], moved_frames[2],
        "a moved sector draws as not owned"
    );
    assert_ne!(
        held_frames[2], base_frames[2],
        "a held sector draws as owned"
    );
    assert_ne!(
        moved_frames[2], base_frames[2],
        "a position with no sector owns nothing, which is not the same as no scope"
    );
    for (o, l) in [
        (&base, &base_log),
        (&actor_no_config, &l1),
        (&held, &l2),
        (&after_move, &l3),
    ] {
        let evidence = PathBuf::from(format!("{}.evidence", l.display()));
        cleanup(&[l, &evidence], o);
    }
    cleanup(&[&config], &base);
}
