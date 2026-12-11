//! The signer program's verifier: accepted only on a clean exit that reports both signatures valid,
//! and each other result refused with its own reason (OA-REG-091). A stub shell script stands in for
//! `oa-bundle-sign`; the real one is built only by the lane's `bundle-sign` job.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::bundle_signature::{check_signature, signing_request, FILE_SIGNATURE};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::sync::Mutex;

/// A script is written and run while no other test forks, so its file is never open in a child.
static SPAWN: Mutex<()> = Mutex::new(());

const TRUST_TEXT: &str = "OPENATCA-BUNDLE-TRUST-V1\nkey\trelease-1\taa\tbb\n";

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-bundle-program-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A directory with a `MANIFEST` and a `MANIFEST.sig` in form (the stub does not read them), the
/// trust file, and the path of a script with `body`.
fn setup(name: &str, body: &str) -> (PathBuf, PathBuf, PathBuf) {
    let dir = scratch(name);
    let bundle = dir.join("bundle");
    std::fs::create_dir_all(&bundle).unwrap();
    let manifest = b"manifest";
    std::fs::write(bundle.join("MANIFEST"), manifest).unwrap();
    let signature = BundleSignature {
        key_id: "release-1".to_owned(),
        request_sha256: sha256(&signing_request(manifest)),
        signatures: [vec![0xab; 96], vec![0xcd; 4627]],
    };
    std::fs::write(bundle.join(FILE_SIGNATURE), signature.text()).unwrap();
    let trust = dir.join("trust.txt");
    std::fs::write(&trust, TRUST_TEXT).unwrap();
    let program = dir.join("signer");
    std::fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    (bundle, trust, program)
}

const ACCEPTS: &str = "[ \"$1\" = verify ] || exit 9\necho \"$2: both signatures verify\"";

fn run(
    bundle: &Path,
    trust: Option<&Path>,
    program: Option<&Path>,
) -> (Result<(), String>, ProgramVerifier) {
    run_within(bundle, trust, program, SIGNER_TIMEOUT)
}

fn run_within(
    bundle: &Path,
    trust: Option<&Path>,
    program: Option<&Path>,
    timeout: Duration,
) -> (Result<(), String>, ProgramVerifier) {
    let _guard = SPAWN.lock().unwrap_or_else(|e| e.into_inner());
    let verifier = ProgramVerifier::new(program, trust, bundle).with_timeout(timeout);
    let result = check_signature(bundle, &verifier);
    (result, verifier)
}

// Derivation: the program is given `verify BUNDLE TRUST`; a clean exit with the one line that says
// both signatures verify is accepted, and the digest of the trust file is kept for the import's
// output.
// REQ: OA-REG-091
#[test]
fn a_clean_exit_that_reports_both_signatures_valid_is_accepted() {
    let (bundle, trust, program) = setup("accept", ACCEPTS);
    let (result, verifier) = run(&bundle, Some(&trust), Some(&program));
    assert_eq!(result, Ok(()));
    assert_eq!(verifier.trust_sha256(), Some(sha256(TRUST_TEXT.as_bytes())));
    let text = imported_text("verified", &verifier);
    assert_eq!(
        text,
        format!(
            "verified\ntrust_key_sha256\t{}",
            to_hex(&sha256(TRUST_TEXT.as_bytes()))
        )
    );
}

// Derivation: every refusal has its own reason, prefixed by the file the check is of.
// REQ: OA-REG-091
#[test]
fn each_other_result_is_refused_with_its_reason() {
    let refused = |name: &str, body: &str| {
        let (bundle, trust, program) = setup(name, body);
        let (result, verifier) = run(&bundle, Some(&trust), Some(&program));
        assert_eq!(verifier.trust_sha256(), None, "{name}");
        result.unwrap_err()
    };
    // The program is not there.
    let (bundle, trust, program) = setup("missing", ACCEPTS);
    std::fs::remove_file(&program).unwrap();
    let (result, _) = run(&bundle, Some(&trust), Some(&program));
    assert!(result.unwrap_err().contains("cannot be run"));
    // Exit non-zero, with and without a reason.
    let reason = refused(
        "exit",
        "echo 'oa-bundle-sign: key_id x is not a trusted key' >&2\nexit 1",
    );
    assert!(reason.contains("exited with status 1: oa-bundle-sign: key_id x is not a trusted key"));
    assert!(refused("exit-quiet", "exit 3").contains("status 3"));
    // Exit non-zero is a refusal whatever it printed on the output.
    let loud = refused("exit-output", &format!("{ACCEPTS}\nexit 1"));
    assert!(loud.contains("exited with status 1"), "{loud}");
    // One signature failing, each of the two.
    for algorithm in ["ECDSA-P384-SHA384", "ML-DSA-87"] {
        let body =
            format!("echo 'oa-bundle-sign: the {algorithm} signature does not verify' >&2\nexit 1");
        assert_eq!(
            refused(algorithm, &body),
            format!("MANIFEST.sig: the {algorithm} signature does not verify")
        );
    }
    // Exit 0 without the report, with another report, with more than the report, with the report
    // for another bundle.
    for (name, body) in [
        ("silent", "exit 0"),
        ("one", "echo \"$2: one signature verifies\""),
        ("more", "echo \"$2: both signatures verify\"\necho extra"),
        ("other", "echo \"/elsewhere: both signatures verify\""),
        ("error-text", "echo 'both signatures verify' >&2"),
    ] {
        let reason = refused(name, body);
        assert!(
            reason.contains("output is not understood"),
            "{name}: {reason}"
        );
    }
}

