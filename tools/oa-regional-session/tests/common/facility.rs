//! The facilities of the tests of the interfacility exchange.

use oa_regional_session::interfacility::Facility;

/// A facility and the feed's code for it: the last two letters for one that only takes a place among
/// the neighbours.
pub fn facility(name: [u8; 4]) -> Facility {
    let last = String::from_utf8_lossy(&name[2..]);
    let code = match &name {
        b"KZMP" => "ZMP",
        b"KZDC" => "ZDC",
        b"CZWG" => "ZWG",
        _ => last.as_ref(),
    };
    Facility::new(name, &[code]).expect("a facility")
}
