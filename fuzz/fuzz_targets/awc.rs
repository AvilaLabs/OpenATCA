#![no_main]
use libfuzzer_sys::fuzz_target;

// The whole input is one METAR file: parse then finalize.
fuzz_target!(|data: &[u8]| {
    let (mut t, mut s) = (oa_awc::new_metar_table(), oa_awc::MetarStats::default());
    let _ = oa_awc::parse_metar(data, &mut t, &mut s);
    let _ = oa_awc::finalize_metar(&mut t);
});
