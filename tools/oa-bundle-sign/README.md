# oa-bundle-sign

Signs and verifies a facility bundle's `MANIFEST` (OA-REG-091). Two independent signatures are made over the
same request, ECDSA P-384 with SHA-384 and ML-DSA-87, as the cryptography policy draft asks. Both must verify; a
bundle with one signature, an unknown `key_id`, another `MANIFEST` or an altered signature is refused, each by its
own reason. The format of `MANIFEST.sig`, the request and the verifier trait are in `crates/oa-bundle-sig`, which
the session crate shares.

    oa-bundle-sign keygen DIR KEY_ID                         writes ecdsa-p384.pkcs8 and ml-dsa-87.pkcs8 (new
                                                             files) and prints the trust file lines
    oa-bundle-sign sign BUNDLE KEY_ID ECDSA_KEY MLDSA_KEY    writes BUNDLE/MANIFEST.sig (never replaces one)
    oa-bundle-sign verify BUNDLE TRUST_FILE                  both signatures against the pinned public keys
    oa-bundle-sign version                                   the library's version, its mode and the notice below

`keygen` and `sign` first put who ran them on a chain beside the directory, `DIR.audit` or `BUNDLE.audit`
(OA-AUDIT-022), and write nothing when that cannot be done.

The trust file is `OPENATCA-BUNDLE-TRUST-V1` and one `key<TAB>KEY_ID<TAB>ECDSA hex<TAB>ML-DSA hex` line per key.
The tool refuses to run when the linked library is not in FIPS mode. No key is in the repository: the tests make
theirs in a temporary directory, and production keys belong in the HSM gateway of the cryptography policy.

## What this build is

Built from AWS-LC FIPS 4.2.0 through aws-lc-fips-sys 0.14.2. The validated module is AWS-LC FIPS 4.0.0 (CMVP
5595/5596). The ECDSA, ML-DSA, SHA and bcm.c sources are identical to the certified source (checked 10 Dec against
commit 1276fc7d, archive sha256 33b5443d...); cipher.c, e_aesccm.c, dh.c, p_hkdf.c, p_hmac.c and p_kem.c differ, so
this binary is not the validated module. The signer deployed in the HSM gateway must run the validated module itself
(hazard-log open item BUNDLE-SIGNER-VALIDATED-MODULE).

## Building

This is its own workspace with its own `Cargo.lock`, so the main workspace never builds AWS-LC. The FIPS source
needs cmake and Go, so it is built and tested only by the `bundle-sign` job of `.github/workflows/lane.yml`
(dispatch the lane workflow with `bundle_sign` set), never on the laptop and never in the main `ci` job. The
dependencies are `aws-lc-rs =1.19.0` and `aws-lc-fips-sys =0.14.2`; the job fails if the lock file holds other
versions or checksums, or the non-FIPS `aws-lc-sys`.
