//! The session's training mode at the operated console (row w6-09, OA-TRN-001 to OA-TRN-020,
//! OA-REG-125 to OA-REG-130): a training session takes its traffic from the simulator and its
//! answers from simulated pilots and a neighbouring position, is recorded apart from a live one,
//! refuses a live input, and a live session refuses simulated input and the words of the pilot.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::{synthetic_model, ModelSource};
use oa_regional_session::operator::{
    parse_args, replay_input_log_with_files, run_script_session_with_files, ConsoleFiles,
};
use oa_regional_session::training::{parse_scenario, Trainer};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_path(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "oa-regional-console-training-{label}-{}-{}",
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

fn scenario_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/training-scenario.tsv")
}

struct Run {
    output: PathBuf,
    log: PathBuf,
    evidence: String,
}

impl Run {
    fn frame(&self, number: usize) -> String {
        fs::read_to_string(self.output.join(format!("frame-{number:04}.txt"))).unwrap()
    }

    fn file(&self, name: &str) -> String {
        fs::read_to_string(self.output.join(name)).unwrap()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.log);
        let _ = fs::remove_file(format!("{}.evidence", self.log.display()));
        let _ = fs::remove_dir_all(&self.output);
    }
}

/// A script session on `input` (a recording) or, when `training` is given, on that scenario.
fn session(
    input: Option<&Path>,
    training: Option<&Path>,
    script: &str,
    snapshot: &Path,
) -> Result<Run, String> {
    let script_path = temp_path("script");
    fs::write(&script_path, script).unwrap();
    let output = temp_path("out");
    let log = temp_path("log");
    let files = ConsoleFiles {
        training,
        ..ConsoleFiles::default()
    };
    let result = run_script_session_with_files(
        input.unwrap_or(Path::new("")),
        &output,
        &ModelSource::Snapshot(snapshot.to_path_buf()),
        &script_path,
        Some(&log),
        None,
        &files,
    );
    let _ = fs::remove_file(&script_path);
    result?;
    let evidence = fs::read_to_string(format!("{}.evidence", log.display())).unwrap();
    Ok(Run {
        output,
        log,
        evidence,
    })
}

fn training(script: &str, snapshot: &Path) -> Run {
    session(None, Some(&scenario_path()), script, snapshot).unwrap()
}

/// The traffic a training session of `cutoffs` cutoffs makes with no entry, as a recording.
fn recording(cutoffs: usize, simulated: bool) -> PathBuf {
    let scenario = parse_scenario(&fs::read(scenario_path()).unwrap()).unwrap();
    let mut trainer = Trainer::new(&scenario);
    for _ in 0..cutoffs {
        trainer.next_batch().unwrap();
    }
    let text = trainer.recording_text();
    let text = if simulated {
        text.to_owned()
    } else {
        text.replacen("SIMULATED\t1\n", "", 1)
    };
    let path = temp_path("recording");
    fs::write(&path, text).unwrap();
    path
}

const STEPS: &str = "NEXT\nNEXT\nNEXT\nNEXT\nQUIT\n";

/// The pixels of the banner's word as the display draws it on its background: width, height and
/// the RGB bytes.
fn drawn_word(word: &str) -> (usize, usize, Vec<u8>) {
    use oa_display::list::{list_new, push_text, ListCaps, ALIGN_LEFT};
    use oa_display::palette;
    use oa_display::raster::{rasterize, FrameSpec};
    use oa_display::status_strip::{regional_status_plan, StatusStripRow};
    // The size of the status plan's first banner row, which draws the word.
    let row = regional_status_plan().unwrap();
    let size = row.row(StatusStripRow::Safety(0)).unwrap().size();
    // The text's height and a margin round it.
    let (width, height) = (8 * word.len() as u32 * 2, 2 * u32::from(size));
    let mut list = list_new(ListCaps {
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 1,
        text_bytes: 64,
    })
    .unwrap();
    push_text(
        &mut list,
        (16, i32::from(size) / 2 * 16),
        size,
        ALIGN_LEFT,
        palette::ALERT,
        1,
        word,
    )
    .unwrap();
    let spec = FrameSpec {
        width,
        height,
        stride: width * 4,
    };
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    rasterize(&list, &spec, &mut pixels).unwrap();
    // The ink's own box, so the place of the word in a frame is free.
    let rgb = |x: u32, y: u32| {
        let at = ((y * width + x) * 4) as usize;
        [pixels[at + 2], pixels[at + 1], pixels[at]]
    };
    let ground = rgb(0, 0);
    let ink: Vec<(u32, u32)> = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .filter(|&(x, y)| rgb(x, y) != ground)
        .collect();
    let (x0, x1) = (
        ink.iter().map(|p| p.0).min().unwrap(),
        ink.iter().map(|p| p.0).max().unwrap(),
    );
    let (y0, y1) = (
        ink.iter().map(|p| p.1).min().unwrap(),
        ink.iter().map(|p| p.1).max().unwrap(),
    );
    let mut out = Vec::new();
    for y in y0..=y1 {
        for x in x0..=x1 {
            out.extend_from_slice(&rgb(x, y));
        }
    }
    ((x1 - x0 + 1) as usize, (y1 - y0 + 1) as usize, out)
}

