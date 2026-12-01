#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
//! The committed adsb.lol excerpt (`testdata/adsblol`) is exactly the frames of the source
//! development day received in its window. Needs `OPENATCA_DATA`: the source is
//! `$OPENATCA_DATA/raw/adsblol/2026.11.14/zau-2026.11.14.oaf`, read through the sealed guard.

use oa_feed::frames_in_window;
use oa_sha256::{sha256, to_hex};
use std::path::{Path, PathBuf};

// REQ: OA-FEED-032, OA-FEED-198
#[test]
#[ignore = "needs OPENATCA_DATA real data"]
fn slicing_the_source_day_reproduces_the_committed_adsblol_excerpt() {
    let Some(root) = std::env::var_os("OPENATCA_DATA") else {
        panic!("OPENATCA_DATA is not set: this test needs the real adsb.lol clip");
    };
    let source = PathBuf::from(root).join("raw/adsblol/2026.11.14/zau-2026.11.14.oaf");
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/adsblol");
    let manifest = String::from_utf8(oa_sealed::read(dir.join("MANIFEST.tsv")).unwrap()).unwrap();
    let mut lines = manifest.lines();
    let head: Vec<&str> = lines.next().unwrap().split('\t').collect();
    let row: Vec<&str> = lines.next().unwrap().split('\t').collect();
    let col = |k: &str| row[head.iter().position(|h| *h == k).unwrap()];

    let mut src = oa_sealed::open(&source).unwrap();
    // 2026-11-14T21:00:00Z to 21:05:00Z.
    let (from_ns, to_ns) = (1_794_690_000 * 1_000_000_000, 1_794_690_300 * 1_000_000_000);
    assert_eq!(col("window_from_utc"), "2026-11-14T21:00:00Z");
    assert_eq!(col("window_to_utc"), "2026-11-14T21:05:00Z");
    let mut cut = Vec::new();
    let c = frames_in_window(&mut src, &mut cut, from_ns, to_ns).unwrap();
    eprintln!("{c:?}");
    assert_eq!(c.kept.to_string(), col("frames"));
    assert_eq!(to_hex(&sha256(&cut)), col("sha256"));
    let committed = oa_sealed::read(dir.join(col("file"))).unwrap();
    assert_eq!(cut, committed, "the cut differs from the committed excerpt");
}
