//! Weather through the CLI session and the operator's shell, and replayed from the log with the
//! watched directory gone (OA-WX-021).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::{
    replay_input_log, replay_runtime, run_session_with_radar, ModelSource, MsawSource,
    RegionalCliProfile, RegionalSessionOptions, SessionInput,
};
use oa_regional_session::input_log_file::evidence_path;
use oa_regional_session::operator::{
    parse_args, replay_input_log_with_files, run_script_session_with_files, ConsoleFiles,
};
use oa_regional_session::spare_rebuild::{rebuild, Mode};
use oa_regional_session::weather::{store_of, WeatherSetup, DEFAULT_MODE};
use oa_wx::testenc::{gzip, message, Spec};
use std::path::{Path, PathBuf};

const SECOND: i64 = 1_000_000_000;
const SAMPLE: &[u8] = include_bytes!(
    "../../../testdata/noaa-mrms/MRMS_MergedReflectivityQCComposite_00.50_20261220-235842.grib2.gz"
);
const NAME: &str = "MRMS_MergedReflectivityQCComposite_00.50_20261220-235842.grib2.gz";
/// The sample's valid time.
const VALID_S: i64 = 1_797_811_122;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-weather-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options() -> RegionalSessionOptions {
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
        wake: None,
        separation: None,
    }
}

/// A file of the product valid `after_s` seconds after the sample, over the aircraft of [`rows`]:
/// no echo but for squares of `tenths` of a dBZ. Its name states its valid time.
fn grid_file(after_s: i64, tenths: i32) -> (String, Vec<u8>) {
    let mut spec = Spec::small(700, 500);
    (spec.la1, spec.lo1) = (43_500_000, 269_500_000);
    // The sample is valid at 23:58:42; every time used here is in the first minutes of the next day.
    let of_day = after_s - 78;
    let (minute, second) = (of_day / 60, of_day % 60);
    let (minute, second) = (u8::try_from(minute).unwrap(), u8::try_from(second).unwrap());
    spec.time = (2026, 12, 21, 0, minute, second);
    let square = move |c: u32, r: u32| (c / 40 + r / 40) % 2 == 0;
    let bytes = message(&spec, &|c, r| {
        Some(if square(c, r) { tenths } else { -990 })
    });
    let name = format!("MRMS_20261221-00{minute:02}{second:02}.grib2.gz");
    (name, gzip(&bytes))
}

/// Six seconds of one aircraft, two minutes after the sample's valid time.
fn rows() -> String {
    let mut text = String::from("OA-RS\t1\n");
    for second in 1..=6_i64 {
        let t = (VALID_S + 120 + second) * SECOND;
        let lon = -869_990_000 + second * 12_000;
        text.push_str(&format!(
            "v1\t{t}\t{t}\t{second}\tSURVEILLANCE\t{:032X}\tABC101\tZAU1\tPOS\t410000000\t{lon}\t10000\t100000\t0\t0\tCALLSIGN\tABC101\n",
            1
        ));
    }
    text
}

fn run(dir: &Path, weather: Option<&Path>, tag: &str) -> PathBuf {
    let log = dir.join(format!("{tag}.oalog"));
    run_session_with_radar(
        SessionInput {
            bytes: rows().as_bytes(),
            radar: None,
            input_log: Some(&log),
            entry_audit: None,
            weather: weather.map(|d| (d, WeatherSetup::new(DEFAULT_MODE))),
        },
        &dir.join(tag),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        options(),
        None,
    )
    .expect("session runs");
    log
}

fn frames(log: &Path) -> Vec<String> {
    std::fs::read_to_string(evidence_path(log))
        .unwrap()
        .lines()
        .filter(|line| line.contains("\tframe\t"))
        .map(|line| line.split_once('\t').unwrap().1.to_owned())
        .collect()
}

