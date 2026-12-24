//! Range, centre and viewing profile changed at the operated console (OA-DSP-133): `RANGE`,
//! `CENTRE` and `PROFILE`, the refusals a controller gets word for word, the audit record of each,
//! the picture that follows, and a session rebuilt from its input log. With no command typed, a
//! session is the session it was.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::ModelSource;
use oa_regional_session::operator::{
    replay_input_log_with_files, run_script_session_with_files, ConsoleFiles,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_path(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "oa-regional-console-view-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

struct Run {
    journal: String,
    output: PathBuf,
    log: PathBuf,
}

/// Runs `script` over the example recording with the given files.
fn session(script: &str, files: &ConsoleFiles<'_>) -> Run {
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
    result.expect("the console session runs");
    let journal = fs::read_to_string(output.join("operator.tsv")).unwrap();
    Run {
        journal,
        output,
        log,
    }
}

fn run(script: &str) -> Run {
    session(script, &ConsoleFiles::default())
}

fn console_rows(journal: &str) -> Vec<String> {
    journal
        .lines()
        .filter(|line| line.starts_with("CONSOLE\t"))
        .map(|line| line.split('\t').nth(4).unwrap().to_owned())
        .collect()
}

/// The console rows that answer a view command.
fn view_rows(journal: &str) -> Vec<String> {
    console_rows(journal)
        .into_iter()
        .filter(|r| {
            ["RANGE", "CENTRE", "PROFILE"]
                .iter()
                .any(|verb| r.starts_with(verb))
        })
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

fn frame_report(output: &Path, number: usize) -> String {
    fs::read_to_string(output.join(format!("frame-{number:04}.txt"))).unwrap()
}

/// The text of the entry chain's records, which the audit log keeps as text details.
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

/// The places in a rectangle of an 1200 by 604 frame (the pixels follow the PPM header) where the
/// pixel is bright in `channel` (0 red, 1 green, 2 blue) and dark in the others, or in all three
/// when `white`: the ink of a text in that colour, which a map line behind it does not change.
fn ink(
    ppm: &[u8],
    rect: (usize, usize, usize, usize),
    white: bool,
    channel: usize,
) -> Vec<(usize, usize)> {
    let pixels = &ppm[ppm.len() - 1200 * 604 * 3..];
    let (x0, x1, y0, y1) = rect;
    let mut out = Vec::new();
    for y in y0..y1 {
        for x in x0..x1 {
            let p = &pixels[(y * 1200 + x) * 3..(y * 1200 + x) * 3 + 3];
            let lit = if white {
                p.iter().all(|c| *c > 200)
            } else {
                p[channel] > 200 && p.iter().enumerate().all(|(i, c)| i == channel || *c < 140)
            };
            if lit {
                out.push((x, y));
            }
        }
    }
    out
}

// Derivation: every command below is refused, so none changes the scope; the frames are those of a
// run that typed none. Each refusal is answered word for word and is a record on the entry chain
// (the chain holds the start, 11 view records and the ACTOR, a setting of the scope, is not an entry). Range
// limits are 1 to 1000 NM; the latitude 95 and longitude -181 are no position on the globe; a
// fix the adaptation lacks and an offset past 2,000 NM are refused by name; the viewing profile is
// refused while text rows do not follow it, as at a run's start.
// REQ: OA-DSP-133
#[test]
fn every_refused_view_command_is_answered_and_audited_and_moves_nothing() {
    let plain = run("NEXT\nNEXT\nACTOR 1\nNEXT\nQUIT\n");
    let asked = run("NEXT\nNEXT\nACTOR 1\nRANGE 0\nRANGE 1001\nRANGE -5\nCENTRE 95 0\n\
        CENTRE 41 -181\nCENTRE FIX NOWHERE\nCENTRE BY 3000 0\nCENTRE BY 0 -2000.01\nPROFILE 100 600\n\
        PROFILE 0 600\nRANGE 1\nRANGE IN\nNEXT\nQUIT\n");
    let rows = view_rows(&asked.journal);
    let expect = [
        "RANGE REFUSED: range 0 NM is outside 1 to 1000 NM",
        "RANGE REFUSED: range 1001 NM is outside 1 to 1000 NM",
        "RANGE REFUSED: range -5 NM is outside 1 to 1000 NM",
        "CENTRE REFUSED: the display refuses that view: BadView(\"centre is not a position on the globe\")",
        "CENTRE REFUSED: the display refuses that view: BadView(\"centre is not a position on the globe\")",
        "CENTRE REFUSED: NOWHERE is not a point of the adaptation",
        "CENTRE REFUSED: an offset may be at most 2000 NM each way",
        "CENTRE REFUSED: an offset may be at most 2000 NM each way",
    ];
    assert_eq!(&rows[..expect.len()], expect, "{rows:#?}");
    assert!(
        rows[8].starts_with("PROFILE REFUSED: viewing profile not supported yet: rows that do not follow it: traffic notices"),
        "{}",
        rows[8]
    );
    assert!(
        rows[9].starts_with("PROFILE REFUSED: viewing profile refused"),
        "{}",
        rows[9]
    );
    assert_eq!(rows[10], "RANGE UNIT 1 1 NM AUDIT 12");
    assert_eq!(
        rows[11],
        "RANGE REFUSED: the range is already the least of 1 to 1000 NM"
    );
    let chain = entry_chain(&asked);
    assert_eq!(chain.matches("VIEW-V1").count(), 12, "{chain}");
    assert_eq!(chain.matches("result\trefused").count(), 11);
    // Everything refused leaves the picture as it was: the frame before RANGE 1 is the plain one.
    let (plain_frames, asked_frames) = (frames(&plain.output), frames(&asked.output));
    assert_eq!(plain_frames[..2], asked_frames[..2]);
    cleanup(&plain);
    cleanup(&asked);
}

// Derivation: without an ACTOR the console does not know which position is asking, so RANGE,
// CENTRE and PROFILE are each refused, and nothing is logged for them or audited.
// REQ: OA-DSP-133
#[test]
fn a_view_command_needs_an_actor() {
    let plain = run("NEXT\nNEXT\nNEXT\nQUIT\n");
    let asked = run("NEXT\nNEXT\nRANGE 90\nCENTRE 41 -87\nPROFILE 100 600\nNEXT\nQUIT\n");
    assert_eq!(
        view_rows(&asked.journal),
        [
            "RANGE requires an ACTOR; enter ACTOR 1 or ACTOR 2",
            "CENTRE requires an ACTOR; enter ACTOR 1 or ACTOR 2",
            "PROFILE requires an ACTOR; enter ACTOR 1 or ACTOR 2"
        ]
    );
    assert_eq!(frames(&plain.output), frames(&asked.output));
    assert!(!entry_chain(&asked).contains("VIEW-V1"));
    cleanup(&plain);
    cleanup(&asked);
}

// Derivation: RANGE 90 is the first entry (AUDIT 2, behind the session's start), CENTRE 41.5
// -87.25 the second, FIXB the third (41.0, -85.0, the synthetic adaptation's second fix), an offset of 10 NM north and 5.5 west
// the fourth, RANGE OUT the fifth (90 steps out to 100), RANGE IN the sixth (back to 90). The
// frame drawn after them differs from the plain run's and from the frame before them.
// REQ: OA-DSP-133
#[test]
fn a_controller_sets_range_and_centre_and_the_next_frame_follows() {
    let plain = run("NEXT\nNEXT\nNEXT\nQUIT\n");
    let moved = run(
        "NEXT\nNEXT\nACTOR 1\nRANGE 90\nCENTRE 41.5 -87.25\nCENTRE FIX FIXB\n\
        CENTRE BY 10 -5.5\nRANGE OUT\nRANGE IN\nNEXT\nQUIT\n",
    );
    let rows = view_rows(&moved.journal);
    assert_eq!(
        rows,
        [
            "RANGE UNIT 1 90 NM AUDIT 2",
            "CENTRE UNIT 1 41.5000000 -87.2500000 AUDIT 3",
            "CENTRE UNIT 1 41.0000000 -85.0000000 AUDIT 4",
            "CENTRE UNIT 1 41.1663829 -85.1216066 AUDIT 5",
            "RANGE UNIT 1 100 NM AUDIT 6",
            "RANGE UNIT 1 80 NM AUDIT 7",
        ],
        "{rows:#?}"
    );
    let (plain_frames, moved_frames) = (frames(&plain.output), frames(&moved.output));
    assert_eq!(
        plain_frames[..2],
        moved_frames[..2],
        "nothing moved before the commands"
    );
    assert_ne!(plain_frames[2], moved_frames[2]);
    let chain = entry_chain(&moved);
    assert!(
        chain.contains("event\tcentre-fix\nrequest\tFIXB"),
        "{chain}"
    );
    assert!(chain.contains("centre\t41.0000000 -85.0000000"), "{chain}");
    assert!(chain.contains("range\t90"), "{chain}");
    // The log carries the commands and a replay reaches the same frames and the same chain.
    let evidence = PathBuf::from(format!("{}.evidence", moved.log.display()));
    let report = replay_input_log_with_files(
        &moved.log,
        &ModelSource::Synthetic,
        Some(&evidence),
        None,
        &ConsoleFiles::default(),
    )
    .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    cleanup(&plain);
    cleanup(&moved);
}

// Derivation: the two ways to name FIXB (its coordinates, 41.0 -85.0, and its name) are the same
// centre, so the frames after them are identical; the same for the two ways to a range (90 typed,
// or the ladder's 100 then IN, which is 80, so not the same: 90 is not a step).
// REQ: OA-DSP-133
#[test]
fn a_fix_and_its_coordinates_give_the_same_picture() {
    let by_name = run("NEXT\nNEXT\nACTOR 1\nCENTRE FIX FIXB\nRANGE 50\nNEXT\nQUIT\n");
    let by_place = run("NEXT\nNEXT\nACTOR 1\nCENTRE 41.0 -85.0\nRANGE 50\nNEXT\nQUIT\n");
    assert_eq!(frames(&by_name.output)[2], frames(&by_place.output)[2]);
    cleanup(&by_name);
    cleanup(&by_place);
}

// Derivation: the example's two aircraft are in conflict (CA 1, ABC101/ABC102) at the second
// frame and stand at the centre. At 80 NM, and at 1 NM where the two are drawn far apart, the pair
// is drawn; with the centre 60 NM north at 20 NM it is off the screen, so the frame counts it off
// screen and still holds it in conflict, and the alert list at the top right keeps its heading where
// it was and says the pair is OFF MAP (its row grows), while the status area stays at the right.
// REQ: OA-DSP-133
#[test]
fn an_alert_stays_listed_when_its_aircraft_leave_the_screen() {
    let wide = run("NEXT\nNEXT\nQUIT\n");
    let tight = run("NEXT\nACTOR 1\nRANGE 1\nNEXT\nQUIT\n");
    let far = run("NEXT\nACTOR 1\nRANGE 80\nNEXT\nQUIT\n");
    let away = run("NEXT\nACTOR 1\nRANGE 20\nCENTRE 42 -87\nNEXT\nQUIT\n");
    let report = |run: &Run| frame_report(&run.output, 2);
    for drawn in [report(&wide), report(&tight), report(&far)] {
        assert!(drawn.contains("pairs_drawn: 1"), "{drawn}");
    }
    let gone = report(&away);
    assert!(gone.contains("pairs_drawn: 0"), "{gone}");
    assert!(gone.contains("pairs_offscreen: 1"), "{gone}");
    assert!(gone.contains("in_conflict: 1"), "{gone}");
    let (wide_frames, away_frames) = (frames(&wide.output), frames(&away.output));
    // The alert list (red text, top right) holds its heading where it was and its pair row is
    // still there, now saying the pair is off the map; the status area keeps its place.
    let heading = (1140, 1200, 288, 304);
    let before = ink(&wide_frames[1], heading, false, 0);
    assert!(before.len() > 20, "no heading to compare");
    assert_eq!(before, ink(&away_frames[1], heading, false, 0));
    let row = (960, 1200, 304, 324);
    let (listed, off_map) = (
        ink(&wide_frames[1], row, false, 0),
        ink(&away_frames[1], row, false, 0),
    );
    assert!(listed.len() > 50 && off_map.len() > listed.len());
    let status = (1090, 1200, 452, 540);
    assert!(ink(&away_frames[1], status, true, 0).len() > 50);
    for run in [&wide, &tight, &far, &away] {
        cleanup(run);
    }
}

// Derivation: a command in a log is taken again at its place when the log is replayed, so a
// replay against a log whose view commands were all refused reaches the same refusals, and the
// chain of the live run (the same records) is the chain the evidence names.
// REQ: OA-DSP-133
#[test]
fn a_replay_agrees_with_a_run_that_was_refused() {
    let refused =
        run("NEXT\nNEXT\nACTOR 2\nRANGE 5000\nCENTRE FIX NOWHERE\nPROFILE 100 600\nQUIT\n");
    let evidence = PathBuf::from(format!("{}.evidence", refused.log.display()));
    let report = replay_input_log_with_files(
        &refused.log,
        &ModelSource::Synthetic,
        Some(&evidence),
        None,
        &ConsoleFiles::default(),
    )
    .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    assert!(entry_chain(&refused).contains("unit\t2\n"));
    cleanup(&refused);
}

// Derivation: scroll never moves a graph. The console reads typed keys only; a RANGE or CENTRE
// is a line of text. A line that is not one of the verbs' forms is no action.
// REQ: OA-DSP-133
#[test]
fn only_a_typed_line_of_the_documented_forms_is_a_view_command() {
    use oa_regional_session::operator::parse_action;
    for line in [
        "RANGE",
        "RANGE 12.5",
        "RANGE UP",
        "CENTRE",
        "CENTRE 41",
        "CENTRE 41.12345678 -87",
        "CENTRE 4l -87",
        "CENTRE FIX",
        "CENTRE FIX fixb",
        "CENTRE FIX TOOLONGNAME",
        "CENTRE BY 1",
        "CENTRE BY 1.234 0",
        "CENTRE BY 1 2 3",
        "PROFILE 100",
        "PROFILE 70000 600",
        "PROFILE -1 600",
        "RANGE 1 2",
    ] {
        assert!(parse_action(line).is_err(), "{line} parsed");
    }
    for line in [
        "RANGE 90",
        "RANGE IN",
        "RANGE OUT",
        "CENTRE 41.5 -87.25",
        "CENTRE -33.8688 151.2093",
        "CENTRE FIX FIXB",
        "CENTRE BY -10 5.25",
        "PROFILE 100 600",
    ] {
        assert!(parse_action(line).is_ok(), "{line} did not parse");
    }
}
