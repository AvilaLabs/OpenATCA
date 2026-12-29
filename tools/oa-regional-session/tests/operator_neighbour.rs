//! The operated console with a neighbouring facility, simulated (`--simulated-neighbour`, OA-IFC-034)
//! or another engine of the host (`--neighbour`, OA-IFC-037):
//! the exchange is in the input log and replays to the same evidence, and a session without the
//! option has no record of one.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use oa_regional_session::cli::{synthetic_model, ModelSource};
use oa_regional_session::operator::neighbour::option;
use oa_regional_session::operator::{
    parse_args, replay_input_log_with_files, run_script_session_with_files, ConsoleFiles,
};
use std::fs;
use std::path::{Path, PathBuf};

const NEIGHBOUR: &str = "KZMP=ZMP,KZDC=ZDC";

/// Runs a script of three cutoffs in `dir`; gives its evidence.
fn session(dir: &Path, name: &str, neighbour: Option<&str>) -> Result<String, String> {
    let input = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv");
    run(dir, name, neighbour, &input, "NEXT\nNEXT\nNEXT\nQUIT\n")
}

fn run(
    dir: &Path,
    name: &str,
    neighbour: Option<&str>,
    input: &Path,
    lines: &str,
) -> Result<String, String> {
    let script = dir.join("script");
    fs::write(&script, lines).unwrap();
    let log = dir.join(format!("{name}.oalog"));
    // A comma and a directory make it another engine.
    let key = match neighbour.map(|text| text.matches(',').count()) {
        Some(2) => "--neighbour",
        _ => "--simulated-neighbour",
    };
    let neighbour = neighbour.map(|text| option(key, text)).transpose()?;
    let files = ConsoleFiles {
        neighbour: neighbour.as_ref(),
        ..ConsoleFiles::default()
    };
    run_script_session_with_files(
        input,
        &dir.join(format!("{name}.out")),
        &model(dir),
        &script,
        Some(&log),
        None,
        &files,
    )?;
    Ok(fs::read_to_string(evidence(dir, name)).unwrap())
}

fn evidence(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.oalog.evidence"))
}

