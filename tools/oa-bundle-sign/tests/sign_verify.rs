//! Signs and verifies with real ECDSA P-384 and ML-DSA-87 keys, each made for the test in a
//! temporary directory and removed with it; no key is in the repository.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_audit_log::offline::chain_beside;
use oa_bundle_sig::{signing_request, unhex, BundleSignature, FILE_SIGNATURE};
use oa_bundle_sign::{
    generate_keys, keygen, sign_bundle, sign_manifest, trust_line, verify_bundle, GeneratedKeys,
    PinnedVerifier, TRUST_MAGIC,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const MANIFEST: &[u8] = b"OpenATCA-Bundle-v1\nfile\tadaptation.snapshot\t00\t0\n";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "oa-bundle-sign-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
        let _ = std::fs::remove_file(chain_beside(&self.0).unwrap());
    }
}

/// A bundle directory holding a `MANIFEST`, a trust file with `keys` and the key files.
fn bundle(keys: &GeneratedKeys, key_id: &str) -> (Scratch, PathBuf, PathBuf, PathBuf) {
    let dir = Scratch::new();
    std::fs::write(dir.path().join("MANIFEST"), MANIFEST).unwrap();
    let ecdsa = dir.path().join("ecdsa.pkcs8");
    let mldsa = dir.path().join("mldsa.pkcs8");
    std::fs::write(&ecdsa, &keys.ecdsa_pkcs8).unwrap();
    std::fs::write(&mldsa, &keys.mldsa_pkcs8).unwrap();
    let trust = dir.path().join("trust");
    std::fs::write(
        &trust,
        format!("{TRUST_MAGIC}\n{}", trust_line(key_id, keys)),
    )
    .unwrap();
    (dir, ecdsa, mldsa, trust)
}

fn signed(keys: &GeneratedKeys) -> (Scratch, PathBuf) {
    let (dir, ecdsa, mldsa, trust) = bundle(keys, "TEST-KEY-1");
    sign_bundle(dir.path(), "TEST-KEY-1", &ecdsa, &mldsa).unwrap();
    (dir, trust)
}

fn read_signature(dir: &Path) -> BundleSignature {
    BundleSignature::parse(&std::fs::read(dir.join(FILE_SIGNATURE)).unwrap()).unwrap()
}

fn rewrite(dir: &Path, signature: &BundleSignature) {
    std::fs::write(dir.join(FILE_SIGNATURE), signature.text()).unwrap();
}

// Derivation: a bundle signed with a pair of keys verifies against a trust file that pins them, and
// the two signatures are of the lengths the algorithms give (ML-DSA-87 is 4,627 bytes).
// REQ: OA-REG-091
#[test]
fn a_signed_bundle_verifies_against_the_pinned_keys() {
    let keys = generate_keys().unwrap();
    let (dir, trust) = signed(&keys);
    assert_eq!(verify_bundle(dir.path(), &trust), Ok(()));
    let signature = read_signature(dir.path());
    assert_eq!(signature.key_id, "TEST-KEY-1");
    assert_eq!(signature.signatures[1].len(), 4627);
    assert!(
        (96..=104).contains(&signature.signatures[0].len()),
        "{}",
        signature.signatures[0].len()
    );
    assert_eq!(keys.ecdsa_public.len(), 97);
    assert_eq!(keys.mldsa_public.len(), 2592);
}

// Derivation: one flipped bit in either signature is refused, and the reason names the algorithm
// whose signature it was; the other signature being good does not rescue it.
// REQ: OA-REG-091
#[test]
fn a_flipped_bit_in_either_signature_is_refused_by_its_own_reason() {
    let keys = generate_keys().unwrap();
    for (which, expected) in [
        (0usize, "the ECDSA-P384-SHA384 signature does not verify"),
        (1, "the ML-DSA-87 signature does not verify"),
    ] {
        let (dir, trust) = signed(&keys);
        let mut signature = read_signature(dir.path());
        let last = signature.signatures[which].len() - 1;
        signature.signatures[which][last] ^= 1;
        rewrite(dir.path(), &signature);
        let reason = verify_bundle(dir.path(), &trust).unwrap_err();
        assert_eq!(reason, format!("MANIFEST.sig: {expected}"));
    }
}

// Derivation: a signature made over one MANIFEST does not carry to a changed one.
// REQ: OA-REG-091
#[test]
fn a_changed_manifest_is_refused() {
    let keys = generate_keys().unwrap();
    let (dir, trust) = signed(&keys);
    std::fs::write(dir.path().join("MANIFEST"), b"OpenATCA-Bundle-v1\nother\n").unwrap();
    assert_eq!(
        verify_bundle(dir.path(), &trust),
        Err("MANIFEST.sig was made over another MANIFEST".to_owned())
    );
}

