//! A live session on an issued package begins on its approval only (OA-AUDIT-025).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::super::log_limit_tests::run_line;
use super::super::loop_tests::long_recording;
use super::super::session::Given;
use super::super::*;
use super::Told;
use crate::cli::ModelSource;
use crate::runtime::package_approval::live_approval;
use crate::runtime::{
    regional_adaptation_sha256, regional_find_package_approval, regional_new_from_issued_package,
};
use oa_adapt::manifest::{
    issue_new_package, verify_current, write_new_package, ChangeClass, IssueComponents,
    IssueRequest,
};
use std::time::Duration;

const NOT_APPROVED: &str =
    "package not approved: a person with the configure role runs oa-adapt approve once";
const NOT_LOOKED_FOR: &str = "this program did not look for the package's approval";

/// 3 NM and 1,000 ft everywhere: a package without a preset starts no session.
const CA_PRESET: &[u8] = b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\n";

/// A new directory with an issued package in it, and the digest of the package.
fn issued(label: &str) -> (PathBuf, [u8; 32]) {
    let dir = std::env::temp_dir().join(format!("oa-approved-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let meta = oa_airspace::model::Meta {
        nasr_effective: 20_261_029,
        cifp_cycle: 2611,
        artcc: "ZAU".to_owned(),
        buffer_m: 92_600,
        nasr_sha256: [0x11; 32],
        cifp_sha256: [0x22; 32],
    };
    let mut model = oa_airspace::model::empty_model(meta);
    crate::start_view::tests::with_boundary(&mut model, 420_000_000, -880_000_000);
    let snapshot = oa_airspace::snapshot::encode(&model).unwrap();
    let before = dir.join("before");
    let previous = write_new_package(&before, &snapshot, "before", "ZAU", "BASE-1").unwrap();
    let components = IssueComponents {
        snapshot: &snapshot,
        ca_preset: Some(CA_PRESET),
        ..IssueComponents::default()
    };
    let request = IssueRequest {
        release: "adapt-1",
        facility: "ZAU",
        change_ref: "CHG-1",
        previous_root: &before,
        previous_manifest_sha256: previous,
        change_class: ChangeClass::Initial,
        issuer_principal_id: "issuer-1",
        approver_principal_id: "approver-2",
        reason: "initial issue",
    };
    let made = issue_new_package(&dir.join("package"), &components, &request);
    (dir, made.unwrap().1)
}

fn approve(dir: &Path, manifest: [u8; 32]) {
    let people = b"OACERT-LOCAL-PRINCIPALS-V1\n103\tconfigure\n";
    let registry = dir.join("principals.tsv");
    fs::write(&registry, people).unwrap();
    let args = [
        "approve",
        "--package-root",
        dir.join("package").to_str().unwrap(),
        "--expected-manifest-sha256",
        &oa_sha256::to_hex(&manifest),
        "--audit-registry",
        registry.to_str().unwrap(),
        "--audit-registry-sha256",
        &oa_sha256::to_hex(&oa_sha256::sha256(people)),
        "--audit-principal",
        "103",
    ]
    .map(str::to_owned);
    oa_adapt::cli::run(&args, &mut Vec::new()).unwrap();
}

fn source(dir: &Path, manifest: [u8; 32]) -> ModelSource {
    ModelSource::IssuedPackage {
        root: dir.join("package"),
        expected_manifest_sha256: manifest,
        processor_id: 17,
    }
}

/// A runtime on the package at `root` as a console session builds its own.
fn runtime_on(root: &Path, manifest: [u8; 32]) -> RegionalRuntime {
    let package = verify_current(root, manifest).unwrap();
    let profile = crate::runtime::operator_run_profile(None);
    regional_new_from_issued_package(package, *b"ZAU1", console_config(), profile).unwrap()
}

// Derivation: the check is ahead of the recording, so a start that passes it fails at the recording,
// which is not there. Without an approval the start is refused and says what to run; with one it goes
// through, and so does the next start, with nobody asked. A package of another digest is refused. A
// model that is no issued package and a training session are not asked for one.
// REQ: OA-AUDIT-025
#[test]
fn a_live_start_needs_the_approval_of_its_package_and_a_restart_asks_nobody() {
    let (dir, manifest) = issued("start");
    let absent = dir.join("absent");
    let device = NativeConsoleConfig {
        drm: "/dev/null",
        tty: "/dev/null",
        connector: 0,
        input_device: "/dev/null",
        idle_limit_seconds: 60,
    };
    let start = |model: &ModelSource, training: bool| {
        let files = ConsoleFiles {
            no_sign_in: !training,
            training: training.then_some(absent.as_path()),
            ..ConsoleFiles::default()
        };
        let output = dir.join("output");
        run_device_session(&absent, &output, model, &device, None, None, &files).unwrap_err()
    };
    let package = source(&dir, manifest);
    let refused = start(&package, false);
    assert!(refused.starts_with(NOT_APPROVED), "{refused}");
    assert_eq!(refused.lines().count(), 1, "{refused}");
    let command = format!(
        "oa-adapt approve --package-root {} --expected-manifest-sha256 {} --audit-registry FILE",
        dir.join("package").display(),
        oa_sha256::to_hex(&manifest)
    );
    assert!(refused.contains(&command), "{refused}");
    for (model, training, expected) in [
        (&package, true, "TRAINING REFUSES LIVE INPUT"),
        (&ModelSource::Synthetic, false, "guarded input"),
    ] {
        let error = start(model, training);
        assert!(error.starts_with(expected), "{error}");
    }
    approve(&dir, manifest);
    let chain = oa_adapt::approval::chain_of(&dir.join("package")).unwrap();
    let approved = oa_sealed::read(&chain).unwrap();
    for _ in 0..2 {
        let error = start(&package, false);
        assert!(error.starts_with("guarded input"), "{error}");
    }
    assert_eq!(oa_sealed::read(&chain).unwrap(), approved);
    let other = start(&source(&dir, [7; 32]), false);
    assert!(other.starts_with(NOT_APPROVED), "{other}");
    fs::write(&chain, b"no chain").unwrap();
    let unread = start(&package, false);
    assert!(
        unread.starts_with("package approval unreadable"),
        "{unread}"
    );
    let _ = fs::remove_dir_all(dir);
}

// Derivation: the chain of the session says which approval it runs on, and for one that is not live
// that none was asked for.
// REQ: OA-AUDIT-025, OA-AUDIT-019
#[test]
fn the_start_record_names_the_approval_the_session_runs_on() {
    let (dir, manifest) = issued("record");
    approve(&dir, manifest);
    let model = source(&dir, manifest);
    let approval = live_approval(&model).unwrap();
    let started = StartInput {
        sha256: [7; 32],
        batches: Vec::new(),
        set_aside: SetAsideRows::default(),
        trainer: None,
    };
    for (name, approval, said) in [
        (
            "live",
            approval,
            "record 1 of the package's chain, by principal 103, at ",
        ),
        ("script", None, "not asked for, this is no live session"),
    ] {
        let given = Given::of(&ConsoleFiles::default(), &started, None).on(approval);
        let loaded = Loaded {
            given,
            ..Loaded::default()
        };
        let output = dir.join(name);
        init_runner_with_holds(&output, &model, Vec::new(), None, None, loaded).unwrap();
        let told = Told::of(&output.join(ENTRY_AUDIT_FILE));
        let field = told.field(0, "package_approval");
        assert!(field.starts_with(said), "{field}");
    }
    let _ = fs::remove_dir_all(dir);
}

// Derivation: a standby, a rebuild and a restart that were given no approval are refused before they
// open the live log, which is not there; given the package's, they get as far as the log.
// REQ: OA-AUDIT-025
#[test]
fn a_standby_a_rebuild_and_a_restart_look_for_the_approval_before_they_begin() {
    let (dir, manifest) = issued("standby");
    let root = dir.join("package");
    let runtime = || runtime_on(&root, manifest);
    let absent = dir.join("absent");
    let begin = |mut runtime: RegionalRuntime, which: &str| -> String {
        let approved = crate::runtime::package_approval::regional_may_go_on(&runtime).is_ok();
        let own = dir.join(format!("own-{which}-{approved}"));
        match which {
            "standby" => crate::standby::follow(runtime, &absent, &own).err(),
            "rebuild" => {
                let live = crate::spare_rebuild::Mode::Live;
                crate::spare_rebuild::rebuild(runtime, &absent, &own, live, None).err()
            }
            _ => {
                let adaptation = regional_adaptation_sha256(&runtime);
                let log = crate::input_log_file::FileLog::create(&own, adaptation).unwrap();
                crate::input_log_recover::resume(&absent, None, log, &mut runtime).err()
            }
        }
        .unwrap()
    };
    let mut unapproved = runtime();
    let refused = regional_find_package_approval(&mut unapproved, &root).unwrap_err();
    assert!(refused.starts_with(NOT_APPROVED), "{refused}");
    for which in ["standby", "rebuild", "restart"] {
        let refused = begin(runtime(), which);
        assert!(refused.starts_with(NOT_LOOKED_FOR), "{which}: {refused}");
    }
    approve(&dir, manifest);
    for which in ["standby", "rebuild", "restart"] {
        let mut approved = runtime();
        regional_find_package_approval(&mut approved, &root).unwrap();
        let error = begin(approved, which);
        assert!(!error.starts_with(NOT_LOOKED_FOR), "{which}: {error}");
    }
    let _ = fs::remove_dir_all(dir);
}

/// Starts the console's session on `model` in `dir/name`, as a live start does with the approval it has
/// read, and makes three cutoffs of nine.
fn engine(dir: &Path, name: &str, model: &ModelSource) -> (SessionRunner, PathBuf) {
    let batches = parse_recording(long_recording(9).as_bytes()).unwrap();
    let started = StartInput {
        sha256: [7; 32],
        batches: Vec::new(),
        set_aside: SetAsideRows::default(),
        trainer: None,
    };
    let approval = live_approval(model).unwrap();
    let given = Given::of(&ConsoleFiles::default(), &started, None).on(approval);
    let loaded = Loaded {
        given,
        ..Loaded::default()
    };
    let log = dir.join(format!("{name}.oalog"));
    let output = dir.join(name);
    let made = init_runner_with_holds(&output, model, batches, Some(&log), None, loaded);
    let mut runner = made.unwrap().0;
    runner.log.as_mut().unwrap().sync_beside_step();
    for _ in 0..3 {
        run_line(&mut runner, "NEXT");
    }
    (runner, log)
}

// Derivation: a package is approved once, in the day. At night its engine dies after three cutoffs and
// is started again, by a new session and from the old log, and a standby that follows the new session
// goes on when that dies too, with the cutoffs its own feed gives. Nobody is at the keyboard: the
// package's chain is the bytes it was after the one approval, and each session names that approval.
// REQ: OA-AUDIT-025, OA-REG-137
#[test]
fn an_approved_package_runs_through_a_kill_a_restart_and_a_takeover_with_nobody_there() {
    let (dir, manifest) = issued("night");
    let (root, model) = (dir.join("package"), source(&dir, manifest));
    approve(&dir, manifest);
    let chain = oa_adapt::approval::chain_of(&root).unwrap();
    let approved = oa_sealed::read(&chain).unwrap();

    let (first, old) = engine(&dir, "first", &model);
    drop(first);
    let mut rebuilt = runtime_on(&root, manifest);
    regional_find_package_approval(&mut rebuilt, &root).unwrap();
    let adaptation = regional_adaptation_sha256(&rebuilt);
    let mut log =
        crate::input_log_file::FileLog::create(&dir.join("resumed.oalog"), adaptation).unwrap();
    *log.side_mut() = InputSide::in_dir(&dir);
    let resumed = crate::input_log_recover::resume(&old, None, log, &mut rebuilt).unwrap();
    assert_eq!(resumed.1.cutoffs, 3);

    let (mut second, live) = engine(&dir, "second", &model);
    let (heard, feed) = std::sync::mpsc::channel();
    let (own_dir, followed_log) = (dir.join("standby"), live.clone());
    let at = root.clone();
    let standby = std::thread::spawn(move || {
        let mut runtime = runtime_on(&at, manifest);
        regional_find_package_approval(&mut runtime, &at).unwrap();
        let no = std::sync::atomic::AtomicBool::new(false);
        let own = crate::standby::Own {
            feed,
            at: &mut |_| (),
            ordered: &no,
            closed: &no,
            taken: &mut || (),
            shown: &mut |_, _| (),
            old_chain: None,
            cover: &|| Some(crate::host_faults::Cover::FULL),
            seat: None,
        };
        crate::standby::stand_by(runtime, &followed_log, &own_dir, Some(own))
    });
    // It follows before the engine dies: its own log has all the engine's has.
    let length = |path: &Path| oa_sealed::open_regular(path).map_or(0, |(_, bytes)| bytes);
    let copy = dir.join("standby").join(crate::standby::LOG_FILE);
    let begun = Instant::now();
    while length(&copy) != length(&live) {
        assert!(begun.elapsed() < Duration::from_secs(60), "it follows");
        assert!(!standby.is_finished(), "it ended before the engine did");
        std::thread::sleep(Duration::from_millis(5));
    }
    for recorded in second.batches.split_off(second.next_batch) {
        let given = prepare_batch(
            &recorded,
            &[],
            &mut second.next_sequence,
            &mut second.journal,
        );
        heard.send(given.unwrap()).unwrap();
    }
    drop((heard, second));
    let followed = standby.join().unwrap().unwrap();
    assert!(followed.engine_gone && followed.in_step());
    assert_eq!(followed.cutoffs, 3);
    assert!(followed.took_over.is_some_and(|made| made > 0));

    assert_eq!(
        oa_sealed::read(&chain).unwrap(),
        approved,
        "nobody was asked"
    );
    for chain in [
        "first/entry-audit.log",
        "entry.audit",
        "second/entry-audit.log",
        "standby/entry.audit",
    ] {
        let told = Told::of(&dir.join(chain));
        let field = told.field(0, "package_approval");
        assert!(field.starts_with("record 1 "), "{chain}: {field}");
    }
    let _ = fs::remove_dir_all(dir);
}
