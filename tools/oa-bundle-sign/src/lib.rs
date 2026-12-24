//! Signs and verifies a facility bundle's `MANIFEST` (OA-REG-091). Two independent signatures over
//! the same request, ECDSA P-384 with SHA-384 and ML-DSA-87 (cryptography policy draft); both must
//! verify and there is no fallback to one. The format is the `oa-bundle-sig` crate's. This crate
//! is built apart from the main workspace (see README.md).

use aws_lc_rs::pkcs8::Document;
use aws_lc_rs::signature::{
    EcdsaKeyPair, KeyPair, PqdsaKeyPair, UnparsedPublicKey, ECDSA_P384_SHA384_ASN1,
    ECDSA_P384_SHA384_ASN1_SIGNING, ML_DSA_87, ML_DSA_87_SIGNING,
};
use oa_audit_log::offline::{chain_beside, plain, record_then};
use oa_bundle_sig::{
    check_signature_bytes, hex, signing_request, unhex, BundleSignature, BundleVerifier,
    FILE_MANIFEST, FILE_SIGNATURE, MAX_MANIFEST_BYTES, MAX_SIGNATURE_FILE_BYTES,
};
use std::io::Read;
use std::path::Path;

/// The file of the trusted public keys, one line per key.
pub const TRUST_MAGIC: &str = "OPENATCA-BUNDLE-TRUST-V1";
const MAX_TRUST_FILE_BYTES: usize = 64 * 1024;
const MAX_KEY_FILE_BYTES: usize = 16 * 1024;
const MAX_TRUSTED_KEYS: usize = 64;
/// Bytes of an uncompressed P-384 point (`04 || x || y`).
const ECDSA_PUBLIC_KEY_BYTES: usize = 97;
/// Bytes of an ML-DSA-87 public key.
const MLDSA_PUBLIC_KEY_BYTES: usize = 2592;
/// Bytes of an ML-DSA-87 signature.
const MLDSA_SIGNATURE_BYTES: usize = 4627;

/// What this build is, in the words the owner fixed on 10 Dec 2026. It is printed by `version` and is
/// the text of the README's notice; nothing here may say more.
pub const BUILD_NOTICE: &str = "Built from AWS-LC FIPS 4.2.0 through aws-lc-fips-sys 0.14.2. The validated module is AWS-LC FIPS 4.0.0 (CMVP 5595/5596). The ECDSA, ML-DSA, SHA and bcm.c sources are identical to the certified source (checked 10 Dec against commit 1276fc7d, archive sha256 33b5443d...); cipher.c, e_aesccm.c, dh.c, p_hkdf.c, p_hmac.c and p_kem.c differ, so this binary is not the validated module.";

/// The module's version and mode as the linked library reports them, with [`BUILD_NOTICE`].
pub fn version_text() -> String {
    format!(
        "AWS-LC {} ({})\n{BUILD_NOTICE}\n",
        aws_lc_rs::awslc_version(),
        match aws_lc_rs::try_fips_mode() {
            Ok(()) => "FIPS mode on",
            Err(_) => "FIPS mode off",
        }
    )
}

/// Refuses to run unless the linked library is in its FIPS mode: there is no fallback to a library
/// that is not.
fn require_fips_mode() -> Result<(), String> {
    aws_lc_rs::try_fips_mode()
        .map_err(|e| format!("the cryptographic library is not in FIPS mode: {e}"))
}