// Derivation: the key id must be one the trust file pins, and the keys under it must be the signer's.
// REQ: OA-REG-091
#[test]
fn an_unknown_key_id_and_another_signers_keys_are_refused() {
    let keys = generate_keys().unwrap();
    let other = generate_keys().unwrap();
    let (dir, ecdsa, mldsa, _) = bundle(&keys, "TEST-KEY-1");
    sign_bundle(dir.path(), "TEST-KEY-1", &ecdsa, &mldsa).unwrap();
    let trust_unknown = dir.path().join("trust-unknown");
    std::fs::write(
        &trust_unknown,
        format!("{TRUST_MAGIC}\n{}", trust_line("OTHER-KEY", &keys)),
    )
    .unwrap();
    assert_eq!(
        verify_bundle(dir.path(), &trust_unknown),
        Err("MANIFEST.sig: key_id TEST-KEY-1 is not a trusted key".to_owned())
    );
    let trust_swapped = dir.path().join("trust-swapped");
    std::fs::write(
        &trust_swapped,
        format!("{TRUST_MAGIC}\n{}", trust_line("TEST-KEY-1", &other)),
    )
    .unwrap();
    assert_eq!(
        verify_bundle(dir.path(), &trust_swapped),
        Err("MANIFEST.sig: the ECDSA-P384-SHA384 signature does not verify".to_owned())
    );
    // Right ECDSA key, another signer's ML-DSA key.
    let mixed = GeneratedKeys {
        ecdsa_pkcs8: Vec::new(),
        mldsa_pkcs8: Vec::new(),
        ecdsa_public: keys.ecdsa_public.clone(),
        mldsa_public: other.mldsa_public.clone(),
    };
    let trust_mixed = dir.path().join("trust-mixed");
    std::fs::write(
        &trust_mixed,
        format!("{TRUST_MAGIC}\n{}", trust_line("TEST-KEY-1", &mixed)),
    )
    .unwrap();
    assert_eq!(
        verify_bundle(dir.path(), &trust_mixed),
        Err("MANIFEST.sig: the ML-DSA-87 signature does not verify".to_owned())
    );
}

// Derivation: an unsigned bundle, a file with one algorithm only and a file that is not a
// signature are each refused; there is no single-signature fallback.
// REQ: OA-REG-091
#[test]
fn a_missing_a_single_algorithm_and_a_malformed_signature_file_are_refused() {
    let keys = generate_keys().unwrap();
    let (dir, ecdsa, mldsa, trust) = bundle(&keys, "TEST-KEY-1");
    assert_eq!(
        verify_bundle(dir.path(), &trust),
        Err("MANIFEST.sig is missing: the bundle is not signed".to_owned())
    );
    sign_bundle(dir.path(), "TEST-KEY-1", &ecdsa, &mldsa).unwrap();
    let text = std::fs::read_to_string(dir.path().join(FILE_SIGNATURE)).unwrap();
    let ecdsa_only: String = text.lines().take(4).map(|l| format!("{l}\n")).collect();
    std::fs::write(dir.path().join(FILE_SIGNATURE), ecdsa_only).unwrap();
    let reason = verify_bundle(dir.path(), &trust).unwrap_err();
    assert!(reason.contains("ML-DSA-87 is missing"), "{reason}");
    std::fs::write(dir.path().join(FILE_SIGNATURE), "not a signature\n").unwrap();
    let reason = verify_bundle(dir.path(), &trust).unwrap_err();
    assert!(reason.contains("is not a bundle signature"), "{reason}");
}

// Derivation: signing never replaces a file, and a key file of the wrong kind is refused.
// REQ: OA-REG-091
#[test]
fn signing_refuses_an_existing_signature_and_a_key_of_the_wrong_kind() {
    let keys = generate_keys().unwrap();
    let (dir, ecdsa, mldsa, _) = bundle(&keys, "TEST-KEY-1");
    sign_bundle(dir.path(), "TEST-KEY-1", &ecdsa, &mldsa).unwrap();
    assert!(sign_bundle(dir.path(), "TEST-KEY-1", &ecdsa, &mldsa).is_err());
    let again = Scratch::new();
    std::fs::write(again.path().join("MANIFEST"), MANIFEST).unwrap();
    let swapped = sign_bundle(again.path(), "TEST-KEY-1", &mldsa, &ecdsa).unwrap_err();
    assert!(swapped.contains("is not a P-384 PKCS#8 key"), "{swapped}");
    assert!(!again.path().join(FILE_SIGNATURE).exists());
}

