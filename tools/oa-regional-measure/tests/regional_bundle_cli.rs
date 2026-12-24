//! `regional-bundle` end to end on a kept run of the synthetic scale load (OA-REG-091 to OA-REG-093).
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The session's `regional-bundle`, which is another package's program and so not in this test's
/// environment: it is built beside the test's own programs.
fn bundle_program() -> PathBuf {
    let scale_load = PathBuf::from(env!("CARGO_BIN_EXE_regional-scale-load"));
    let path = scale_load.with_file_name("regional-bundle");
    // Always built, so that the two programs carry the same build id (a bundle names the commit it was made by).
    {
        let release = scale_load
            .parent()
            .is_some_and(|dir| dir.file_name().is_some_and(|n| n == "release"));
        let mut build = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
        build.args([
            "build",
            "-q",
            "-p",
            "oa-regional-session",
            "--bin",
            "regional-bundle",
        ]);
        if release {
            build.arg("--release");
        }
        assert!(build.status().expect("run cargo").success());
    }
    path
}

fn bundle(args: &[&str]) -> Output {
    Command::new(bundle_program())
        .args(args)
        .output()
        .expect("run regional-bundle")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-bundle-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Runs the load into a new directory and keeps it: 30 aircraft, 2 s warm-up, 3 s measured, scope
/// drawn, which is 5 records.
fn kept_run(dir: &Path) {
    let run = Command::new(env!("CARGO_BIN_EXE_regional-scale-load"))
        .args(["--recovery", dir.to_str().unwrap(), "--keep", "--render"])
        .args(["--aircraft", "30", "--warmup", "2", "--seconds", "3"])
        .output()
        .expect("run the scale load");
    assert_eq!(run.status.code(), Some(0), "{}", text(&run.stderr));
}

/// The value after `key<TAB>` on a line of the receipt.
fn field(output: &str, key: &str) -> String {
    output
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{key}\t")))
        .unwrap_or_else(|| panic!("no {key} in {output}"))
        .to_owned()
}

// Derivation: the kept scale load is 5 records. Export prints the receipt, verify with that
// receipt's manifest number and replay agree with it to the digit, and a replay prints the same
// two digests the receipt carries.
// REQ: OA-REG-091, OA-REG-093
#[test]
fn a_kept_run_exports_verifies_and_replays_with_the_same_digests() {
    let run = scratch("run");
    kept_run(&run);
    let out = run.join("bundle");
    let exported = bundle(&["export", run.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(
        exported.status.code(),
        Some(0),
        "{}",
        text(&exported.stderr)
    );
    let receipt = text(&exported.stdout);
    assert!(
        receipt.starts_with("export receipt\nmanifest_sha256\t"),
        "{receipt}"
    );
    assert_eq!(field(&receipt, "records"), "5");
    let manifest = field(&receipt, "manifest_sha256");
    assert_eq!(manifest.len(), 64);
    let verified = bundle(&[
        "verify",
        out.to_str().unwrap(),
        "--manifest-sha256",
        &manifest,
    ]);
    assert_eq!(
        verified.status.code(),
        Some(0),
        "{}",
        text(&verified.stderr)
    );
    let verified = text(&verified.stdout);
    assert!(verified.starts_with("bundle verified\n"), "{verified}");
    assert_eq!(field(&verified, "manifest_sha256"), manifest);
    assert_eq!(field(&verified, "manifest_pinned"), "yes");
    assert_eq!(field(&verified, "build_policy"), "own");
    let replayed = bundle(&[
        "replay",
        out.to_str().unwrap(),
        "--manifest-sha256",
        &manifest,
    ]);
    assert_eq!(
        replayed.status.code(),
        Some(0),
        "{}",
        text(&replayed.stderr)
    );
    let replayed = text(&replayed.stdout);
    assert!(
        replayed.starts_with("replay matches the bundle: 5 records\n"),
        "{replayed}"
    );
    for key in ["state_sha256", "pixels_sha256"] {
        assert_eq!(field(&replayed, key), field(&receipt, key), "{key}");
    }
    assert_ne!(field(&replayed, "pixels_sha256"), "0".repeat(64));
    assert_eq!(field(&replayed, "manifest_pinned"), "yes");
    assert_eq!(field(&replayed, "build_policy"), "own");
    assert_eq!(field(&replayed, "build_id"), field(&receipt, "build_id"));
    let _ = std::fs::remove_dir_all(&run);
}

// Derivation: a flipped byte in the log exits 1 with the reason on the error stream and nothing
// on the output stream; a wrong receipt number is refused the same way.
// REQ: OA-REG-092
#[test]
fn a_bad_bundle_exits_one_with_its_reason() {
    let run = scratch("bad");
    kept_run(&run);
    let out = run.join("bundle");
    let exported = bundle(&["export", run.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(exported.status.code(), Some(0));
    let wrong = "0".repeat(64);
    let refused = bundle(&["verify", out.to_str().unwrap(), "--manifest-sha256", &wrong]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stdout.is_empty());
    assert!(
        text(&refused.stderr).starts_with("refused: MANIFEST sha256 "),
        "{}",
        text(&refused.stderr)
    );
    let log = out.join("input.oalog");
    let mut bytes = std::fs::read(&log).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&log, bytes).unwrap();
    let refused = bundle(&["replay", out.to_str().unwrap()]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stdout.is_empty());
    assert_eq!(
        text(&refused.stderr),
        "refused: input.oalog: sha256 or length differs from the MANIFEST (file altered)\n"
    );
    let _ = std::fs::remove_dir_all(&run);
}

// Derivation: a bundle from another build is refused by name and accepted with --allow-build.
// REQ: OA-REG-092, OA-AUDIT-022
#[test]
fn another_builds_bundle_needs_allow_build() {
    let run = scratch("build");
    kept_run(&run);
    std::fs::remove_file(run.join("build-id.txt")).unwrap();
    std::fs::write(
        run.join("build-id.txt"),
        "commit fedcba9876543210fedcba9876543210fedcba98\n",
    )
    .unwrap();
    let out = run.join("bundle");
    assert_eq!(
        bundle(&["export", run.to_str().unwrap(), out.to_str().unwrap()])
            .status
            .code(),
        Some(0)
    );
    let refused = bundle(&["verify", out.to_str().unwrap()]);
    assert_eq!(refused.status.code(), Some(1));
    let reason = text(&refused.stderr);
    assert!(
        reason.starts_with("refused: build id 'commit fedcba9876543210fedcba9876543210fedcba98' is not this binary's 'commit "),
        "{reason}"
    );
    assert!(
        reason.ends_with("' (--allow-build accepts it)\n"),
        "{reason}"
    );
    let allowed = bundle(&["replay", out.to_str().unwrap(), "--allow-build"]);
    assert_eq!(allowed.status.code(), Some(0), "{}", text(&allowed.stderr));
    assert_eq!(field(&text(&allowed.stdout), "state_sha256").len(), 64);
    assert_eq!(field(&text(&allowed.stdout), "manifest_pinned"), "no");
    assert_eq!(field(&text(&allowed.stdout), "build_policy"), "allow-build");
    // It is on record beside the bundle, and the check that needed no allowance is not.
    let chain = run.join("bundle.audit");
    let kept = text(&std::fs::read(&chain).unwrap());
    assert_eq!(kept.matches("BUNDLE TAKEN").count(), 1);
    for line in [
        "command\treplay",
        "build_policy\tallow-build",
        "build_id\tcommit fedcba9876543210fedcba9876543210fedcba98",
    ] {
        assert!(kept.contains(&format!("\n{line}\n")), "{line}: {kept}");
    }
    // With a chain that cannot take the record the bundle is not said to be good.
    std::fs::write(&chain, "no chain").unwrap();
    let unrecorded = bundle(&["verify", out.to_str().unwrap(), "--allow-build"]);
    assert_eq!(unrecorded.status.code(), Some(1));
    assert!(unrecorded.stdout.is_empty());
    assert!(text(&unrecorded.stderr).contains("audit record"));
    let _ = std::fs::remove_dir_all(&run);
}

// Derivation: every way to call it wrongly is a usage error, exit 2, and the usage is printed.
// REQ: OA-REG-091
#[test]
fn a_wrong_call_is_a_usage_error() {
    let calls: [&[&str]; 8] = [
        &[],
        &["verify"],
        &["frobnicate", "x"],
        &["export", "run"],
        &["export", "run", "out", "extra"],
        &["verify", "dir", "--manifest-sha256"],
        &["verify", "dir", "--manifest-sha256", "ABC"],
        &["replay", "dir", "--bogus"],
    ];
    for call in calls {
        let result = bundle(call);
        assert_eq!(result.status.code(), Some(2), "{call:?}");
        assert!(
            text(&result.stderr).contains("usage: regional-bundle"),
            "{call:?}"
        );
        assert!(result.stdout.is_empty(), "{call:?}");
    }
}

// Derivation: `import` is `verify` for a signed bundle; an exported bundle holds the request a
// signer signs and no signature, and the build has no verifier, so `import` exits 1 with the
// missing signature as the reason and `verify` of the same bundle still exits 0.
// REQ: OA-REG-091
#[test]
fn an_import_of_an_unsigned_bundle_exits_one_and_verify_still_passes() {
    let run = scratch("import");
    kept_run(&run);
    let out = run.join("bundle");
    let exported = bundle(&["export", run.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(exported.status.code(), Some(0));
    assert!(out.join("MANIFEST.request").is_file());
    assert!(!out.join("MANIFEST.sig").exists());
    let refused = bundle(&["import", out.to_str().unwrap()]);
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(
        text(&refused.stderr),
        "refused: MANIFEST.sig is missing: the bundle is not signed\n"
    );
    let verified = bundle(&["verify", out.to_str().unwrap()]);
    assert_eq!(
        verified.status.code(),
        Some(0),
        "{}",
        text(&verified.stderr)
    );
    let _ = std::fs::remove_dir_all(run);
}

/// Writes an executable script that stands in for the signer program.
fn stub_signer(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

// Derivation: `import` runs the signer program it is given on the bundle and the pinned key file, and
// accepts only when the program reports both signatures valid; it prints the digest of the key file.
// With no program, or one that says another thing, it exits 1 with the reason. The signature in the
// bundle is in form and over this bundle's request, so only the program's answer decides.
// REQ: OA-REG-091
#[test]
fn an_import_is_accepted_only_on_the_signer_programs_report() {
    let run = scratch("import-signer");
    kept_run(&run);
    let out = run.join("bundle");
    let exported = bundle(&["export", run.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(exported.status.code(), Some(0));
    let request = std::fs::read(out.join("MANIFEST.request")).unwrap();
    let digest = Command::new("sha256sum")
        .arg(out.join("MANIFEST.request"))
        .output()
        .unwrap();
    assert!(!request.is_empty());
    let digest = text(&digest.stdout);
    let digest = digest.split_whitespace().next().unwrap();
    let signature = format!(
        "OPENATCA-BUNDLE-SIGNATURE-V1\nkey_id\trelease-1\nrequest_sha256\t{digest}\nsignature\tECDSA-P384-SHA384\tab\nsignature\tML-DSA-87\tcd\n"
    );
    std::fs::write(out.join("MANIFEST.sig"), signature).unwrap();
    let trust = run.join("trust.txt");
    std::fs::write(&trust, "OPENATCA-BUNDLE-TRUST-V1\nkey\trelease-1\taa\tbb\n").unwrap();
    let signer = run.join("signer");
    stub_signer(&signer, "echo \"$2: both signatures verify\"");
    let (bundle_arg, trust_arg, signer_arg) = (
        out.to_str().unwrap(),
        trust.to_str().unwrap(),
        signer.to_str().unwrap(),
    );
    let imported = bundle(&[
        "import", bundle_arg, "--signer", signer_arg, "--trust", trust_arg,
    ]);
    assert_eq!(
        imported.status.code(),
        Some(0),
        "{}",
        text(&imported.stderr)
    );
    let stdout = text(&imported.stdout);
    assert!(stdout.starts_with("bundle imported\n"));
    let chain = text(&std::fs::read(run.join("bundle.audit")).unwrap());
    assert!(chain.contains("\ncommand\timport\n"), "{chain}");
    let sum = Command::new("sha256sum").arg(&trust).output().unwrap();
    assert_eq!(
        field(&stdout, "trust_key_sha256"),
        text(&sum.stdout).split_whitespace().next().unwrap()
    );
    // No program given, and no key file given: refused, as before.
    for args in [
        vec!["import", bundle_arg, "--trust", trust_arg],
        vec!["import", bundle_arg, "--signer", signer_arg],
    ] {
        let refused = bundle(&args);
        assert_eq!(refused.status.code(), Some(1), "{args:?}");
        assert!(
            text(&refused.stderr).starts_with("refused: MANIFEST.sig: no "),
            "{args:?}"
        );
    }
    // A program that fails is a refusal; the flags belong to import alone.
    stub_signer(
        &signer,
        "echo 'oa-bundle-sign: the ML-DSA-87 signature does not verify' >&2\nexit 1",
    );
    let failed = bundle(&[
        "import", bundle_arg, "--signer", signer_arg, "--trust", trust_arg,
    ]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(text(&failed.stderr).contains("the ML-DSA-87 signature does not verify"));
    let misplaced = bundle(&["verify", bundle_arg, "--signer", signer_arg]);
    assert_eq!(misplaced.status.code(), Some(2));
    let _ = std::fs::remove_dir_all(run);
}
