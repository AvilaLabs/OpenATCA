//! The signature file, the request and the check of a signature against a `MANIFEST`. Every
//! signature here is a made-up byte string; the verifier is a test double.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_bundle_sig::{
    check_signature_bytes, signing_request, BundleSignature, BundleVerifier, NoVerifier,
    ALGORITHMS, FILE_SIGNATURE, MAX_SIGNATURE_FILE_BYTES,
};
use oa_sha256::sha256;

const MANIFEST: &[u8] = b"OpenATCA-Bundle-v1\n";

fn signature_for(manifest: &[u8]) -> BundleSignature {
    BundleSignature {
        key_id: "TEST-KEY-1".to_owned(),
        request_sha256: sha256(&signing_request(manifest)),
        signatures: [vec![1, 2, 3], vec![4, 5, 6, 7]],
    }
}

struct Accepts;

impl BundleVerifier for Accepts {
    fn verify(&self, _request: &[u8], _signature: &BundleSignature) -> Result<(), String> {
        Ok(())
    }
}

// Derivation: the request is the format line and the MANIFEST's SHA-256 and length, each on a line.
// REQ: OA-REG-091
#[test]
fn the_request_binds_the_manifest_by_digest_and_length() {
    let request = String::from_utf8(signing_request(MANIFEST)).unwrap();
    let lines: Vec<&str> = request.lines().collect();
    assert_eq!(lines[0], "OpenATCA-Bundle-Manifest-v1");
    assert_eq!(
        lines[1],
        format!("manifest_sha256\t{}", oa_sha256::to_hex(&sha256(MANIFEST)))
    );
    assert_eq!(lines[2], format!("manifest_bytes\t{}", MANIFEST.len()));
    assert_eq!(lines.len(), 3);
    assert_ne!(signing_request(MANIFEST), signing_request(b"another"));
}

// Derivation: the file is the text the writer gives and nothing else, and the algorithms stand in
// the order of ALGORITHMS.
// REQ: OA-REG-091
#[test]
fn the_signature_file_reads_back_as_written() {
    let signature = signature_for(MANIFEST);
    let text = signature.text();
    assert_eq!(BundleSignature::parse(text.as_bytes()).unwrap(), signature);
    assert!(text.contains(&format!("signature\t{}\t010203\n", ALGORITHMS[0])));
    assert!(text.contains(&format!("signature\t{}\t04050607\n", ALGORITHMS[1])));
    assert_eq!(ALGORITHMS, ["ECDSA-P384-SHA384", "ML-DSA-87"]);
}

// Derivation: each way the file can be off its exact form is its own refusal.
// REQ: OA-REG-091
#[test]
fn a_signature_file_out_of_form_is_refused_with_its_own_reason() {
    let good = signature_for(MANIFEST).text();
    let reason = |text: &str| BundleSignature::parse(text.as_bytes()).unwrap_err();
    assert!(
        reason(&good.replace("OPENATCA-BUNDLE-SIGNATURE-V1", "OTHER"))
            .contains("is not a bundle signature")
    );
    assert!(
        reason(&good.replace("key_id\tTEST-KEY-1", "key_id\t")).contains("key_id is not 1 to 64")
    );
    assert!(
        reason(&good.replace("key_id\tTEST-KEY-1", &format!("key_id\t{}", "K".repeat(65))))
            .contains("key_id is not 1 to 64")
    );
    assert!(
        reason(&good.replace("request_sha256\t", "request_sha256\tG"))
            .contains("request_sha256 is not 64")
    );
    assert!(reason(&good.replace("\t010203", "\t01020")).contains("is not lower-case hex"));
    assert!(reason(&good.replace("\t010203", "\t0102AB")).contains("is not lower-case hex"));
    assert!(reason(&good.replace("\t010203", "\t")).contains("is not lower-case hex"));
    assert!(reason(&good.replace(ALGORITHMS[0], "ML-DSA-65")).contains("is not in its place"));
    assert!(reason(&format!("{good}extra\n")).contains("text after the last signature"));
    assert!(reason(&good[..good.len() - 1]).contains("is missing"));
    assert!(reason(&good.replace("TEST-KEY-1", "KEY\u{e9}")).contains("key_id is not 1 to 64"));
    assert!(
        BundleSignature::parse(&vec![b'a'; MAX_SIGNATURE_FILE_BYTES + 1])
            .unwrap_err()
            .contains("over its byte limit")
    );
    assert!(BundleSignature::parse(&[0xff, 0xfe])
        .unwrap_err()
        .contains("not UTF-8"));
}

// Derivation: a signature is good only for the MANIFEST its request names, and a verifier decides
// the rest; a build with no verifier accepts nothing.
// REQ: OA-REG-091
#[test]
fn the_check_refuses_a_signature_for_another_manifest_and_one_the_verifier_refuses() {
    let file = signature_for(MANIFEST).text();
    assert_eq!(
        check_signature_bytes(MANIFEST, file.as_bytes(), &Accepts),
        Ok(())
    );
    let other =
        check_signature_bytes(b"another manifest\n", file.as_bytes(), &Accepts).unwrap_err();
    assert_eq!(
        other,
        format!("{FILE_SIGNATURE} was made over another MANIFEST")
    );
    let none = check_signature_bytes(MANIFEST, file.as_bytes(), &NoVerifier).unwrap_err();
    assert!(
        none.starts_with("MANIFEST.sig: this build has no signature verifier"),
        "{none}"
    );
    let bad_form = check_signature_bytes(MANIFEST, b"junk\n", &Accepts).unwrap_err();
    assert!(bad_form.contains("is not a bundle signature"), "{bad_form}");
}
