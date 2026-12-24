//! Every float read from outside the program is checked where it is parsed (OA-TRC-103).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use oa_trace::floatscan::{scan, Allow};
use std::path::Path;

const ALLOW: &[Allow] = &[
    Allow {
        file: "tools/oa-dis-compare/src/args.rs",
        needle: "t.trim().parse::<f64>().ok())",
        reason: "the one float read of a command-line number: the next line gives NaN for a value that is not finite, and the programs refuse NaN",
    },
    Allow {
        file: "tools/oa-ppb/src/card.rs",
        needle: "let v: f64 = s.trim().parse().ok()?;",
        reason: "reads back a figure this tool printed; the next line refuses a value that is not finite",
    },
    Allow {
        file: "tools/oa-ppb/src/row.rs",
        needle: "let v: f64 = s.trim().parse().ok()?;",
        reason: "the one float read of a file field: the next line refuses a value that is not finite",
    },
    Allow {
        file: "tools/oa-trace/src/floatscan.rs",
        needle: "\"parse::<f64>\"",
        reason: "scanner pattern literal describing a raw-read token, not a float conversion",
    },
    Allow {
        file: "tools/oa-trace/src/floatscan.rs",
        needle: "\"parse::<f32>\"",
        reason: "scanner pattern literal describing a raw-read token, not a float conversion",
    },
    Allow {
        file: "tools/oa-trace/src/floatscan.rs",
        needle: "\"f64::from_str\"",
        reason: "scanner pattern literal describing a raw-read token, not a float conversion",
    },
    Allow {
        file: "tools/oa-trace/src/floatscan.rs",
        needle: "\"f32::from_str\"",
        reason: "scanner pattern literal describing a raw-read token, not a float conversion",
    },
    Allow {
        file: "tools/oa-trace/src/floatscan.rs",
        needle: "\"f64::from_bits\"",
        reason: "scanner pattern literal describing a raw-read token, not a float conversion",
    },
    Allow {
        file: "tools/oa-trace/src/floatscan.rs",
        needle: "\"f32::from_bits\"",
        reason: "scanner pattern literal describing a raw-read token, not a float conversion",
    },
    Allow {
        file: "tools/oa-trace/src/floatscan.rs",
        needle: "\"f64::from_le_bytes\"",
        reason: "scanner pattern literal describing a raw-read token, not a float conversion",
    },
    Allow {
        file: "tools/oa-trace/src/floatscan.rs",
        needle: "\"f32::from_le_bytes\"",
        reason: "scanner pattern literal describing a raw-read token, not a float conversion",
    },
    Allow {
        file: "tools/oa-trace/src/floatscan.rs",
        needle: "\"f64::from_be_bytes\"",
        reason: "scanner pattern literal describing a raw-read token, not a float conversion",
    },
    Allow {
        file: "tools/oa-trace/src/floatscan.rs",
        needle: "\"f32::from_be_bytes\"",
        reason: "scanner pattern literal describing a raw-read token, not a float conversion",
    },
    Allow {
        file: "tools/oa-trace/src/floatscan.rs",
        needle: "\"f64::from_ne_bytes\"",
        reason: "scanner pattern literal describing a raw-read token, not a float conversion",
    },
    Allow {
        file: "tools/oa-trace/src/floatscan.rs",
        needle: "\"f32::from_ne_bytes\"",
        reason: "scanner pattern literal describing a raw-read token, not a float conversion",
    },
    Allow {
        file: "tools/oa-regional-session/src/surveillance.rs",
        needle: "f32::from_bits(",
        reason: "successor-f32 rounding of a checked nonnegative i64 timestamp delta divided by 1e9; the delta is bounded before this conversion and cannot approach infinity",
    },
    Allow {
        file: "crates/oa-reference-display/src/scope.rs",
        needle: "r95_m: f32::from_bits(scope.r95_m_bits),",
        reason: "the radius of a target in the presentation frame, which the engine states as the bits of an f32 that is not a number when it has none; the target's own check takes NaN as an unknown radius and the draw never reads it as a size",
    },
    Allow {
        file: "tools/oa-regional-session/src/radar_input.rs",
        needle: "text.parse::<f64>().ok().filter(|v| v.is_finite())",
        reason: "the site table's numeric fields pass through finite(), which rejects NaN and infinities before returning them; each is then range-checked by the table parser",
    },
    Allow {
        file: "tools/oa-regional-session/src/msaw_provider/config.rs",
        needle: ".parse()",
        reason: "configuration numeric values pass through finite(), which rejects NaN and infinities before returning them",
    },
    Allow {
        file: "crates/oa-adsb/src/cli.rs",
        needle: "x.trim().parse().ok()",
        reason: "--box: every value is range-checked next (a NaN or infinity is outside, the comparison is false) and a token that fails to parse leaves the count short, which is refused",
    },
    Allow {
        file: "tools/oa-adapt/src/cli.rs",
        needle: ".parse()",
        reason: "--buffer-nm: the product in metres is checked finite and within 0 to the limit on the next lines",
    },
    Allow {
        file: "crates/oa-awc/src/units.rs",
        needle: "body.parse().ok()?",
        reason: "checked finite and within 0 to 100 on the next line",
    },
    Allow {
        file: "crates/oa-display/src/shell/cli.rs",
        needle: "text.parse::<f64>()",
        reason: "the crate's checked helper parse_finite for command-line numbers",
    },
    Allow {
        file: "crates/oa-scope-replay/src/shell/cli.rs",
        needle: "text.parse::<f64>()",
        reason: "the crate's checked helper parse_finite for command-line numbers",
    },
    Allow {
        file: "crates/oa-grib2/src/bits.rs",
        needle: "map(f32::from_bits)",
        reason: "the only caller, the data representation section, refuses a non-finite reference value",
    },
    Allow {
        file: "crates/oa-json/src/lib.rs",
        needle: "self.number_text(n)?.parse().ok()?",
        reason: "as_f64 returns None for a non-finite value on the next line",
    },
    Allow {
        file: "crates/oa-math/src/nan.rs",
        needle: "f32::from_bits(0x7fc0_0000)",
        reason: "the one fixed single-precision NaN, a constant, not read from outside the program",
    },
    Allow {
        file: "crates/oa-math/src/",
        needle: "f64::from_bits(",
        reason: "the elementary functions' own bit-level arithmetic on values they computed or on internal \
                 tables, never on external input; oa-math reads nothing from outside the program",
    },
    Allow {
        file: "crates/oa-geo/src/geodesic.rs",
        needle: "f64::from_bits(0x",
        reason: "the Gauss-Legendre nodes and weights as committed bit patterns: constants in the \
                 source, checked bit for bit against their recomputation by a test; nothing is read \
                 from outside the program",
    },
    Allow {
        file: "crates/oa-nasr/src/row.rs",
        needle: "t.parse::<f64>()",
        reason: "the guard arm accepts only a finite value, after the decimal shape check",
    },
    Allow {
        file: "crates/oa-sensorsim/src/main.rs",
        needle: "v.parse::<f64>()",
        reason: "the guard arm accepts only a finite value",
    },
    Allow {
        file: "crates/oa-tiff/src/tiff.rs",
        needle: "let v = f64::from_bits(",
        reason: "f64_at, the checked reader for tag doubles: a non-finite value is an error",
    },
    Allow {
        file: "crates/oa-tiff/src/tiff.rs",
        needle: "text.parse::<f64>().ok().filter",
        reason: "the crate's checked text helper",
    },
    Allow {
        file: "crates/oa-tiff/src/tiff.rs",
        needle: "text.parse::<f32>().ok().filter",
        reason: "the crate's checked text helper",
    },
    Allow {
        file: "crates/oa-tiff/src/tiff.rs",
        needle: "out.push(f32::from_bits(",
        reason: "raster samples: a non-finite sample is turned into NaN nodata and counted right after decoding",
    },
    Allow {
        file: "crates/oa-wx/src/mrms.rs",
        needle: "let r = f32::from_bits(s.u32(12)?);",
        reason: "the reference value of the packing: the next line refuses a value that is not finite, \
                 not whole or beyond a million",
    },
    Allow {
        file: "crates/oa-runway/src/adaptation.rs",
        needle: "text.parse::<f64>()",
        reason: "finite() immediately rejects parse errors and non-finite final-monitor adaptation numbers",
    },
    Allow {
        file: "tools/oa-fresh-day/src/day_compare.rs",
        needle: "at(e, n).parse::<f64>().ok().filter(|v| v.is_finite())",
        reason: "a value of a record's own alerts.tsv set against the same field of another record; a non-finite value is dropped, so no comparison is made on it",
    },
    Allow {
        file: "crates/oa-ca/src/preset.rs",
        needle: "s.parse::<f64>()",
        reason: "parse_f64 immediately rejects parse errors and non-finite preset minima",
    },
    Allow {
        file: "crates/oa-field-codec/src/lib.rs",
        needle: "Ok(f32::from_bits(",
        reason: "reads back the bits `Enc::f32` wrote, a NaN or an infinity included, since a \
                 tracker read back must be the one written; the bytes are made and read in memory, \
                 and a file that holds them has to check its digest before it decodes",
    },
    Allow {
        file: "crates/oa-field-codec/src/lib.rs",
        needle: "Ok(f64::from_bits(",
        reason: "reads back the bits `Enc::f64` wrote, a NaN or an infinity included, since a \
                 tracker read back must be the one written; the bytes are made and read in memory, \
                 and a file that holds them has to check its digest before it decodes",
    },
];

// REQ: OA-TRC-103
#[test]
fn no_raw_float_read_outside_a_checked_helper_or_the_allowlist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (found, stale) = scan(&root, ALLOW);
    for f in &found {
        eprintln!("{}:{}: {}", f.file, f.line, f.text);
    }
    assert!(
        found.is_empty(),
        "{} raw float reads: parse through the crate's checked helper, or allowlist with a reason",
        found.len()
    );
    assert!(
        stale.is_empty(),
        "allowlist entries match nothing: {stale:?}"
    );
    for a in ALLOW {
        assert!(!a.reason.trim().is_empty(), "{} has no reason", a.file);
    }
}
