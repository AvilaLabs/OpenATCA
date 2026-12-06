#![no_main]
use libfuzzer_sys::fuzz_target;

// With `OA_REQUIRE_SHA_NI=1` (set on the x86 CI shard) a CPU that lists `sha_ni` must be on the SHA
// extensions path, so the target compares the two paths and not scalar against scalar.
fn require_sha_ni() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if std::env::var("OA_REQUIRE_SHA_NI").as_deref() != Ok("1") {
            return;
        }
        // seal-allow: a /proc file naming the host CPU's features for the path check; never an input
        let has = std::fs::read_to_string("/proc/cpuinfo").is_ok_and(|text| {
            text.lines()
                .any(|l| l.starts_with("flags") && l.split_whitespace().any(|f| f == "sha_ni"))
        });
        if has {
            assert_eq!(oa_sha256_ni::path(), oa_sha256_ni::Path::ShaNi);
        }
    });
}

// The scalar rounds and the hardware rounds (when the CPU has them) must give one digest, for the
// whole message and for it split in two at any byte.
fuzz_target!(|data: &[u8]| {
    require_sha_ni();
    let scalar = {
        let mut h = oa_sha256::Sha256::new();
        let _ = h.update(data);
        h.finalize()
    };
    assert_eq!(oa_sha256_ni::sha256(data), scalar);
    let cut = data.first().map_or(0, |b| usize::from(*b) % (data.len() + 1));
    let (head, tail) = data.split_at(cut);
    let mut split = oa_sha256_ni::hasher();
    let _ = split.update(head);
    let _ = split.update(tail);
    assert_eq!(split.finalize(), scalar);
});