/// Whether the P6 picture `ppm` holds `word`'s pixels, exactly, somewhere.
fn shows(ppm: &[u8], word: &(usize, usize, Vec<u8>)) -> bool {
    let mut lines = ppm.splitn(4, |b| *b == b'\n');
    assert_eq!(lines.next(), Some(&b"P6"[..]));
    let size = std::str::from_utf8(lines.next().unwrap()).unwrap();
    let mut size = size.split(' ').map(|n| n.parse::<usize>().unwrap());
    let (width, height) = (size.next().unwrap(), size.next().unwrap());
    assert_eq!(lines.next(), Some(&b"255"[..]));
    let pixels = lines.next().unwrap();
    let (w, h, ink) = word;
    let row = |x: usize, y: usize| &pixels[(y * width + x) * 3..][..w * 3];
    (0..=height - h).any(|y| {
        (0..=width - w).any(|x| (0..*h).all(|i| row(x, y + i) == &ink[i * w * 3..][..w * 3]))
    })
}

// REQ: OA-TRN-001, OA-TRN-002, OA-TRN-003, OA-TRN-004, OA-REG-126, OA-DSP-195
#[test]
fn every_frame_of_a_training_run_says_training_and_none_of_a_live_run_does() {
    let snap = snapshot();
    let trained = training(STEPS, &snap);
    let traffic = recording(4, false);
    let live = session(Some(&traffic), None, STEPS, &snap).unwrap();
    let word = drawn_word("TRAINING");
    let drawn = |run: &Run| {
        let mut frames: Vec<PathBuf> = fs::read_dir(&run.output)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "ppm"))
            .collect();
        frames.sort();
        frames
    };
    // Every picture the run drew, first to last.
    let trained_frames = drawn(&trained);
    assert_eq!(trained_frames.len(), 4);
    for path in &trained_frames {
        assert!(shows(&fs::read(path).unwrap(), &word), "{}", path.display());
    }
    for path in &drawn(&live) {
        assert!(
            !shows(&fs::read(path).unwrap(), &word),
            "{}",
            path.display()
        );
    }
    assert_eq!(
        trained.file("settings.tsv").lines().nth(1),
        Some("mode\tTRAINING")
    );
    let _ = fs::remove_file(traffic);
    let _ = fs::remove_file(snap);
}

// REQ: OA-TRN-010, OA-REG-130
#[test]
fn a_training_run_is_recorded_apart_from_a_live_one() {
    let snap = snapshot();
    let trained = training(STEPS, &snap);
    let traffic = recording(4, false);
    let live = session(Some(&traffic), None, STEPS, &snap).unwrap();
    let settings = trained.file("settings.tsv");
    assert!(settings.contains("\nmode\tTRAINING\n"), "{settings}");
    assert!(settings.contains("\ntraffic\tSIMULATED\n"));
    assert!(trained.file("manifest.tsv").contains("\nmode\tTRAINING\n"));
    let live_settings = live.file("settings.tsv");
    assert!(live_settings.contains("\nmode\tRECORDED_REPLAY\n"));
    assert!(!live_settings.contains("SIMULATED"));
    assert!(live
        .file("manifest.tsv")
        .contains("\nmode\tRECORDED_REPLAY\n"));
    // The first record of the log of a training run is its mode; a live log has none.
    let head = fs::read(&trained.log).unwrap();
    assert!(oa_regional_session::training::log_head_is_training(
        &head[..49]
    ));
    assert!(!oa_regional_session::training::log_head_is_training(
        &fs::read(&live.log).unwrap()[..49]
    ));
    assert!(trained.evidence.contains("session training"));
    assert!(!live.evidence.contains("session training"));
    let _ = fs::remove_file(traffic);
    let _ = fs::remove_file(snap);
}

