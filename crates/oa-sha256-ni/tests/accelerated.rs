//! The hardware rounds against the scalar rounds (OA-SHA-005): the same digest for every message
//! length from 0 to 1,100 bytes, for random buffers up to 40 MB, for the NIST vectors, and for a
//! message split at any point. Where the CPU has no SHA extensions both sides are the scalar path
//! and the test still holds; `path()` is printed so a run says which it was.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oa_sha256::Sha256;
use oa_sha256_ni::{hasher, path, sha256, Path};

/// The plain `oa-sha256` hasher, which never leaves the scalar rounds.
fn scalar(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data).unwrap();
    h.finalize()
}

fn random(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn hex(d: &[u8; 32]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

// REQ: OA-SHA-005
#[test]
fn nist_vectors_match_on_both_paths() {
    eprintln!("sha-256 path: {}", path().name());
    let million_a = vec![b'a'; 1_000_000];
    let cases: [(&[u8], &str); 4] = [
        (
            b"",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            b"abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
        (
            &million_a,
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
        ),
    ];
    for (message, want) in cases {
        assert_eq!(hex(&sha256(message)), want);
        assert_eq!(hex(&scalar(message)), want);
    }
    let long = b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu";
    let want = "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1";
    assert_eq!(hex(&sha256(long)), want);
    assert_eq!(hex(&scalar(long)), want);
}

// REQ: OA-SHA-005
#[test]
fn every_length_from_0_to_1100_matches() {
    let data = random(1_100, 0x9e37_79b9_7f4a_7c15);
    for len in 0..=1_100 {
        assert_eq!(sha256(&data[..len]), scalar(&data[..len]), "length {len}");
    }
}

// REQ: OA-SHA-005
#[test]
fn a_message_split_anywhere_matches() {
    let data = random(300, 7);
    let whole = scalar(&data);
    for cut in 0..=data.len() {
        let mut h = hasher();
        h.update(&data[..cut]).unwrap();
        h.update(&data[cut..]).unwrap();
        assert_eq!(h.finalize(), whole, "cut {cut}");
    }
}

// REQ: OA-SHA-005
#[test]
fn random_buffers_up_to_40_mb_match() {
    for (i, len) in [4_096, 65_537, 1_000_003, 8_294_400 * 4, 40_000_000]
        .into_iter()
        .enumerate()
    {
        let data = random(len, 0x1234_5678 + i as u64);
        assert_eq!(sha256(&data), scalar(&data), "length {len}");
    }
}

// REQ: OA-SHA-005
#[test]
fn the_path_is_named() {
    assert!(matches!(path(), Path::Scalar | Path::ShaNi));
    assert_eq!(Path::Scalar.name(), "scalar");
    assert_eq!(Path::ShaNi.name(), "sha-ni");
}

/// Whether the host CPU lists the SHA extensions.
fn cpu_has_sha_ni() -> bool {
    // seal-allow: a /proc file naming the host CPU's features for the path check; never an input
    std::fs::read_to_string("/proc/cpuinfo").is_ok_and(|text| {
        text.lines()
            .any(|line| line.starts_with("flags") && line.split_whitespace().any(|f| f == "sha_ni"))
    })
}

// With `OA_REQUIRE_SHA_NI=1` (set on the x86 CI jobs) a CPU that lists `sha_ni` must be on the SHA
// extensions path, so a detection fault cannot leave both sides of the comparison scalar and still
// pass. Without the variable, or on a CPU without them, only the path is printed.
// REQ: OA-SHA-005
#[test]
fn a_cpu_with_the_sha_extensions_is_on_them_when_required() {
    let has = cpu_has_sha_ni();
    eprintln!("cpu sha_ni: {has}; path: {}", path().name());
    if std::env::var("OA_REQUIRE_SHA_NI").as_deref() == Ok("1") && has {
        assert_eq!(path(), Path::ShaNi);
    }
}