// REQ: OA-WX-021
#[test]
fn a_session_with_weather_replays_from_its_log_with_the_directory_gone() {
    // Derivation: the sample in the watched directory, a logged session: the log says the file was
    // taken, the frames are not those of the same session without weather, and a replay with the
    // directory deleted gives every frame again.
    // Break: log the bytes, leave the file out of the store, or draw a file whose digest is wrong.
    let dir = temp("replay");
    let watched = dir.join("weather");
    std::fs::create_dir(&watched).unwrap();
    std::fs::write(watched.join(NAME), SAMPLE).unwrap();
    let with = run(&dir, Some(&watched), "with");
    let without = run(&dir, None, "without");
    let lines = std::fs::read_to_string(evidence_path(&with)).unwrap();
    let sha = oa_sha256::sha256(SAMPLE);
    let hex = oa_sha256::to_hex(&sha);
    assert!(lines.contains(&format!("weather file {hex}")));
    // The log holds the digest and the store the bytes: the log is no larger for the file.
    let grown =
        std::fs::metadata(&with).unwrap().len() - std::fs::metadata(&without).unwrap().len();
    assert!(grown < 1024, "{grown}");
    let store = store_of(&with);
    assert_eq!(std::fs::read(store.join(&hex)).unwrap(), SAMPLE);
    assert_eq!(frames(&with).len(), frames(&without).len());
    assert_ne!(frames(&with), frames(&without));
    std::fs::remove_dir_all(&watched).unwrap();
    let report = replay_input_log(
        &with,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(),
        Some(&evidence_path(&with)),
    )
    .expect("replay from the log alone matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    assert!(!report.contains("not drawn"), "{report}");
    // With the file wrong, and then gone, the replay says which and still matches every track,
    // alert and state digest.
    for (damage, why) in [
        (Some(&b"other bytes"[..]), "does not have its SHA-256"),
        (None, "is not in the store"),
    ] {
        match damage {
            Some(bytes) => std::fs::write(store.join(&hex), bytes).unwrap(),
            None => std::fs::remove_file(store.join(&hex)).unwrap(),
        }
        let report = replay_input_log(
            &with,
            &ModelSource::Synthetic,
            &MsawSource::Disabled,
            options(),
            Some(&evidence_path(&with)),
        )
        .expect("the digests other than the picture's still match");
        assert!(
            report.contains(&format!("weather file {hex} {why}")),
            "{report}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-WX-021
#[test]
fn the_console_takes_the_weather_flags_and_an_operated_session_replays_with_its_weather() {
    // Derivation: the console's parser gives the directory and the mode. A script session with
    // them logs the file's digest, keeps its bytes beside the log, and replays with the
    // directory gone.
    // Break: do not turn weather on in the operated session.
    let dir = temp("console");
    let watched = dir.join("weather");
    std::fs::create_dir(&watched).unwrap();
    // A name with no time is due at once; the example's cutoffs are long before the file's time.
    std::fs::write(watched.join("latest.grib2.gz"), SAMPLE).unwrap();
    let script = dir.join("script");
    std::fs::write(&script, "NEXT\nNEXT\nQUIT\n").unwrap();
    let input = dir.join("input.tsv");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        &input,
    )
    .unwrap();
    let (output, log) = (dir.join("out"), dir.join("console.oalog"));
    let args: Vec<String> = [
        ("--input", input.as_path()),
        ("--out", output.as_path()),
        ("--script", script.as_path()),
        ("--input-log", log.as_path()),
        ("--weather", watched.as_path()),
        ("--weather-mode", Path::new("terminal")),
    ]
    .iter()
    .flat_map(|(flag, value)| [(*flag).to_owned(), value.display().to_string()])
    .chain(["--synthetic-model".to_owned()])
    .collect();
    let options = parse_args(&args).expect("the console takes them");
    let (from, setup) = options.weather.clone().expect("weather");
    assert_eq!(setup.mode, oa_wx::Mode::Terminal);
    let files = ConsoleFiles {
        weather: Some((&from, setup)),
        ..ConsoleFiles::default()
    };
    run_script_session_with_files(
        &input,
        &output,
        &options.model,
        &script,
        Some(&log),
        None,
        &files,
    )
    .expect("session runs");
    let hex = oa_sha256::to_hex(&oa_sha256::sha256(SAMPLE));
    let lines = std::fs::read_to_string(evidence_path(&log)).unwrap();
    assert!(lines.contains(&format!("weather file {hex}")), "{lines}");
    assert_eq!(std::fs::read(store_of(&log).join(&hex)).unwrap(), SAMPLE);
    std::fs::remove_dir_all(&watched).unwrap();
    let report = replay_input_log_with_files(
        &log,
        &options.model,
        Some(&evidence_path(&log)),
        None,
        &ConsoleFiles::default(),
    )
    .expect("replay matches");
    assert!(!report.contains("not drawn"), "{report}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// An operated session of the same six seconds with the files of `watched`.
fn console(dir: &Path, watched: &Path, tag: &str) -> PathBuf {
    // The frames of two runs are compared, whatever the load of the machine was in each.
    oa_regional_session::host_faults::set_thread_frame_time(Some(1_000_000));
    let (input, script) = (dir.join("rows.tsv"), dir.join("six"));
    std::fs::write(&input, rows()).unwrap();
    std::fs::write(&script, "NEXT\n".repeat(6) + "QUIT\n").unwrap();
    let log = dir.join(format!("{tag}.oalog"));
    let files = ConsoleFiles {
        weather: Some((watched, WeatherSetup::new(DEFAULT_MODE))),
        ..ConsoleFiles::default()
    };
    run_script_session_with_files(
        &input,
        &dir.join(tag),
        &ModelSource::Synthetic,
        &script,
        Some(&log),
        None,
        &files,
    )
    .expect("session runs");
    log
}

/// A directory `name` of `dir` with `files` in it.
fn directory(dir: &Path, name: &str, files: &[&(String, Vec<u8>)]) -> PathBuf {
    let watched = dir.join(name);
    std::fs::create_dir(&watched).unwrap();
    for (name, bytes) in files {
        std::fs::write(watched.join(name), bytes).unwrap();
    }
    watched
}

/// The two digests of the picture of each frame.
fn pictures(log: &Path) -> Vec<String> {
    let of = |line: &String| {
        line.split('\t')
            .skip(2)
            .take(2)
            .collect::<Vec<_>>()
            .join(" ")
    };
    frames(log).iter().map(of).collect()
}

// REQ: OA-WX-013, OA-WX-021
#[test]
fn a_file_that_comes_due_in_the_middle_of_a_run_is_shown_and_replays() {
    // Derivation: cutoffs at 121 to 126 s. A file valid at 100 s, and one valid at 244 s: that is 120 s
    // ahead, the most that is taken, of the cutoff at 124 s and 121 s ahead of the frame before it.
    // From the fourth frame on the picture is that of a run with the second file alone, which has no
    // refusal in it, and not that of a run with the first alone; before, it is the first's. The run
    // and the operated console do the same, and each replays from its log.
    // Break: judge a file by the clock of the last frame made.
    let dir = temp("due");
    let (first, second) = (grid_file(100, 300), grid_file(244, 480));
    let both = directory(&dir, "both", &[&first, &second]);
    let (one, two) = (
        directory(&dir, "one", &[&first]),
        directory(&dir, "two", &[&second]),
    );
    type Session = fn(&Path, &Path, &str) -> PathBuf;
    let cli: Session = |dir, watched, tag| run(dir, Some(watched), tag);
    for (kind, session) in [("run", cli), ("console", console)] {
        let logs = [&both, &one, &two].map(|watched| {
            let tag = watched.file_name().unwrap().to_str().unwrap();
            session(&dir, watched, &format!("{kind}-{tag}"))
        });
        let [all, first_alone, second_alone] = logs.each_ref().map(|log| pictures(log));
        assert_eq!(all.len(), 6, "{kind}");
        assert_eq!(all[..3], first_alone[..3], "{kind}");
        assert_eq!(all[3..], second_alone[3..], "{kind}");
        for at in 3..6 {
            assert_ne!(all[at], first_alone[at], "{kind} {at}");
        }
        let lines = std::fs::read_to_string(evidence_path(&logs[0])).unwrap();
        for (_, bytes) in [&first, &second] {
            let hex = oa_sha256::to_hex(&oa_sha256::sha256(bytes));
            assert!(lines.contains(&format!("weather file {hex}")), "{lines}");
        }
        let report = if kind == "run" {
            replay_input_log(
                &logs[0],
                &ModelSource::Synthetic,
                &MsawSource::Disabled,
                options(),
                Some(&evidence_path(&logs[0])),
            )
        } else {
            replay_input_log_with_files(
                &logs[0],
                &ModelSource::Synthetic,
                Some(&evidence_path(&logs[0])),
                None,
                &ConsoleFiles::default(),
            )
        };
        let report = report.expect("replay matches");
        assert!(!report.contains("not drawn"), "{report}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-WX-021, OA-REG-104
#[test]
fn the_pictures_are_compared_again_from_the_next_file_after_a_missing_one() {
    // Derivation: files that come due at the cutoffs of 121, 123 and 125 s, the second gone from the
    // store. The replay and the rebuilt spare name it, and both match. A picture digest of the
    // evidence changed in the fourth frame, between the second and the third file, is not compared;
    // one changed in the sixth is found by both.
    // Break: compare no picture after the first missing file, or leave the name out.
    let dir = temp("missing");
    let files = [
        grid_file(241, 300),
        grid_file(243, 480),
        grid_file(245, 540),
    ];
    let watched = directory(&dir, "three", &[&files[0], &files[1], &files[2]]);
    let log = run(&dir, Some(&watched), "session");
    let gone = oa_sha256::to_hex(&oa_sha256::sha256(&files[1].1));
    std::fs::remove_file(store_of(&log).join(&gone)).unwrap();
    let evidence = evidence_path(&log);
    let text = std::fs::read_to_string(&evidence).unwrap();
    let check = |changed: Option<usize>| {
        let mut frame = 0;
        let lines = text.lines().map(|line| {
            let mut fields: Vec<String> = line.split('\t').map(str::to_owned).collect();
            if fields.get(1).is_some_and(|kind| kind == "frame") {
                frame += 1;
                if Some(frame) == changed {
                    fields[4] = "0".repeat(64);
                }
            }
            fields.join("\t") + "\n"
        });
        std::fs::write(&evidence, lines.collect::<String>()).unwrap();
        let replayed = replay_input_log(
            &log,
            &ModelSource::Synthetic,
            &MsawSource::Disabled,
            options(),
            Some(&evidence),
        );
        let runtime =
            replay_runtime(&ModelSource::Synthetic, &MsawSource::Disabled, options()).unwrap();
        let rebuilt = rebuild(runtime, &log, &evidence, Mode::Finished, None);
        (replayed, rebuilt)
    };
    let named = format!("weather file {gone} is not in the store");
    for changed in [None, Some(4)] {
        let (replayed, rebuilt) = check(changed);
        let report = replayed.expect("every other digest matches");
        assert_eq!(report.matches("weather file").count(), 1, "{report}");
        assert!(report.contains(&named), "{report}");
        let rebuilt = rebuilt.expect("the spare matches");
        assert_eq!(rebuilt.weather_missing.len(), 1);
        let text = rebuilt.text();
        assert!(
            text.contains(&format!("\nweather_missing\t{named}")),
            "{text}"
        );
    }
    let (replayed, rebuilt) = check(Some(6));
    let (replayed, rebuilt) = (replayed.unwrap_err(), rebuilt.unwrap_err());
    assert!(replayed.contains("frame"), "{replayed}");
    assert!(
        rebuilt.contains("the pixels digest of the frame differs"),
        "{rebuilt}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-TRN-005, OA-WX-021
#[test]
fn a_training_session_given_weather_refuses_it_with_why_and_starts_nothing() {
    // Derivation: the example scenario and a watched directory, past the console's parser: the
    // start is refused with the reason and neither the output nor the log is made.
    // Break: check the options where they are parsed alone.
    let dir = temp("training");
    let watched = dir.join("weather");
    std::fs::create_dir(&watched).unwrap();
    let script = dir.join("script");
    std::fs::write(&script, "NEXT\nQUIT\n").unwrap();
    let scenario = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/training-scenario.tsv");
    let files = ConsoleFiles {
        training: Some(&scenario),
        weather: Some((&watched, WeatherSetup::new(DEFAULT_MODE))),
        ..ConsoleFiles::default()
    };
    let (output, log) = (dir.join("out"), dir.join("console.oalog"));
    let refused = run_script_session_with_files(
        Path::new(""),
        &output,
        &ModelSource::Synthetic,
        &script,
        Some(&log),
        None,
        &files,
    )
    .unwrap_err();
    assert!(
        refused.contains("--weather (REAL WEATHER ON SIMULATED TRAFFIC READS AS REAL)"),
        "{refused}"
    );
    assert!(!output.exists() && !log.exists());
    let _ = std::fs::remove_dir_all(&dir);
}
