//! Every option of a console session that writes a record before the first cutoff, alone, with each
//! other one and with all of them: the log replays to the evidence of the session (OA-REG-077).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::log_limit_tests::run_line;
use super::*;

/// The options, by the name of the file each reads; the last two are settings of the session.
const OPTIONS: [(&str, &str); 8] = [
    (
        "sectors",
        "sector SECTOR1\nsector SECTOR2\nposition SECTOR1\nposition SECTOR2\nassign SECTOR1 SECTOR1\nassign SECTOR2 SECTOR2\n",
    ),
    ("bank", "RANGE 4001 4002\n"),
    ("areas", "ALL\nEXPIRE 1\n"),
    (
        "acquisition",
        "AREA NORTH 40.9,-87.1 40.9,-86.9 41.1,-86.9 41.1,-87.1\n",
    ),
    ("volumes", "volume 7 0 5000 41.5,-87.5/41.5,-86.5/40.5,-86.5\n"),
    ("controllers", "controller ALPHA\ncontroller BRAVO\n"),
    ("defer", ""),
    ("training", ""),
];

/// A session with the options `on`, two frames stepped, and the replay of its log.
fn session_and_replay(dir: &Path, on: &[&str]) -> Result<String, String> {
    let file = |name: &str| {
        let (name, text) = OPTIONS.iter().find(|(n, _)| *n == name).unwrap();
        let path = dir.join(name);
        on.contains(name).then(|| {
            fs::write(&path, text).unwrap();
            path
        })
    };
    let paths = [
        "sectors",
        "bank",
        "areas",
        "acquisition",
        "volumes",
        "controllers",
    ]
    .map(file);
    let [sector_config, code_bank, sua_file, acquisition_file, terrain_volumes, controllers] =
        paths.each_ref().map(|path| path.as_deref());
    let files = ConsoleFiles {
        sector_config,
        code_bank,
        sua_file,
        acquisition_file,
        terrain_volumes,
        controllers,
        ..ConsoleFiles::default()
    };
    let sectors = sector_entries::load_sector_config(&files)?;
    let bank = load_code_bank(files.code_bank)?;
    let areas = load_sua(files.sua_file)?;
    let acquisition = load_acquisition(files.acquisition_file)?;
    let volumes = load_terrain_volumes(files.terrain_volumes)?;
    let signin = load_signin(&files)?;
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv");
    let recording: String = String::from_utf8(oa_sealed::read(example).unwrap())
        .unwrap()
        .lines()
        .filter(|line| !line.contains("\tCOMMAND\t"))
        .map(|line| format!("{line}\n"))
        .collect();
    let log = dir.join("session.oalog");
    let (mut runner, _, _) = init_runner_with_holds(
        &dir.join("out"),
        &crate::cli::ModelSource::Synthetic,
        parse_recording(recording.as_bytes())?,
        Some(&log),
        None,
        Loaded {
            sectors: sectors.as_ref(),
            code_bank: bank.as_ref(),
            sua: areas.as_ref(),
            acquisition: acquisition.as_ref(),
            terrain_volumes: volumes.as_ref(),
            signin: signin.as_ref(),
            scope: None,
            defer_entries: on.contains(&"defer"),
            training: on.contains(&"training"),
            given: session::Given::default(),
        },
    )
    .map_err(|error| format!("the session: {error}"))?;
    run_line(&mut runner, "NEXT");
    run_line(&mut runner, "NEXT");
    runner.finish_log()?;
    replay_input_log_with_files(
        &log,
        &crate::cli::ModelSource::Synthetic,
        Some(&crate::input_log_file::evidence_path(&log)),
        None,
        &files,
    )
}

// Derivation: a console writes its records in one order (training, the rule, the separation, the
// chain, the deferral, then the digest of each file), so a pair of options is a pair of records in
// the one order they can be in.
// REQ: OA-REG-077, OA-REG-116
#[test]
fn the_log_of_a_console_replays_with_any_two_of_the_options_that_log_a_record_at_the_start() {
    let base = std::env::temp_dir().join(format!("oa-console-options-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let names = OPTIONS.map(|(name, _)| name);
    let mut sets = vec![Vec::new(), names.to_vec()];
    for (at, one) in names.iter().enumerate() {
        sets.push(vec![*one]);
        for other in names.iter().skip(at + 1) {
            sets.push(vec![*one, *other]);
        }
    }
    let mut failed = Vec::new();
    for (n, on) in sets.iter().enumerate() {
        let dir = base.join(n.to_string());
        fs::create_dir(&dir).unwrap();
        match session_and_replay(&dir, on) {
            Ok(said) if said.starts_with("replay matches live evidence") => {}
            Ok(said) => failed.push(format!("{on:?}: {said}")),
            Err(why) => failed.push(format!("{on:?}: {why}")),
        }
        let _ = fs::remove_dir_all(dir);
    }
    let _ = fs::remove_dir_all(base);
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
