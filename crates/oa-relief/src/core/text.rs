//! The names and the plain text the sign-in and the relief briefing are written in. Core.

/// `text` cut to `max` characters, every character outside printable ASCII shown as `?`.
pub fn clean(text: &str, max: usize) -> String {
    text.chars()
        .take(max)
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .collect()
}

/// A name as typed, without its zero fill.
pub fn name_text(name: &[u8; 8]) -> String {
    let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
    clean(
        String::from_utf8_lossy(name.get(..end).unwrap_or(&[])).trim_end(),
        8,
    )
}

/// A sector, position or controller name: one to eight capital letters or digits, zero filled.
pub fn parse_name(text: &str) -> Result<[u8; 8], String> {
    let bytes = text.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 8
        || !bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Err(format!(
            "{} is not one to eight capital letters or digits",
            clean(text, 12)
        ));
    }
    let mut name = [0u8; 8];
    for (slot, byte) in name.iter_mut().zip(bytes) {
        *slot = *byte;
    }
    Ok(name)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // Derivation: printable ASCII passes, anything else is a question mark, and the cut counts characters.
    // REQ: OA-FLT-066
    #[test]
    fn text_is_cut_and_made_printable() {
        assert_eq!(clean("AB~ \u{7f}\u{e9}Z", 99), "AB~ ??Z");
        assert_eq!(clean("ABCDEFG", 3), "ABC");
        assert_eq!(clean("\u{e9}\u{e9}\u{e9}", 2), "??");
        assert_eq!(clean("", 5), "");
    }

    // Derivation: a name is read up to its zero fill and trimmed, at most eight characters.
    // REQ: OA-FLT-066
    #[test]
    fn a_name_reads_up_to_its_zero_fill() {
        assert_eq!(name_text(b"ALPHA\0\0\0"), "ALPHA");
        assert_eq!(name_text(b"ABCDEFGH"), "ABCDEFGH");
        assert_eq!(name_text(b"AB \0\0\0\0\0"), "AB");
        assert_eq!(name_text(&[0; 8]), "");
        assert_eq!(name_text(&[b'A', 0, b'B', 0, 0, 0, 0, 0]), "A");
    }

    // Derivation: one to eight capital letters or digits, zero filled, and nothing else.
    // REQ: OA-FLT-066
    #[test]
    fn a_name_is_one_to_eight_capitals_or_digits() {
        assert_eq!(parse_name("A").unwrap(), *b"A\0\0\0\0\0\0\0");
        assert_eq!(parse_name("AZ09").unwrap(), *b"AZ09\0\0\0\0");
        assert_eq!(parse_name("ABCDEFGH").unwrap(), *b"ABCDEFGH");
        for bad in ["", "ABCDEFGHI", "abc", "A B", "A-B", "\u{c9}"] {
            assert!(
                parse_name(bad)
                    .unwrap_err()
                    .ends_with("is not one to eight capital letters or digits"),
                "{bad}"
            );
        }
        assert_eq!(
            parse_name("a\u{e9}").unwrap_err(),
            "a? is not one to eight capital letters or digits"
        );
    }
}
