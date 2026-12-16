//! The one place a number from the command line is read as a float.

/// The float in `text`, or NaN when there is none, it is not a number or it is not finite. The
/// programs refuse NaN where they check their options, so a bad value is never used.
pub fn number(text: Option<&str>) -> f64 {
    text.and_then(|t| t.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(f64::NAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Derivation: a plain number is read as written; a missing value, a word, an empty string, and
    // the spellings of infinity and not-a-number all give NaN.
    // REQ: OA-DIS-016
    #[test]
    fn only_a_finite_number_is_read() {
        assert!((number(Some(" 2.5 ")) - 2.5).abs() < 1e-12);
        for bad in [
            None,
            Some("x"),
            Some(""),
            Some("inf"),
            Some("-inf"),
            Some("NaN"),
        ] {
            assert!(number(bad).is_nan(), "{bad:?}");
        }
    }
}
