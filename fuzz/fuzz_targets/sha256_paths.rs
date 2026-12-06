#![no_main]
use libfuzzer_sys::fuzz_target;

// The scalar rounds and the hardware rounds (when the CPU has them) must give one digest, for the
// whole message and for it split in two at any byte.
fuzz_target!(|data: &[u8]| {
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
