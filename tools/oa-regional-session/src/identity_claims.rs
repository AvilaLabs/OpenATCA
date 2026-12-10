//! When two addresses claiming one callsign is worth a tag (OA-TRK-448, row w2-63). Pure rules,
//! shared by the live session's `CS2?` tag and the measurement of a recorded hour
//! ([`crate::identity_measure`]).

/// The US military address block, 0xAE0000 to 0xAFFFFF (ICAO Annex 10 Vol III allocation to the
/// United States, of which the AE and AF blocks are the military's).
pub const MIL_FIRST: u32 = 0xAE_0000;
/// The last address of the block.
pub const MIL_LAST: u32 = 0xAF_FFFF;
/// Two military aircraft nearer than this, metres, are a formation or an element pair: 5 nm. Ours:
/// element spacing measured up to 2.6 km on the real 17 Nov 2026 hour, with margin; JO 7110.65
/// treats a standard formation as one aircraft.
pub const FORMATION_M: f64 = 5.0 * 1_852.0;

/// The callsign's text, up to the first NUL, trailing spaces removed.
fn text(callsign: &[u8; 8]) -> &[u8] {
    let n = callsign.iter().position(|&b| b == 0).unwrap_or(8);
    let mut t = callsign.get(..n).unwrap_or_default();
    while let [rest @ .., b' '] = t {
        t = rest;
    }
    t
}

/// Whether the callsign has a shape a real one has: an airline callsign (three letters, a digit,
/// then up to three letters or digits), a US registration (N, a digit 1 to 9, then up to four
/// letters or digits), five letters (a foreign registration without its hyphen) or a military
/// tactical callsign (4 to 6 letters, then 1 to 3 digits, 7 characters at most: `BLEED31`,
/// `FFAB123`). Capital letters only. Anything else (`00000000`, `TEST`, `VFR`, `N`, `AAAAAAA`) is
/// not a callsign for the rule.
#[must_use]
pub fn callsign_usable(callsign: &[u8; 8]) -> bool {
    let t = text(callsign);
    let letter = |b: &u8| b.is_ascii_uppercase();
    let digit = |b: &u8| b.is_ascii_digit();
    let alnum = |b: &u8| letter(b) || digit(b);
    let airline = t.len() >= 4
        && t.len() <= 7
        && t.iter().take(3).all(letter)
        && t.get(3).is_some_and(digit)
        && t.iter().skip(4).all(alnum);
    let us_registration = t.len() >= 2
        && t.len() <= 6
        && t.first() == Some(&b'N')
        && t.get(1).is_some_and(|b| (b'1'..=b'9').contains(b))
        && t.iter().skip(2).all(alnum);
    let five_letters = t.len() == 5 && t.iter().all(letter);
    let letters = t.iter().take_while(|b| letter(b)).count();
    let tactical = t.len() <= 7
        && (4..=6).contains(&letters)
        && (1..=3).contains(&(t.len() - letters))
        && t.iter().skip(letters).all(digit);
    airline || us_registration || five_letters || tactical
}

/// Whether the address is in the US military block.
#[must_use]
pub fn is_us_military(address: u32) -> bool {
    (MIL_FIRST..=MIL_LAST).contains(&address)
}

/// Whether two addresses holding one callsign are a formation: both military and within
/// [`FORMATION_M`] (inclusive) of each other. A distance that is not a number is not a formation.
#[must_use]
pub fn is_formation(a: u32, b: u32, apart_m: f64) -> bool {
    is_us_military(a) && is_us_military(b) && apart_m <= FORMATION_M
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    fn pad(s: &str) -> [u8; 8] {
        let mut out = [0u8; 8];
        out[..s.len()].copy_from_slice(s.as_bytes());
        out
    }

    // Derivation: the airline shape is 3 letters, a digit, up to 3 more letters or digits, so 4 to
    // 7 characters; the US registration is N, 1 to 9, up to 4 more, so 2 to 6; five letters is a
    // foreign registration; the tactical form is 4 to 6 letters then 1 to 3 digits in at most 7
    // characters, so 5 to 7. Each edge is tried once inside and once outside.
    // REQ: OA-TRK-448
    #[test]
    fn the_callsign_shapes_are_accepted_at_their_edges_and_refused_outside_them() {
        for good in [
            "UAL1", "UAL123", "UAL1234", "UAL1ABC", "UAL12AB", "N1", "N898PJ", "N12345", "N9ABCD",
            "ABCDE", "ABCDE   ", "BLEED31", "FFAB123", "GOLD41", "ABCD1", "ABCDEF1", "ABCDE12",
            "ABCD123", "UALA23",
        ] {
            let mut c = pad(good.trim_end());
            if good.ends_with(' ') {
                c[5..8].copy_from_slice(b"   ");
            }
            assert!(callsign_usable(&c), "{good}");
        }
        for bad in [
            "", "N", "N0", "N0123", "N898PJX", "N898PJ1", "UAL", "UA1", "UAL12345", "UAL1ABCD",
            "ABCD1234", "ABCDE123", "ABCDEF12", "ABCDEFG1", "ABCD12E", "00000000", "TEST", "VFR",
            "AAAAAAA", "ABCD", "ABCDEF", "ual123", "UAL 123", "UAL12-3", "1UAL12",
        ] {
            assert!(!callsign_usable(&pad(bad)), "{bad}");
        }
        // Eight characters fill the field and are over every shape.
        assert!(!callsign_usable(b"UAL12345"));
        assert!(!callsign_usable(b"ABCDEFGH"));
    }

    // Derivation: 0xAE0000 and 0xAFFFFF are the first and last military addresses; one either side
    // is not. 5 nm is 9,260 m: a pair at 9,260 m is a formation and one at 9,260.001 m is not.
    // REQ: OA-TRK-448
    #[test]
    fn a_formation_is_two_military_addresses_within_five_nautical_miles() {
        assert!(is_us_military(0xAE_0000) && is_us_military(0xAF_FFFF));
        assert!(!is_us_military(0xAD_FFFF) && !is_us_military(0xB0_0000));
        assert_eq!(FORMATION_M, 9_260.0);
        assert!(is_formation(0xAE_0001, 0xAF_FFFF, 9_260.0));
        assert!(!is_formation(0xAE_0001, 0xAF_FFFF, 9_260.001));
        assert!(!is_formation(0xAE_0001, 0xAD_FFFF, 100.0));
        assert!(!is_formation(0xB0_0000, 0xAE_0001, 100.0));
        assert!(!is_formation(0xAE_0001, 0xAE_0002, f64::NAN));
    }
}
