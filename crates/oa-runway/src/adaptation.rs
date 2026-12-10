//! Versioned per-facility parallel-final adaptation data. Core: parses a bounded canonical body
//! into plain values and derives a final-monitor pair from the geographic landing thresholds the
//! shell copies out of the adapted NASR/CIFP model. File access, the model lookup and the
//! manifest checks stay in the shell.
//!
//! The body is `OAFM-1`, then `facility=`, then zero or more `pair=` lines. A body with no pair
//! line is a facility that runs no final monitor. Every value of a pair is stated; nothing is
//! defaulted, so the file shows what ran.

use crate::final_monitor::{
    prepare_pair, FinalCourseInput, FinalMonitorConfig, FinalPair, PrepareError,
};
use crate::plane::{plane_new, plane_origin, to_local, Geo, Local};
use crate::runway::{EndName, END_NAME_LEN};

/// The longest adaptation body, bytes. A pair line is under 160 bytes; this holds the pair limit
/// with room, and the manifest binds the exact bytes.
pub const FINAL_ADAPTATION_MAX_BYTES: usize = 4_096;
/// The most pairs one facility's adaptation names.
pub const MAX_PAIRS: usize = 8;
/// The longest facility or airport identifier, bytes.
pub const IDENT_BYTES: usize = 8;
/// The shortest distance between the two landing thresholds of one runway, metres, below which
/// the runway has no usable direction. Our own choice, about 3,300 ft: no published runway that
/// carries a parallel approach is shorter.
pub const MIN_THRESHOLD_SPAN_M: f64 = 1_000.0;
/// Bounds of the centerline extension, metres, as `centerline_final_from_runway` accepts them.
const EXTENSION_MIN_M: f64 = 100.0;
const EXTENSION_MAX_M: f64 = 16_000.0;
const LOOKAHEAD_MAX_MS: u64 = 60_000;
const UPDATE_MAX_MS: u64 = 4_800;

/// One adapted pair: two landing ends of one airport and the values its monitor runs on.
#[derive(Clone, Copy, Debug, PartialEq)]
// A7.2: cold adaptation data, bounded by the companion component schema.
pub struct PairSpec {
    pub airport: [u8; IDENT_BYTES],
    pub airport_len: u8,
    pub first_end: EndName,
    pub second_end: EndName,
    pub config: FinalMonitorConfig,
    /// How far the centerline extends outward from each landing threshold, metres.
    pub extension_m: f64,
}

/// The parallel-final pairs issued for one facility. The package manifest separately binds these
/// exact bytes to the facility, adaptation version and SHA-256.
#[derive(Clone, Copy, Debug, PartialEq)]
// A7.2: cold adaptation data, bounded by the companion component schema.
pub struct FinalAdaptation {
    pub facility: [u8; IDENT_BYTES],
    pub facility_len: u8,
    pub pairs: [PairSpec; MAX_PAIRS],
    pub n_pairs: usize,
}

impl PairSpec {
    /// The airport identifier as text.
    pub fn airport_str(&self) -> &str {
        core::str::from_utf8(
            self.airport
                .get(..usize::from(self.airport_len))
                .unwrap_or(&[]),
        )
        .unwrap_or("")
    }
}

impl FinalAdaptation {
    /// The pairs named, in file order.
    pub fn pairs(&self) -> &[PairSpec] {
        self.pairs.get(..self.n_pairs).unwrap_or(&[])
    }
}

fn is_ident(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= IDENT_BYTES
        && text
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn end_name(text: &str) -> Result<EndName, &'static str> {
    let bytes = text.as_bytes();
    let valid = (2..=END_NAME_LEN).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    if !valid {
        return Err("final adaptation runway end");
    }
    let mut name = [0u8; END_NAME_LEN];
    for (slot, byte) in name.iter_mut().zip(bytes) {
        *slot = *byte;
    }
    Ok(name)
}

/// The runway end at the other end of the same runway, from its designator: the number turned
/// half a circle (`27` to `09`) and the side swapped (`L` and `R`; `C` stays). `None` for a name
/// that is not a numbered runway end, so a named end that cannot be paired is refused.
pub fn reciprocal_end(name: EndName) -> Option<EndName> {
    let [tens, ones, suffix] = name;
    if !tens.is_ascii_digit() || !ones.is_ascii_digit() {
        return None;
    }
    let number = u32::from(tens - b'0') * 10 + u32::from(ones - b'0');
    if !(1..=36).contains(&number) {
        return None;
    }
    let other = (number + 17) % 36 + 1;
    let swapped = match suffix {
        0 => 0,
        b'L' => b'R',
        b'R' => b'L',
        b'C' => b'C',
        _ => return None,
    };
    let other_tens = u8::try_from(other / 10).ok()?;
    let other_ones = u8::try_from(other % 10).ok()?;
    Some([b'0' + other_tens, b'0' + other_ones, swapped])
}