// Derivation: without the program, with a bare name that would be looked for on PATH, or without the
// key file, every bundle is refused and nothing is run.
// REQ: OA-REG-091
#[test]
fn no_program_or_key_file_is_a_refusal_and_a_bare_name_is_not_searched_for() {
    let (bundle, trust, program) = setup("unset", ACCEPTS);
    let (none, _) = run(&bundle, Some(&trust), None);
    assert!(none.unwrap_err().contains("no signer program was given"));
    let (bare, _) = run(&bundle, Some(&trust), Some(Path::new("sh")));
    assert!(bare.unwrap_err().contains("never looked for on PATH"));
    let (no_key, _) = run(&bundle, None, Some(&program));
    assert!(no_key.unwrap_err().contains("no pinned key file was given"));
    let (gone, _) = run(&bundle, Some(&bundle.join("absent")), Some(&program));
    assert!(gone.unwrap_err().contains("trust file"));
    // The file the program would have been run for is untouched.
    assert!(program.is_file());
}

// Derivation: the key file is hashed before and after the program runs, so a program that changes
// the pinned keys is refused and no digest is kept.
// REQ: OA-REG-091
#[test]
fn a_trust_file_that_changes_during_the_check_is_refused() {
    let (bundle, trust, program) = setup("changed", &format!("echo more >> \"$3\"\n{ACCEPTS}"));
    let (result, verifier) = run(&bundle, Some(&trust), Some(&program));
    assert!(result.unwrap_err().contains("trust file changed"));
    assert_eq!(verifier.trust_sha256(), None);
}

// Derivation: the program gets the data root its own guard needs and nothing else of the caller's
// environment.
// REQ: OA-REG-091
#[test]
fn the_program_gets_only_the_data_root() {
    let root = std::env::var("OPENATCA_DATA").unwrap_or_default();
    let (bundle, trust, program) = setup(
        "env",
        &format!(
            "[ -z \"$HOME$USER\" ] || exit 7\n[ \"$OPENATCA_DATA\" = '{root}' ] || exit 8\n{ACCEPTS}"
        ),
    );
    let (result, _) = run(&bundle, Some(&trust), Some(&program));
    assert_eq!(result, Ok(()));
}

// Derivation: the real signer, when the lane's `bundle-sign` job built it and names it in
// `OA_BUNDLE_SIGN_PROGRAM`, accepts a bundle it signed and refuses one signed with another key.
// This host never builds the signer (it compiles C), so without the variable the test is a no-op.
// REQ: OA-REG-091
#[test]
fn the_real_signer_accepts_its_own_signature_and_refuses_another_keys() {
    let Some(signer) = std::env::var_os("OA_BUNDLE_SIGN_PROGRAM").map(PathBuf::from) else {
        return;
    };
    let _guard = SPAWN.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("real");
    // seal-allow: test runs the signer it was given on files it wrote in its temp dir
    let call = |args: &[&Path]| Command::new(&signer).args(args).output().unwrap();
    let (one, two) = (dir.join("one"), dir.join("two"));
    for key_dir in [&one, &two] {
        std::fs::create_dir_all(key_dir).unwrap();
    }
    let trust_of = |key_dir: &Path| {
        let out = call(&[Path::new("keygen"), key_dir, Path::new("release-1")]);
        assert!(out.status.success());
        let file = key_dir.join("trust.txt");
        std::fs::write(&file, &out.stdout).unwrap();
        file
    };
    let (trust_one, trust_two) = (trust_of(&one), trust_of(&two));
    let bundle = dir.join("bundle");
    std::fs::create_dir_all(&bundle).unwrap();
    std::fs::write(bundle.join("MANIFEST"), b"manifest").unwrap();
    let signed = call(&[
        Path::new("sign"),
        &bundle,
        Path::new("release-1"),
        &one.join("ecdsa-p384.pkcs8"),
        &one.join("ml-dsa-87.pkcs8"),
    ]);
    assert!(
        signed.status.success(),
        "{}",
        String::from_utf8_lossy(&signed.stderr)
    );
    let good = ProgramVerifier::new(Some(&signer), Some(&trust_one), &bundle);
    assert_eq!(check_signature(&bundle, &good), Ok(()));
    // seal-allow: test reads the trust file it wrote in its temp dir
    let trust_bytes = std::fs::read(&trust_one).unwrap();
    assert_eq!(good.trust_sha256(), Some(sha256(&trust_bytes)));
    let other = ProgramVerifier::new(Some(&signer), Some(&trust_two), &bundle);
    let reason = check_signature(&bundle, &other).unwrap_err();
    assert!(reason.contains("does not verify"), "{reason}");
}

// Derivation: a program that is still running at the bound is killed and the bundle refused with the
// timeout as the reason, in about the bound and not the time the program would have taken; one that
// finishes inside the bound is unaffected.
// REQ: OA-REG-091
#[test]
fn a_program_that_outlasts_the_bound_is_killed_and_refused() {
    let (bundle, trust, program) = setup("timeout", &format!("sleep 30\n{ACCEPTS}"));
    let started = Instant::now();
    let (result, verifier) = run_within(
        &bundle,
        Some(&trust),
        Some(&program),
        Duration::from_millis(300),
    );
    let reason = result.unwrap_err();
    assert!(
        reason.contains("did not finish in 0.3 s and was killed"),
        "{reason}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(verifier.trust_sha256(), None);
    let (bundle, trust, program) = setup("in-time", ACCEPTS);
    let (result, _) = run_within(
        &bundle,
        Some(&trust),
        Some(&program),
        Duration::from_secs(30),
    );
    assert_eq!(result, Ok(()));
}
