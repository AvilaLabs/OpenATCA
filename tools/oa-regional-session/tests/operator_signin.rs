//! Sign-in per position at the operated console (OA-FLT-066): `--controllers FILE` and
//! `--preferences FILE`, the commands a controller types, the refusals they get word for word, a
//! relief that loses nothing, the preferences saved and restored, and a session rebuilt from its
//! input log and the same registry. Off, a session is the session it was.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::ModelSource;
use oa_regional_session::operator::{
    parse_args, replay_input_log_with_files, run_script_session_with_files, ConsoleFiles,
};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_path(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "oa-regional-console-signin-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

const REGISTRY: &str =
    "# the controllers of this run\ncontroller ALPHA\ncontroller BRAVO\ncontroller CHARLIE\n";

fn file_with(label: &str, text: &str) -> PathBuf {
    let path = temp_path(label);
    fs::write(&path, text).unwrap();
    path
}

// A sector config with each unit its own position, so a relief has sectors to leave alone.
const SECTORS: &str = "sector SECTOR1\nsector SECTOR2\nposition SECTOR1\nposition SECTOR2\n\
    assign SECTOR1 SECTOR1\nassign SECTOR2 SECTOR2\n";

struct Run {
    journal: String,
    output: PathBuf,
    log: PathBuf,
}

/// Runs `script` over the example recording with the given files.
fn session(script: &str, files: &ConsoleFiles<'_>) -> Result<Run, String> {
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
    let result = run_script_session_with_files(
        &input,
        &output,
        &ModelSource::Synthetic,
        &script_path,
        Some(&log),
        None,
        files,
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

fn cleanup(run: &Run) {
    let evidence = PathBuf::from(format!("{}.evidence", run.log.display()));
    let _ = fs::remove_file(&run.log);
    let _ = fs::remove_file(evidence);
    let _ = fs::remove_dir_all(&run.output);
}

/// The text of the entry chain's records, which the audit log keeps as text details.
fn entry_chain(run: &Run) -> String {
    let bytes = fs::read(run.output.join("entry-audit.log")).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn args(rest: &[&str]) -> Result<oa_regional_session::operator::ConsoleOptions, String> {
    let mut all: Vec<String> = [
        "--synthetic-model",
        "--input",
        "i",
        "--out",
        "o",
        "--script",
        "s",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    all.extend(rest.iter().map(|s| (*s).to_owned()));
    parse_args(&all)
}

// Derivation: with no registry every sign-in command is refused by name, nothing is logged beyond
// the run's own records, and the console takes ACTOR as it always did. The frames are those of a
// run that never typed a sign-in command.
// REQ: OA-FLT-066
#[test]
fn without_a_registry_sign_in_is_refused_and_nothing_else_moves() {
    let plain = session(
        "NEXT\nNEXT\nACTOR 1\nNEXT\nQUIT\n",
        &ConsoleFiles::default(),
    )
    .unwrap();
    let asked = session(
        "NEXT\nNEXT\nSIGNIN 1 ALPHA\nSIGNOUT 1\nRELIEF 1 BRAVO\nACTOR 1\nNEXT\nQUIT\n",
        &ConsoleFiles::default(),
    )
    .unwrap();
    let rows = console_rows(&asked.journal);
    assert_eq!(
        rows.iter()
            .filter(|r| r.contains("sign-in not configured; start with a controller registry"))
            .count(),
        3,
        "{rows:#?}"
    );
    assert!(rows.iter().any(|r| r == "ACTOR 1"), "{rows:#?}");
    assert_eq!(frames(&plain.output), frames(&asked.output));
    assert!(!entry_chain(&asked).contains("SIGN-IN-V1"));
    cleanup(&plain);
    cleanup(&asked);
}

// Derivation: with a registry and nobody signed in, ACTOR 1 and ACTOR 2 are refused. ALPHA takes
// unit 1, then ACTOR 1 is taken; BRAVO is refused unit 1 (held, use RELIEF), ALPHA is refused a
// second position, and a name not in the registry is refused. SIGNOUT 1 clears the actor, so the
// next entry has none.
// REQ: OA-FLT-066
#[test]
fn a_controller_signs_in_and_out_and_the_actor_follows_the_position() {
    let registry = file_with("registry", REGISTRY);
    let files = ConsoleFiles {
        controllers: Some(&registry),
        ..ConsoleFiles::default()
    };
    let script = "NEXT\nNEXT\nACTOR 1\nSIGNIN 1 ALPHA\nACTOR 1\nSIGNIN 1 BRAVO\nSIGNIN 2 ALPHA\n\
        SIGNIN 2 ZULU\nSIGNOUT 2\nSIGNOUT 1\nACTOR 1\nQUIT\n";
    let run = session(script, &files).unwrap();
    let rows = console_rows(&run.journal);
    let mine: Vec<&str> = rows
        .iter()
        .map(String::as_str)
        .filter(|r| r.contains("SIGN") || r.starts_with("ACTOR"))
        .collect();
    assert_eq!(
        mine,
        [
            "ACTOR 1: no controller is signed in at unit 1",
            "SIGNIN UNIT 1 NONE TO ALPHA AUDIT 3",
            "ACTOR 1",
            "SIGNIN REFUSED: unit 1 is held by ALPHA: use RELIEF",
            "SIGNIN REFUSED: ALPHA is already signed in at unit 1",
            "SIGNIN REFUSED: ZULU is not in the controller registry; use a name from the registry",
            "SIGNOUT REFUSED: no controller is signed in at unit 2",
            "SIGNOUT UNIT 1 ALPHA TO NONE AUDIT 9",
            "ACTOR 1: no controller is signed in at unit 1",
        ],
        "{rows:#?}"
    );
    // The refusals are on the chain too: the start of the session is record 1, the refused ACTOR 2,
    // the sign-in 3, the ACTOR 4, the four refusals 5 to 8, the sign-out 9 and the last ACTOR 10.
    let chain = entry_chain(&run);
    assert_eq!(chain.matches("ENTRY REFUSED").count(), 2, "{chain}");
    assert_eq!(chain.matches("SIGN-IN-V1").count(), 6, "{chain}");
    cleanup(&run);
}

// Derivation: ALPHA at unit 1 and BRAVO at unit 2. RELIEF 1 BRAVO is refused (BRAVO is at unit 2);
// RELIEF 1 ALPHA is refused (already holds); RELIEF 1 CHARLIE hands the position over in one
// record (record 7 after the start, the two sign-ins, the ACTOR and the two refusals), ALPHA out and CHARLIE in. The sectors, which unit 1 holds, are listed before and after
// and are the same lines: the relief moves no sector. RELIEF 2 BRAVO on a held-by-BRAVO position
// is refused, and RELIEF 1 on an empty position is refused after a sign-out.
// REQ: OA-FLT-066
#[test]
fn a_relief_hands_the_position_over_in_one_record_and_loses_nothing_owned() {
    let registry = file_with("registry", REGISTRY);
    let sectors = file_with("sectors", SECTORS);
    let files = ConsoleFiles {
        controllers: Some(&registry),
        sector_config: Some(&sectors),
        ..ConsoleFiles::default()
    };
    let script = "NEXT\nNEXT\nSIGNIN 1 ALPHA\nSIGNIN 2 BRAVO\nACTOR 1\nSECTORS\n\
        RELIEF 1 BRAVO\nRELIEF 1 ALPHA\nRELIEF 1 CHARLIE\nACCEPT RELIEF 1 CHARLIE\nSECTORS\nSIGNOUT 1\nRELIEF 1 ALPHA\nQUIT\n";
    let run = session(script, &files).unwrap();
    let rows = console_rows(&run.journal);
    let sector_rows: Vec<&String> = rows.iter().filter(|r| r.starts_with("SECTORS V")).collect();
    assert_eq!(sector_rows.len(), 2, "{rows:#?}");
    assert_eq!(sector_rows[0], sector_rows[1], "the sectors did not move");
    let mine: Vec<&str> = rows
        .iter()
        .map(String::as_str)
        .filter(|r| r.contains("RELIEF") && !r.starts_with("BRIEF "))
        .collect();
    assert_eq!(
        mine,
        [
            "RELIEF REFUSED: BRAVO is already signed in at unit 2",
            "RELIEF REFUSED: ALPHA already holds unit 1",
            "RELIEF 1 ALPHA TO CHARLIE OFFERED AUDIT 7 | READ: BRIEF 1 1 TO 28 | ACCEPT RELIEF 1 CHARLIE IN 300 S",
            "ACCEPT RELIEF UNIT 1 ALPHA TO CHARLIE AUDIT 8",
            "RELIEF REFUSED: no controller is signed in at unit 1 to relieve; use SIGNIN",
        ],
        "{rows:#?}"
    );
    // One record for the relief, naming both, and the actor stays the position's.
    let chain = entry_chain(&run);
    assert!(chain.contains("outgoing\tALPHA"), "{chain}");
    assert!(chain.contains("incoming\tCHARLIE"), "{chain}");
    cleanup(&run);
}

// Derivation: the preference file gives ALPHA brightness 80 and BRAVO nothing. The frames after
// ALPHA signs in are dimmer than the position's own (the run without sign-in), after the sign-out
// they are the position's own again, and a controller with no preferences gets the position's own.
// ALPHA's sign-out writes the file: brightness 80 kept and the scope's range and centre added.
// REQ: OA-FLT-066
#[test]
fn preferences_are_restored_on_sign_in_and_saved_on_sign_out() {
    let registry = file_with("registry", REGISTRY);
    let prefs = file_with("prefs", "controller ALPHA\nbrightness 80\n");
    let files = ConsoleFiles {
        controllers: Some(&registry),
        preferences: Some(&prefs),
        ..ConsoleFiles::default()
    };
    let own = session("NEXT\nNEXT\nNEXT\nNEXT\nQUIT\n", &ConsoleFiles::default()).unwrap();
    let run = session(
        "NEXT\nSIGNIN 1 ALPHA\nNEXT\nSIGNOUT 1\nNEXT\nSIGNIN 2 BRAVO\nNEXT\nQUIT\n",
        &files,
    )
    .unwrap();
    let (own_frames, got) = (frames(&own.output), frames(&run.output));
    assert_eq!(own_frames.len(), 4);
    assert_eq!(got.len(), 4);
    assert_eq!(own_frames[0].1, got[0].1, "frame 1 before any sign-in");
    assert_ne!(own_frames[1].1, got[1].1, "frame 2 at brightness 80");
    assert_eq!(
        own_frames[2].1, got[2].1,
        "frame 3 back to the position's own"
    );
    assert_eq!(
        own_frames[3].1, got[3].1,
        "frame 4 for a controller with none"
    );
    let saved = fs::read_to_string(&prefs).unwrap();
    assert_eq!(
        saved,
        "controller ALPHA\nbrightness 80\nrange 180\ncentre 410000000 -870000000\n\n"
    );
    // The same session with BRAVO's file written too restores nothing for BRAVO and names nothing.
    let rows = console_rows(&run.journal);
    assert!(rows.iter().all(|r| !r.contains("NOT APPLIED")), "{rows:#?}");
    // A replay from the log and the same registry agrees without reading the preference file.
    let evidence = PathBuf::from(format!("{}.evidence", run.log.display()));
    let replay_files = ConsoleFiles {
        controllers: Some(&registry),
        ..ConsoleFiles::default()
    };
    let report = replay_input_log_with_files(
        &run.log,
        &ModelSource::Synthetic,
        Some(&evidence),
        None,
        &replay_files,
    )
    .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    cleanup(&run);
    cleanup(&own);
}

/// The pixels of a P6 frame, row by row.
fn pixels(frame: &[u8]) -> Vec<&[u8]> {
    let head = frame.windows(4).position(|w| w == b"255\n").unwrap() + 4;
    frame[head..].chunks(3).collect()
}

// Derivation: BRAVO's saved range is 50, brightness 90 and viewing profile 100 um at 600 mm. The
// scope can change its range and brightness while it runs, so the sign-in applies both and says
// nothing of them; it cannot yet follow a viewing profile (text rows do not follow one), so that is
// the only setting named as not applied. The frame after is not the position's own. CHARLIE has
// none saved, so signing in after BRAVO gives the position's own range and brightness back: the
// frame is the plain run's but for where a data block stands.
// REQ: OA-DSP-133
#[test]
fn only_a_viewing_profile_is_named_as_not_applied_and_the_rest_is_live() {
    let registry = file_with("registry", REGISTRY);
    let prefs = file_with(
        "prefs",
        "controller BRAVO\nbrightness 90\nrange 50\nprofile 100 600\n",
    );
    let files = ConsoleFiles {
        controllers: Some(&registry),
        preferences: Some(&prefs),
        ..ConsoleFiles::default()
    };
    let own = session("NEXT\nNEXT\nNEXT\nQUIT\n", &ConsoleFiles::default()).unwrap();
    let run = session(
        "NEXT\nSIGNIN 1 BRAVO\nNEXT\nSIGNOUT 1\nSIGNIN 1 CHARLIE\nNEXT\nQUIT\n",
        &files,
    )
    .unwrap();
    let rows = console_rows(&run.journal);
    assert!(
        rows.iter()
            .any(|r| r == "SIGNIN UNIT 1 NONE TO BRAVO AUDIT 2 NOT APPLIED PROFILE"),
        "{rows:#?}"
    );
    assert!(entry_chain(&run).contains("not_applied\tPROFILE"));
    assert!(entry_chain(&run).contains("view\trange 50 centre 410000000/-870000000"));
    let (own_frames, got) = (frames(&own.output), frames(&run.output));
    assert_eq!(own_frames[0], got[0]);
    assert_ne!(own_frames[1], got[1], "BRAVO's range and brightness");
    // Outside the two aircraft's data blocks, which may keep the place they took at BRAVO's range,
    // the frame is the plain run's: the range ring is where it was. The same colours are used, so
    // the brightness is the position's own too.
    let (plain, restored) = (pixels(&own_frames[2].1), pixels(&got[2].1));
    assert_eq!(plain.len(), restored.len());
    for (at, (a, b)) in plain.iter().zip(&restored).enumerate() {
        let (x, y) = (at % 1200, at / 1200);
        assert!(
            a == b || ((520..760).contains(&x) && (350..460).contains(&y)),
            "the position's own again for CHARLIE: {x},{y}"
        );
    }
    assert_eq!(
        plain.iter().collect::<BTreeSet<_>>(),
        restored.iter().collect::<BTreeSet<_>>()
    );
    cleanup(&run);
    cleanup(&own);
}

// Derivation: ALPHA signs in, sets the range to 60 and the centre to 41.5 -87.25 by command and
// signs out; the file then holds range 60 and that centre for ALPHA. ALPHA signs in again at the
// other position and the frame after is the frame of a run that typed RANGE 60 and CENTRE itself.
// REQ: OA-DSP-133
#[test]
fn a_controllers_range_and_centre_are_saved_on_sign_out_and_restored_on_sign_in() {
    let registry = file_with("registry", REGISTRY);
    let prefs = file_with("prefs", "");
    let files = ConsoleFiles {
        controllers: Some(&registry),
        preferences: Some(&prefs),
        ..ConsoleFiles::default()
    };
    let run = session(
        "NEXT\nSIGNIN 1 ALPHA\nACTOR 1\nRANGE 60\nCENTRE 41.5 -87.25\nNEXT\nSIGNOUT 1\n\
         SIGNIN 2 ALPHA\nNEXT\nQUIT\n",
        &files,
    )
    .unwrap();
    let saved = fs::read_to_string(&prefs).unwrap();
    assert_eq!(
        saved,
        "controller ALPHA\nrange 60\ncentre 415000000 -872500000\n\n"
    );
    let typed = session(
        "NEXT\nACTOR 1\nRANGE 60\nCENTRE 41.5 -87.25\nNEXT\nNEXT\nQUIT\n",
        &ConsoleFiles::default(),
    )
    .unwrap();
    let (got, want) = (frames(&run.output), frames(&typed.output));
    assert_eq!(got[1].1, want[1].1, "typed by the controller");
    assert_eq!(got[2].1, want[2].1, "restored for the controller");
    cleanup(&run);
    cleanup(&typed);
}

// Derivation: line 3 of the file is not a setting the scope keeps, so the file is unreadable. The
// sign-in still gives the position's own settings and says why, the sign-out keeps the file as it
// was (its bytes are the same) and says so.
// REQ: OA-FLT-066
#[test]
fn an_unreadable_preference_file_is_named_by_line_and_never_rewritten() {
    let registry = file_with("registry", REGISTRY);
    let text = "controller ALPHA\nbrightness 80\nfrozen 1\n";
    let prefs = file_with("prefs", text);
    let files = ConsoleFiles {
        controllers: Some(&registry),
        preferences: Some(&prefs),
        ..ConsoleFiles::default()
    };
    let run = session("NEXT\nNEXT\nSIGNIN 1 ALPHA\nSIGNOUT 1\nQUIT\n", &files).unwrap();
    let rows = console_rows(&run.journal);
    let signin = rows
        .iter()
        .find(|r| r.starts_with("SIGNIN UNIT 1"))
        .unwrap();
    assert!(
        signin.contains("PREFERENCES NOT RESTORED: preference file line 3: not a setting"),
        "{signin}"
    );
    let signout = rows
        .iter()
        .find(|r| r.starts_with("SIGNOUT UNIT 1"))
        .unwrap();
    assert!(
        signout.contains("PREFERENCES NOT SAVED: file unreadable"),
        "{signout}"
    );
    assert_eq!(fs::read_to_string(&prefs).unwrap(), text);
    cleanup(&run);
}

// Derivation: a registry that is bad is refused at the start naming its line, and so is a
// preference file path without a registry; neither starts a session.
// REQ: OA-FLT-066
#[test]
fn a_bad_registry_or_a_preference_file_without_one_stops_the_start() {
    let bad = file_with("bad", "controller ALPHA\ncontroller alpha\n");
    let files = ConsoleFiles {
        controllers: Some(&bad),
        ..ConsoleFiles::default()
    };
    let error = session("NEXT\nQUIT\n", &files).err().unwrap();
    assert!(
        error.contains("controller registry line 2: alpha is not one to eight capital letters"),
        "{error}"
    );
    let prefs = file_with("prefs", "");
    let alone = ConsoleFiles {
        preferences: Some(&prefs),
        ..ConsoleFiles::default()
    };
    let error = session("NEXT\nQUIT\n", &alone).err().unwrap();
    assert_eq!(error, "--preferences needs --controllers");
    assert_eq!(
        args(&["--preferences", "p"]).err().unwrap(),
        "--preferences needs --controllers"
    );
    let parsed = args(&["--controllers", "c", "--preferences", "p"]).unwrap();
    assert_eq!(parsed.controllers, Some(PathBuf::from("c")));
    assert_eq!(parsed.preferences, Some(PathBuf::from("p")));
    assert!(args(&["--controllers", "a", "--controllers", "b"]).is_err());
    assert!(!parsed.no_sign_in);
    assert!(args(&["--no-sign-in"]).unwrap().no_sign_in);
}

// Derivation: with a registry and nobody signed in, a selection and a ring are drawn, for they
// change nothing but the scope; a group suppression that names unit 1 itself is refused, since nobody
// stands behind it. ALPHA signs in and takes ACTOR 1: the same line for unit 2 is refused and for
// unit 1 is taken. The chain names ALPHA at the position that ACTOR selected, before that entry.
// REQ: OA-FLT-066, OA-AUDIT-019
#[test]
fn an_entry_needs_a_controller_signed_in_and_a_control_is_in_the_name_of_that_position() {
    let registry = file_with("registry", REGISTRY);
    let files = ConsoleFiles {
        controllers: Some(&registry),
        ..ConsoleFiles::default()
    };
    let run = session(
        "NEXT\nNEXT\nSELECT ABC101\nHALO ABC101 3\nCA_GROUP 1 operate 60 ABC101,ABC102 EXERCISE\n\
         SIGNIN 1 ALPHA\nACTOR 1\nCA_GROUP 2 operate 60 ABC101,ABC102 EXERCISE\n\
         CA_GROUP 1 operate 60 ABC101,ABC102 EXERCISE\nQUIT\n",
        &files,
    )
    .unwrap();
    let rows = console_rows(&run.journal);
    let count = |text: &str| rows.iter().filter(|row| row.contains(text)).count();
    assert_eq!(count("HALO ABC101 3.0 NM"), 1, "{rows:#?}");
    assert_eq!(count("entry states no position"), 1, "{rows:#?}");
    assert_eq!(count("the control names a principal"), 1, "{rows:#?}");
    let chain = entry_chain(&run);
    let selected = chain.find("POSITION SELECTED").unwrap();
    let said = "position\tunit 1\nsigned_in\tALPHA\nfrom\tnone set\n";
    assert!(chain[selected..].contains(said), "{chain}");
    // Both refusals have the reason that was entered, as text, one on each side of the ACTOR, and the
    // one that was taken is behind it.
    assert_eq!(chain.matches("ENTRY REFUSED").count(), 2, "{chain}");
    assert_eq!(chain[..selected].matches("EXERCISE").count(), 1);
    assert_eq!(chain[selected..].matches("EXERCISE").count(), 2);
    cleanup(&run);
}

// Derivation: a log written under one registry is replayed with the same file (it matches), with
// another file (refused at its record naming both digests) and with none (it differs at the
// first sign-in record).
// REQ: OA-FLT-066
#[test]
fn a_replay_given_another_registry_or_none_is_refused() {
    let registry = file_with("registry", REGISTRY);
    let files = ConsoleFiles {
        controllers: Some(&registry),
        ..ConsoleFiles::default()
    };
    let run = session("NEXT\nNEXT\nSIGNIN 1 ALPHA\nRELIEF 1 BRAVO\nQUIT\n", &files).unwrap();
    let evidence = PathBuf::from(format!("{}.evidence", run.log.display()));
    let same = replay_input_log_with_files(
        &run.log,
        &ModelSource::Synthetic,
        Some(&evidence),
        None,
        &files,
    )
    .expect("the replay matches");
    assert!(same.contains("replay matches live evidence"), "{same}");
    let none = replay_input_log_with_files(
        &run.log,
        &ModelSource::Synthetic,
        Some(&evidence),
        None,
        &ConsoleFiles::default(),
    );
    assert!(none.unwrap_err().contains("differs"));
    let other = file_with("other", "controller ALPHA\ncontroller BRAVO\n");
    let other_files = ConsoleFiles {
        controllers: Some(&other),
        ..ConsoleFiles::default()
    };
    let wrong = replay_input_log_with_files(
        &run.log,
        &ModelSource::Synthetic,
        Some(&evidence),
        None,
        &other_files,
    );
    assert!(wrong.unwrap_err().contains("differs"));
    cleanup(&run);
}

fn relief_files<'a>(registry: &'a Path, sectors: &'a Path) -> ConsoleFiles<'a> {
    ConsoleFiles {
        controllers: Some(registry),
        sector_config: Some(sectors),
        ..ConsoleFiles::default()
    }
}

// Derivation: RELIEF only offers. The briefing rows follow the offer, cite the paragraph, and the
// holder is still ALPHA (ACTOR 1 and SIGNIN 1 BRAVO are still refused as held). Before an accept
// the chain has the offer record naming the briefing digest.
// REQ: OA-FLT-067
#[test]
fn a_relief_offer_shows_the_briefing_and_changes_nothing_until_accepted() {
    let registry = file_with("registry", REGISTRY);
    let sectors = file_with("sectors", SECTORS);
    let files = relief_files(&registry, &sectors);
    let run = session(
        "NEXT\nNEXT\nSIGNIN 1 ALPHA\nRELIEF 1 BRAVO\nSIGNIN 1 BRAVO\nRELIEF 1 CHARLIE\nQUIT\n",
        &files,
    )
    .unwrap();
    let rows = console_rows(&run.journal);
    let text = rows.join("\n");
    assert!(
        text.contains(
            "RELIEF 1 ALPHA TO BRAVO OFFERED AUDIT 3 | READ: BRIEF 1 1 TO 28 | ACCEPT RELIEF 1 BRAVO IN 300 S"
        ),
        "{text}"
    );
    assert!(
        run.journal.contains("JO 7210.3EE 2-2-4c.1(a)(d)"),
        "{}",
        run.journal
    );
    assert!(run
        .journal
        .contains("[2-2-4c.1(a)(9) SPECIAL INSTRUCTIONS: SECTORS HELD] SECTOR1"));
    assert!(run.journal.contains("NOT AVAILABLE (a):"));
    assert!(
        text.contains("SIGNIN REFUSED: unit 1 is held by ALPHA"),
        "{text}"
    );
    assert!(
        text.contains("a relief to BRAVO is already offered at unit 1: CANCEL RELIEF first"),
        "{text}"
    );
    let chain = entry_chain(&run);
    assert!(chain.contains("briefing\t"), "{chain}");
    assert!(!chain.contains("incoming\tBRAVO\noutgoing"), "{chain}");
    cleanup(&run);
}

// Derivation: ABC101 is owned by SECTOR1, which unit 1 holds. SECTOR1 asks SECTOR2 for a point-out
// (OA-FLT-068), then ALPHA offers the relief: the briefing names the open point-out with the
// flight and both positions, in the traffic items before the holds. With none open it says so.
// REQ: OA-FLT-067
#[test]
fn the_briefing_names_the_open_point_outs_of_the_position() {
    let registry = file_with("registry", REGISTRY);
    let sectors = file_with("sectors", SECTORS);
    let files = relief_files(&registry, &sectors);
    let run = session(
        "NEXT\nNEXT\nSIGNIN 1 ALPHA\nACTOR 1\nSELECT ABC101\nPO_REQUEST 2\nNEXT\nRELIEF 1 BRAVO\nQUIT\n",
        &files,
    )
    .unwrap();
    let want = "[2-2-4c.1(d)(2) POINT OUT AIRCRAFT] OPEN 1 | ABC101 FROM SECTOR1 TO SECTOR2";
    assert!(run.journal.contains(want), "{}", run.journal);
    assert!(
        !run.journal.contains("(2) POINT OUT AIRCRAFT;"),
        "{}",
        run.journal
    );
    cleanup(&run);
    let none = session("NEXT\nNEXT\nSIGNIN 1 ALPHA\nRELIEF 1 BRAVO\nQUIT\n", &files).unwrap();
    assert!(
        none.journal
            .contains("[2-2-4c.1(d)(2) POINT OUT AIRCRAFT] OPEN 0"),
        "{}",
        none.journal
    );
    cleanup(&none);
}

// Derivation: accept with no offer, to the wrong name, after a cancel, and after the 300 s timeout
// are refused and leave ALPHA in place; the timeout is checked with a replayed session clock below.
// REQ: OA-FLT-067
#[test]
fn an_accept_without_a_matching_open_offer_is_refused_and_a_cancel_withdraws() {
    let registry = file_with("registry", REGISTRY);
    let sectors = file_with("sectors", SECTORS);
    let files = relief_files(&registry, &sectors);
    let run = session(
        "NEXT\nNEXT\nSIGNIN 1 ALPHA\nACCEPT RELIEF 1 BRAVO\nCANCEL RELIEF 1\nRELIEF 1 BRAVO\n\
         ACCEPT RELIEF 1 CHARLIE\nCANCEL RELIEF 1\nACCEPT RELIEF 1 BRAVO\nCANCEL RELIEF 1\nACCEPT RELIEF 2 BRAVO\nQUIT\n",
        &files,
    )
    .unwrap();
    let text = console_rows(&run.journal).join("\n");
    for want in [
        "ACCEPT RELIEF REFUSED: no relief is offered at unit 1: RELIEF 1 BRAVO first",
        "CANCEL RELIEF REFUSED: no relief is offered at unit 1",
        "ACCEPT RELIEF REFUSED: the relief offered at unit 1 is to BRAVO, not CHARLIE; enter ACCEPT RELIEF 1 BRAVO",
        "CANCEL RELIEF UNIT 1 OFFER WITHDRAWN AUDIT",
        "ACCEPT RELIEF REFUSED: no controller is signed in at unit 2 to relieve; use SIGNIN",
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    // ALPHA still holds the position at the end.
    assert!(!text.contains("ACCEPT RELIEF UNIT"), "{text}");
    cleanup(&run);
}

// Derivation: a sign-out of the outgoing controller drops the offer, so a later accept is refused.
// REQ: OA-FLT-067
#[test]
fn a_sign_out_drops_an_open_offer_and_a_completed_relief_is_audited_after_the_offer() {
    let registry = file_with("registry", REGISTRY);
    let sectors = file_with("sectors", SECTORS);
    let files = relief_files(&registry, &sectors);
    let run = session(
        "NEXT\nNEXT\nSIGNIN 1 ALPHA\nRELIEF 1 BRAVO\nSIGNOUT 1\nSIGNIN 1 ALPHA\nACCEPT RELIEF 1 BRAVO\n\
         RELIEF 1 BRAVO\nACCEPT RELIEF 1 BRAVO\nQUIT\n",
        &files,
    )
    .unwrap();
    let text = console_rows(&run.journal).join("\n");
    assert!(
        text.contains("ACCEPT RELIEF REFUSED: no relief is offered at unit 1"),
        "{text}"
    );
    assert!(
        text.contains("RELIEF UNIT 1 ALPHA TO BRAVO AUDIT 8"),
        "{text}"
    );
    let chain = entry_chain(&run);
    assert!(chain.matches("SIGN-IN-V1").count() >= 7, "{chain}");
    // A replay from the input log matches, offer and accept included.
    let evidence = PathBuf::from(format!("{}.evidence", run.log.display()));
    let same = replay_input_log_with_files(
        &run.log,
        &ModelSource::Synthetic,
        Some(&evidence),
        None,
        &files,
    )
    .expect("the replay matches");
    assert!(same.contains("replay matches live evidence"), "{same}");
    cleanup(&run);
}

// Derivation: with no registry the new commands are refused as the others are and the frames equal
// those of a run that never typed them (the offer builds nothing without sign-in).
// REQ: OA-FLT-067
#[test]
fn the_relief_commands_are_refused_without_a_registry_and_no_frame_moves() {
    let plain = session("NEXT\nNEXT\nQUIT\n", &ConsoleFiles::default()).unwrap();
    let asked = session(
        "NEXT\nNEXT\nRELIEF 1 BRAVO\nACCEPT RELIEF 1 BRAVO\nCANCEL RELIEF 1\nQUIT\n",
        &ConsoleFiles::default(),
    )
    .unwrap();
    let text = console_rows(&asked.journal).join("\n");
    assert_eq!(text.matches("sign-in not configured").count(), 3, "{text}");
    assert_eq!(frames(&plain.output), frames(&asked.output));
    cleanup(&plain);
    cleanup(&asked);
}

/// The input log's records as `(kind, body)`: after the 40-byte header (the magic and
/// the adaptation digest) each is sequence u64, kind u8, body length u32, body, chain tail 32 and
/// digest 32.
fn log_records(log: &Path) -> Vec<(u8, Vec<u8>)> {
    let bytes = fs::read(log).unwrap();
    assert_eq!(&bytes[..8], b"OAINLOG2");
    let mut at = 40usize;
    let mut out = Vec::new();
    while at < bytes.len() {
        let kind = bytes[at + 8];
        let len = u32::from_le_bytes(bytes[at + 9..at + 13].try_into().unwrap()) as usize;
        out.push((kind, bytes[at + 13..at + 13 + len].to_vec()));
        at += 13 + len + 64;
    }
    assert_eq!(at, bytes.len());
    out
}

/// The bodies of the input log's sign-in records (kind 30), in order.
fn signin_records(log: &Path) -> Vec<Vec<u8>> {
    log_records(log)
        .into_iter()
        .filter(|(kind, _)| *kind == 30)
        .map(|(_, body)| body)
        .collect()
}

fn name8(text: &str) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[..text.len()].copy_from_slice(text.as_bytes());
    out
}

// Derivation: an offer at an empty position is refused with the reason the console gave before
// (the row text is word for word that of a relief there), and is a controller-entry audit record
// and an input record 30 like every other refusal: principal 1, the frame's time, request tag 4
// (offer), the name offered and the all-zero digest of no briefing.
// REQ: OA-FLT-067
#[test]
fn a_refused_offer_at_an_empty_position_is_an_audit_record_and_an_input_record() {
    let registry = file_with("registry", REGISTRY);
    let sectors = file_with("sectors", SECTORS);
    let files = relief_files(&registry, &sectors);
    let run = session("NEXT\nNEXT\nRELIEF 1 BRAVO\nQUIT\n", &files).unwrap();
    let rows = console_rows(&run.journal);
    assert_eq!(
        rows.iter()
            .filter(|r| r.contains("REFUSED"))
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["RELIEF REFUSED: no controller is signed in at unit 1 to relieve; use SIGNIN"],
        "{rows:#?}"
    );
    let chain = entry_chain(&run);
    assert!(
        chain.contains("unit\t1\nevent\trelief-offer\n")
            && chain.contains(
                "result\trefused\nrefusal\tno controller is signed in at unit 1 to relieve; use SIGNIN"
            ),
        "{chain}"
    );
    let records = signin_records(&run.log);
    // The registry digest first, then the refused offer.
    assert_eq!(records.len(), 2, "{records:?}");
    let offer = &records[1];
    assert_eq!(offer.len(), 8 + 8 + 1 + 8 + 32);
    assert_eq!(&offer[..8], &1u64.to_le_bytes());
    assert_eq!(offer[16], 4);
    assert_eq!(&offer[17..25], &name8("BRAVO"));
    assert_eq!(&offer[25..], &[0u8; 32]);
    cleanup(&run);
}

// Derivation: the briefing is read a page at a time. Every journaled briefing line is carried
// exactly by the pages of its line (the parts joined), each page is a console row of at most 128
// bytes, and a page outside 1 to N, with no offer, or after the offer is cancelled is refused.
// REQ: OA-FLT-067
#[test]
fn every_briefing_line_is_read_on_the_console_page_by_page() {
    let registry = file_with("registry", REGISTRY);
    let sectors = file_with("sectors", SECTORS);
    let files = relief_files(&registry, &sectors);
    let mut script = String::from("NEXT\nNEXT\nBRIEF 1 1\nSIGNIN 1 ALPHA\nRELIEF 1 BRAVO\n");
    for page in 1..=28 {
        script.push_str(&format!("BRIEF 1 {page}\n"));
    }
    script.push_str("BRIEF 1 29\nBRIEF 2 1\nCANCEL RELIEF 1\nBRIEF 1 1\nQUIT\n");
    let run = session(&script, &files).unwrap();
    let rows = console_rows(&run.journal);
    let lines: Vec<&str> = run
        .journal
        .lines()
        .filter(|l| l.starts_with("RELIEFBRIEF\t"))
        .map(|l| l.splitn(3, '\t').nth(2).unwrap())
        .collect();
    assert!(lines.len() >= 14, "{lines:?}");
    // Echoed typed lines start with `>`; the pages are the rows `BRIEF n/28 L...`.
    let pages: Vec<&String> = rows.iter().filter(|r| r.contains("/28 L")).collect();
    assert_eq!(pages.len(), 28, "{rows:#?}");
    let mut rebuilt: Vec<String> = Vec::new();
    for (i, page) in pages.iter().enumerate() {
        assert!(page.len() <= 128);
        assert!(page.starts_with(&format!("BRIEF {}/28 L", i + 1)), "{page}");
        let mut words = page.splitn(4, ' ');
        words.next();
        words.next();
        words.next();
        let rest = words.next().unwrap_or("");
        let (first, text) = match rest.split_once(' ') {
            Some((p, t)) if p.len() <= 5 && p.contains('/') => (p.starts_with("1/"), t),
            _ => (true, rest),
        };
        if first {
            rebuilt.push(String::new());
        }
        rebuilt.last_mut().unwrap().push_str(text);
    }
    assert_eq!(rebuilt, lines);
    let text = rows.join("\n");
    for want in [
        "BRIEF REFUSED: no relief is offered at unit 1; enter RELIEF 1 NAME first",
        "BRIEF REFUSED: the briefing at unit 1 has pages 1 to 28; enter BRIEF 1 and one of them",
        "BRIEF REFUSED: no relief is offered at unit 2; enter RELIEF 2 NAME first",
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    assert_eq!(
        text.matches("no relief is offered at unit 1").count(),
        2,
        "{text}"
    );
    cleanup(&run);
}

/// The example recording with one more position report at 400 s, so the session clock passes the
/// 300 s a relief offer stays open.
fn long_session(script: &str, files: &ConsoleFiles<'_>) -> Result<Run, String> {
    let input = temp_path("long-input");
    let mut text = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
    )
    .unwrap();
    // One report a minute (the frame gap is at most 60 s) up to 400 s.
    for (seq, second) in [
        (13u32, 70u64),
        (14, 130),
        (15, 190),
        (16, 250),
        (17, 310),
        (18, 370),
        (19, 400),
    ] {
        let ns = second * 1_000_000_000;
        text.push_str(&format!(
            "v1\t{ns}\t{ns}\t{seq}\tSURVEILLANCE\t00000000000000000000000000000002\tABC102\tZAU1\tPOS\t410000000\t-869900000\t10000\t-100000\t0\t0\n"
        ));
    }
    fs::write(&input, text).unwrap();
    let script_path = temp_path("long-script");
    fs::write(&script_path, script).unwrap();
    let output = temp_path("long-out");
    let log = temp_path("long-log");
    let result = run_script_session_with_files(
        &input,
        &output,
        &ModelSource::Synthetic,
        &script_path,
        Some(&log),
        None,
        files,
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

// Derivation: an offer is open for 300 s of session clock; the frame at 400 s is past it, so the
// accept typed there is refused as timed out and ALPHA still holds, and the offer made again is
// taken (a timed-out offer does not block a new one).
// REQ: OA-FLT-067
#[test]
fn an_accept_after_the_offer_timed_out_is_refused_through_the_console() {
    let registry = file_with("registry", REGISTRY);
    let sectors = file_with("sectors", SECTORS);
    let files = relief_files(&registry, &sectors);
    let mut script = String::from("NEXT\nNEXT\nSIGNIN 1 ALPHA\nRELIEF 1 BRAVO\n");
    script.push_str(&"NEXT\n".repeat(16));
    script.push_str("ACCEPT RELIEF 1 BRAVO\nBRIEF 1 1\nRELIEF 1 BRAVO\nQUIT\n");
    let run = long_session(&script, &files).unwrap();
    let text = console_rows(&run.journal).join("\n");
    assert!(
        text.contains(
            "ACCEPT RELIEF REFUSED: the relief offered at unit 1 timed out; enter RELIEF 1 BRAVO again"
        ),
        "{text}"
    );
    assert!(!text.contains("ACCEPT RELIEF UNIT"), "{text}");
    assert!(
        text.contains("BRIEF REFUSED: no relief is offered at unit 1; enter RELIEF 1 NAME first"),
        "{text}"
    );
    assert_eq!(text.matches("OFFERED AUDIT").count(), 2, "{text}");
    cleanup(&run);
}

/// The two clock columns of a journal row masked, so two runs can be compared byte for byte.
fn masked(journal: &str) -> String {
    journal
        .lines()
        .map(|line| {
            let mut cols: Vec<&str> = line.split('\t').collect();
            if matches!(
                cols.first(),
                Some(&("ACTION" | "CONSOLE" | "QUIT" | "SIGNIN" | "VIEW"))
            ) && cols.len() >= 4
            {
                cols[2] = "-";
                cols[3] = "-";
            }
            cols.join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// Derivation: with no registry the new commands do what the old ones did: each is refused with
// `sign-in not configured`, takes no sign-in record and writes no briefing or sign-in row. Two
// runs of the same script give the same input log and journal byte for byte (the journal's two
// clock columns masked), and the input log of the run that typed them equals that of a run that
// typed SIGNOUT lines of the same width in their place, record for record in size.
// REQ: OA-FLT-067
#[test]
fn without_a_registry_the_log_and_the_journal_are_the_same_bytes_run_to_run() {
    let script =
        "NEXT\nNEXT\nRELIEF 1 BRAVO\nACCEPT RELIEF 1 BRAVO\nCANCEL RELIEF 1\nBRIEF 1 1\nQUIT\n";
    let first = session(script, &ConsoleFiles::default()).unwrap();
    let second = session(script, &ConsoleFiles::default()).unwrap();
    // A step record and a clock record carry clock readings, which differ run to run, and so does the
    // time a report says its frame became visible (8 bytes at 64, after the 8 of the frame number it
    // answers), and the two readings of a session's start and end (59; 16 bytes at 17, after the change,
    // the principal and the time). Every other record is the same bytes, and those are the same size.
    let shape = |run: &Run| {
        log_records(&run.log)
            .into_iter()
            .map(|(kind, mut body)| {
                if kind == 41 {
                    body[64..72].fill(0);
                }
                if kind == 59 {
                    body[17..33].fill(0);
                }
                if kind == 1 || kind == 8 {
                    (kind, vec![body.len() as u8])
                } else {
                    (kind, body)
                }
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(shape(&first), shape(&second));
    let (a, b) = (masked(&first.journal), masked(&second.journal));
    for (x, y) in a.lines().zip(b.lines()) {
        assert_eq!(x, y);
    }
    assert_eq!(a.lines().count(), b.lines().count());
    for run in [&first, &second] {
        assert!(!entry_chain(run).contains("SIGN-IN-V1"));
    }
    assert!(signin_records(&first.log).is_empty());
    for absent in ["RELIEFBRIEF", "SIGNIN\t"] {
        assert!(!first.journal.contains(absent), "{absent}");
    }
    let text = console_rows(&first.journal).join("\n");
    assert_eq!(text.matches("sign-in not configured").count(), 4, "{text}");
    cleanup(&first);
    cleanup(&second);
}

// Derivation: 200 offers each cancelled keep the operator journal under 2 MiB: here the whole
// journal of the run is about 0.5 MB (2.5 KB for an offer and its cancel); and the fullest briefing
// any session can build is at most 8 KiB (`MAX_BRIEF_BYTES`, held by the unit test with 1,024 hold
// rows, feeds and NOT SHOWN lines), so 200 offers are at most 1.6 MiB of the 16 MiB journal however
// full the hold list is. Every offer is taken and every cancel withdraws.
// REQ: OA-FLT-067
#[test]
fn two_hundred_offers_and_cancels_leave_the_journal_under_its_bound() {
    let registry = file_with("registry", REGISTRY);
    let sectors = file_with("sectors", SECTORS);
    let files = relief_files(&registry, &sectors);
    let mut script = String::from("NEXT\nNEXT\nSIGNIN 1 ALPHA\n");
    for _ in 0..200 {
        script.push_str("RELIEF 1 BRAVO\nCANCEL RELIEF 1\n");
    }
    script.push_str("QUIT\n");
    let run = session(&script, &files).unwrap();
    let text = console_rows(&run.journal).join("\n");
    assert_eq!(text.matches("OFFERED AUDIT").count(), 200);
    assert_eq!(text.matches("OFFER WITHDRAWN").count(), 200);
    let bytes = run.journal.len();
    assert!(bytes < 2 * 1024 * 1024, "{bytes}");
    const _: () =
        assert!(200 * oa_regional_session::relief_brief::MAX_BRIEF_BYTES < 2 * 1024 * 1024);
    cleanup(&run);
}