// REQ: OA-TRN-011, OA-REG-125
#[test]
fn a_training_log_replays_to_the_same_frames_in_training() {
    let snap = snapshot();
    let run = training(
        "NEXT\nNEXT\nSELECT ABC101\nACTOR 1\nASSIGNED 15000\nNEXT\nNEXT\nQUIT\n",
        &snap,
    );
    let evidence = PathBuf::from(format!("{}.evidence", run.log.display()));
    let report = replay_input_log_with_files(
        &run.log,
        &ModelSource::Snapshot(snap.clone()),
        Some(&evidence),
        None,
        &ConsoleFiles::default(),
    )
    .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let _ = fs::remove_file(snap);
}

// REQ: OA-TRN-005, OA-REG-127
#[test]
fn a_training_session_refuses_a_live_input_and_starts_nothing() {
    let snap = snapshot();
    let traffic = recording(2, false);
    // At the options the console's own parse names the refusal and counts it.
    let args: Vec<String> = [
        "--training",
        scenario_path().to_str().unwrap(),
        "--input",
        traffic.to_str().unwrap(),
        "--out",
        "o",
        "--synthetic-model",
        "--script",
        "s",
    ]
    .iter()
    .map(|a| (*a).to_owned())
    .collect();
    let error = parse_args(&args).err().expect("refused at the options");
    assert!(
        error.contains("TRAINING REFUSES LIVE INPUT: --input "),
        "{error}"
    );
    assert!(error.contains("1 REFUSED"), "{error}");
    // Given both to the session itself, it refuses the same way and nothing is written.
    let output = temp_path("out");
    let script = temp_path("script");
    fs::write(&script, "NEXT\nQUIT\n").unwrap();
    let files = ConsoleFiles {
        training: Some(&scenario_path()),
        ..ConsoleFiles::default()
    };
    let refused = run_script_session_with_files(
        &traffic,
        &output,
        &ModelSource::Snapshot(snap.clone()),
        &script,
        None,
        None,
        &files,
    )
    .unwrap_err();
    assert!(
        refused.contains("TRAINING REFUSES LIVE INPUT: --input "),
        "{refused}"
    );
    assert!(!output.exists(), "nothing started");
    // A preferences file is one a live session takes: the session itself refuses it too, and
    // does not write it.
    let preferences = temp_path("preferences");
    let registry = temp_path("controllers");
    fs::write(&registry, "controller ALPHA\n").unwrap();
    let shared = ConsoleFiles {
        controllers: Some(&registry),
        preferences: Some(&preferences),
        ..files
    };
    let refused = run_script_session_with_files(
        std::path::Path::new(""),
        &output,
        &ModelSource::Snapshot(snap.clone()),
        &script,
        None,
        None,
        &shared,
    )
    .unwrap_err();
    assert!(
        refused.contains("TRAINING REFUSES OUTPUT TO A LIVE CONSUMER: --preferences "),
        "{refused}"
    );
    assert!(!output.exists(), "nothing started");
    assert!(!preferences.exists());
    let _ = fs::remove_file(registry);
    let _ = fs::remove_file(script);
    let _ = fs::remove_file(traffic);
    let _ = fs::remove_file(snap);
}

// REQ: OA-TRN-008, OA-REG-127
#[test]
fn a_live_session_refuses_a_recording_the_simulator_wrote() {
    let snap = snapshot();
    let simulated = recording(2, true);
    let output = temp_path("out");
    let script = temp_path("script");
    fs::write(&script, "NEXT\nQUIT\n").unwrap();
    let error = run_script_session_with_files(
        &simulated,
        &output,
        &ModelSource::Snapshot(snap.clone()),
        &script,
        None,
        None,
        &ConsoleFiles::default(),
    )
    .unwrap_err();
    assert!(
        error.contains("A LIVE SESSION REFUSES SIMULATED INPUT: --input "),
        "{error}"
    );
    assert!(error.contains("1 REFUSED"), "{error}");
    assert!(!output.exists(), "nothing started");
    // The same traffic without the line is a live recording, and is taken.
    let live = recording(2, false);
    assert!(session(Some(&live), None, "NEXT\nQUIT\n", &snap).is_ok());
    let _ = fs::remove_file(simulated);
    let _ = fs::remove_file(live);
    let _ = fs::remove_file(script);
    let _ = fs::remove_file(snap);
}