fn read_bounded(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    let (file, len) =
        oa_sealed::open_regular(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let cap = u64::try_from(max).map_err(|_| "byte limit width".to_owned())?;
    if len > cap {
        return Err(format!("{}: over its byte limit", path.display()));
    }
    let mut bytes = Vec::new();
    file.take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() > max {
        return Err(format!("{}: grew beyond its byte limit", path.display()));
    }
    Ok(bytes)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    oa_sealed::refuse(path)?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// A new key pair of each algorithm: the PKCS#8 documents and the public keys.
// A7.2: cold struct, size guard waived; one per run.
pub struct GeneratedKeys {
    pub ecdsa_pkcs8: Vec<u8>,
    pub mldsa_pkcs8: Vec<u8>,
    pub ecdsa_public: Vec<u8>,
    pub mldsa_public: Vec<u8>,
}

/// Generates the two key pairs.
pub fn generate_keys() -> Result<GeneratedKeys, String> {
    require_fips_mode()?;
    let ecdsa = EcdsaKeyPair::generate(&ECDSA_P384_SHA384_ASN1_SIGNING)
        .map_err(|_| "ECDSA P-384 key generation failed".to_owned())?;
    let mldsa = PqdsaKeyPair::generate(&ML_DSA_87_SIGNING)
        .map_err(|_| "ML-DSA-87 key generation failed".to_owned())?;
    let document = |d: Result<Document, aws_lc_rs::error::Unspecified>, what: &str| {
        d.map(|d| d.as_ref().to_vec())
            .map_err(|_| format!("{what} key serialization failed"))
    };
    Ok(GeneratedKeys {
        ecdsa_pkcs8: document(ecdsa.to_pkcs8v1(), "ECDSA P-384")?,
        mldsa_pkcs8: document(mldsa.to_pkcs8v1(), "ML-DSA-87")?,
        ecdsa_public: ecdsa.public_key().as_ref().to_vec(),
        mldsa_public: mldsa.public_key().as_ref().to_vec(),
    })
}

/// The line of a trust file for a key: `key`, the key id and the two public keys in hex.
pub fn trust_line(key_id: &str, keys: &GeneratedKeys) -> String {
    format!(
        "key\t{key_id}\t{}\t{}\n",
        hex(&keys.ecdsa_public),
        hex(&keys.mldsa_public)
    )
}

/// Writes the two private key files and returns the trust line. Both files are new; an existing
/// file is refused.
pub fn keygen(dir: &Path, key_id: &str) -> Result<String, String> {
    let keys = generate_keys()?;
    let line = trust_line(key_id, &keys);
    let fields = format!(
        "key_id\t{}\ntrust_line_sha256\t{}\n",
        plain(key_id),
        oa_sha256::to_hex(&oa_sha256::sha256(line.as_bytes()))
    );
    record_then(
        &chain_beside(dir)?,
        oa_audit_core::KEYS_MADE,
        &fields,
        || {
            write_new(&dir.join("ecdsa-p384.pkcs8"), &keys.ecdsa_pkcs8)?;
            write_new(&dir.join("ml-dsa-87.pkcs8"), &keys.mldsa_pkcs8)
        },
    )?;
    Ok(line)
}

/// Signs the request of `MANIFEST` with both keys.
pub fn sign_manifest(
    manifest: &[u8],
    key_id: &str,
    ecdsa_pkcs8: &[u8],
    mldsa_pkcs8: &[u8],
) -> Result<BundleSignature, String> {
    require_fips_mode()?;
    let request = signing_request(manifest);
    let ecdsa = EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_ASN1_SIGNING, ecdsa_pkcs8)
        .map_err(|_| "the ECDSA P-384 key file is not a P-384 PKCS#8 key".to_owned())?;
    let mldsa = PqdsaKeyPair::from_pkcs8(&ML_DSA_87_SIGNING, mldsa_pkcs8)
        .map_err(|_| "the ML-DSA-87 key file is not an ML-DSA-87 PKCS#8 key".to_owned())?;
    let rng = aws_lc_rs::rand::SystemRandom::new();
    let ecdsa_signature = ecdsa
        .sign(&rng, &request)
        .map_err(|_| "ECDSA P-384 signing failed".to_owned())?
        .as_ref()
        .to_vec();
    let mut mldsa_signature = vec![0u8; MLDSA_SIGNATURE_BYTES];
    let written = mldsa
        .sign(&request, &mut mldsa_signature)
        .map_err(|_| "ML-DSA-87 signing failed".to_owned())?;
    mldsa_signature.truncate(written);
    let signature = BundleSignature {
        key_id: key_id.to_owned(),
        request_sha256: oa_sha256::sha256(&request),
        signatures: [ecdsa_signature, mldsa_signature],
    };
    // The file must read back in its own form before anyone is given it.
    BundleSignature::parse(signature.text().as_bytes())?;
    Ok(signature)
}

/// Signs the bundle in `dir`: reads its `MANIFEST`, writes `MANIFEST.sig` beside it. An existing
/// `MANIFEST.sig` is refused.
pub fn sign_bundle(
    dir: &Path,
    key_id: &str,
    ecdsa_key: &Path,
    mldsa_key: &Path,
) -> Result<(), String> {
    let manifest = read_bounded(&dir.join(FILE_MANIFEST), MAX_MANIFEST_BYTES)?;
    let ecdsa = read_bounded(ecdsa_key, MAX_KEY_FILE_BYTES)?;
    let mldsa = read_bounded(mldsa_key, MAX_KEY_FILE_BYTES)?;
    let signature = sign_manifest(&manifest, key_id, &ecdsa, &mldsa)?;
    let text = signature.text();
    let fields = format!(
        "key_id\t{}\nmanifest_sha256\t{}\nsignature_sha256\t{}\n",
        plain(key_id),
        oa_sha256::to_hex(&oa_sha256::sha256(&manifest)),
        oa_sha256::to_hex(&oa_sha256::sha256(text.as_bytes()))
    );
    record_then(
        &chain_beside(dir)?,
        oa_audit_core::BUNDLE_SIGNED,
        &fields,
        || write_new(&dir.join(FILE_SIGNATURE), text.as_bytes()),
    )
}

/// The public keys of one trusted key id.
// A7.2: cold struct, size guard waived.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TrustedKey {
    key_id: String,
    ecdsa_public: Vec<u8>,
    mldsa_public: Vec<u8>,
}

/// A verifier with the public keys pinned in a trust file. It accepts a signature only when its
/// `key_id` is a pinned key and both signatures verify against that key's two public keys.
// A7.2: cold struct, size guard waived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedVerifier {
    keys: Vec<TrustedKey>,
}

