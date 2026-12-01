//! The committed fuzz seeds (`fuzz/seeds/awc`) through the entry points of the `awc` fuzz target.
//! Each seed is a METAR file. `metar-ok-*` and `metar-real-*` seeds must load with every record
//! accepted, `metar-bad-*` seeds must be refused (a file error, or a record refused by reason),
//! and nothing may panic.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

/// Loads `body` the way the fuzz target does; true if the file loaded and every record in it was
/// accepted.
fn load(body: &[u8]) -> bool {
    let (mut t, mut s) = (oa_awc::new_metar_table(), oa_awc::MetarStats::default());
    let r = oa_awc::parse_metar(body, &mut t, &mut s);
    let _ = oa_awc::finalize_metar(&mut t);
    r.is_ok() && s.accepted == s.records
}

#[test]
fn every_committed_seed_loads_or_is_refused_as_named() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/seeds/awc");
    let (mut accepted, mut refused) = (0, 0);
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    paths.sort();
    for path in &paths {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let data = std::fs::read(path).unwrap();
        assert!(data.len() < 64 * 1024, "{name} is over 64 KiB");
        assert!(name.starts_with("metar-"), "{name}: not a METAR seed");
        let clean = load(&data);
        if name.contains("-ok-") || name.contains("-real-") {
            assert!(clean, "{name} should load with every record accepted");
            accepted += 1;
        } else if name.contains("-bad-") {
            assert!(!clean, "{name} should be refused");
            refused += 1;
        } else {
            panic!("{name}: seed names carry -ok-, -real- or -bad-");
        }
    }
    eprintln!("awc seeds: {accepted} accepted, {refused} refused");
    assert_eq!((accepted, refused), (5, 4));
}
