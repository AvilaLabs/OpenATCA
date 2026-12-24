//! The facilities of the tests of the interfacility exchange.

use oa_regional_session::interfacility::Facility;

/// A facility and the feed's code for it.
pub fn facility(name: [u8; 4]) -> Facility {
    let code = match &name {
        b"KZMP" => "ZMP",
        b"KZDC" => "ZDC",
        _ => "ZWG",
    };
    Facility::new(name, &[code]).expect("a facility")
}
