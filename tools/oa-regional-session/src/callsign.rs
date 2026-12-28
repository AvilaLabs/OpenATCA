//! Whether two callsigns name one flight, as the name check of a flight's block reads it, and
//! whether they name another, for which the code join (OA-FLT-093) and the filed address
//! (OA-FLT-095) are refused.

/// The shortest callsign a priority prefix is read before.
const PREFIXED_MIN: usize = 3;

/// The name up to its NUL, without blanks around it.
fn said(name: &[u8; 8]) -> &[u8] {
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    name.get(..end).unwrap_or_default().trim_ascii()
}

/// The letters, and the rest without the zeros that pad its number. A zero before a letter, or the
/// last one, is not padding.
fn parts(name: &[u8]) -> (&[u8], &[u8]) {
    let at = name.iter().position(u8::is_ascii_digit);
    let (letters, number) = name.split_at(at.unwrap_or(name.len()));
    let zeros = number.iter().take_while(|&&c| c == b'0').count();
    match number.get(zeros..) {
        Some(rest) if rest.first().is_some_and(u8::is_ascii_digit) => (letters, rest),
        _ => (letters, number),
    }
}

fn equal(x: &[u8], y: &[u8]) -> bool {
    let ((xl, xn), (yl, yn)) = (parts(x), parts(y));
    xl.eq_ignore_ascii_case(yl) && xn.eq_ignore_ascii_case(yn)
}

/// Whether `long` is `short` with a priority prefix, `L` or `T`, before it.
fn prefixed(long: &[u8], short: &[u8]) -> bool {
    let (letters, number) = parts(short);
    letters.len() + number.len() >= PREFIXED_MIN
        && matches!(long.split_first(), Some((b'L' | b'T' | b'l' | b't', rest)) if equal(rest, short))
}

/// Whether two callsigns name one flight: equal, but for blanks, letter case, zeros that pad the
/// flight number and a priority prefix before one of them. A name not said is no other flight's.
fn same_flight_name(a: &[u8; 8], b: &[u8; 8]) -> bool {
    let (a, b) = (said(a), said(b));
    a.is_empty() || b.is_empty() || equal(a, b) || prefixed(a, b) || prefixed(b, a)
}

/// The digits of a name in order, without the zeros in front.
fn number(name: &[u8]) -> impl Iterator<Item = u8> + '_ {
    let digits = name.iter().copied().filter(u8::is_ascii_digit);
    digits.skip_while(|&digit| digit == b'0')
}

/// Whether the callsign a track says is another flight's than the plan's: both said, not one
/// flight's name, and not one number of two digits or more. An operator may file one designator
/// and say another, or file its own and say the registration, with the flight's number in both.
pub(crate) fn other_flight(plan: &[u8; 8], track: &[u8; 8]) -> bool {
    let (a, b) = (said(plan), said(track));
    let one_number = number(a).eq(number(b)) && number(a).count() >= 2;
    !a.is_empty() && !b.is_empty() && !same_flight_name(plan, track) && !one_number
}

/// Whether the callsign a track says shows it is the plan's flight: both are names, of one flight.
pub(crate) fn says_flight(track: &[u8; 8], plan: &[u8; 8]) -> bool {
    let is_name = |name: &[u8]| !name.is_empty() && name.iter().all(u8::is_ascii_alphanumeric);
    is_name(said(track)) && is_name(said(plan)) && same_flight_name(track, plan)
}

/// Whether two callsigns are the same text, blanks aside.
pub(crate) fn written_alike(a: &[u8; 8], b: &[u8; 8]) -> bool {
    said(a) == said(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> [u8; 8] {
        let mut out = [0u8; 8];
        for (to, from) in out.iter_mut().zip(text.bytes()) {
            *to = from;
        }
        out
    }

    // Derivation: a callsign is the same flight's when it is the other but for blanks, case, zeros
    // that pad its number or a priority prefix before three characters or more. A missing name
    // contradicts nothing; another letter in front, another operator or another number does.
    // REQ: OA-FLT-093, OA-FLT-095
    #[test]
    fn another_flight_s_callsign_is_told_from_the_same_flight_in_another_form() {
        for (plan, said) in [
            ("ABC101", "ABC101"),
            ("ABC101", "abc101"),
            ("ABC101", " ABC101 "),
            ("LN12345", "N12345"),
            ("N12345", "LN12345"),
            ("TN12345", "N12345"),
            ("ABC0101", "ABC101"),
            ("ABC101", "ABC0101"),
            ("ABC007", "LABC7"),
            ("", "ABC101"),
            ("ABC101", ""),
        ] {
            assert!(same_flight_name(&name(plan), &name(said)), "{plan} {said}");
        }
        for (plan, said) in [
            ("ABC101", "ABC102"),
            ("ABC101", "XYZ101"),
            ("ABC1010", "ABC101"),
            ("ABC101", "ABC11"),
            ("ABC101", "ABC 101"),
            ("ABC0", "ABC"),
            ("KN12345", "N12345"),
            ("LAB", "AB"),
            ("N123AB", "ABCD1"),
            ("NAAB1", "N0AAB1"),
        ] {
            assert!(!same_flight_name(&name(plan), &name(said)), "{plan} {said}");
        }
    }

    // Derivation: two names with one number of two digits or more are not taken for two flights;
    // a single digit is too common to say so, and other numbers are other flights.
    // REQ: OA-FLT-093, OA-FLT-095
    #[test]
    fn one_flight_number_of_two_digits_or_more_is_not_another_flight() {
        for (plan, said) in [
            ("ABC907", "XY907"),
            ("ABC907", "N907TX"),
            ("ABC0042", "XY42"),
            ("ABC101", "abc101"),
            ("ABC101", ""),
            ("", "ABC101"),
        ] {
            assert!(!other_flight(&name(plan), &name(said)), "{plan} {said}");
        }
        for (plan, said) in [
            ("ABC1", "XYZ209"),
            ("ABC5", "XY5"),
            ("ABC05", "XY5"),
            ("ABC101", "ABC102"),
            ("ABC101", "XYZ110"),
            ("LAB", "AB"),
        ] {
            assert!(other_flight(&name(plan), &name(said)), "{plan} {said}");
        }
    }

    // REQ: OA-FLT-095
    #[test]
    fn only_a_name_said_shows_a_track_is_the_plans_flight() {
        assert!(says_flight(&name("LABC7"), &name("ABC007")));
        assert!(!says_flight(&name(""), &name("ABC007")));
        assert!(!says_flight(&name("ABC007"), &name("")));
        assert!(!says_flight(&name("A*C"), &name("A*C")));
        assert!(written_alike(&name("ABC1 "), &name("ABC1")));
        assert!(!written_alike(&name("ABC01"), &name("ABC1")));
    }
}