fn keyed<'a>(field: Option<&'a str>, key: &str) -> Result<&'a str, &'static str> {
    field
        .and_then(|text| text.strip_prefix(key))
        .and_then(|text| text.strip_prefix('='))
        .ok_or("final adaptation pair field")
}

fn finite(text: &str) -> Result<f64, &'static str> {
    let value = text.parse::<f64>().map_err(|_| "final adaptation number")?;
    if value.is_finite() {
        Ok(value)
    } else {
        Err("final adaptation number")
    }
}

fn pair_spec(line: &str) -> Result<PairSpec, &'static str> {
    let mut fields = line.split(',');
    let airport = fields.next().ok_or("final adaptation airport")?;
    if !is_ident(airport) {
        return Err("final adaptation airport");
    }
    let first_end = end_name(fields.next().ok_or("final adaptation runway end")?)?;
    let second_end = end_name(fields.next().ok_or("final adaptation runway end")?)?;
    if first_end == second_end {
        return Err("final adaptation pair names one runway end twice");
    }
    let ntz_width_ft = finite(keyed(fields.next(), "ntz_ft")?)?;
    let lookahead_ms = keyed(fields.next(), "lookahead_ms")?
        .parse::<u64>()
        .map_err(|_| "final adaptation number")?;
    let update_ms = keyed(fields.next(), "update_ms")?
        .parse::<u64>()
        .map_err(|_| "final adaptation number")?;
    let minimum_separation_ft = finite(keyed(fields.next(), "min_separation_ft")?)?;
    let extension_m = finite(keyed(fields.next(), "extension_m")?)?;
    if fields.next().is_some() {
        return Err("final adaptation pair has too many fields");
    }
    if !(1..=LOOKAHEAD_MAX_MS).contains(&lookahead_ms)
        || !(1..=UPDATE_MAX_MS).contains(&update_ms)
        || !(EXTENSION_MIN_M..=EXTENSION_MAX_M).contains(&extension_m)
        || ntz_width_ft <= 0.0
        || minimum_separation_ft <= 0.0
    {
        return Err("final adaptation value out of range");
    }
    let mut airport_bytes = [0u8; IDENT_BYTES];
    for (slot, byte) in airport_bytes.iter_mut().zip(airport.bytes()) {
        *slot = byte;
    }
    Ok(PairSpec {
        airport: airport_bytes,
        airport_len: u8::try_from(airport.len()).map_err(|_| "final adaptation airport")?,
        first_end,
        second_end,
        config: FinalMonitorConfig {
            ntz_width_ft,
            lookahead_ns: lookahead_ms * 1_000_000,
            update_ns: update_ms * 1_000_000,
            minimum_separation_ft,
        },
        extension_m,
    })
}

/// Parses the `OAFM-1` body. Lines and keys have fixed order, an unknown field, a duplicate pair
/// or a byte that is not printable ASCII is refused, and every number is range-checked here; the
/// geometry checks are the ones `prepare_pair` makes when the shell derives each pair.
pub fn final_adaptation_parse(
    bytes: &[u8],
    expected_facility: &str,
) -> Result<FinalAdaptation, AdaptationError> {
    parse_body(bytes, expected_facility).map_err(|reason| AdaptationError {
        reason,
        line: if reason == ENCODING {
            first_bad_line(bytes)
        } else {
            None
        },
    })
}

/// The reason given for bytes over the limit, unterminated, or not printable ASCII.
const ENCODING: &str = "final adaptation byte limit or encoding";

/// Why an adaptation body was refused. A body with a byte that is not printable ASCII or a line
/// break (any byte that is not UTF-8 is one) also names the 1-based line of the first such byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdaptationError {
    pub reason: &'static str,
    pub line: Option<u32>,
}

impl core::fmt::Display for AdaptationError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.line {
            Some(line) => write!(f, "{}, line {line}", self.reason),
            None => f.write_str(self.reason),
        }
    }
}

/// The 1-based line of the first byte that is not printable ASCII or a line break.
fn first_bad_line(bytes: &[u8]) -> Option<u32> {
    let at = bytes
        .iter()
        .position(|b| *b != b'\n' && !(0x20..=0x7e).contains(b))?;
    let breaks = bytes.get(..at)?.iter().filter(|b| **b == b'\n').count();
    u32::try_from(breaks).ok()?.checked_add(1)
}