// Derivation: the trust file is read in its exact form; each way it can be off is its own refusal.
// REQ: OA-REG-091
#[test]
fn a_trust_file_out_of_form_is_refused() {
    let keys = generate_keys().unwrap();
    let line = trust_line("K1", &keys);
    let good = format!("{TRUST_MAGIC}\n{line}");
    assert!(PinnedVerifier::parse(&good).is_ok());
    let reason = |text: &str| PinnedVerifier::parse(text).unwrap_err();
    assert!(reason("junk\n").contains("is not a bundle trust file"));
    assert!(reason(&format!("{TRUST_MAGIC}\n")).contains("holds no key"));
    assert!(reason(&format!("{good}{line}")).contains("is listed twice"));
    assert!(reason(&good.replace("key\tK1", "key\t")).contains("key_id is not 1 to 64"));
    let bad_ecdsa = format!(
        "{TRUST_MAGIC}\nkey\tK1\tzz\t{}\n",
        oa_bundle_sig::hex(&keys.mldsa_public)
    );
    assert!(reason(&bad_ecdsa).contains("is not 97 bytes"));
    assert!(reason(&good.replace('\t', " ")).contains("is not key, key_id"));
    assert!(reason(good.trim_end()).contains("has no line end"));
    let short = good.trim_end().rsplit_once('\t').unwrap().0.to_owned() + "\t00\n";
    assert!(reason(&short).contains("is not 2592 bytes"));
}

// Derivation: the sign and verify functions agree on the request, so a signature made by hand over
// the request of a MANIFEST verifies and one over another request does not.
// REQ: OA-REG-091
#[test]
fn the_signature_is_over_the_request_of_the_manifest() {
    let keys = generate_keys().unwrap();
    let signature =
        sign_manifest(MANIFEST, "TEST-KEY-1", &keys.ecdsa_pkcs8, &keys.mldsa_pkcs8).unwrap();
    let trust = format!("{TRUST_MAGIC}\n{}", trust_line("TEST-KEY-1", &keys));
    let verifier = PinnedVerifier::parse(&trust).unwrap();
    use oa_bundle_sig::BundleVerifier;
    assert_eq!(
        verifier.verify(&signing_request(MANIFEST), &signature),
        Ok(())
    );
    assert!(verifier
        .verify(&signing_request(b"another"), &signature)
        .is_err());
    assert!(unhex("zz").is_none());
}

// Derivation: keygen writes two new private key files and refuses to replace them.
// REQ: OA-REG-091
#[test]
fn keygen_writes_new_key_files_and_refuses_to_replace_them() {
    let dir = Scratch::new();
    let line = keygen(dir.path(), "K1").unwrap();
    assert!(line.starts_with("key\tK1\t"));
    assert!(dir.path().join("ecdsa-p384.pkcs8").is_file());
    assert!(dir.path().join("ml-dsa-87.pkcs8").is_file());
    assert!(keygen(dir.path(), "K1").is_err());
}

/// The target and the details of each record on the chain beside `dir`.
fn records(dir: &Path) -> Vec<(String, String)> {
    let chain = chain_beside(dir).unwrap();
    let end = oa_audit_log::shell::chain_end(&chain).unwrap();
    let mut records = Vec::new();
    oa_audit_log::shell::read_records(&chain, end.verified.checkpoint, &mut |record| {
        let event = record.event;
        let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
        records.push((
            text(&event.target[..usize::from(event.target_len)]),
            text(&event.details[..usize::from(event.details_len)]),
        ));
    })
    .unwrap();
    records
}

// Derivation: a key pair and a signature each have a record that names the key and what was signed.
// A second signature is not written over the first, and a record says that the one before it was not
// made. With no chain (a directory is in its place) nothing is signed.
// REQ: OA-AUDIT-022
#[test]
fn keys_and_signatures_are_on_a_chain_beside_them_before_they_are_written() {
    let keys_dir = Scratch::new();
    keygen(keys_dir.path(), "K1").unwrap();
    let made = records(keys_dir.path());
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].0, oa_audit_core::KEYS_MADE);
    assert!(made[0].1.contains("\nkey_id\tK1\n"));

    let keys = generate_keys().unwrap();
    let (dir, ecdsa, mldsa, _) = bundle(&keys, "K2");
    sign_bundle(dir.path(), "K2", &ecdsa, &mldsa).unwrap();
    sign_bundle(dir.path(), "K2", &ecdsa, &mldsa).unwrap_err();
    let made = records(dir.path());
    let targets: Vec<&str> = made.iter().map(|(target, _)| target.as_str()).collect();
    let signed = oa_audit_core::BUNDLE_SIGNED;
    assert_eq!(targets, [signed, signed, oa_audit_core::NOT_DONE]);
    let manifest = oa_sha256::to_hex(&oa_sha256::sha256(MANIFEST));
    assert!(made[0]
        .1
        .contains(&format!("\nmanifest_sha256\t{manifest}\n")));
    assert!(made[2].1.contains("\nof_record\t2\n"));

    let (dir, ecdsa, mldsa, _) = bundle(&keys, "K2");
    std::fs::create_dir(chain_beside(dir.path()).unwrap()).unwrap();
    let refused = sign_bundle(dir.path(), "K2", &ecdsa, &mldsa).unwrap_err();
    assert!(refused.contains("audit record"), "{refused}");
    assert!(!dir.path().join(FILE_SIGNATURE).exists());
    std::fs::remove_dir(chain_beside(dir.path()).unwrap()).unwrap();
}
