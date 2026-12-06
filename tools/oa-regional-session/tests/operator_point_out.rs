//! Point-out at the operated console: the commands a controller types, the result of each in
//! words and a session rebuilt from its input log with the same sector config.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_regional_session::cli::ModelSource;
use oa_regional_session::operator::{
    parse_actions, replay_input_log_with_sectors, run_script_session_with_sectors, Action,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_path(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "oa-regional-console-po-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Two positions, each holding its own sector; the example's two flights are owned by SECTOR1.
const CONFIG: &str = "sector SECTOR1\nsector SECTOR2\nposition SECTOR1\nposition SECTOR2\n\
    assign SECTOR1 SECTOR1\nassign SECTOR2 SECTOR2\n";

/// The example recording's first two seconds (its flights, owned by SECTOR1) and then one report
/// of its first aircraft every second to 20 s, so every frame has a track to select. None of the
/// example's own controller commands is kept: only the script's commands act.
fn recording() -> PathBuf {
    let text = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
    )
    .unwrap();
    let mut kept: String = text
        .lines()
        .take_while(|line| !line.contains("\tCOMMAND\t"))
        .filter(|line| !line.contains("\tROUTE\t"))
        .map(|line| format!("{line}\n"))
        .collect();
    for second in 3..=20_i64 {
        let t = second * 1_000_000_000;
        kept.push_str(&format!(
            "v1\t{t}\t{t}\t{}\tSURVEILLANCE\t{:032X}\tABC101\tZAU1\tPOS\t410000000\t{}\t10000\t100000\t0\t0\tCALLSIGN\tABC101\n",
            second + 2,
            1,
            -869_988_000 + second * 12_000
        ));
    }
    let path = temp_path("input");
    fs::write(&path, kept).unwrap();
    path
}

struct Run {
    journal: String,
    output: PathBuf,
    log: PathBuf,
}

fn session(script: &str, config: &Path) -> Run {
    let input = recording();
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
        Some(config),
    )
    .expect("the console session runs");
    let journal = fs::read_to_string(output.join("operator.tsv")).unwrap();
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&script_path);
    Run {
        journal,
        output,
        log,
    }
}

impl Run {
    fn results(&self) -> Vec<String> {
        self.journal
            .lines()
            .filter(|line| line.starts_with("RESULT\t"))
            .map(|line| line.split('\t').nth(4).unwrap().to_owned())
            .collect()
    }

    fn clean(self) {
        let evidence = PathBuf::from(format!("{}.evidence", self.log.display()));
        let _ = fs::remove_file(&self.log);
        let _ = fs::remove_file(&evidence);
        let _ = fs::remove_dir_all(&self.output);
    }
}

fn config_file() -> PathBuf {
    let path = temp_path("config");
    fs::write(&path, CONFIG).unwrap();
    path
}

// REQ: OA-UI-028
#[test]
fn the_four_commands_take_one_unit_and_nothing_else() {
    let actions = parse_actions(b"PO_REQUEST 2\nPO_APPROVE 2\nPO_REFUSE 1\nPO_CANCEL 2\n").unwrap();
    use oa_display::interaction::Intent;
    let intents: Vec<_> = actions
        .iter()
        .map(|a| match a {
            Action::Intent(intent) => *intent,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        intents,
        [
            Intent::RequestPointOut(2),
            Intent::ApprovePointOut(2),
            Intent::RefusePointOut(1),
            Intent::CancelPointOut(2),
        ]
    );
    for bad in [
        "PO_REQUEST",
        "PO_REQUEST 3",
        "PO_REQUEST 0",
        "PO_REQUEST X",
        "PO_REQUEST 1 2",
        "PO_APPROVE",
        "PO_REFUSE 3",
        "PO_CANCEL",
        "PO_CANCEL 9",
        "po_request 2x",
        "PO 2",
    ] {
        assert!(
            parse_actions(format!("{bad}\n").as_bytes()).is_err(),
            "{bad}"
        );
    }
    // The handoff grammar they follow is unchanged.
    for good in ["HO_OFFER 2", "HO_ACCEPT 2", "HO_TAKE 2", "HO_CANCEL 1"] {
        assert!(
            parse_actions(format!("{good}\n").as_bytes()).is_ok(),
            "{good}"
        );
    }
}

// REQ: OA-REG-096
#[test]
fn a_session_with_point_outs_replays_from_its_log_with_identical_evidence() {
    let config = config_file();
    let run = session(
        "NEXT\nNEXT\nACTOR 1\nSELECT ABC101\nPO_REQUEST 2\nNEXT\nNEXT\nACTOR 2\nSELECT ABC101\nPO_REFUSE 2\nNEXT\nACTOR 1\nSELECT ABC101\nPO_REQUEST 2\nNEXT\nSELECT ABC101\nPO_CANCEL 2\nNEXT\nSELECT ABC101\nPO_CANCEL 2\nNEXT\nNEXT\nQUIT\n",
        &config,
    );
    let results = run.results();
    assert_eq!(
        results,
        [
            "ABC101 PO -> SECTOR2 ACCEPTED",
            "ABC101 PO REFUSE FROM SECTOR1 ACCEPTED",
            "ABC101 PO -> SECTOR2 ACCEPTED",
            "ABC101 PO CANCEL -> SECTOR2 ACCEPTED",
            "ABC101 PO CANCEL -> SECTOR2 REFUSED: NO POINT-OUT FOR THIS FLIGHT AND POSITION",
        ],
        "{}",
        run.journal
    );
    let evidence = PathBuf::from(format!("{}.evidence", run.log.display()));
    let report = replay_input_log_with_sectors(
        &run.log,
        &ModelSource::Synthetic,
        Some(&evidence),
        None,
        Some(&config),
    )
    .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    // An altered evidence line is named by its record.
    let lines = fs::read_to_string(&evidence).unwrap();
    let altered = temp_path("altered");
    fs::write(&altered, lines.replacen("\tframe\t", "\tframe\t00", 1)).unwrap();
    let refused = replay_input_log_with_sectors(
        &run.log,
        &ModelSource::Synthetic,
        Some(&altered),
        None,
        Some(&config),
    );
    assert!(refused.unwrap_err().contains("differs"));
    let _ = fs::remove_file(altered);
    run.clean();
    let _ = fs::remove_file(config);
}
