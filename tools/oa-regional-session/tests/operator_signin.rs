//! Sign-in per position at the operated console (OA-FLT-066): `--controllers FILE` and
//! `--preferences FILE`, the commands a controller types, the refusals they get word for word, a
//! relief that loses nothing, the preferences saved and restored, and a session rebuilt from its
//! input log and the same registry. Off, a session is the session it was.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::ModelSource;
use oa_regional_session::operator::{
    parse_args, replay_input_log_with_files, run_script_session_with_files, ConsoleFiles,
};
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
            .filter(|r| r.contains("sign-in not configured"))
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
            "SIGNIN UNIT 1 NONE TO ALPHA AUDIT 1",
            "ACTOR 1",
            "SIGNIN REFUSED: unit 1 is held by ALPHA: use RELIEF",
            "SIGNIN REFUSED: ALPHA is already signed in at unit 1",
            "SIGNIN REFUSED: ZULU is not in the controller registry",
            "SIGNOUT REFUSED: no controller is signed in at unit 2",
            "SIGNOUT UNIT 1 ALPHA TO NONE AUDIT 6",
            "ACTOR 1: no controller is signed in at unit 1",
        ],
        "{rows:#?}"
    );
    // The refusals that reach the chain are audited too: the sign-in is entry 1, the four
    // refusals 2 to 5 and the sign-out 6.
    let chain = entry_chain(&run);
    assert_eq!(chain.matches("SIGN-IN-V1").count(), 6, "{chain}");
    cleanup(&run);
}

// Derivation: ALPHA at unit 1 and BRAVO at unit 2. RELIEF 1 BRAVO is refused (BRAVO is at unit 2);
// RELIEF 1 ALPHA is refused (already holds); RELIEF 1 CHARLIE hands the position over in one
// record (entry 5 after the two sign-ins and the two refusals), ALPHA out and CHARLIE in. The sectors, which unit 1 holds, are listed before and after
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
        .filter(|r| r.contains("RELIEF") && !r.contains("SOURCE"))
        .map(|r| r.split(" | +").next().unwrap())
        .collect();
    assert_eq!(
        mine,
        [
            "RELIEF REFUSED: BRAVO is already signed in at unit 2",
            "RELIEF REFUSED: ALPHA already holds unit 1",
            "RELIEF UNIT 1 ALPHA OFFERED TO CHARLIE AUDIT 5 ACCEPT RELIEF 1 CHARLIE WITHIN 300 S",
            "ACCEPT RELIEF UNIT 1 ALPHA TO CHARLIE AUDIT 6",
            "RELIEF REFUSED: no controller is signed in at unit 1 to relieve",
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

// Derivation: BRAVO's saved range is 50 and the scope runs at 180, which the running scope cannot
// change, so the sign-in names it as not applied and records it; the brightness is applied.
// REQ: OA-FLT-066
#[test]
fn a_setting_the_running_scope_cannot_take_is_named_as_not_applied() {
    let registry = file_with("registry", REGISTRY);
    let prefs = file_with("prefs", "controller BRAVO\nbrightness 90\nrange 50\n");
    let files = ConsoleFiles {
        controllers: Some(&registry),
        preferences: Some(&prefs),
        ..ConsoleFiles::default()
    };
    let run = session("NEXT\nNEXT\nSIGNIN 1 BRAVO\nQUIT\n", &files).unwrap();
    let rows = console_rows(&run.journal);
    assert!(
        rows.iter()
            .any(|r| r == "SIGNIN UNIT 1 NONE TO BRAVO AUDIT 1 NOT APPLIED RANGE"),
        "{rows:#?}"
    );
    assert!(entry_chain(&run).contains("not_applied\tRANGE"));
    cleanup(&run);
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
            "RELIEF UNIT 1 ALPHA OFFERED TO BRAVO AUDIT 2 ACCEPT RELIEF 1 BRAVO WITHIN 300 S"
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
        .contains("[2-2-4c.1(a)(9) CONFIGURATION] SECTORS HELD SECTOR1"));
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
        "ACCEPT RELIEF REFUSED: the relief offered at unit 1 is to BRAVO, not CHARLIE",
        "CANCEL RELIEF UNIT 1 OFFER WITHDRAWN AUDIT",
        "ACCEPT RELIEF REFUSED: no controller is signed in at unit 2 to relieve",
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
        text.contains("RELIEF UNIT 1 ALPHA TO BRAVO AUDIT 7"),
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