fn model(dir: &Path) -> ModelSource {
    let path = dir.join("snapshot");
    let bytes = oa_airspace::core::snapshot::encode(&synthetic_model().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    ModelSource::Snapshot(path)
}

// REQ: OA-IFC-034
#[test]
fn a_console_with_a_simulated_neighbour_logs_the_exchange_and_its_log_replays() {
    let dir = std::env::temp_dir().join(format!("oa-console-neighbour-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let with = session(&dir, "with", Some(NEIGHBOUR)).unwrap();
    for line in [
        "neighbours 1",
        "neighbour link opened",
        "neighbour frame",
        "neighbour tick",
    ] {
        assert!(with.contains(line), "{line}: {with}");
    }
    // The neighbour's own request to open, and its answer to ours, which was sent for it to be there.
    assert!(with.matches("neighbour frame").count() >= 2, "{with}");
    let report = replay_input_log_with_files(
        &dir.join("with.oalog"),
        &model(&dir),
        Some(&evidence(&dir, "with")),
        None,
        &ConsoleFiles::default(),
    )
    .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let without = session(&dir, "without", None).unwrap();
    assert!(!without.contains("neighbour"), "{without}");
    let journal = fs::read_to_string(dir.join("without.out/operator.tsv")).unwrap();
    assert!(!journal.contains("NEIGHBOUR_COUNTS"), "{journal}");
    fs::remove_dir_all(&dir).unwrap();
}

/// Fourteen seconds of one flight that position 1 has.
fn one_flight(path: &Path) {
    let mut rows = String::from("OA-RS\t1\n");
    let mut row = |second: u64, sequence: u64, source: &str, what: &str| {
        let ns = second * 1_000_000_000;
        rows.push_str(&format!(
            "v1\t{ns}\t{ns}\t{sequence}\t{source}\t{:032}\tABC101\tZAU1\t{what}\n",
            1
        ));
    };
    for second in 1..=14 {
        let lon = 870_000_000 - second * 12_000;
        let at = format!("POS\t410000000\t-{lon}\t10000\t100000\t0\t0\tCALLSIGN\tABC101");
        row(second, second, "SURVEILLANCE", &at);
        if second == 1 {
            for (sequence, what) in [
                "PLAN\tPLAN00000001\t2",
                "ADDRESS",
                "OWNER\tSECTOR1",
                "BEACON\t4123",
                "IDENTITY\tABC101\tKAAA\tKBBB",
            ]
            .iter()
            .enumerate()
            {
                row(1, sequence as u64 + 1, "FLIGHT", &format!("FLIGHT\t{what}"));
            }
        }
    }
    fs::write(path, rows).unwrap();
}

// The position that has the flight hands it to the neighbour, another may not. The replay of the
// log comes to the same.
// REQ: OA-IFC-035, OA-IFC-038
#[test]
fn a_controller_of_the_console_hands_a_flight_to_the_neighbour() {
    let dir = std::env::temp_dir().join(format!("oa-console-handoff-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let input = dir.join("input.tsv");
    one_flight(&input);
    let next = "NEXT\n".repeat(6);
    let lines = format!(
        "{next}SELECT ABC101\nACTOR 2\nNBR KZDC HANDOFF 11\nACTOR 1\nNBR KZDC HANDOFF 11\n{next}QUIT\n"
    );
    run(&dir, "handoff", Some(NEIGHBOUR), &input, &lines).unwrap();
    let journal = fs::read_to_string(dir.join("handoff.out/operator.tsv")).unwrap();
    let place = |words: &str| journal.find(words).expect(words);
    let refused = place("position 1 has the flight");
    let sent = place("NBR UNIT 1 KZDC HANDOFF ABC101 TO 11 SENT AUDIT");
    assert!(refused < sent, "{journal}");
    let counts = place("NEIGHBOUR_COUNTS\tKZDC\tcoordination_peer_state_differs=0\t");
    assert!(sent < counts, "{journal}");
    assert_eq!(journal.matches("NEIGHBOUR_COUNTS").count(), 1, "{journal}");
    let chain = fs::read(dir.join("handoff.out/entry-audit.log")).unwrap();
    let chain = String::from_utf8_lossy(&chain);
    assert!(chain.contains("NBR-V1"), "the entry is on the chain");
    replay_input_log_with_files(
        &dir.join("handoff.oalog"),
        &model(&dir),
        Some(&evidence(&dir, "handoff")),
        None,
        &ConsoleFiles::default(),
    )
    .expect("the replay matches");
    fs::remove_dir_all(&dir).unwrap();
}

// REQ: OA-IFC-034
#[test]
fn a_simulated_exchange_is_refused_at_a_display_without_a_log_and_in_a_replay() {
    let parse = |line: &str| {
        let args: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        parse_args(&args).map(|options| options.neighbour)
    };
    let script = "--input i --out o --synthetic-model --script s";
    let taken = parse(&format!(
        "{script} --input-log l --simulated-neighbour {NEIGHBOUR}"
    ));
    assert!(taken.unwrap().is_some());
    let device =
        "--input i --out o --synthetic-model --drm d --tty t --connector 1 --input-device e";
    for (line, said) in [
        (
            format!("{script} --simulated-neighbour {NEIGHBOUR}"),
            "needs --input-log",
        ),
        (
            format!("{script} --input-log l --simulated-neighbour KZMP"),
            "OURS=CODE,THEIRS=CODE",
        ),
        (
            format!("{device} --simulated-neighbour {NEIGHBOUR}"),
            "its traffic is not real",
        ),
        (
            format!("--synthetic-model --replay-log l --simulated-neighbour {NEIGHBOUR}"),
            "takes the neighbour from the log",
        ),
        (
            format!("{script} --input-log l --neighbour {NEIGHBOUR}"),
            "THEIRS=CODE,DIRECTORY",
        ),
        (
            format!("--out o --synthetic-model --script s --training t --input-log l --neighbour {NEIGHBOUR},d"),
            "training traffic is not real",
        ),
    ] {
        let refused = parse(&line).unwrap_err();
        assert!(refused.contains(said), "{line}: {refused}");
    }
}

// Another engine of the host: the console takes its socket, sends the neighbour the request to open
// and runs with nobody there. A directory that is not there is refused before the session starts.
// REQ: OA-IFC-037
#[test]
fn a_console_with_another_engine_for_a_neighbour_sends_to_its_socket_and_its_log_replays() {
    use std::os::unix::net::UnixDatagram;
    let dir = std::env::temp_dir().join(format!("oa-console-wire-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let wires = dir.join("wires");
    fs::create_dir(&dir).unwrap();
    let neighbour = format!("{NEIGHBOUR},{}", wires.display());
    let refused = session(&dir, "missing", Some(&neighbour)).unwrap_err();
    assert!(refused.contains("a directory of this user"), "{refused}");
    fs::create_dir_all(wires.join("neighbours")).unwrap();
    let theirs = UnixDatagram::bind(wires.join("neighbours/KZDC.sock")).unwrap();
    theirs.set_nonblocking(true).unwrap();
    let live = session(&dir, "local", Some(&neighbour)).unwrap();
    assert!(live.contains("neighbour link opened"), "{live}");
    assert!(!live.contains("neighbour frame"), "nobody answered: {live}");
    let mut frame = [0u8; 256];
    let len = theirs.recv(&mut frame).expect("a request to open");
    let asked = oa_ifc::decode(frame.get(..len).unwrap()).expect("a message");
    assert_eq!(asked.body.kind(), oa_ifc::Kind::LinkRequest);
    replay_input_log_with_files(
        &dir.join("local.oalog"),
        &model(&dir),
        Some(&evidence(&dir, "local")),
        None,
        &ConsoleFiles::default(),
    )
    .expect("the replay matches");
    fs::remove_dir_all(&dir).unwrap();
}
