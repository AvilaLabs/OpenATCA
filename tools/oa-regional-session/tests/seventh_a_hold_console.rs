//! A word of a hold entry given twice is refused by name, whichever word it is.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use oa_regional_session::hold_console::parse_hold;

fn parse(line: &str) -> Result<(), String> {
    let fields: Vec<_> = line.split_ascii_whitespace().collect();
    parse_hold(&fields).expect("a hold verb").map(|_| ())
}

// REQ: OA-FLT-061
#[test]
fn a_hold_word_given_twice_is_refused_and_named() {
    let whole = "HOLD FIX=KUBBS CRS=270 TURN=R LEG=60S";
    assert_eq!(parse(whole), Ok(()));
    for (word, again) in [
        ("FIX", "FIX=KUBBS"),
        ("CRS", "CRS=90"),
        ("TURN", "TURN=L"),
        ("LEG", "LEG=2.5NM"),
        ("ALT", "ALT=5000"),
        ("EFC", "EFC=1230"),
    ] {
        let optional = matches!(word, "ALT" | "EFC");
        let first = if optional {
            format!("{whole} {again}")
        } else {
            whole.to_owned()
        };
        assert_eq!(
            parse(&format!("{first} {again}")),
            Err(format!("HOLD {word} is given twice")),
            "{word}"
        );
    }
}
