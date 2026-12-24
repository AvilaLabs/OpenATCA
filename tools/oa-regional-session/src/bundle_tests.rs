//! The facility bundle: a good one replays, and each way a bundle can be wrong is refused with
//! its own reason (OA-REG-091 to OA-REG-093).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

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
    run_dir_of(name, None, 5)
}

/// [`run_dir`] with a log of files of at most `most` records, `records` in all.
fn run_dir_of(name: &str, most: Option<(u64, u64)>, records: u64) -> PathBuf {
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
    crate::input_log_file::set_thread_limits(most);
    let recorded = record(&config, &dir.join(RUN_LOG));
    crate::input_log_file::set_thread_limits(None);
    assert_eq!(recorded.unwrap().records, records);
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
        Manifest::parse(&oa_sealed::read_to_string(dir.join(FILE_MANIFEST)).unwrap()).unwrap();
    for (index, slot) in manifest.files.iter_mut().enumerate() {
        let bytes = oa_sealed::read(dir.join(listed_name(index))).unwrap();
        *slot = (sha256(&bytes), bytes.len() as u64);
    }
    std::fs::write(dir.join(FILE_MANIFEST), manifest.text()).unwrap();
}

fn flip_last_byte(path: &Path) {
    let mut bytes = oa_sealed::read(path).unwrap();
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
    let manifest_bytes = oa_sealed::read(dir.join(FILE_MANIFEST)).unwrap();
    assert_eq!(receipt.manifest_sha256, sha256(&manifest_bytes));
    let mut names = present_files(&dir).unwrap();
    names.sort();
    assert_eq!(
        names,
        [
            "MANIFEST",
            // The request a signer signs (OA-REG-091).
            "MANIFEST.request",
            "adaptation.snapshot",
            "build-id.txt",
            "input.oalog",
            "input.oalog.evidence",
            "settings.txt"
        ]
    );
    // Export checks what it wrote without a pin, and accepts the build id it was given.
    assert!(!receipt.pinned && receipt.allow_build);
    let verified = verify(&dir, Some(receipt.manifest_sha256), own()).unwrap();
    assert_eq!(
        verified,
        Receipt {
            pinned: true,
            allow_build: false,
            ..receipt.clone()
        }
    );
    let manifest = to_hex(&receipt.manifest_sha256);
    let (state, pixels) = (to_hex(&receipt.state), to_hex(&receipt.pixels));
    assert_eq!(
        receipt.text(),
        format!("manifest_sha256\t{manifest}\nrecords\t5\nstate_sha256\t{state}\npixels_sha256\t{pixels}\nbuild_id\t{OWN}")
    );
    assert_eq!(
        verified.verified_text(),
        format!("manifest_sha256\t{manifest}\nrecords\t5\nstate_sha256\t{state}\npixels_sha256\t{pixels}\nbuild_id\t{OWN}\nmanifest_pinned\tyes\nbuild_policy\town")
    );
    let replayed = replay(&dir, Some(receipt.manifest_sha256), own()).unwrap();
    assert_eq!(
        replayed,
        Replayed {
            records: 5,
            state: receipt.state,
            pixels: receipt.pixels,
            build_id: OWN.into(),
            pinned: true,
            allow_build: false,
            rendered: true,
            unapplied: (Vec::new(), 0),
        }
    );
    assert_eq!(
        replayed.text(),
        format!("replay matches the bundle: 5 records\nstate_sha256\t{state}\npixels_sha256\t{pixels}\nbuild_id\t{OWN}\nmanifest_pinned\tyes\nbuild_policy\town")
    );
    // Without the pin and with the build allowed, both outputs say so.
    let loose = replay(&dir, None, BuildPolicy::Any).unwrap();
    assert!(loose
        .text()
        .ends_with("manifest_pinned\tno\nbuild_policy\tallow-build"));
    assert!(verify(&dir, None, BuildPolicy::Any)
        .unwrap()
        .verified_text()
        .ends_with("manifest_pinned\tno\nbuild_policy\tallow-build"));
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
        assert_eq!(
            replay(&dir, None, own()).unwrap_err(),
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
    copy_prefix(&mut oa_sealed::open(&log).unwrap(), &mut cut, 3).unwrap();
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
    let whole = oa_sealed::read(&log).unwrap();
    let mut prefix = Vec::new();
    copy_prefix(&mut oa_sealed::open(&log).unwrap(), &mut prefix, 3).unwrap();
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
    let mut snapshot = oa_sealed::read(&path).unwrap();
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
    assert_eq!(
        verify(&dir, None, own()).unwrap(),
        Receipt {
            allow_build: false,
            ..receipt
        }
    );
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
    let original = oa_sealed::read_to_string(&path).unwrap();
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
    let original = oa_sealed::read_to_string(dir.join(FILE_MANIFEST)).unwrap();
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
    // A manifest over its 4 MiB is refused before it is read.
    let over = vec![b'a'; 4 * 1024 * 1024 + 1];
    std::fs::write(dir.join(FILE_MANIFEST), over).unwrap();
    assert_eq!(changed(&dir), "MANIFEST: input exceeds byte limit");
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: a well formed build id that is not the binary's is refused with both named, unless
// it is allowed.
// REQ: OA-REG-092
#[test]
fn an_unknown_build_id_is_refused_unless_allowed() {
    let (dir, receipt) = bundle("build");
    let other = "commit fedcba9876543210fedcba9876543210fedcba98 (tracked files modified)";
    std::fs::write(dir.join(FILE_BUILD), format!("{other}\n")).unwrap();
    refresh(&dir);
    let reason =
        format!("build id '{other}' is not this binary's '{OWN}' (--allow-build accepts it)");
    assert_eq!(changed(&dir), reason);
    assert_eq!(replay(&dir, None, own()).unwrap_err(), reason);
    let allowed = verify(&dir, None, BuildPolicy::Any).unwrap();
    assert_eq!(allowed.build_id, other);
    assert_eq!(allowed.records, receipt.records);
    assert_eq!(
        replay(&dir, None, BuildPolicy::Any).unwrap().build_id,
        other
    );
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: a build id is `commit` and 40 lower-case hex digits on one line that ends, and the
// one suffix; it is refused in any other form even when another build is allowed.
// REQ: OA-REG-092
#[test]
fn a_build_id_has_one_form_whatever_the_policy() {
    let hash = "0123456789abcdef0123456789abcdef01234567";
    for good in [
        format!("commit {hash}\n"),
        format!("commit {hash} (tracked files modified)\n"),
    ] {
        assert_eq!(build_id_of(good.as_bytes()), Ok(good.trim_end().to_owned()));
    }
    let reason = "build-id.txt: not one line `commit <40 hex digits>` with the optional ` (tracked files modified)`";
    for bad in [
        format!("commit {hash}"),
        format!("commit {hash}\n\n"),
        format!("commit {hash}\ncommit {hash}\n"),
        format!("commit {}\n", &hash[1..]),
        format!("commit {hash}0\n"),
        format!("commit {}\n", hash.to_uppercase()),
        format!("commit {hash} modified\n"),
        format!("Commit {hash}\n"),
        format!("commit  {hash}\n"),
        "commit unknown\n".to_owned(),
        String::new(),
    ] {
        assert_eq!(
            build_id_of(bad.as_bytes()),
            Err(reason.to_owned()),
            "{bad:?}"
        );
    }
    assert_eq!(
        build_id_of(b"commit \xff\n"),
        Err("build-id.txt: not UTF-8 text".to_owned())
    );
    let (dir, _) = bundle("build-form");
    std::fs::write(dir.join(FILE_BUILD), "commit unknown\n").unwrap();
    refresh(&dir);
    assert_eq!(verify(&dir, None, BuildPolicy::Any).unwrap_err(), reason);
    assert_eq!(replay(&dir, None, BuildPolicy::Any).unwrap_err(), reason);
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
    let text = oa_sealed::read_to_string(&path).unwrap();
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
    let good = oa_sealed::read_to_string(&evidence).unwrap();
    let out = run.join("out");
    let cases = [
        (
            format!("{good}stopped\t5\tdisk full\nunlogged\t2\n"),
            "input.oalog.evidence: the run's log stopped, so the run is not a whole one",
        ),
        (
            good.lines().take(4).collect::<Vec<_>>().join("\n") + "\n",
            "input.oalog.evidence holds 4 lines for 5 records",
        ),
        (
            "0\tno-frame\n".into(),
            "input.oalog.evidence: the run published no frame",
        ),
        (
            "nonsense\n".into(),
            "input.oalog.evidence line 1: not an evidence line",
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
    let copy = scratch("limit-copy");
    let mut sink = create_new(&copy).unwrap();
    assert_eq!(
        copy_hashed(&path, 4, &mut sink).unwrap(),
        (sha256(b"abcd"), 4)
    );
    assert_eq!(oa_sealed::read(&copy).unwrap(), b"abcd");
    let mut sink = create_new(&scratch("limit-copy-2")).unwrap();
    assert_eq!(
        copy_hashed(&path, 3, &mut sink).unwrap_err(),
        format!(
            "{}: 4 bytes, over its 3 byte limit",
            path.file_name().unwrap().to_string_lossy()
        )
    );
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&copy);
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
        pinned: false,
        allow_build: false,
        rendered: true,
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

fn flip_hex(hex: &str) -> String {
    let first = if hex.starts_with('0') { "1" } else { "0" };
    format!("{first}{}", &hex[1..])
}

fn evidence_lines(dir: &Path) -> Vec<String> {
    oa_sealed::read_to_string(dir.join(FILE_EVIDENCE))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn write_evidence(dir: &Path, lines: &[String]) {
    std::fs::write(dir.join(FILE_EVIDENCE), format!("{}\n", lines.join("\n"))).unwrap();
    refresh(dir);
}

// Derivation: a stop mark or an unlogged mark after the five record lines is a line that is not a
// record's. Verify names the stop; replay counts it, 7 lines for the 5 records with both marks and 6
// with one. Four lines for five records, and a file with no frame or no evidence line at all, are
// each refused by name; replay finds the missing line as the record where the live evidence ends.
// REQ: OA-REG-092, OA-REG-093
#[test]
fn evidence_that_is_not_one_line_for_each_record_is_refused_by_verify_and_replay() {
    let (dir, _) = bundle("evidence-lines");
    let lines = evidence_lines(&dir);
    assert_eq!(lines.len(), 5);
    let stop = "input.oalog.evidence: the run's log stopped, so the run is not a whole one";
    let mut marked = lines.clone();
    marked.extend(["stopped\t5\tdisk full".to_owned(), "unlogged\t2".to_owned()]);
    write_evidence(&dir, &marked);
    assert_eq!(changed(&dir), stop);
    assert_eq!(
        replay(&dir, None, own()).unwrap_err(),
        "input.oalog.evidence holds 7 lines for 5 records"
    );
    let mut one = lines.clone();
    one.push("unlogged\t0".to_owned());
    write_evidence(&dir, &one);
    assert_eq!(changed(&dir), stop);
    assert_eq!(
        replay(&dir, None, own()).unwrap_err(),
        "input.oalog.evidence holds 6 lines for 5 records"
    );
    let short: Vec<String> = lines.iter().take(4).cloned().collect();
    write_evidence(&dir, &short);
    assert_eq!(
        changed(&dir),
        "input.oalog.evidence holds 4 lines for 5 records"
    );
    assert_eq!(
        replay(&dir, None, own()).unwrap_err(),
        "record 4: live evidence ends before it"
    );
    let no_frame: Vec<String> = (0..5).map(|i| format!("{i}\tno-frame")).collect();
    write_evidence(&dir, &no_frame);
    assert_eq!(
        changed(&dir),
        "input.oalog.evidence: the run published no frame"
    );
    assert_eq!(
        replay(&dir, None, own()).unwrap_err(),
        format!(
            "record 0 differs\n  live:   0\tno-frame\n  replay: {}",
            lines[0]
        )
    );
    write_evidence(&dir, &["nonsense".to_owned()]);
    assert_eq!(
        changed(&dir),
        "input.oalog.evidence line 1: not an evidence line"
    );
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: the last frame's digests are in the evidence's last line, after the record, "frame",
// the frame number and the frame digest: the pixel digest is field 4 and the state digest field 5
// (counting from 0 at the record). A digest changed in the evidence line is the verify's refusal
// naming the evidence and the digest; the same change in the `MANIFEST` is the same refusal with the
// two the other way round; replay of the evidence change names the record, and of the `MANIFEST`
// change the final digest and the last frame's record.
// REQ: OA-REG-092, OA-REG-093
#[test]
fn the_last_frames_digests_in_the_evidence_and_the_manifest_must_be_the_same() {
    let (dir, receipt) = bundle("digests");
    let (state, pixels) = (to_hex(&receipt.state), to_hex(&receipt.pixels));
    let lines = evidence_lines(&dir);
    let last = lines.last().unwrap().clone();
    let fields: Vec<&str> = last.split('\t').collect();
    assert_eq!((fields[4], fields[5]), (pixels.as_str(), state.as_str()));
    for (what, key, field, listed) in [
        ("pixel", "pixels_sha256", 4, &pixels),
        ("state", "state_sha256", 5, &state),
    ] {
        let mut changed_fields = fields.clone();
        let flipped = flip_hex(listed);
        changed_fields[field] = &flipped;
        let edited = changed_fields.join("\t");
        let mut all = lines.clone();
        *all.last_mut().unwrap() = edited.clone();
        write_evidence(&dir, &all);
        assert_eq!(
            changed(&dir),
            format!("input.oalog.evidence: the last frame's {what} digest {flipped} is not the MANIFEST's {listed}")
        );
        assert_eq!(
            replay(&dir, None, own()).unwrap_err(),
            format!(
                "record 4 (frame {}) differs\n  live:   {edited}\n  replay: {last}",
                fields[2]
            )
        );
        write_evidence(&dir, &lines);
        let original = oa_sealed::read_to_string(dir.join(FILE_MANIFEST)).unwrap();
        std::fs::write(
            dir.join(FILE_MANIFEST),
            original.replace(&format!("{key}\t{listed}"), &format!("{key}\t{flipped}")),
        )
        .unwrap();
        assert_eq!(
            changed(&dir),
            format!("input.oalog.evidence: the last frame's {what} digest {listed} is not the MANIFEST's {flipped}")
        );
        assert_eq!(
            replay(&dir, None, own()).unwrap_err(),
            format!("final {what} digest {listed} differs from the MANIFEST's {flipped} (last frame, record 4)")
        );
        std::fs::write(dir.join(FILE_MANIFEST), original).unwrap();
    }
    assert!(verify(&dir, None, own()).is_ok());
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: record 1's evidence line is changed and the last 5 bytes of the log are cut, so the
// chain faults at record 4 after records 0 to 3 were applied. The record that differs is the
// earlier thing wrong and is the refusal; with the evidence as written the fault is.
// REQ: OA-REG-093
#[test]
fn a_difference_in_an_earlier_record_is_reported_before_a_fault_of_the_chain() {
    let (dir, _) = bundle("difference-first");
    let log = dir.join(FILE_LOG);
    let whole = oa_sealed::read(&log).unwrap();
    std::fs::write(&log, &whole[..whole.len() - 5]).unwrap();
    refresh(&dir);
    let fault = "input.oalog refused at record 4: truncated record";
    assert_eq!(changed(&dir), fault);
    assert_eq!(replay(&dir, None, own()).unwrap_err(), fault);
    let lines = evidence_lines(&dir);
    let fields: Vec<&str> = lines[1].split('\t').collect();
    let flipped = flip_hex(fields[3]);
    let mut edited_fields = fields.clone();
    edited_fields[3] = &flipped;
    let edited = edited_fields.join("\t");
    let mut all = lines.clone();
    all[1] = edited.clone();
    write_evidence(&dir, &all);
    assert_eq!(
        replay(&dir, None, own()).unwrap_err(),
        format!(
            "record 1 (frame {}) differs\n  live:   {edited}\n  replay: {}",
            fields[2], lines[1]
        )
    );
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: a link is refused wherever it is, with the path as the bundle names it: a file, a
// directory with a file in it, and the bundle directory itself.
// REQ: OA-REG-092
#[cfg(unix)]
#[test]
fn a_symbolic_link_is_refused_wherever_it_is() {
    use std::os::unix::fs::symlink;
    let (dir, _) = bundle("links");
    let settings = dir.join(FILE_SETTINGS);
    let moved = dir.parent().unwrap().join("settings-real.txt");
    std::fs::rename(&settings, &moved).unwrap();
    symlink(&moved, &settings).unwrap();
    assert_eq!(changed(&dir), "settings.txt: a symbolic link is refused");
    assert_eq!(
        replay(&dir, None, own()).unwrap_err(),
        "settings.txt: a symbolic link is refused"
    );
    std::fs::remove_file(&settings).unwrap();
    std::fs::rename(&moved, &settings).unwrap();
    let other = dir.parent().unwrap().join("elsewhere");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("a.bin"), b"x").unwrap();
    symlink(&other, dir.join("sub")).unwrap();
    assert_eq!(changed(&dir), "sub: a symbolic link is refused");
    std::fs::remove_file(dir.join("sub")).unwrap();
    let link = dir.parent().unwrap().join("bundle-link");
    symlink(&dir, &link).unwrap();
    assert_eq!(
        verify(&link, None, own()).unwrap_err(),
        format!("{}: a symbolic link is refused", link.display())
    );
    assert!(verify(&dir, None, own()).is_ok());
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: a path that is a file is not a bundle; a manifest or a settings file that is not UTF-8
// is refused by name; each small file is read up to its limit and refused one byte over it; and a
// log or evidence file over 4 GiB (a sparse file of 4 GiB and a byte) is refused before it is read.
// REQ: OA-REG-092, OA-REG-094
#[test]
fn a_file_that_is_not_a_bundle_and_files_of_the_wrong_size_or_text_are_refused() {
    let (dir, _) = bundle("sizes");
    let file = dir.parent().unwrap().join("plain");
    std::fs::write(&file, b"x").unwrap();
    assert_eq!(
        verify(&file, None, own()).unwrap_err(),
        format!("{} is not a directory", file.display())
    );
    let manifest = oa_sealed::read(dir.join(FILE_MANIFEST)).unwrap();
    std::fs::write(dir.join(FILE_MANIFEST), b"\xff\xfe").unwrap();
    assert_eq!(changed(&dir), "MANIFEST: not UTF-8 text");
    std::fs::write(dir.join(FILE_MANIFEST), &manifest).unwrap();
    for (name, limit) in [(FILE_SETTINGS, 4096usize), (FILE_BUILD, 512)] {
        let original = oa_sealed::read(dir.join(name)).unwrap();
        std::fs::write(dir.join(name), vec![b'a'; limit]).unwrap();
        assert_eq!(read_small(&dir, name).unwrap().len(), limit);
        std::fs::write(dir.join(name), vec![b'a'; limit + 1]).unwrap();
        assert_eq!(
            read_small(&dir, name).unwrap_err(),
            format!("{name}: input exceeds byte limit")
        );
        assert_eq!(changed(&dir), format!("{name}: input exceeds byte limit"));
        std::fs::write(dir.join(name), original).unwrap();
    }
    let (dir, _) = bundle("utf8");
    std::fs::write(dir.join(FILE_SETTINGS), b"\xff").unwrap();
    refresh(&dir);
    assert_eq!(changed(&dir), "settings.txt: not UTF-8 text");
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    for name in [FILE_LOG, FILE_EVIDENCE] {
        let (dir, _) = bundle(&format!("huge-{name}"));
        std::fs::remove_file(dir.join(name)).unwrap();
        let big = create_new(&dir.join(name)).unwrap();
        big.set_len(4 * 1024 * 1024 * 1024 + 1).unwrap();
        assert_eq!(changed(&dir), format!("{name}: input exceeds byte limit"));
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}

// Derivation: a reader that hashes and counts what it passes on gives, after it is drained, the
// digest and length of each whole file and its ends of line, whatever the consumer read; a file
// whose last byte is not an end of line has one line more than it has ends of line.
// REQ: OA-REG-092
#[test]
fn a_tee_reports_the_digest_length_and_lines_of_the_whole_input() {
    let dir = scratch("tee");
    std::fs::create_dir_all(&dir).unwrap();
    let tee = |files: &[&[u8]]| {
        let named = files.iter().enumerate().map(|(at, bytes)| {
            let path = dir.join(at.to_string());
            std::fs::write(&path, bytes).unwrap();
            path
        });
        Tee::open(named.collect(), true).unwrap()
    };
    let text = b"one\ntwo\nthree".as_slice();
    let one = tee(&[text]);
    let mut first = [0u8; 5];
    one.clone().read_exact(&mut first).unwrap();
    assert_eq!(&first, b"one\nt");
    one.drain("x").unwrap();
    let seen = one.0.borrow().seen();
    assert_eq!(seen.digest, sha256(text));
    assert_eq!((seen.bytes, seen.newlines, seen.lines()), (13, 2, 3));
    let (ended, empty) = (b"a\nb\n".as_slice(), b"".as_slice());
    let mut two = tee(&[ended, empty]);
    let mut read = Vec::new();
    two.read_to_end(&mut read).unwrap();
    assert_eq!(read, ended);
    two.drain("y").unwrap();
    let listed = |last: u64| Manifest {
        files: [(1, 0), (2, 0), (0, 4), (3, 0), (4, 0), (5, 0), (0, last)]
            .map(|(_, bytes)| (sha256(if bytes == 4 { ended } else { empty }), bytes))
            .to_vec(),
        records: 0,
        state: [0; 32],
        pixels: [0; 32],
    };
    assert_eq!(two.check(EVIDENCE, &listed(0)), Ok(2));
    assert_eq!(
        two.check(EVIDENCE, &listed(1)),
        Err(altered("input.oalog.000001.evidence"))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a file takes 4 records and the log goes on at half, so five cutoffs are two and the
// record that it goes on, the same again, and one: three files and 7 records. The bundle lists the
// later two with their evidence, and verifies and replays; a byte changed in any of them, one taken
// away and one not listed are each refused by name.
// REQ: OA-REG-091, OA-REG-092, OA-REG-093
#[test]
fn a_run_whose_log_is_in_several_files_is_carried_whole() {
    let run = run_dir_of("set", Some((4, u64::MAX)), 7);
    let dir = run.join("bundle");
    assert_eq!(export(&run, &dir).unwrap().records, 7);
    assert_eq!(replay(&dir, None, own()).unwrap().records, 7);
    let manifest = oa_sealed::read_to_string(dir.join(FILE_MANIFEST)).unwrap();
    assert_eq!(Manifest::parse(&manifest).unwrap().text(), manifest);
    let later = [
        "input.oalog.000001",
        "input.oalog.000001.evidence",
        "input.oalog.000002",
        "input.oalog.000002.evidence",
    ];
    for (line, name) in manifest.lines().skip(6).zip(later) {
        assert!(line.ends_with(&format!("\t{name}")), "{line}");
    }
    for name in later {
        let whole = oa_sealed::read(dir.join(name)).unwrap();
        flip_last_byte(&dir.join(name));
        assert_eq!(changed(&dir), altered(name));
        assert_eq!(replay(&dir, None, own()).unwrap_err(), altered(name));
        std::fs::remove_file(dir.join(name)).unwrap();
        assert_eq!(changed(&dir), format!("missing file {name}"));
        std::fs::write(dir.join(name), whole).unwrap();
    }
    std::fs::write(dir.join("input.oalog.000003"), b"").unwrap();
    assert_eq!(changed(&dir), "unlisted file input.oalog.000003");
    let _ = std::fs::remove_dir_all(&run);
}

/// The byte range of each record of a log: after the 40 byte header, each is a 13 byte head
/// (sequence, kind, body length), the body, and two 32 byte digests.
fn record_ranges(log: &[u8]) -> Vec<std::ops::Range<usize>> {
    let mut at = 40;
    let mut ranges = Vec::new();
    while at < log.len() {
        let len = u32::from_le_bytes(log[at + 9..at + 13].try_into().unwrap()) as usize;
        let end = at + 13 + len + 64;
        ranges.push(at..end);
        at = end;
    }
    assert_eq!(at, log.len());
    ranges
}

/// Writes `log` as the bundle's log with the `MANIFEST` made again, so the hash and the length
/// are right and only the chain, the count or the replay can refuse.
fn put_log(dir: &Path, log: &[u8]) {
    std::fs::write(dir.join(FILE_LOG), log).unwrap();
    refresh(dir);
}

/// What verify and replay each say of a bundle whose log was changed to `log`, and that the two
/// say the same.
fn both(dir: &Path, log: &[u8]) -> String {
    put_log(dir, log);
    let said = changed(dir);
    assert_eq!(replay(dir, None, own()).unwrap_err(), said);
    said
}

// Derivation: with the manifest made again, every file hash is right and the record count of a
// changed log is the chain reader's. The log has 5 records; the first byte of record 2's body is
// flipped, record 1 is dropped (record 2 then follows record 0), record 1 is repeated (the sequence
// number is 1 where 2 is next), and records 1 and 2 are swapped. Each is refused at the record where
// the chain stops, and verify and replay say the same.
// REQ: OA-REG-092, OA-REG-093
#[test]
fn a_flipped_dropped_repeated_or_reordered_record_is_refused_with_the_manifest_made_again() {
    let (dir, _) = bundle("chain");
    let whole = oa_sealed::read(dir.join(FILE_LOG)).unwrap();
    let r = record_ranges(&whole);
    assert_eq!(r.len(), 5);
    let part = |i: usize| whole[r[i].clone()].to_vec();
    let join = |order: &[usize]| {
        let mut bytes = whole[..40].to_vec();
        for i in order {
            bytes.extend(part(*i));
        }
        bytes
    };
    let mut flipped = whole.clone();
    flipped[r[2].start + 13] ^= 1;
    assert_eq!(
        both(&dir, &flipped),
        "input.oalog refused at record 2: record digest mismatch (record altered)"
    );
    assert_eq!(both(&dir, &join(&[0, 2, 3, 4])), "input.oalog refused at record 1: sequence 2 where 1 was expected (record dropped, duplicated or reordered)");
    assert_eq!(both(&dir, &join(&[0, 1, 1, 2, 3, 4])), "input.oalog refused at record 2: sequence 1 where 2 was expected (record dropped, duplicated or reordered)");
    assert_eq!(both(&dir, &join(&[0, 2, 1, 3, 4])), "input.oalog refused at record 1: sequence 2 where 1 was expected (record dropped, duplicated or reordered)");
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: record 1's length field is set to 8 MiB and a byte, one over the bound, with the
// manifest made again. The reader refuses it from its head, before reading a body of that length.
// REQ: OA-REG-094
#[test]
fn a_record_over_the_bound_is_refused_from_its_head() {
    let (dir, _) = bundle("over-bound");
    let whole = oa_sealed::read(dir.join(FILE_LOG)).unwrap();
    let r = record_ranges(&whole);
    let mut over = whole.clone();
    let len = (crate::input_log::MAX_RECORD_BODY_BYTES as u32 + 1).to_le_bytes();
    over[r[1].start + 9..r[1].start + 13].copy_from_slice(&len);
    assert_eq!(
        both(&dir, &over),
        "input.oalog refused at record 1: record length over bound"
    );
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: a replay with a receipt number that is not the manifest's is refused as verify is,
// before any record is applied; the same number as the manifest passes.
// REQ: OA-REG-092, OA-REG-093
#[test]
fn a_wrong_receipt_number_is_refused_by_replay_as_by_verify() {
    let (dir, receipt) = bundle("pin");
    let wrong = sha256(b"not the manifest");
    let reason = format!(
        "MANIFEST sha256 {} does not match the receipt {}",
        to_hex(&receipt.manifest_sha256),
        to_hex(&wrong)
    );
    assert_eq!(replay(&dir, Some(wrong), own()).unwrap_err(), reason);
    assert_eq!(verify(&dir, Some(wrong), own()).unwrap_err(), reason);
    assert!(replay(&dir, Some(receipt.manifest_sha256), own()).is_ok());
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: a log of no bytes has no header; one of only its 40 byte header is a log of no
// records, and the evidence of a run with no records has no frame. Each is refused by verify and
// replay with its own reason, with the manifest made again (which says 0 records for the second).
// REQ: OA-REG-092, OA-REG-093
#[test]
fn an_empty_log_and_a_log_of_no_records_are_refused() {
    let (dir, _) = bundle("empty");
    let whole = oa_sealed::read(dir.join(FILE_LOG)).unwrap();
    assert_eq!(
        both(&dir, &[]),
        "input.oalog refused at record 0: missing or wrong log header"
    );
    let evidence = dir.join(FILE_EVIDENCE);
    let live = oa_sealed::read(&evidence).unwrap();
    std::fs::write(&evidence, b"").unwrap();
    std::fs::write(dir.join(FILE_LOG), &whole[..40]).unwrap();
    refresh(&dir);
    let manifest = oa_sealed::read_to_string(dir.join(FILE_MANIFEST)).unwrap();
    let zero: Vec<String> = manifest
        .lines()
        .map(|l| {
            if l.starts_with("records\t") {
                "records\t0".to_owned()
            } else {
                l.to_owned()
            }
        })
        .collect();
    std::fs::write(dir.join(FILE_MANIFEST), format!("{}\n", zero.join("\n"))).unwrap();
    assert_eq!(
        changed(&dir),
        "input.oalog.evidence: the run published no frame"
    );
    assert_eq!(
        replay(&dir, None, own()).unwrap_err(),
        "the replay published no frame"
    );
    std::fs::write(&evidence, live).unwrap();
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: a bundle of a run whose scope was not drawn has the zero pixel digest, so a match of
// pixels proves nothing; every output says "pixels not rendered" in that case and none otherwise.
// REQ: OA-REG-091, OA-REG-093
#[test]
fn a_bundle_without_a_scope_says_its_pixels_were_not_rendered() {
    let (dir, receipt) = bundle("render-on");
    assert!(receipt.rendered);
    assert!(!receipt.text().contains("not rendered"));
    let replayed = replay(&dir, None, BuildPolicy::Any).unwrap();
    assert!(replayed.rendered && !replayed.text().contains("not rendered"));
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    let run = scratch("render-off");
    std::fs::create_dir_all(&run).unwrap();
    let config = RunConfig {
        load: LoadSpec {
            seed: 20_261_201,
            aircraft: 30,
            variant: LoadVariant::Conus,
        },
        seconds: 3,
        warmup_s: 2,
        render: false,
        msaw: false,
        ca_reference: false,
    };
    record(&config, &run.join(RUN_LOG)).unwrap();
    write_run_files(&run, LoadVariant::Conus, false).unwrap();
    let out = run.join("bundle");
    let receipt = export(&run, &out).unwrap();
    assert!(!receipt.rendered);
    assert_eq!(receipt.pixels, [0; 32]);
    assert!(receipt.text().ends_with("\npixels\tnot rendered"));
    let verified = verify(&out, None, BuildPolicy::Any).unwrap();
    assert!(verified.verified_text().contains("build_id\tcommit "));
    assert!(verified
        .verified_text()
        .contains("\npixels\tnot rendered\nmanifest_pinned\tno"));
    let replayed = replay(&out, None, BuildPolicy::Any).unwrap();
    assert!(!replayed.rendered);
    assert!(replayed.text().contains("\nbuild_id\t"));
    assert!(replayed
        .text()
        .contains("\npixels\tnot rendered\nmanifest_pinned\tno"));
    let _ = std::fs::remove_dir_all(&run);
}

/// A verifier that accepts one request's signature, to try the import's checks.
struct Accepts(Vec<u8>);

impl crate::bundle_signature::BundleVerifier for Accepts {
    fn verify(
        &self,
        request: &[u8],
        _signature: &crate::bundle_signature::BundleSignature,
    ) -> Result<(), String> {
        if request == self.0 {
            Ok(())
        } else {
            Err("the signature does not verify".to_owned())
        }
    }
}

fn signature_for(dir: &Path) -> crate::bundle_signature::BundleSignature {
    let request = crate::bundle_signature::signing_request(
        &oa_sealed::read(dir.join(FILE_MANIFEST)).unwrap(),
    );
    crate::bundle_signature::BundleSignature {
        key_id: "release-1".to_owned(),
        request_sha256: sha256(&request),
        signatures: [vec![0xab; 96], vec![0xcd; 4627]],
    }
}

// Derivation: the export writes the canonical request beside the `MANIFEST` (its magic, the
// `MANIFEST`'s digest and length), and a bundle with that file still verifies. The signature file is
// the exact form the writer makes: the magic, key_id, request digest, then each algorithm's line in
// its order; it round-trips with a 4,627-byte ML-DSA-87 signature and each departure from the form
// is refused by what is wrong.
// REQ: OA-REG-091
#[test]
fn the_export_writes_the_request_and_a_signature_file_is_one_exact_form() {
    use crate::bundle_signature::{signing_request, BundleSignature, FILE_REQUEST};
    let (dir, _) = bundle("sig-request");
    let manifest = oa_sealed::read(dir.join(FILE_MANIFEST)).unwrap();
    let request = oa_sealed::read(dir.join(FILE_REQUEST)).unwrap();
    assert_eq!(request, signing_request(&manifest));
    assert_eq!(
        String::from_utf8(request).unwrap(),
        format!(
            "OpenATCA-Bundle-Manifest-v1\nmanifest_sha256\t{}\nmanifest_bytes\t{}\n",
            to_hex(&sha256(&manifest)),
            manifest.len()
        )
    );
    verify(&dir, None, own()).unwrap();
    let signature = signature_for(&dir);
    let text = signature.text();
    assert!(text.len() < 16 * 1024);
    assert_eq!(BundleSignature::parse(text.as_bytes()).unwrap(), signature);
    for (edit, reason) in [
        (
            text.replacen("OPENATCA-BUNDLE-SIGNATURE-V1", "OTHER", 1),
            "is not a bundle signature",
        ),
        (
            text.replacen("key_id\trelease-1", "key_id\t", 1),
            "key_id is not 1 to 64 printable characters",
        ),
        (
            text.replacen("request_sha256\t", "request_sha256\tX", 1),
            "request_sha256 is not 64 lower-case hex digits",
        ),
        (
            text.replacen("ECDSA-P384-SHA384", "ML-DSA-87", 1),
            "the ECDSA-P384-SHA384 signature line is not in its place",
        ),
        (
            // Edited past the request digest, which can hold an "ab" of its own: the signature
            // text is what must be lower-case hex.
            {
                let at = text.find("ECDSA-P384-SHA384").unwrap();
                format!("{}{}", &text[..at], text[at..].replacen("ab", "AB", 1))
            },
            "signature is not lower-case hex",
        ),
        (
            format!("{text}extra\n"),
            "has text after the last signature",
        ),
        (text.trim_end().to_owned(), "is missing"),
    ] {
        let error = BundleSignature::parse(edit.as_bytes()).unwrap_err();
        assert!(error.contains(reason), "{reason}: {error}");
    }
    assert!(BundleSignature::parse(&vec![b'x'; 16 * 1024 + 1])
        .unwrap_err()
        .contains("over its byte limit"));
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// Derivation: an import needs a signature that is present, over this bundle's `MANIFEST` as it is
// now, and accepted by the verifier. A bundle with none, one made over another `MANIFEST`, one the
// verifier refuses, and any bundle under the build's own verifier, which has none, are each refused;
// a good one verifies as an unsigned one does, and a bundle that is verified but not signed still
// passes `verify`.
// REQ: OA-REG-091
#[test]
fn an_import_refuses_a_bundle_without_a_signature_the_verifier_accepts() {
    use crate::bundle_signature::{check_signature, signing_request, NoVerifier, FILE_SIGNATURE};
    let (dir, receipt) = bundle("sig-import");
    let accepts = Accepts(signing_request(
        &oa_sealed::read(dir.join(FILE_MANIFEST)).unwrap(),
    ));
    let signed = |dir: &Path| verify_signed(dir, None, own(), &accepts);
    assert_eq!(
        signed(&dir).unwrap_err(),
        "MANIFEST.sig is missing: the bundle is not signed"
    );
    verify(&dir, None, own()).unwrap();
    let signature = signature_for(&dir);
    std::fs::write(dir.join(FILE_SIGNATURE), signature.text()).unwrap();
    assert_eq!(
        signed(&dir).unwrap(),
        Receipt {
            allow_build: false,
            ..receipt.clone()
        }
    );
    assert!(verify_signed(&dir, None, own(), &NoVerifier)
        .unwrap_err()
        .contains("no signature verifier"));
    assert!(check_signature(&dir, &Accepts(b"another".to_vec()))
        .unwrap_err()
        .contains("does not verify"));
    // Made over another MANIFEST: the digest in the file is not this bundle's.
    let other = crate::bundle_signature::BundleSignature {
        request_sha256: sha256(b"another"),
        ..signature
    };
    std::fs::write(dir.join(FILE_SIGNATURE), other.text()).unwrap();
    assert_eq!(
        signed(&dir).unwrap_err(),
        "MANIFEST.sig was made over another MANIFEST"
    );
    // The `MANIFEST` edited after it was signed.
    std::fs::write(dir.join(FILE_SIGNATURE), signature_for(&dir).text()).unwrap();
    flip_last_byte(&dir.join(FILE_SETTINGS));
    refresh(&dir);
    assert!(signed(&dir).is_err());
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// REQ: OA-TRN-006
#[test]
fn the_log_of_a_training_run_is_not_exported_for_a_live_consumer_and_leaves_nothing() {
    let run = run_dir("export-training");
    let mut session = crate::input_log::LoggedSession::new(
        crate::scale_run::new_runtime(
            crate::scale_run::centre_for(LoadVariant::Conus),
            crate::scale_run::profile_for(true),
            false,
        )
        .unwrap(),
        Vec::new(),
        1_000,
        1 << 24,
    )
    .unwrap();
    session
        .apply(&crate::input_log::LogInput::Training)
        .unwrap();
    std::fs::write(run.join(RUN_LOG), session.into_log().into_inner()).unwrap();
    let out = run.join("bundle");
    let refused = export(&run, &out).unwrap_err();
    assert_eq!(
        refused,
        "TRAINING REFUSES OUTPUT TO A LIVE CONSUMER: bundle export; 1 REFUSED; correct the options and start again"
    );
    assert!(!out.exists());
    let _ = std::fs::remove_dir_all(&run);
}

// A training record anywhere but first refuses the run's log at export; a bundle whose log is a
// training run's (made by hand, since no export makes one) is refused by verify and replay, which
// import goes through.
// REQ: OA-TRN-006, OA-TRN-001
#[test]
fn a_training_log_is_not_verified_replayed_or_exported_out_of_place() {
    let logged = |inputs: &[crate::input_log::LogInput]| {
        let mut session = crate::input_log::LoggedSession::new(
            crate::scale_run::new_runtime(
                crate::scale_run::centre_for(LoadVariant::Conus),
                crate::scale_run::profile_for(true),
                false,
            )
            .unwrap(),
            Vec::new(),
            1_000,
            1 << 24,
        )
        .unwrap();
        for input in inputs {
            session.apply(input).unwrap();
        }
        session.into_log().into_inner()
    };
    let run = run_dir("export-misplaced");
    let misplaced = logged(&[
        crate::input_log::LogInput::RefuseUnlisted { rows: 0 },
        crate::input_log::LogInput::Training,
    ]);
    std::fs::write(run.join(RUN_LOG), &misplaced).unwrap();
    let out = run.join("bundle");
    let refused = export(&run, &out).unwrap_err();
    assert!(
        refused.contains(crate::input_log::TRAINING_NOT_FIRST),
        "{refused}"
    );
    assert!(!out.exists());
    let _ = std::fs::remove_dir_all(&run);

    let (dir, _) = bundle("training-by-hand");
    std::fs::write(
        dir.join(FILE_LOG),
        logged(&[crate::input_log::LogInput::Training]),
    )
    .unwrap();
    refresh(&dir);
    let expected = "TRAINING REFUSES OUTPUT TO A LIVE CONSUMER: bundle; 1 REFUSED; correct the options and start again";
    assert_eq!(verify(&dir, None, own()).unwrap_err(), expected);
    assert_eq!(replay(&dir, None, own()).unwrap_err(), expected);
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}