// REQ: OA-TRN-016, OA-REG-128, OA-TRN-009
#[test]
fn a_live_session_refuses_the_words_of_a_pilot_and_counts_them() {
    let snap = snapshot();
    let traffic = recording(4, false);
    let live = session(
        Some(&traffic),
        None,
        "NEXT\nNEXT\nSELECT ABC101\nHEADING 180\nSPEED 200\nNEXT\nQUIT\n",
        &snap,
    )
    .unwrap();
    let journal = live.file("operator.tsv");
    // One row of the refusal for each word (the console row repeats the text).
    let refusals = |word: &str| {
        journal
            .lines()
            .filter(|l| {
                l.starts_with("REFUSAL\t") && l.ends_with(&format!("A LIVE SESSION: {word}"))
            })
            .count()
    };
    assert_eq!(refusals("HEADING"), 1, "{journal}");
    assert_eq!(refusals("SPEED"), 1, "{journal}");
    assert!(journal.contains("TRAINING ENTRY IN A LIVE SESSION: SPEED"));
    // Counted by kind, and written once at the end.
    assert!(
        journal.contains("TRAINING_REFUSALS\t0\t0\t0\t0\t2\n"),
        "{journal}"
    );
    let _ = fs::remove_file(traffic);
    let _ = fs::remove_file(snap);
}

// REQ: OA-TRN-012, OA-TRN-013, OA-REG-128, OA-REG-129
#[test]
fn the_pilot_answers_a_word_and_an_altitude_entry_after_its_delay() {
    let snap = snapshot();
    // Frames are one second apart from 1 s: the word is told after the first and the answer
    // comes five seconds on.
    let run = training(
        "NEXT\nNEXT\nSELECT ABC101\nACTOR 1\nHEADING 180\nASSIGNED 15000\nNEXT\nNEXT\nNEXT\nNEXT\nNEXT\nNEXT\nNEXT\nQUIT\n",
        &snap,
    );
    let said = |number: usize, text: &str| run.frame(number).contains(text);
    // Tracks need two reports, so the flight is selected after frame 2 (2 s). The word is told
    // then and the pilot reads it back at 7 s, frame 7. The altitude entry is dispatched in frame 3
    // (3 s), so its readback is at 8 s, frame 8. Neither is said a frame before.
    for number in 3..=6 {
        assert!(!said(number, "TRN101 HEADING 180"), "frame {number}");
    }
    assert!(said(7, "TRN101 HEADING 180"));
    for number in 3..=7 {
        assert!(!said(number, "TRN101 CLIMBING 15000"), "frame {number}");
    }
    assert!(said(8, "TRN101 CLIMBING 15000"));
    // The word is on the entry chain, by the position it was told from.
    let chain = fs::read(run.output.join("entry-audit.log")).unwrap();
    let chain = String::from_utf8_lossy(&chain).into_owned();
    let told = chain.split("PILOT TOLD").nth(1).expect("one was told");
    assert!(told.contains("position\tunit 1\n"), "{told}");
    assert!(told.contains("told\tHeading(180)\n"), "{told}");
    let _ = fs::remove_file(snap);
}

// REQ: OA-TRN-014, OA-REG-129
#[test]
fn the_neighbour_accepts_a_handoff_ten_seconds_after_it_is_offered_and_the_log_replays_it() {
    let snap = snapshot();
    let mut script = String::from("NEXT\nNEXT\nSELECT ABC101\nACTOR 1\nHO_OFFER 2\n");
    for _ in 0..13 {
        script.push_str("NEXT\n");
    }
    script.push_str("QUIT\n");
    let run = training(&script, &snap);
    // The offer is dispatched at 3 s (RESULT row of the journal) and the neighbour's acceptance
    // is dispatched at exactly 13 s, in frame 13, and at no cutoff before it.
    let journal = run.file("operator.tsv");
    let at = |needle: &str| -> Vec<u64> {
        journal
            .lines()
            .filter(|l| l.starts_with("RESULT\t") && l.contains(needle))
            .map(|l| l.split('\t').nth(2).unwrap().parse().unwrap())
            .collect()
    };
    assert_eq!(at("HO -> SECTOR2"), vec![3_000_000_000], "{journal}");
    assert_eq!(at("ACCEPT FROM SECTOR1"), vec![13_000_000_000], "{journal}");
    // The acceptance is a record of the log like a controller's: the replay needs no simulator.
    let evidence = PathBuf::from(format!("{}.evidence", run.log.display()));
    let report = replay_input_log_with_files(
        &run.log,
        &ModelSource::Snapshot(snap.clone()),
        Some(&evidence),
        None,
        &ConsoleFiles::default(),
    )
    .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let _ = fs::remove_file(snap);
}

