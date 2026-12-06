//! The facility bundle: a good one replays, and each way a bundle can be wrong is refused with
//! its own reason (OA-REG-091 to OA-REG-093).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::scale_load::LoadSpec;
use crate::scale_recovery::{copy_prefix, record};
use crate::scale_run::RunConfig;
use std::path::PathBuf;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-bundle-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

const OWN: &str = "commit 0123456789abcdef0123456789abcdef01234567";

/// A run directory of the synthetic load: 30 aircraft, 2 s of warm-up and 3 s measured are 5 logged
/// receipt cutoffs, with the scope drawn so every frame has pixels.
fn run_dir(name: &str) -> PathBuf {
    let dir = scratch(name);
    std::fs::create_dir_all(&dir).unwrap();
    let config = RunConfig {
        load: LoadSpec {
            seed: 20_261_201,
            aircraft: 30,
            variant: LoadVariant::Conus,
        },
        seconds: 3,
        warmup_s: 2,
        render: true,
        msaw: false,
        ca_reference: false,
    };
    let recorded = record(&config, &dir.join(RUN_LOG)).unwrap();
    assert_eq!(recorded.records, 5);
    write_run_files(&dir, LoadVariant::Conus, true).unwrap();
    // The run directory's build id is the fixed one these tests accept.
    std::fs::remove_file(dir.join(FILE_BUILD)).unwrap();
    std::fs::write(dir.join(FILE_BUILD), format!("{OWN}\n")).unwrap();
    dir
}

/// A good exported bundle, and its receipt.
fn bundle(name: &str) -> (PathBuf, Receipt) {
    let run = run_dir(name);
    let out = run.join("bundle");
    let receipt = export(&run, &out).unwrap();
    (out, receipt)
}

fn own() -> BuildPolicy<'static> {
    BuildPolicy::Own(OWN)
}

/// Writes the `MANIFEST` again for the files as they are now, keeping the record count and the
/// digests it holds, so only the check under test can refuse.
fn refresh(dir: &Path) {
    let mut manifest =
        Manifest::parse(&std::fs::read_to_string(dir.join(FILE_MANIFEST)).unwrap()).unwrap();
    for (name, slot) in LISTED.iter().zip(manifest.files.iter_mut()) {
        *slot = hash_file(&dir.join(name), u64::MAX, None).unwrap();
    }
    std::fs::write(dir.join(FILE_MANIFEST), manifest.text()).unwrap();
}

fn flip_last_byte(path: &Path) {
    let mut bytes = std::fs::read(path).unwrap();
    let last = bytes.last_mut().unwrap();
    *last ^= 1;
    std::fs::write(path, bytes).unwrap();
}

fn changed(dir: &Path) -> String {
    verify(dir, None, own()).unwrap_err()
}

// Derivation: the five cutoffs are five records, each frame has its state and pixel digest in the
// evidence the live run wrote, and the cold replay reproduces both, so export, verify and replay
// all give the same receipt values and the pixel digest is not the zero of a run with no scope.
// REQ: OA-REG-091, OA-REG-093
#[test]
fn a_good_bundle_exports_verifies_and_replays_to_its_manifest() {
    let (dir, receipt) = bundle("good");
    assert_eq!(receipt.records, 5);
    assert_eq!(receipt.build_id, OWN);
    assert_ne!(receipt.pixels, [0; 32]);
    assert_ne!(receipt.state, [0; 32]);
    let manifest_bytes = std::fs::read(dir.join(FILE_MANIFEST)).unwrap();
    assert_eq!(receipt.manifest_sha256, sha256(&manifest_bytes));
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "MANIFEST",
            "adaptation.snapshot",
            "build-id.txt",
            "input.oalog",
            "input.oalog.evidence",
            "settings.txt"
        ]
    );
    let verified = verify(&dir, Some(receipt.manifest_sha256), own()).unwrap();
    assert_eq!(verified, receipt);
    let replayed = replay(&dir, Some(receipt.manifest_sha256), own()).unwrap();
    assert_eq!(
        replayed,
        Replayed {
            records: 5,
            state: receipt.state,
            pixels: receipt.pixels
        }
    );
    assert_eq!(
        replayed.text(),
        format!(
            "replay matches the bundle: 5 records\nstate_sha256\t{}\npixels_sha256\t{}",
            to_hex(&receipt.state),
            to_hex(&receipt.pixels)
        )
    );
}