fn parse_body(bytes: &[u8], expected_facility: &str) -> Result<FinalAdaptation, &'static str> {
    if bytes.is_empty()
        || bytes.len() > FINAL_ADAPTATION_MAX_BYTES
        || !bytes.ends_with(b"\n")
        || !bytes
            .iter()
            .all(|b| *b == b'\n' || (0x20..=0x7e).contains(b))
    {
        return Err(ENCODING);
    }
    let text = core::str::from_utf8(bytes).map_err(|_| "final adaptation encoding")?;
    let mut lines = text.lines();
    if lines.next() != Some("OAFM-1") {
        return Err("final adaptation header");
    }
    let facility = lines
        .next()
        .and_then(|line| line.strip_prefix("facility="))
        .ok_or("final adaptation facility")?;
    if facility != expected_facility || !is_ident(facility) {
        return Err("final adaptation facility mismatch or invalid identifier");
    }
    let empty = PairSpec {
        airport: [0; IDENT_BYTES],
        airport_len: 0,
        first_end: [0; END_NAME_LEN],
        second_end: [0; END_NAME_LEN],
        config: FinalMonitorConfig {
            ntz_width_ft: 0.0,
            lookahead_ns: 0,
            update_ns: 0,
            minimum_separation_ft: 0.0,
        },
        extension_m: 0.0,
    };
    let mut pairs = [empty; MAX_PAIRS];
    let mut n_pairs = 0usize;
    for line in lines {
        let spec = line
            .strip_prefix("pair=")
            .ok_or("unknown final adaptation field")?;
        let parsed = pair_spec(spec)?;
        let prior = pairs.get(..n_pairs).ok_or("final adaptation pair count")?;
        if prior.iter().any(|other| {
            other.airport_str() == parsed.airport_str() && ends_overlap(other, &parsed)
        }) {
            return Err("final adaptation pair repeats a runway end");
        }
        let slot = pairs
            .get_mut(n_pairs)
            .ok_or("final adaptation pair count")?;
        *slot = parsed;
        n_pairs += 1;
    }
    let mut facility_bytes = [0u8; IDENT_BYTES];
    for (slot, byte) in facility_bytes.iter_mut().zip(facility.bytes()) {
        *slot = byte;
    }
    Ok(FinalAdaptation {
        facility: facility_bytes,
        facility_len: u8::try_from(facility.len()).map_err(|_| "final adaptation facility")?,
        pairs,
        n_pairs,
    })
}

/// Whether two pairs of one airport share a landing end: one end may belong to one monitor only,
/// so an alert names one pair.
fn ends_overlap(a: &PairSpec, b: &PairSpec) -> bool {
    a.first_end == b.first_end
        || a.first_end == b.second_end
        || a.second_end == b.first_end
        || a.second_end == b.second_end
}

/// One landing end of a pair as the shell read it out of the adapted model: its landing threshold
/// and the landing threshold of the reciprocal end of the same runway, which gives the runway's
/// direction. Cold caller input.
#[derive(Clone, Copy, Debug, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct ThresholdEnd {
    pub runway_id: u32,
    pub end_name: EndName,
    pub threshold: Geo,
    pub opposite: Geo,
}