// REQ: OA-TRN-020
#[test]
fn a_training_frame_differs_from_a_live_frame_of_the_same_traffic_by_the_one_status_in_a_run() {
    let snap = snapshot();
    let trained = training(STEPS, &snap);
    let traffic = recording(4, false);
    let live = session(Some(&traffic), None, STEPS, &snap).unwrap();
    // The flights the engine holds of the traffic are the same in both: the one field of the
    // report that names them is equal, and the frames differ in what the status adds.
    let section = |run: &Run, number: usize, field: &str| {
        let head = format!("    {field}: ");
        let text = run.frame(number);
        let mut lines = text.lines().skip_while(|l| !l.starts_with(&head));
        let first = lines.next().unwrap_or("").to_owned();
        let rest = lines
            .take_while(|l| {
                !l.starts_with("    ") || l.starts_with("     ") || l.starts_with("    ]")
            })
            .map(str::to_owned);
        std::iter::once(first).chain(rest).collect::<Vec<_>>()
    };
    for number in 1..=4 {
        for field in ["flights", "flight_data"] {
            let (a, b) = (
                section(&trained, number, field),
                section(&live, number, field),
            );
            assert!(!a.is_empty() && a[0].starts_with("    "), "{field} missing");
            assert_eq!(a, b, "frame {number} {field}");
        }
        assert_ne!(trained.frame(number), live.frame(number), "frame {number}");
    }
    let _ = fs::remove_file(traffic);
    let _ = fs::remove_file(snap);
}

// REQ: OA-TRN-008
#[test]
fn every_headless_reader_refuses_a_recording_with_a_simulated_line_anywhere() {
    use oa_regional_session::cli::{
        run_session, run_session_with_options_and_quarantine_release, MsawSource,
        RecordedHourWindow, RegionalCliProfile, RegionalSessionOptions,
    };
    // The line is last, after rows that would run.
    let live = recording(2, false);
    let mut bytes = fs::read(&live).unwrap();
    bytes.extend_from_slice(b"SIMULATED\t1\n");
    let refused = "A LIVE SESSION REFUSES SIMULATED INPUT: --input; 1 REFUSED";
    let output = temp_path("headless");
    let error = run_session(&bytes, &output, &ModelSource::Synthetic).unwrap_err();
    assert!(error.contains(refused), "{error}");
    assert!(!output.exists(), "no row was applied");
    // The recorded hour's branch reads the same bytes through the same step.
    let start = 1_800_000_000_000_000_000i64;
    let options = RegionalSessionOptions {
        profile: RegionalCliProfile::RecordedHourRendered,
        recorded_hour: Some(RecordedHourWindow::new(start, start + 1_000_000_000).unwrap()),
        review_view: None,
        display: Default::default(),
        route_conform: None,
        crda: None,
        mci: None,
        code_bank: None,
        sua: None,
        wake: None,
        separation: None,
    };
    let error = run_session_with_options_and_quarantine_release(
        &bytes,
        &output,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        options,
        None,
    )
    .unwrap_err();
    assert!(error.contains(refused), "{error}");
    // A recording with radar is refused before its sites file is looked for.
    let radar = b"OA-RS\t2\nSIMULATED\t1\n";
    let error = oa_regional_session::radar_input::prepare(radar, &live)
        .map(|_| ())
        .unwrap_err();
    assert!(error.contains(refused), "{error}");
    let _ = fs::remove_file(live);
}