impl PinnedVerifier {
    /// Reads a trust file: its format line, then one `key<TAB>key_id<TAB>ECDSA hex<TAB>ML-DSA hex`
    /// line for each key, in the exact form, refused whole otherwise.
    pub fn parse(text: &str) -> Result<PinnedVerifier, String> {
        let bad = |what: String| format!("trust file: {what}");
        let mut lines = text.split_inclusive('\n');
        let first = lines.next().and_then(|l| l.strip_suffix('\n'));
        if first != Some(TRUST_MAGIC) {
            return Err(bad("is not a bundle trust file".to_owned()));
        }
        let mut keys: Vec<TrustedKey> = Vec::new();
        for (n, line) in lines.enumerate() {
            let at = n + 2;
            let line = line
                .strip_suffix('\n')
                .ok_or_else(|| bad(format!("line {at} has no line end")))?;
            let fields: Vec<&str> = line.split('\t').collect();
            let (Some(&"key"), Some(&key_id), Some(&ecdsa), Some(&mldsa), None) = (
                fields.first(),
                fields.get(1),
                fields.get(2),
                fields.get(3),
                fields.get(4),
            ) else {
                return Err(bad(format!(
                    "line {at} is not key, key_id, ECDSA key, ML-DSA key"
                )));
            };
            if key_id.is_empty()
                || key_id.len() > 64
                || !key_id.bytes().all(|b| b.is_ascii_graphic())
            {
                return Err(bad(format!(
                    "line {at}: key_id is not 1 to 64 printable characters"
                )));
            }
            if keys.iter().any(|k| k.key_id == key_id) {
                return Err(bad(format!("line {at}: key_id {key_id} is listed twice")));
            }
            if keys.len() >= MAX_TRUSTED_KEYS {
                return Err(bad(format!("more than {MAX_TRUSTED_KEYS} keys")));
            }
            let ecdsa_public = unhex(ecdsa)
                .filter(|b| b.len() == ECDSA_PUBLIC_KEY_BYTES)
                .ok_or_else(|| bad(format!("line {at}: the ECDSA P-384 key is not {ECDSA_PUBLIC_KEY_BYTES} bytes of lower-case hex")))?;
            let mldsa_public = unhex(mldsa)
                .filter(|b| b.len() == MLDSA_PUBLIC_KEY_BYTES)
                .ok_or_else(|| bad(format!("line {at}: the ML-DSA-87 key is not {MLDSA_PUBLIC_KEY_BYTES} bytes of lower-case hex")))?;
            keys.push(TrustedKey {
                key_id: key_id.to_owned(),
                ecdsa_public,
                mldsa_public,
            });
        }
        if keys.is_empty() {
            return Err(bad("holds no key".to_owned()));
        }
        Ok(PinnedVerifier { keys })
    }

    /// Reads the trust file at `path`.
    pub fn from_file(path: &Path) -> Result<PinnedVerifier, String> {
        let bytes = read_bounded(path, MAX_TRUST_FILE_BYTES)?;
        let text =
            std::str::from_utf8(&bytes).map_err(|_| "trust file: not UTF-8 text".to_owned())?;
        PinnedVerifier::parse(text)
    }
}

impl BundleVerifier for PinnedVerifier {
    fn verify(&self, request: &[u8], signature: &BundleSignature) -> Result<(), String> {
        require_fips_mode()?;
        let key = self
            .keys
            .iter()
            .find(|k| k.key_id == signature.key_id)
            .ok_or_else(|| format!("key_id {} is not a trusted key", signature.key_id))?;
        let [ecdsa_signature, mldsa_signature] = &signature.signatures;
        UnparsedPublicKey::new(&ECDSA_P384_SHA384_ASN1, &key.ecdsa_public)
            .verify(request, ecdsa_signature)
            .map_err(|_| "the ECDSA-P384-SHA384 signature does not verify".to_owned())?;
        UnparsedPublicKey::new(&ML_DSA_87, &key.mldsa_public)
            .verify(request, mldsa_signature)
            .map_err(|_| "the ML-DSA-87 signature does not verify".to_owned())
    }
}

/// Verifies the bundle in `dir`: its `MANIFEST.sig` is in form, was made over this `MANIFEST`, and
/// both signatures verify against the trust file. The bundle's other files are the session
/// crate's `regional-bundle verify`.
pub fn verify_bundle(dir: &Path, trust: &Path) -> Result<(), String> {
    let verifier = PinnedVerifier::from_file(trust)?;
    let manifest = read_bounded(&dir.join(FILE_MANIFEST), MAX_MANIFEST_BYTES)
        .map_err(|e| format!("{FILE_MANIFEST}: {e}"))?;
    let signature_path = dir.join(FILE_SIGNATURE);
    let bytes = match read_bounded(&signature_path, MAX_SIGNATURE_FILE_BYTES) {
        Ok(bytes) => bytes,
        Err(_) if !signature_path.exists() => {
            return Err(format!(
                "{FILE_SIGNATURE} is missing: the bundle is not signed"
            ));
        }
        Err(error) => return Err(format!("{FILE_SIGNATURE}: {error}")),
    };
    check_signature_bytes(&manifest, &bytes, &verifier)
}
