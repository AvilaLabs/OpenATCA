//! The ADS-B emergency/priority status (row w2-69, OA-ADSB-179). Core (pure).
//!
//! Two sources of one fact. The 56-bit ME field of a DF17 squawk-and-status message (type code
//! 28, subtype 1; RTCA DO-260B 2.2.3.2.7.8.1, ICAO Annex 10 Vol IV) carries a 3-bit emergency
//! state and the 13-bit Mode A identity; readsb reads it into the `emergency` key of the aircraft
//! object, which the day archives hold as text. This crate reads archives, so [`status_of_name`]
//! is what the product's input reaches; [`status_of_me`] is the decoder of the message itself, for
//! a feed that carries raw frames.

/// The 3-bit emergency state values: 0 none, 1 general emergency, 2 lifeguard or medical,
/// 3 minimum fuel, 4 no communications, 5 unlawful interference, 6 downed aircraft, 7 reserved.
pub const STATUS_NONE: u8 = 0;
pub const STATUS_GENERAL: u8 = 1;
pub const STATUS_LIFEGUARD: u8 = 2;
pub const STATUS_MINIMUM_FUEL: u8 = 3;
pub const STATUS_NO_COMMUNICATIONS: u8 = 4;
pub const STATUS_UNLAWFUL_INTERFERENCE: u8 = 5;
pub const STATUS_DOWNED_AIRCRAFT: u8 = 6;
pub const STATUS_RESERVED: u8 = 7;

/// Type code and subtype of the message: `28` in the top five bits of the first ME octet, `1` in
/// the next three.
const TYPE_CODE: u8 = 28;
const SUBTYPE_EMERGENCY: u8 = 1;

/// What a squawk-and-status message states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmergencyMessage {
    /// One of the `STATUS_*` values.
    pub status: u8,
    /// The Mode A code the message carries, as the 12-bit value of its four octal digits
    /// (`0o7700` is 4032).
    pub squawk: u16,
}

/// Reads a 56-bit ME field. `None` when it is not type code 28 subtype 1 (another message, or
/// the reserved subtype 0 and 2 to 7).
pub fn status_of_me(me: &[u8; 7]) -> Option<EmergencyMessage> {
    let [b0, b1, b2, ..] = *me;
    if b0 >> 3 != TYPE_CODE || b0 & 7 != SUBTYPE_EMERGENCY {
        return None;
    }
    let status = b1 >> 5;
    // Bits 12 to 24: C1 A1 C2 A2 C4 A4 X B1 D1 B2 D2 B4 D4, as in the identity field of DF5.
    let id = (u16::from(b1 & 0x1f) << 8) | u16::from(b2);
    let bit = |n: u32| (id >> (12 - n)) & 1;
    let (c1, a1, c2, a2, c4, a4) = (bit(0), bit(1), bit(2), bit(3), bit(4), bit(5));
    let (b1_, d1, b2_, d2, b4, d4) = (bit(7), bit(8), bit(9), bit(10), bit(11), bit(12));
    let a = a4 << 2 | a2 << 1 | a1;
    let b = b4 << 2 | b2_ << 1 | b1_;
    let c = c4 << 2 | c2 << 1 | c1;
    let d = d4 << 2 | d2 << 1 | d1;
    Some(EmergencyMessage {
        status,
        squawk: a << 9 | b << 6 | c << 3 | d,
    })
}

/// Reads the `emergency` text of readsb's aircraft object (`emergency_enum_string`): `none`,
/// `general`, `lifeguard`, `minfuel`, `nordo`, `unlawful`, `downed`, `reserved`. `None` for any
/// other text: an unknown name is never read as a status.
pub fn status_of_name(name: &str) -> Option<u8> {
    Some(match name {
        "none" => STATUS_NONE,
        "general" => STATUS_GENERAL,
        "lifeguard" => STATUS_LIFEGUARD,
        "minfuel" => STATUS_MINIMUM_FUEL,
        "nordo" => STATUS_NO_COMMUNICATIONS,
        "unlawful" => STATUS_UNLAWFUL_INTERFERENCE,
        "downed" => STATUS_DOWNED_AIRCRAFT,
        "reserved" => STATUS_RESERVED,
        _ => return None,
    })
}
