//! `force_scalar` puts the process on the scalar rounds and the digest does not change. This is
//! its own test binary because the choice is process-wide.
#![allow(clippy::unwrap_used)]

use oa_sha256_ni::{force_scalar, hasher, path, sha256, Path};

// REQ: OA-SHA-005
#[test]
fn forcing_the_scalar_path_changes_the_path_and_not_the_digest() {
    let data: Vec<u8> = (0..100_000u32).map(|i| (i * 31 % 251) as u8).collect();
    let before = sha256(&data);
    force_scalar();
    assert_eq!(path(), Path::Scalar);
    assert_eq!(sha256(&data), before);
    let mut h = hasher();
    h.update(&data).unwrap();
    assert_eq!(h.finalize(), before);
    assert_eq!(oa_sha256::sha256(&data), before);
}