// REQ: OA-TRN-016, OA-REG-128
#[test]
fn a_pilot_word_past_its_bounds_is_refused_and_counted_in_a_live_session() {
    let snap = snapshot();
    let traffic = recording(4, false);
    let live = session(
        Some(&traffic),
        None,
        "NEXT\nNEXT\nSELECT ABC101\nHEADING 0\nSPEED 501\nNEXT\nQUIT\n",
        &snap,
    )
    .unwrap();
    let journal = live.file("operator.tsv");
    for word in ["HEADING", "SPEED"] {
        assert!(
            journal.contains(&format!("TRAINING ENTRY IN A LIVE SESSION: {word}\n")),
            "{journal}"
        );
    }
    assert!(
        journal.contains("TRAINING_REFUSALS\t0\t0\t0\t0\t2\n"),
        "{journal}"
    );
    // In training the same lines are told the pilot's grammar and the run goes on.
    let trained = training("NEXT\nHEADING 0\nSPEED 501\nNEXT\nQUIT\n", &snap);
    let journal = trained.file("operator.tsv");
    assert!(
        journal.contains("HEADING requires 1 to 360 degrees"),
        "{journal}"
    );
    assert!(
        journal.contains("SPEED requires 100 to 500 knots"),
        "{journal}"
    );
    let _ = fs::remove_file(traffic);
    let _ = fs::remove_file(snap);
}

// Derivation: the handoff of TRN101 is offered at 3 s, so the neighbour accepts it at 13 s. The
// controller's entry on another flight of the position is made at 12 s, nine cutoffs on. UNDO at
// 13 s, after the acceptance, reverses that entry and not the acceptance.
// REQ: OA-TRN-014, OA-REG-129
#[test]
fn undo_after_the_neighbour_accepts_reverses_the_controllers_own_entry() {
    let snap = snapshot();
    let mut script = String::from("NEXT\nNEXT\nSELECT ABC101\nACTOR 1\nHO_OFFER 2\n");
    for _ in 0..9 {
        script.push_str("NEXT\n");
    }
    script.push_str("SELECT ABC102\nASSIGNED 15000\nNEXT\nNEXT\nUNDO\nNEXT\nQUIT\n");
    let run = training(&script, &snap);
    let journal = run.file("operator.tsv");
    let results = |needle: &str| {
        journal
            .lines()
            .filter(|l| l.starts_with("RESULT\t") && l.contains(needle))
            .count()
    };
    assert_eq!(results("ACCEPT FROM SECTOR1"), 1, "{journal}");
    assert_eq!(results("TRN102 UNDO LAST ENTRY UNDONE"), 1, "{journal}");
    let _ = fs::remove_file(snap);
}

// Derivation: position 1 offers TRN101 to position 2, where the controller accepts it by hand
// before the neighbour would. That acceptance is the controller's last entry, and UNDO answers it
// as it does live: a handoff is handed back, not undone. The offer before it is not reversed.
// REQ: OA-TRN-014, OA-REG-129
#[test]
fn undo_after_the_controllers_own_acceptance_is_refused_and_reverses_nothing_earlier() {
    let snap = snapshot();
    let script = "NEXT\nNEXT\nSELECT ABC101\nACTOR 1\nHO_OFFER 2\nNEXT\nACTOR 2\nSELECT ABC101\nHO_ACCEPT 2\nNEXT\nNEXT\nUNDO\nNEXT\nQUIT\n";
    let run = training(script, &snap);
    let journal = run.file("operator.tsv");
    assert!(
        journal.contains("UNDO REFUSED: HANDOFF BACK INSTEAD"),
        "{journal}"
    );
    assert!(!journal.contains("UNDO LAST ENTRY UNDONE"), "{journal}");
    let _ = fs::remove_file(snap);
}

// REQ: OA-REG-159
#[test]
fn the_lines_typed_for_the_key_times_measurement_are_all_taken() {
    let snap = snapshot();
    let run = training(
        "NEXT\nNEXT\nSELECT ABC101\nACTOR 1\nHEADING 180\nASSIGNED 15000\nNEXT\nHOLDS\nNEXT\nQUIT\n",
        &snap,
    );
    let journal = run.file("operator.tsv");
    for refused in ["ACTION_REJECTED\t", "REFUSAL\t"] {
        assert!(
            !journal.lines().any(|line| line.starts_with(refused)),
            "{journal}"
        );
    }
    let _ = fs::remove_file(snap);
}
