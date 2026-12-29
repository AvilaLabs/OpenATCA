#![no_main]
use libfuzzer_sys::fuzz_target;

// A readsb / adsb.lol trace file (JSON bytes) through the trace decoder, with the ZAU box and
// with a filter that keeps everything.
/// A box of one region, so the fuzzer meets rows outside it too.
const BOX: oa_adsb::Filter = oa_adsb::Filter {
    lat_min_e7: 385_000_000,
    lat_max_e7: 465_000_000,
    lon_min_e7: -935_000_000,
    lon_max_e7: -835_000_000,
    from_ns: i64::MIN,
    to_ns: i64::MAX,
};

fuzz_target!(|data: &[u8]| {
    let all = oa_adsb::Filter {
        lat_min_e7: i32::MIN,
        lat_max_e7: i32::MAX,
        lon_min_e7: i32::MIN,
        lon_max_e7: i32::MAX,
        from_ns: i64::MIN,
        to_ns: i64::MAX,
    };
    for f in [&BOX, &all] {
        let mut out = oa_adsb::Reports::default();
        let mut st = oa_adsb::Stats::default();
        let _ = oa_adsb::decode_trace(data, f, &mut out, &mut st);
    }
});