// Derivation: each of the five listed files is changed in its last byte in turn, and the one
// changed is the one the refusal names, with the manifest as exported.
// REQ: OA-REG-092
#[test]
fn a_tampered_byte_in_each_kind_of_file_is_refused_naming_that_file() {
    for name in LISTED {
        let (dir, _) = bundle(&format!("tamper-{name}"));
        flip_last_byte(&dir.join(name));
        assert_eq!(
            changed(&dir),
            format!("{name}: sha256 or length differs from the MANIFEST (file altered)")
        );
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}

// Derivation: the manifest is exported with five records. A log cut after record 3 and a manifest
// made again for the shorter file is a valid chain of 4 records, which only the count catches. The
// same cut without the manifest made again is a different file than the one listed.
// REQ: OA-REG-092
#[test]
fn a_log_cut_at_a_record_boundary_is_refused_by_hash_and_by_count() {
    let (dir, receipt) = bundle("cut-boundary");
    let log = dir.join(FILE_LOG);
    let mut cut = Vec::new();
    copy_prefix(&mut std::fs::File::open(&log).unwrap(), &mut cut, 3).unwrap();
    std::fs::write(&log, &cut).unwrap();
    assert_eq!(
        changed(&dir),
        "input.oalog: sha256 or length differs from the MANIFEST (file altered)"
    );
    refresh(&dir);
    assert_eq!(
        changed(&dir),
        "input.oalog holds 4 records, the MANIFEST says 5"
    );
    // The receipt's number is the manifest as exported, which the made-again one is not.
    let pinned = verify(&dir, Some(receipt.manifest_sha256), own()).unwrap_err();
    assert!(
        pinned.starts_with("MANIFEST sha256 ") && pinned.contains(" does not match the receipt "),
        "{pinned}"
    );
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: with the manifest made again for the cut file, the chain reader meets the cut. Record
// 4 is the fifth and last; losing 5 bytes of it leaves 59 of its 64 digest bytes (truncated record),
// 70 bytes of the head of record 4 and nothing more (13 byte head, then a body that is not there,
// truncated record body), and 5 bytes of the head of a record after record 3 (truncated record
// header). Record 0 with 3 bytes of its body after the 40 byte header and 13 byte head is the body.
// REQ: OA-REG-092
#[test]
fn a_log_cut_inside_a_record_is_refused_at_that_record() {
    let (dir, _) = bundle("cut-inside");
    let log = dir.join(FILE_LOG);
    let whole = std::fs::read(&log).unwrap();
    let mut prefix = Vec::new();
    copy_prefix(&mut std::fs::File::open(&log).unwrap(), &mut prefix, 3).unwrap();
    let cases: [(Vec<u8>, &str); 4] = [
        (
            whole.get(..whole.len() - 5).unwrap().to_vec(),
            "input.oalog refused at record 4: truncated record",
        ),
        (
            whole.get(..prefix.len() + 5).unwrap().to_vec(),
            "input.oalog refused at record 4: truncated record header",
        ),
        (
            whole.get(..prefix.len() + 13).unwrap().to_vec(),
            "input.oalog refused at record 4: truncated record body",
        ),
        (
            whole.get(..40 + 13 + 3).unwrap().to_vec(),
            "input.oalog refused at record 0: truncated record body",
        ),
    ];
    for (bytes, reason) in cases {
        std::fs::write(&log, bytes).unwrap();
        refresh(&dir);
        assert_eq!(changed(&dir), reason);
    }
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: another adaptation snapshot, with the manifest made again so every hash is right,
// is refused by the log's header, which holds the SHA-256 of the adaptation it was written for.
// REQ: OA-REG-092
#[test]
fn the_wrong_adaptation_is_refused_by_the_header_of_the_log() {
    let (dir, _) = bundle("wrong-adaptation");
    let path = dir.join(FILE_ADAPTATION);
    let mut snapshot = std::fs::read(&path).unwrap();
    snapshot.push(0);
    std::fs::write(&path, snapshot).unwrap();
    assert_eq!(
        changed(&dir),
        "adaptation.snapshot: sha256 or length differs from the MANIFEST (file altered)"
    );
    refresh(&dir);
    assert_eq!(
        changed(&dir),
        "input.oalog refused at record 0: log was written for a different adaptation"
    );
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: each of the six files is taken away in turn, and a file of any other name, in the
// bundle or in a directory in it, is refused by its relative name.
// REQ: OA-REG-092
#[test]
fn a_missing_file_and_an_extra_file_are_each_refused_by_name() {
    for name in LISTED.iter().chain([&FILE_MANIFEST]) {
        let (dir, _) = bundle(&format!("missing-{name}"));
        std::fs::remove_file(dir.join(name)).unwrap();
        assert_eq!(changed(&dir), format!("missing file {name}"));
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
    let (dir, receipt) = bundle("extra");
    std::fs::write(dir.join("notes.txt"), b"x").unwrap();
    assert_eq!(changed(&dir), "unlisted file notes.txt");
    std::fs::remove_file(dir.join("notes.txt")).unwrap();
    std::fs::create_dir(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub").join("a.bin"), b"x").unwrap();
    assert_eq!(changed(&dir), "unlisted file sub/a.bin");
    std::fs::remove_dir_all(dir.join("sub")).unwrap();
    assert_eq!(verify(&dir, None, own()).unwrap(), receipt);
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: the manifest is edited in one line at a time. A file digest names that file; the
// record count disagrees with the log; the state digest is not something a verify can know, and
// the replay names the last frame, record 4, where it differs; the receipt's number catches every
// edit, and none of them at once when the manifest is as exported.
// REQ: OA-REG-092, OA-REG-093
#[test]
fn an_edited_manifest_is_refused_whichever_line_was_edited() {
    let (dir, receipt) = bundle("manifest-edit");
    let path = dir.join(FILE_MANIFEST);
    let original = std::fs::read_to_string(&path).unwrap();
    let state_hex = to_hex(&receipt.state);
    let flipped = format!(
        "{}{}",
        if state_hex.starts_with('0') { "1" } else { "0" },
        &state_hex[1..]
    );
    let log_line = original
        .lines()
        .find(|line| line.ends_with("\tinput.oalog"))
        .unwrap()
        .to_owned();
    let log_hex = log_line.split('\t').nth(1).unwrap().to_owned();
    let other_log = format!(
        "{}{}",
        if log_hex.starts_with('0') { "1" } else { "0" },
        &log_hex[1..]
    );
    let edits: [(String, String); 3] = [
        (
            original.replace(&log_hex, &other_log),
            "input.oalog: sha256 or length differs from the MANIFEST (file altered)".into(),
        ),
        (
            original.replace("records\t5\n", "records\t6\n"),
            "input.oalog holds 5 records, the MANIFEST says 6".into(),
        ),
        (
            original.replace(&state_hex, &flipped),
            format!(
                "final state digest {state_hex} differs from the MANIFEST's {flipped} (last frame, record 4)"
            ),
        ),
    ];
    for (text, reason) in edits {
        assert_ne!(text, original);
        std::fs::write(&path, &text).unwrap();
        let pinned = verify(&dir, Some(receipt.manifest_sha256), own()).unwrap_err();
        assert_eq!(
            pinned,
            format!(
                "MANIFEST sha256 {} does not match the receipt {}",
                to_hex(&sha256(text.as_bytes())),
                to_hex(&receipt.manifest_sha256)
            )
        );
        assert_eq!(replay(&dir, None, own()).unwrap_err(), reason);
    }
    std::fs::write(&path, &original).unwrap();
    assert!(replay(&dir, Some(receipt.manifest_sha256), own()).is_ok());
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: the lines of a manifest are read by number; the file lines in their order, then the
// three values, then nothing; digests are lower case and counts have one spelling.
// REQ: OA-REG-092
#[test]
fn a_manifest_that_is_not_in_the_exact_form_is_refused_by_line() {
    let (dir, _) = bundle("manifest-form");
    let original = std::fs::read_to_string(dir.join(FILE_MANIFEST)).unwrap();
    assert_eq!(Manifest::parse(&original).unwrap().text(), original);
    let upper = original.replace("records\t5", "records\t05");
    let log_hex = original
        .lines()
        .find(|line| line.ends_with("\tinput.oalog"))
        .unwrap()
        .split('\t')
        .nth(1)
        .unwrap()
        .to_owned();
    let cases: [(String, &str); 7] = [
        (
            original.replacen("OAFACILITYBUNDLE1", "OAFACILITYBUNDLE2", 1),
            "MANIFEST line 1: not a manifest of this format",
        ),
        (
            original.replacen("\tinput.oalog\n", "\tinput.oalog.x\n", 1),
            "MANIFEST line 3: expected file input.oalog, found input.oalog.x",
        ),
        (
            original.replace(&log_hex, &log_hex.to_uppercase()),
            "MANIFEST line 3: expected `file<TAB>sha256<TAB>bytes<TAB>name` for each listed file",
        ),
        (upper, "MANIFEST line 7: expected `records<TAB>count`"),
        (
            original.replacen("state_sha256\t", "state\t", 1),
            "MANIFEST line 8: expected `state_sha256<TAB>hex`",
        ),
        (
            format!("{original}x\n"),
            "MANIFEST line 10: nothing may follow the pixel digest",
        ),
        (
            original.lines().take(4).collect::<Vec<_>>().join("\n"),
            "MANIFEST line 5: the manifest ends before this file",
        ),
    ];
    for (text, reason) in cases {
        assert_eq!(Manifest::parse(&text).unwrap_err(), reason);
    }
    // A manifest over its 4096 bytes is refused before it is read.
    std::fs::write(dir.join(FILE_MANIFEST), vec![b'a'; 4097]).unwrap();
    assert_eq!(changed(&dir), "MANIFEST: input exceeds byte limit");
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: a build id that is not the binary's is refused with both named, unless it is allowed.
// REQ: OA-REG-092
#[test]
fn an_unknown_build_id_is_refused_unless_allowed() {
    let (dir, receipt) = bundle("build");
    std::fs::write(dir.join(FILE_BUILD), "commit unknown\n").unwrap();
    refresh(&dir);
    assert_eq!(
        changed(&dir),
        format!(
            "build id 'commit unknown' is not this binary's '{OWN}' (--allow-build accepts it)"
        )
    );
    let allowed = verify(&dir, None, BuildPolicy::Any).unwrap();
    assert_eq!(allowed.build_id, "commit unknown");
    assert_eq!(allowed.records, receipt.records);
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: the evidence the live run wrote is changed in record 2 (frame 3), with the manifest
// made again, so every hash and the chain are right and only the replay can tell. The refusal is
// the replay's own: the record, the frame, and both lines.
// REQ: OA-REG-093
#[test]
fn a_replay_that_differs_names_the_first_differing_record() {
    let (dir, _) = bundle("differs");
    let path = dir.join(FILE_EVIDENCE);
    let text = std::fs::read_to_string(&path).unwrap();
    let live = text.lines().nth(2).unwrap().to_owned();
    let edited = live.replacen("frame\t3\t", "frame\t9\t", 1);
    assert_ne!(live, edited);
    std::fs::write(&path, text.replacen(&live, &edited, 1)).unwrap();
    refresh(&dir);
    assert!(verify(&dir, None, own()).is_ok());
    let replayed = text.lines().nth(2).unwrap();
    assert_eq!(
        replay(&dir, None, own()).unwrap_err(),
        format!("record 2 (frame 9) differs\n  live:   {edited}\n  replay: {replayed}")
    );
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: a run whose log stopped writes a stop line, and an evidence file with no frame or
// with a line for every record but one is not a whole run. None leaves a bundle behind, and an
// existing directory is not written into.
// REQ: OA-REG-091
#[test]
fn a_run_that_is_not_whole_is_not_exported_and_leaves_nothing() {
    let run = run_dir("export-refusals");
    let evidence = run.join(RUN_EVIDENCE);
    let good = std::fs::read_to_string(&evidence).unwrap();
    let out = run.join("out");
    let cases = [
        (
            format!("{good}stopped\t5\tdisk full\nunlogged\t2\n"),
            "session.oalog.evidence: the run's log stopped, so the run is not a whole one",
        ),
        (
            good.lines().take(4).collect::<Vec<_>>().join("\n") + "\n",
            "session.oalog.evidence holds 4 lines for 5 log records",
        ),
        (
            "0\tno-frame\n".into(),
            "session.oalog.evidence: the run published no frame",
        ),
        (
            "nonsense\n".into(),
            "session.oalog.evidence line 1: not an evidence line",
        ),
    ];
    for (text, reason) in cases {
        std::fs::write(&evidence, text).unwrap();
        assert_eq!(export(&run, &out).unwrap_err(), reason);
        assert!(!out.exists(), "{reason}");
    }
    std::fs::write(&evidence, &good).unwrap();
    std::fs::remove_file(run.join(FILE_SETTINGS)).unwrap();
    let error = export(&run, &out).unwrap_err();
    assert!(error.starts_with("settings.txt: "), "{error}");
    assert!(!out.exists());
    write_file(&run.join(FILE_SETTINGS), b"junk").unwrap();
    assert_eq!(
        export(&run, &out).unwrap_err(),
        "settings.txt line 1: not a settings file of this format"
    );
    std::fs::write(
        run.join(FILE_SETTINGS),
        Settings {
            variant: LoadVariant::Conus,
            render: true,
        }
        .text(),
    )
    .unwrap();
    std::fs::create_dir(&out).unwrap();
    let error = export(&run, &out).unwrap_err();
    assert!(error.starts_with("create "), "{error}");
    assert!(out.exists(), "a directory that was there is left alone");
    let _ = std::fs::remove_dir_all(&run);
}

// Derivation: the settings are the four lines `text` writes and nothing else.
// REQ: OA-REG-091
#[test]
fn the_settings_are_read_exactly_as_they_are_written() {
    for variant in [LoadVariant::Conus, LoadVariant::Dense] {
        for render in [false, true] {
            let settings = Settings { variant, render };
            assert_eq!(Settings::parse(&settings.text()), Ok(settings));
        }
    }
    let good = Settings {
        variant: LoadVariant::Dense,
        render: false,
    }
    .text();
    assert_eq!(
        good,
        "OAFACILITYSETTINGS1\nkind\tscale-load\nvariant\tdense\nrender\tfalse\n"
    );
    let cases = [
        (
            "",
            "settings.txt line 1: not a settings file of this format",
        ),
        (
            "OAFACILITYSETTINGS1\nkind\tsession\n",
            "settings.txt line 2: the only settings kind is `kind<TAB>scale-load`",
        ),
        (
            "OAFACILITYSETTINGS1\nkind\tscale-load\nvariant\tmoon\nrender\ttrue\n",
            "settings.txt line 3: expected `variant<TAB>conus` or `variant<TAB>dense`",
        ),
        (
            "OAFACILITYSETTINGS1\nkind\tscale-load\nvariant\tconus\nrender\tyes\n",
            "settings.txt line 4: expected `render<TAB>true` or `render<TAB>false`",
        ),
        (
            "OAFACILITYSETTINGS1\nkind\tscale-load\nvariant\tconus\nrender\ttrue\nmsaw\ttrue\n",
            "settings.txt line 5: nothing may follow the render line",
        ),
        (
            "OAFACILITYSETTINGS1\nkind\tscale-load\nvariant\tconus\nrender\ttrue",
            "settings.txt line 5: nothing may follow the render line",
        ),
    ];
    for (text, reason) in cases {
        assert_eq!(Settings::parse(text).unwrap_err(), reason);
    }
}

// Derivation: the limits are the log's own, 4 GiB in all and 8 MiB a record; a file is read up to
// its limit and a byte more is refused, so the boundary is the length of a 4 byte file.
// REQ: OA-REG-094
#[test]
fn the_limits_of_a_bundle_are_the_logs_own_and_the_boundary_is_exact() {
    assert_eq!(limit_of(FILE_LOG), 4 * 1024 * 1024 * 1024);
    assert_eq!(limit_of(FILE_EVIDENCE), 4 * 1024 * 1024 * 1024);
    assert_eq!(limit_of(FILE_ADAPTATION), 64 * 1024 * 1024);
    assert_eq!(limit_of(FILE_SETTINGS), 4096);
    assert_eq!(limit_of(FILE_BUILD), 512);
    assert_eq!(crate::input_log::MAX_RECORD_BODY_BYTES, 8 * 1024 * 1024);
    let path = scratch("limit");
    std::fs::write(&path, b"abcd").unwrap();
    assert_eq!(hash_file(&path, 4, None).unwrap(), (sha256(b"abcd"), 4));
    assert_eq!(
        hash_file(&path, 3, None).unwrap_err(),
        format!(
            "{}: 4 bytes, over its 3 byte limit",
            path.file_name().unwrap().to_string_lossy()
        )
    );
    let _ = std::fs::remove_file(&path);
}

// Derivation: 64 lower-case digits and nothing else are a digest; a count is digits with no
// leading zero except the one 0.
// REQ: OA-REG-092
#[test]
fn digests_and_counts_have_one_spelling() {
    let digest = sha256(b"x");
    assert_eq!(parse_hex32(&to_hex(&digest)), Some(digest));
    assert_eq!(parse_hex32(&to_hex(&digest).to_uppercase()), None);
    assert_eq!(parse_hex32(&to_hex(&digest)[..63]), None);
    assert_eq!(parse_hex32(&format!("{}0", to_hex(&digest))), None);
    assert_eq!(parse_hex32(&format!("g{}", &to_hex(&digest)[1..])), None);
    assert_eq!(parse_hex32(&"f".repeat(64)), Some([255; 32]));
    assert_eq!(parse_hex32(&"0".repeat(64)), Some([0; 32]));
    for (text, value) in [
        ("0", Some(0)),
        ("7", Some(7)),
        ("18446744073709551615", Some(u64::MAX)),
    ] {
        assert_eq!(parse_decimal(text), value);
    }
    for text in [
        "",
        "00",
        "07",
        "-1",
        "+1",
        " 1",
        "1 ",
        "18446744073709551616",
    ] {
        assert_eq!(parse_decimal(text), None, "{text:?}");
    }
}

// Derivation: the receipt is five lines, `name<TAB>value`, in this order, with digests in lower-case
// hex, so a script can take the value after the tab.
// REQ: OA-REG-091
#[test]
fn the_receipt_is_five_exact_lines() {
    let receipt = Receipt {
        manifest_sha256: [0x0a; 32],
        records: 70,
        state: [0xb1; 32],
        pixels: [0xc2; 32],
        build_id: "commit abc".into(),
    };
    assert_eq!(
        receipt.text(),
        format!(
            "manifest_sha256\t{}\nrecords\t70\nstate_sha256\t{}\npixels_sha256\t{}\nbuild_id\tcommit abc",
            "0a".repeat(32),
            "b1".repeat(32),
            "c2".repeat(32)
        )
    );
}
