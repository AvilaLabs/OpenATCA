#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = oa_grib2::message::decode_stream(data);
    let _ = oa_grib2::message::inspect_stream(data);
    let _ = oa_grib2::message::decode_message(data);
});