/// Derive the pair geometry from two landing ends. The projection plane is the tangent plane at
/// the mean of the four thresholds; each course runs from the outer fix, `extension_m` back along
/// the runway from its landing threshold on the side away from the reciprocal end, to that
/// threshold. The extension is an
/// engineering geometry endpoint, not a published fix. Every refusal is `prepare_pair`'s, or
/// `BadEndpoint` for a threshold the plane cannot place or a runway shorter than
/// [`MIN_THRESHOLD_SPAN_M`].
pub fn prepare_threshold_pair(
    first: ThresholdEnd,
    second: ThresholdEnd,
    extension_m: f64,
    config: FinalMonitorConfig,
) -> Result<FinalPair, PrepareError> {
    if !extension_m.is_finite() || !(EXTENSION_MIN_M..=EXTENSION_MAX_M).contains(&extension_m) {
        return Err(PrepareError::BadEndpoint);
    }
    let points = [
        first.threshold,
        first.opposite,
        second.threshold,
        second.opposite,
    ];
    let lat = points.iter().map(|g| g.lat_deg).sum::<f64>() / 4.0;
    let lon = points.iter().map(|g| g.lon_deg).sum::<f64>() / 4.0;
    let plane = plane_new(lat, lon).ok_or(PrepareError::BadEndpoint)?;
    let course = |end: ThresholdEnd| -> Result<FinalCourseInput, PrepareError> {
        let threshold = to_local(&plane, end.threshold).ok_or(PrepareError::BadEndpoint)?;
        let opposite = to_local(&plane, end.opposite).ok_or(PrepareError::BadEndpoint)?;
        let dx = threshold.east_m - opposite.east_m;
        let dy = threshold.north_m - opposite.north_m;
        let span = oa_math::hypot(dx, dy);
        if !span.is_finite() || span < MIN_THRESHOLD_SPAN_M {
            return Err(PrepareError::BadEndpoint);
        }
        Ok(FinalCourseInput {
            runway_id: end.runway_id,
            end_name: end.end_name,
            // The aircraft lands toward the reciprocal end, so the outer fix lies behind the
            // landing threshold, on the side away from it.
            outer_fix: Local {
                east_m: threshold.east_m + dx / span * extension_m,
                north_m: threshold.north_m + dy / span * extension_m,
            },
            threshold,
        })
    };
    let mut pair = prepare_pair(course(first)?, course(second)?, config)?;
    pair.projection_origin = Some(plane_origin(&plane));
    Ok(pair)
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unwrap_used,
        clippy::expect_used
    )]

    use super::parse_body as final_adaptation_parse;
    use super::*;
    use crate::final_monitor::{
        prepare_centerline_pair, RunwayFinalSelection, DEFAULT_CENTERLINE_EXTENSION_M,
        DEFAULT_CONFIG,
    };
    use crate::runway::{build_runway, DeclaredFt, EndInput, RunwayInput};

    const BODY: &[u8] = b"OAFM-1\nfacility=ZAU\npair=KORD,27L,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000\n";

    fn geo(lat_deg: f64, lon_deg: f64) -> Geo {
        Geo { lat_deg, lon_deg }
    }

    // NASR 2026-10-29 APT_RWY_END landing thresholds of KORD (no displacement on these four ends),
    // the values `kord_parallel_pair_uses_public_runway_geometry` builds its runways from.
    fn kord(end: &str) -> Geo {
        match end {
            "27R" => geo(42.0028308, -87.89908325),
            "09L" => geo(42.00283205, -87.92667608),
            "27L" => geo(41.98390033, -87.89015488),
            "09R" => geo(41.98389366, -87.93156908),
            _ => panic!("no such KORD end"),
        }
    }

    fn end(id: u32, name: &str, threshold: Geo, opposite: Geo) -> ThresholdEnd {
        ThresholdEnd {
            runway_id: id,
            end_name: end_name(name).unwrap(),
            threshold,
            opposite,
        }
    }

    fn kord_ends() -> (ThresholdEnd, ThresholdEnd) {
        (
            end(1, "27L", kord("27L"), kord("09R")),
            end(2, "27R", kord("27R"), kord("09L")),
        )
    }

    fn config() -> FinalMonitorConfig {
        FinalMonitorConfig {
            update_ns: 1_000_000_000,
            ..DEFAULT_CONFIG
        }
    }

    fn parse(text: &str) -> Result<FinalAdaptation, &'static str> {
        final_adaptation_parse(text.as_bytes(), "ZAU")
    }

    // Mutation killed: ignore a field, drop the unit scaling, or reorder the two ends.
    // REQ: OA-RWY-014
    #[test]
    fn a_body_names_its_pairs_with_every_value_stated() {
        let parsed = final_adaptation_parse(BODY, "ZAU").unwrap();
        assert_eq!(parsed.n_pairs, 1);
        assert_eq!(&parsed.facility[..usize::from(parsed.facility_len)], b"ZAU");
        let pair = parsed.pairs()[0];
        assert_eq!(pair.airport_str(), "KORD");
        assert_eq!(pair.first_end, *b"27L");
        assert_eq!(pair.second_end, *b"27R");
        assert_eq!(pair.config.ntz_width_ft, 2_000.0);
        assert_eq!(pair.config.lookahead_ns, 10_000_000_000);
        assert_eq!(pair.config.update_ns, 1_000_000_000);
        assert_eq!(pair.config.minimum_separation_ft, 3_100.0);
        assert_eq!(pair.extension_m, 10_000.0);
    }

    // Mutation killed: treat a body with no pair as a refusal, or read a pair that is not there.
    // REQ: OA-RWY-014
    #[test]
    fn a_body_with_no_pair_is_a_facility_with_no_final_monitor() {
        let parsed = parse("OAFM-1\nfacility=ZAU\n").unwrap();
        assert_eq!(parsed.n_pairs, 0);
        assert!(parsed.pairs().is_empty());
    }

    // Mutation killed: accept a second pair, a pair at the capacity edge or one past it.
    // REQ: OA-RWY-014
    #[test]
    fn pairs_are_bounded_and_keep_file_order() {
        let mut text = String::from("OAFM-1\nfacility=ZAU\n");
        for index in 0..MAX_PAIRS {
            let first = format!("{:02}L", index * 2 + 1);
            let second = format!("{:02}R", index * 2 + 2);
            text.push_str(&format!("pair=KORD,{first},{second},ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000\n"));
        }
        let parsed = parse(&text).unwrap();
        assert_eq!(parsed.n_pairs, MAX_PAIRS);
        assert_eq!(parsed.pairs()[MAX_PAIRS - 1].first_end, *b"15L");
        assert_eq!(parsed.pairs()[0].second_end, *b"02R");
        text.push_str("pair=KMDW,04L,04R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000\n");
        assert_eq!(parse(&text), Err("final adaptation pair count"));
    }

    // Derivation: a byte that is not printable ASCII is refused with the 1-based line that holds
    // the first one; a body whose only fault is its length or end of line names no line.
    // REQ: OA-RWY-014
    #[test]
    fn a_byte_that_is_not_text_is_refused_with_its_line() {
        // Line starts of BODY: 0, 7 and 20.
        for (line, at) in [(1u32, 2usize), (2, 9), (3, 22)] {
            let mut bytes = BODY.to_vec();
            bytes[at] = 0xff;
            let error = super::final_adaptation_parse(&bytes, "ZAU").expect_err("refused");
            assert_eq!(error.line, Some(line));
            assert_eq!(
                error.to_string(),
                format!("final adaptation byte limit or encoding, line {line}")
            );
        }
        let error =
            super::final_adaptation_parse(b"OAFM-1\nfacility=ZAU", "ZAU").expect_err("refused");
        assert_eq!(error.line, None);
    }

    // Mutation killed: drop any one of the body checks; each case below fails one check only.
    // REQ: OA-RWY-014
    #[test]
    fn a_body_is_refused_for_each_malformed_part() {
        let pair = |tail: &str| format!("OAFM-1\nfacility=ZAU\npair={tail}\n");
        let good = "KORD,27L,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000";
        assert!(parse(&pair(good)).is_ok());
        let cases: [(String, &str); 24] = [
            (String::new(), "final adaptation byte limit or encoding"),
            (
                "OAFM-1\nfacility=ZAU".into(),
                "final adaptation byte limit or encoding",
            ),
            (
                "OAFM-1\nfacility=ZAU\n\u{e9}\n".into(),
                "final adaptation byte limit or encoding",
            ),
            (
                "OAFM-1\nfacility=ZAU\n\t\n".into(),
                "final adaptation byte limit or encoding",
            ),
            ("OAFM-2\nfacility=ZAU\n".into(), "final adaptation header"),
            ("OAFM-1\n".into(), "final adaptation facility"),
            (
                "OAFM-1\nfacility=ZMP\n".into(),
                "final adaptation facility mismatch or invalid identifier",
            ),
            (
                "OAFM-1\nfacility=zau\n".into(),
                "final adaptation facility mismatch or invalid identifier",
            ),
            (
                "OAFM-1\nfacility=ZAU\nextra=1\n".into(),
                "unknown final adaptation field",
            ),
            (pair("kord,27L,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000"), "final adaptation airport"),
            (pair("KORDKORDK,27L,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000"), "final adaptation airport"),
            (pair("KORD,27L"), "final adaptation runway end"),
            (pair("KORD,27,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000").replace("27,", "2,"), "final adaptation runway end"),
            (pair("KORD,27L,27L,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000"), "final adaptation pair names one runway end twice"),
            (pair("KORD,27L,27R,width=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000"), "final adaptation pair field"),
            (pair("KORD,27L,27R,ntz_ft=wide,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000"), "final adaptation number"),
            (pair("KORD,27L,27R,ntz_ft=inf,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000"), "final adaptation number"),
            (pair("KORD,27L,27R,ntz_ft=2000,lookahead_ms=10.5,update_ms=1000,min_separation_ft=3100,extension_m=10000"), "final adaptation number"),
            (pair("KORD,27L,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100"), "final adaptation pair field"),
            (pair("KORD,27L,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000,x=1"), "final adaptation pair has too many fields"),
            (pair("KORD,27L,27R,ntz_ft=0,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000"), "final adaptation value out of range"),
            (pair("KORD,27L,27R,ntz_ft=2000,lookahead_ms=0,update_ms=1000,min_separation_ft=3100,extension_m=10000"), "final adaptation value out of range"),
            (pair("KORD,27L,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=4801,min_separation_ft=3100,extension_m=10000"), "final adaptation value out of range"),
            (pair("KORD,27L,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=99"), "final adaptation value out of range"),
        ];
        for (text, reason) in cases {
            assert_eq!(parse(&text), Err(reason), "{text:?}");
        }
    }

    // Mutation killed: move any numeric range edge by one.
    // REQ: OA-RWY-014
    #[test]
    fn numeric_values_are_accepted_at_their_edges_only() {
        let with = |ntz: &str, look: &str, update: &str, sep: &str, ext: &str| {
            parse(&format!("OAFM-1\nfacility=ZAU\npair=KORD,27L,27R,ntz_ft={ntz},lookahead_ms={look},update_ms={update},min_separation_ft={sep},extension_m={ext}\n"))
        };
        assert!(with("0.5", "1", "1", "0.5", "100").is_ok());
        assert!(with("2000", "60000", "4800", "3100", "16000").is_ok());
        assert!(with("2000", "60001", "1000", "3100", "10000").is_err());
        assert!(with("2000", "10000", "4801", "3100", "10000").is_err());
        assert!(with("2000", "10000", "1000", "0", "10000").is_err());
        assert!(with("2000", "10000", "1000", "3100", "16001").is_err());
        assert!(with("-1", "10000", "1000", "3100", "10000").is_err());
    }

    // Mutation killed: overlap test that compares only some ends, or ignores the airport.
    // REQ: OA-RWY-014
    #[test]
    fn one_landing_end_belongs_to_one_pair_at_one_airport() {
        let line = |airport: &str, a: &str, b: &str| {
            format!("pair={airport},{a},{b},ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000\n")
        };
        let two = |a: String, b: String| parse(&format!("OAFM-1\nfacility=ZAU\n{a}{b}"));
        let repeat = Err("final adaptation pair repeats a runway end");
        assert_eq!(
            two(line("KORD", "27L", "27R"), line("KORD", "27L", "28R")),
            repeat
        );
        assert_eq!(
            two(line("KORD", "27L", "27R"), line("KORD", "28L", "27L")),
            repeat
        );
        assert_eq!(
            two(line("KORD", "27L", "27R"), line("KORD", "27R", "28R")),
            repeat
        );
        assert_eq!(
            two(line("KORD", "27L", "27R"), line("KORD", "28L", "27R")),
            repeat
        );
        assert!(two(line("KORD", "27L", "27R"), line("KORD", "28L", "28R")).is_ok());
        assert!(two(line("KORD", "27L", "27R"), line("KMDW", "27L", "27R")).is_ok());
    }

    // Mutation killed: each arm of the reciprocal, the number wrap and the side swap.
    // REQ: OA-RWY-014
    #[test]
    fn a_runway_end_pairs_with_its_reciprocal() {
        for (name, other) in [
            (*b"27L", Some(*b"09R")),
            (*b"09R", Some(*b"27L")),
            (*b"27R", Some(*b"09L")),
            (*b"27C", Some(*b"09C")),
            (*b"36\0", Some(*b"18\0")),
            (*b"18\0", Some(*b"36\0")),
            (*b"01\0", Some(*b"19\0")),
            (*b"19\0", Some(*b"01\0")),
            (*b"35R", Some(*b"17L")),
            (*b"00L", None),
            (*b"37L", None),
            (*b"27X", None),
            (*b"2A\0", None),
            // `:` is the byte after `9`: a non-digit that would read as the number 10.
            (*b"0:\0", None),
            (*b"N\0\0", None),
        ] {
            assert_eq!(reciprocal_end(name), other, "{name:?}");
        }
    }

    // Mutation killed: reverse the inbound direction, change the plane or the extension.
    // The oracle is the pair `prepare_centerline_pair` makes from the runways built out of the same
    // NASR rows, in a plane about the airport reference point; the cross-course numbers agree
    // although the two planes have different origins.
    // REQ: OA-RWY-014
    #[test]
    fn kord_thresholds_give_the_same_pair_as_the_built_runways() {
        let (first, second) = kord_ends();
        let pair = prepare_threshold_pair(first, second, 10_000.0, config()).unwrap();
        let reference_plane = plane_new(41.97694027, -87.90814972).unwrap();
        let built = |a: (&'static str, f64, f64), b: (&'static str, f64, f64), length| {
            let end = |name: &'static str, lat, lon, alignment| EndInput {
                name,
                true_alignment_deg: Some(alignment),
                position: Some(geo(lat, lon)),
                displaced_position: None,
                displaced_len_ft: None,
                elev_ft: None,
                displaced_elev_ft: None,
                declared: DeclaredFt::default(),
                cifp_threshold: None,
            };
            build_runway(
                &reference_plane,
                &RunwayInput {
                    length_ft: Some(length),
                    width_ft: Some(150.0),
                    a: end(a.0, a.1, a.2, 270.0),
                    b: end(b.0, b.1, b.2, 90.0),
                },
            )
            .unwrap()
        };
        let runway_27r = built(
            ("27R", 42.0028308, -87.89908325),
            ("09L", 42.00283205, -87.92667608),
            7_500.0,
        );
        let runway_27l = built(
            ("27L", 41.98390033, -87.89015488),
            ("09R", 41.98389366, -87.93156908),
            11_260.0,
        );
        let oracle = prepare_centerline_pair(
            RunwayFinalSelection {
                runway_id: 1,
                runway: &runway_27l,
                end_name: *b"27L",
            },
            RunwayFinalSelection {
                runway_id: 2,
                runway: &runway_27r,
                end_name: *b"27R",
            },
            DEFAULT_CENTERLINE_EXTENSION_M,
            config(),
        )
        .unwrap();
        assert_eq!(pair.id, oracle.id);
        assert_eq!(pair.ntz_half_width_m, oracle.ntz_half_width_m);
        assert!((pair.course_length_m - oracle.course_length_m).abs() < 0.5);
        assert!((pair.max_r95_m - oracle.max_r95_m).abs() < 2.0);
        // Both axes point west (inbound on 270); within a tenth of a degree of each other.
        assert!((pair.axis_east - oracle.axis_east).abs() < 2.0e-3);
        assert!((pair.axis_north - oracle.axis_north).abs() < 2.0e-3);
        assert!(pair.axis_east < -0.99);
        // The projection origin is the mean of the four thresholds, not the airport reference.
        let origin = pair.projection_origin.unwrap();
        assert!((origin.lat_deg - 41.99336).abs() < 1.0e-4);
        assert!((origin.lon_deg + 87.9114).abs() < 1.0e-3);
        assert_eq!(pair.lookahead_ns, 10_000_000_000);
        assert_eq!(pair.update_ns, 1_000_000_000);
    }

    // Mutation killed: skip any one of the geometric refusals or return a different one.
    // REQ: OA-RWY-018
    #[test]
    fn a_pair_the_core_refuses_is_refused_with_its_reason() {
        let (first, second) = kord_ends();
        let refuse = |f: ThresholdEnd, s: ThresholdEnd, ext: f64, cfg: FinalMonitorConfig| {
            prepare_threshold_pair(f, s, ext, cfg).unwrap_err()
        };
        // 2,000 ft NTZ is allowed; a 3,000 m minimum separation is above the 2.1 km spacing.
        let wide = FinalMonitorConfig {
            minimum_separation_ft: 10_000.0,
            ..config()
        };
        assert_eq!(
            refuse(first, second, 10_000.0, wide),
            PrepareError::TooClose
        );
        let fat = FinalMonitorConfig {
            ntz_width_ft: 7_500.0,
            ..config()
        };
        assert_eq!(
            refuse(first, second, 10_000.0, fat),
            PrepareError::ZoneConsumesSeparation
        );
        assert_eq!(
            refuse(first, first, 10_000.0, config()),
            PrepareError::SameRunway
        );
        let bad_config = FinalMonitorConfig {
            ntz_width_ft: 0.0,
            ..config()
        };
        assert_eq!(
            refuse(first, second, 10_000.0, bad_config),
            PrepareError::BadConfig
        );
        // 27R's course turned by 10 degrees is no longer parallel.
        let turned = end(2, "27R", kord("27R"), geo(41.9, -87.95));
        assert_eq!(
            refuse(first, turned, 10_000.0, config()),
            PrepareError::CourseNotParallel
        );
    }

    // Mutation killed: accept a runway under the span bound, an extension outside its range, or an
    // unplaceable threshold.
    // REQ: OA-RWY-018
    #[test]
    fn a_threshold_the_plane_cannot_place_or_a_short_runway_is_a_bad_endpoint() {
        let (first, second) = kord_ends();
        let bad = PrepareError::BadEndpoint;
        for extension in [99.9, 16_000.1, f64::NAN, f64::INFINITY] {
            assert_eq!(
                prepare_threshold_pair(first, second, extension, config()),
                Err(bad)
            );
        }
        assert!(prepare_threshold_pair(first, second, 100.0, config()).is_ok());
        assert!(prepare_threshold_pair(first, second, 16_000.0, config()).is_ok());
        // About 900 m between the two landing thresholds of 27R: too short to give a direction.
        let short = end(2, "27R", kord("27R"), geo(42.0028308, -87.8890));
        assert_eq!(
            prepare_threshold_pair(first, short, 10_000.0, config()),
            Err(bad)
        );
        // A threshold 30 km away is beyond the plane's 20 km extent.
        let far = end(2, "27R", geo(42.3, -87.89908325), kord("09L"));
        assert_eq!(
            prepare_threshold_pair(first, far, 10_000.0, config()),
            Err(bad)
        );
        let nowhere = end(2, "27R", geo(f64::NAN, 0.0), kord("09L"));
        assert_eq!(
            prepare_threshold_pair(first, nowhere, 10_000.0, config()),
            Err(bad)
        );
    }

    // Mutation killed: two refusals sharing one reason text.
    // REQ: OA-RWY-018
    #[test]
    fn every_refusal_has_its_own_reason() {
        let all = [
            PrepareError::BadConfig,
            PrepareError::SameRunway,
            PrepareError::BadEndpoint,
            PrepareError::CourseNotParallel,
            PrepareError::TooClose,
            PrepareError::ZoneConsumesSeparation,
            PrepareError::RunwayEndMissing,
        ];
        for (index, a) in all.iter().enumerate() {
            assert!(!a.reason().is_empty());
            for b in &all[index + 1..] {
                assert_ne!(a.reason(), b.reason());
            }
        }
    }

    // Mutation killed: move the byte limit by one in either direction, or let an oversize body
    // through to the checks after it.
    // REQ: OA-RWY-014
    #[test]
    fn the_byte_limit_is_exact() {
        let body = |len: usize| {
            let mut bytes = vec![b'x'; len - 1];
            bytes.push(b'\n');
            bytes
        };
        let limit = "final adaptation byte limit or encoding";
        assert_eq!(
            final_adaptation_parse(&body(FINAL_ADAPTATION_MAX_BYTES), "ZAU"),
            Err("final adaptation header")
        );
        assert_eq!(
            final_adaptation_parse(&body(FINAL_ADAPTATION_MAX_BYTES + 1), "ZAU"),
            Err(limit)
        );
        assert_eq!(final_adaptation_parse(&[], "ZAU"), Err(limit));
        assert_eq!(
            final_adaptation_parse(b"OAFM-1\nfacility=ZAU", "ZAU"),
            Err(limit)
        );
        assert_eq!(
            final_adaptation_parse(b"OAFM-1\n\tfacility=ZAU\n", "ZAU"),
            Err(limit)
        );
    }

    // Mutation killed: take the outer fix on the wrong side along the north axis (the KORD
    // runways are east-west, so only a north-south pair sees it), or lose the corridor width.
    // REQ: OA-RWY-014, OA-RWY-018
    #[test]
    fn a_north_south_pair_is_inbound_from_the_north() {
        // 18L and 18R land southward: thresholds at 42.00 N, their reciprocal ends 3.3 km south.
        let ends = (
            end(1, "18L", geo(42.0, -87.9), geo(41.97, -87.9)),
            end(2, "18R", geo(42.0, -87.8745), geo(41.97, -87.8745)),
        );
        let pair = prepare_threshold_pair(ends.0, ends.1, 5_000.0, config()).unwrap();
        assert!(pair.axis_north < -0.999, "{}", pair.axis_north);
        assert!(pair.axis_east.abs() < 0.01);
        let plane = plane_new(pair.projection_origin.unwrap().lat_deg, -87.887).unwrap();
        let at = |lat_deg: f64| {
            let local = to_local(&plane, geo(lat_deg, -87.887)).unwrap();
            crate::final_monitor::in_final_corridor(&pair, local.east_m, local.north_m)
        };
        // 4 km north of the thresholds is on the final, 4 km south (on the runways) is not.
        assert!(at(42.0 + 4_000.0 / 111_195.0));
        assert!(!at(42.0 - 4_000.0 / 111_195.0));
        // The 5 km extension reaches 5 km north and no further.
        assert!(at(42.0 + 4_900.0 / 111_195.0));
        assert!(!at(42.0 + 5_100.0 / 111_195.0));
        assert!((pair.corridor_half_width_m - 2_100.0).abs() < 60.0);
    }
}
