//! Versioned per-facility conflict-alert adaptation data. Core: parses a bounded canonical body
//! into plain values; file access and manifest verification remain in the shell.

use crate::keys::{
    PRESET_FACILITY, PRESET_INHIBIT_MAX_DURATION_NS, PRESET_INHIBIT_MAX_EXTENT_E7,
    PRESET_INHIBIT_MAX_START_AHEAD_NS, PRESET_MAX_ALERT_SUPPRESSION_NS, PRESET_VOLUME,
};
use crate::state::check_volume;
use crate::types::{Area, CaConfig, Volume, MAX_VOLUMES};
use oa_safety::geom::{polygon_new, MAX_VERTICES};
use oa_safety::keys::KeyDoc;

pub const CA_PRESET_MAX_BYTES: usize = 65_536;
pub(crate) const FACILITY_BYTES: usize = 8;

/// The minima and alert-control policy issued for one facility. The package manifest separately
/// binds these exact bytes to the facility, adaptation version and SHA-256.
#[derive(Clone, Copy, Debug, PartialEq)]
// A7.2: cold adaptation data, bounded by the companion component schema.
pub struct CaPreset {
    pub facility: [u8; FACILITY_BYTES],
    pub facility_len: u8,
    pub default_volume: Volume,
    pub volumes: [Volume; MAX_VOLUMES],
    pub n_volumes: usize,
    pub max_alert_suppression_ns: Option<i64>,
    pub allow_military_group_suppression: bool,
    /// Longest conflict-alert area inhibit, from its start. `None`: the facility issued none, so
    /// no area inhibit is admitted.
    pub inhibit_max_duration_ns: Option<i64>,
    /// Farthest an area inhibit may start after the request. `None` as above.
    pub inhibit_max_start_ahead_ns: Option<i64>,
    /// Widest area inhibit, latitude or longitude extent in 1e-7 degree. `None` as above.
    pub inhibit_max_extent_e7: Option<i32>,
}

fn parse_i32(s: &str) -> Result<i32, &'static str> {
    s.parse::<i32>().map_err(|_| "invalid integer")
}

fn parse_f64(s: &str) -> Result<f64, &'static str> {
    let value = s.parse::<f64>().map_err(|_| "invalid number")?;
    if !value.is_finite() {
        return Err("number is not finite");
    }
    Ok(value)
}

fn volume(line: &str) -> Result<Volume, &'static str> {
    let mut fields = line.split(',');
    let kind = fields.next().ok_or("volume kind")?;
    let (area, alt_lo_ft, alt_hi_ft, h_m, v_ft) = match kind {
        "box" => {
            let lat_min_e7 = parse_i32(fields.next().ok_or("box latitude minimum")?)?;
            let lat_max_e7 = parse_i32(fields.next().ok_or("box latitude maximum")?)?;
            let lon_min_e7 = parse_i32(fields.next().ok_or("box longitude minimum")?)?;
            let lon_max_e7 = parse_i32(fields.next().ok_or("box longitude maximum")?)?;
            let low = parse_i32(fields.next().ok_or("altitude minimum")?)?;
            let high = parse_i32(fields.next().ok_or("altitude maximum")?)?;
            let h = parse_f64(fields.next().ok_or("horizontal minimum")?)?;
            let z = parse_f64(fields.next().ok_or("vertical minimum")?)?;
            if fields.next().is_some() {
                return Err("too many box fields");
            }
            (
                Area::Box {
                    lat_min_e7,
                    lat_max_e7,
                    lon_min_e7,
                    lon_max_e7,
                },
                low,
                high,
                h,
                z,
            )
        }
        "polygon" => {
            let low = parse_i32(fields.next().ok_or("altitude minimum")?)?;
            let high = parse_i32(fields.next().ok_or("altitude maximum")?)?;
            let h = parse_f64(fields.next().ok_or("horizontal minimum")?)?;
            let z = parse_f64(fields.next().ok_or("vertical minimum")?)?;
            let mut vertices = [(0i32, 0i32); MAX_VERTICES];
            let mut count = 0usize;
            for field in fields {
                if count >= MAX_VERTICES {
                    return Err("polygon vertex count");
                }
                let (lat, lon) = field.split_once(':').ok_or("polygon vertex separator")?;
                let Some(slot) = vertices.get_mut(count) else {
                    return Err("polygon vertex count");
                };
                *slot = (parse_i32(lat)?, parse_i32(lon)?);
                count += 1;
            }
            let polygon = polygon_new(vertices.get(..count).ok_or("polygon vertices")?)
                .map_err(|_| "invalid polygon")?;
            (Area::Polygon(polygon), low, high, h, z)
        }
        _ => return Err("unknown volume kind"),
    };
    let v = Volume {
        area,
        alt_lo_ft,
        alt_hi_ft,
        h_m,
        v_ft,
    };
    check_volume(&v)?;
    Ok(v)
}

/// Parses the `OACA-PRESET-1` body. Lines and keys have fixed order, duplicate/unknown fields and
/// non-printable bytes are refused, volumes are bounded, and all numeric/geometry checks are the
/// same as `ca_check` uses for live configuration.
pub fn ca_preset_parse(bytes: &[u8], expected_facility: &str) -> Result<CaPreset, PresetError> {
    parse_body(bytes, expected_facility).map_err(|reason| PresetError {
        reason,
        line: if reason == ENCODING {
            first_bad_line(bytes)
        } else {
            None
        },
    })
}

/// The reason given for bytes over the limit, unterminated, or not printable ASCII.
const ENCODING: &str = "preset byte limit or encoding";

/// Why a preset was refused. A body with a byte that is not printable ASCII or a line break (any
/// byte that is not UTF-8 is one) also names the 1-based line that holds the first such byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresetError {
    pub reason: &'static str,
    pub line: Option<u32>,
}

impl core::fmt::Display for PresetError {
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

fn parse_body(bytes: &[u8], expected_facility: &str) -> Result<CaPreset, &'static str> {
    if bytes.is_empty()
        || bytes.len() > CA_PRESET_MAX_BYTES
        || !bytes.ends_with(b"\n")
        || !bytes
            .iter()
            .all(|b| *b == b'\n' || (0x20..=0x7e).contains(b))
    {
        return Err(ENCODING);
    }
    let text = core::str::from_utf8(bytes).map_err(|_| "preset encoding")?;
    let mut lines = text.lines();
    if lines.next() != Some("OACA-PRESET-1") {
        return Err("preset header");
    }
    let facility_line = lines.next().ok_or("preset facility")?;
    let facility = facility_line
        .strip_prefix("facility=")
        .ok_or("preset facility")?;
    if facility != expected_facility
        || !PRESET_FACILITY.admits(facility.len() as f64)
        || !facility
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Err("preset facility mismatch or invalid identifier");
    }
    let default_line = lines.next().ok_or("preset default volume")?;
    let default_spec = default_line
        .strip_prefix("default=")
        .ok_or("preset default volume")?;
    let default_volume = volume(default_spec)?;
    let duration_line = lines.next().ok_or("preset suppression duration")?;
    let duration_text = duration_line
        .strip_prefix("max_alert_suppression_ns=")
        .ok_or("preset suppression duration")?;
    let max_alert_suppression_ns = if duration_text == "none" {
        None
    } else {
        let v = duration_text
            .parse::<i64>()
            .map_err(|_| "preset suppression duration")?;
        if !PRESET_MAX_ALERT_SUPPRESSION_NS.admits(v as f64) {
            return Err("preset suppression duration");
        }
        Some(v)
    };
    let group_line = lines.next().ok_or("preset group policy")?;
    let allow_military_group_suppression =
        match group_line.strip_prefix("allow_military_group_suppression=") {
            Some("true") => true,
            Some("false") => false,
            _ => return Err("preset group policy"),
        };
    // The three area-inhibit limits are optional and keep this order; a preset without them
    // admits no area inhibit (the facility has issued no limit, and none is invented).
    let mut lines = lines.peekable();
    let inhibit_max_duration_ns = inhibit_limit(&mut lines, &PRESET_INHIBIT_MAX_DURATION_NS)?;
    let inhibit_max_start_ahead_ns = inhibit_limit(&mut lines, &PRESET_INHIBIT_MAX_START_AHEAD_NS)?;
    let inhibit_max_extent_e7 = inhibit_limit(&mut lines, &PRESET_INHIBIT_MAX_EXTENT_E7)?
        .map(i32::try_from)
        .transpose()
        .map_err(|_| "preset inhibit policy")?;
    let mut volumes = [default_volume; MAX_VOLUMES];
    let mut n_volumes = 0usize;
    for line in lines {
        let spec = line.strip_prefix("volume=").ok_or("unknown preset field")?;
        if !PRESET_VOLUME.admits((n_volumes + 1) as f64) {
            return Err("preset volume count");
        }
        let slot = volumes.get_mut(n_volumes).ok_or("preset volume count")?;
        *slot = volume(spec)?;
        n_volumes += 1;
    }
    let mut facility_bytes = [0u8; FACILITY_BYTES];
    for (slot, byte) in facility_bytes.iter_mut().zip(facility.bytes()) {
        *slot = byte;
    }
    Ok(CaPreset {
        facility: facility_bytes,
        facility_len: u8::try_from(facility.len()).map_err(|_| "preset facility length")?,
        default_volume,
        volumes,
        n_volumes,
        max_alert_suppression_ns,
        allow_military_group_suppression,
        inhibit_max_duration_ns,
        inhibit_max_start_ahead_ns,
        inhibit_max_extent_e7,
    })
}

/// One optional `key=<integer>|none` line of the inhibit policy: absent or `none` is no limit,
/// anything else must be an integer inside the range of the key's row.
fn inhibit_limit(
    lines: &mut core::iter::Peekable<core::str::Lines<'_>>,
    key: &KeyDoc,
) -> Result<Option<i64>, &'static str> {
    let Some(text) = lines
        .peek()
        .and_then(|line| line.strip_prefix(key.name))
        .and_then(|rest| rest.strip_prefix('='))
    else {
        return Ok(None);
    };
    lines.next();
    if text == "none" {
        return Ok(None);
    }
    match text.parse::<i64>() {
        Ok(v) if key.admits(v as f64) => Ok(Some(v)),
        _ => Err("preset inhibit policy"),
    }
}

/// Copies the default volume, ordered volumes and count only. Alert-control and inhibit policy
/// remain on the parsed preset, which the session reads for its operator commands; time horizons, capacities and budgets remain in the runtime configuration.
pub fn ca_preset_apply(cfg: &mut CaConfig, preset: &CaPreset) {
    cfg.default_volume = preset.default_volume;
    cfg.volumes = preset.volumes;
    cfg.n_volumes = preset.n_volumes;
    cfg.development_settings = false;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::indexing_slicing)]

    use super::parse_body as ca_preset_parse;
    use super::*;
    use crate::{ca_check, MAX_VOLUMES};

    // REQ: OA-CA-036
    #[test]
    fn runtime_applies_exact_issued_facility_preset_values_before_configuration_check() {
        let body = b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-1000,60000,9260,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\nvolume=box,415400000,415600000,-880100000,-879900000,0,40000,5556,1000\n";
        let preset = ca_preset_parse(body, "ZAU").expect("synthetic issued preset");
        let initial = Volume {
            area: Area::Box {
                lat_min_e7: -1,
                lat_max_e7: 1,
                lon_min_e7: -1,
                lon_max_e7: 1,
            },
            alt_lo_ft: -100_000,
            alt_hi_ft: 100_000,
            h_m: 1000.0,
            v_ft: 500.0,
        };
        let mut cfg = CaConfig {
            max_tracks: 8,
            max_open: 8,
            max_candidates: 8,
            look_ahead_ns: 120_000_000_000,
            hysteresis_ns: 2_000_000_000,
            vrate_bound_fpm: 8_000.0,
            work_budget: 1000,
            eval_budget: 100,
            max_speed_mps: 900.0,
            r95_cap_m: 5000.0,
            grid_band_m: 1000.0,
            default_volume: initial,
            volumes: [initial; MAX_VOLUMES],
            n_volumes: 0,
            development_settings: false,
        };
        ca_preset_apply(&mut cfg, &preset);
        ca_check(&cfg).expect("runtime validates the applied preset");
        assert_eq!(cfg.default_volume, preset.default_volume);
        assert_eq!(cfg.n_volumes, 1);
        assert_eq!(cfg.volumes[0], preset.volumes[0]);
        assert_eq!(preset.max_alert_suppression_ns, Some(60_000_000_000));
        assert!(preset.allow_military_group_suppression);
    }

    const POLICY_HEAD: &str = "OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-1000,60000,9260,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=false\n";

    // Derivation: the three area-inhibit limits are read in their fixed order, each as written,
    // and a preset that carries none leaves each `None` (no limit is invented).
    // REQ: OA-CA-036, OA-CA-060
    #[test]
    fn the_preset_carries_the_area_inhibit_limits_and_defaults_each_to_none() {
        let body = format!(
            "{POLICY_HEAD}inhibit_max_duration_ns=300000000000\ninhibit_max_start_ahead_ns=0\ninhibit_max_extent_e7=50000000\nvolume=box,415400000,415600000,-880100000,-879900000,0,40000,5556,1000\n"
        );
        let preset = ca_preset_parse(body.as_bytes(), "ZAU").expect("policy preset");
        assert_eq!(preset.inhibit_max_duration_ns, Some(300_000_000_000));
        assert_eq!(preset.inhibit_max_start_ahead_ns, Some(0));
        assert_eq!(preset.inhibit_max_extent_e7, Some(50_000_000));
        assert_eq!(preset.n_volumes, 1);
        assert_eq!(preset.max_alert_suppression_ns, Some(60_000_000_000));
        assert!(!preset.allow_military_group_suppression);

        let bare = ca_preset_parse(POLICY_HEAD.as_bytes(), "ZAU").expect("preset without limits");
        assert_eq!(bare.inhibit_max_duration_ns, None);
        assert_eq!(bare.inhibit_max_start_ahead_ns, None);
        assert_eq!(bare.inhibit_max_extent_e7, None);

        let none = format!(
            "{POLICY_HEAD}inhibit_max_duration_ns=none\ninhibit_max_start_ahead_ns=none\ninhibit_max_extent_e7=none\n"
        );
        let none = ca_preset_parse(none.as_bytes(), "ZAU").expect("explicit none");
        assert_eq!(none.inhibit_max_duration_ns, None);
        assert_eq!(none.inhibit_max_extent_e7, None);

        // Each limit may be given alone, in its place.
        let only_extent = format!("{POLICY_HEAD}inhibit_max_extent_e7=1\n");
        let only_extent = ca_preset_parse(only_extent.as_bytes(), "ZAU").expect("one limit");
        assert_eq!(only_extent.inhibit_max_extent_e7, Some(1));
        assert_eq!(only_extent.inhibit_max_duration_ns, None);
    }

    // Derivation: a zero duration or extent, a negative start horizon, a value past the extent
    // type, a malformed number, a repeated or out-of-order line and an unknown line are refused;
    // a start horizon of zero is valid (an inhibit may start now).
    // REQ: OA-CA-036, OA-CA-060
    #[test]
    fn a_malformed_or_misplaced_inhibit_limit_is_refused() {
        let refused = |tail: &str| {
            let body = format!("{POLICY_HEAD}{tail}");
            assert!(ca_preset_parse(body.as_bytes(), "ZAU").is_err(), "{tail}");
        };
        refused("inhibit_max_duration_ns=0\n");
        refused("inhibit_max_duration_ns=-5\n");
        refused("inhibit_max_duration_ns=ten\n");
        refused("inhibit_max_duration_ns=\n");
        refused("inhibit_max_start_ahead_ns=-1\n");
        refused("inhibit_max_extent_e7=0\n");
        refused("inhibit_max_extent_e7=2147483648\n");
        refused("inhibit_max_duration_ns=5\ninhibit_max_duration_ns=5\n");
        refused("inhibit_max_extent_e7=5\ninhibit_max_duration_ns=5\n");
        refused("inhibit_max_start_ahead_ns=0\ninhibit_max_duration_ns=5\n");
        refused("inhibit_unknown=5\n");
        let zero = format!("{POLICY_HEAD}inhibit_max_start_ahead_ns=0\n");
        assert!(ca_preset_parse(zero.as_bytes(), "ZAU").is_ok());
        let edge = format!("{POLICY_HEAD}inhibit_max_extent_e7=2147483647\n");
        assert!(ca_preset_parse(edge.as_bytes(), "ZAU").is_ok());
        let one = format!("{POLICY_HEAD}inhibit_max_duration_ns=1\n");
        assert!(ca_preset_parse(one.as_bytes(), "ZAU").is_ok());
    }

    const DEFAULT_SPEC: &str =
        "box,-900000000,900000000,-1800000000,1800000000,-1000,60000,9260,1000";
    const TAIL: &str =
        "max_alert_suppression_ns=60000000000\nallow_military_group_suppression=false\n";

    fn body(facility: &str, default: &str, rest: &str) -> String {
        format!("OACA-PRESET-1\nfacility={facility}\ndefault={default}\n{rest}")
    }

    fn refusal(text: &str) -> &'static str {
        ca_preset_parse(text.as_bytes(), "ZAU").expect_err(text)
    }

    // Derivation: each way the bytes can be unfit is the one reason; the limit is 65,536 bytes, so a
    // body of that many fails on its header (a later check) and one byte more on the limit; a body
    // needs its end of line, and only the end of line and printable ASCII 0x20 to 0x7e.
    // REQ: OA-CA-036
    #[test]
    fn bytes_that_are_empty_long_unterminated_or_not_printable_are_refused() {
        let limit = "preset byte limit or encoding";
        assert_eq!(ca_preset_parse(b"", "ZAU"), Err(limit));
        let at_limit = format!("{}\n", "x".repeat(CA_PRESET_MAX_BYTES - 1));
        assert_eq!(
            ca_preset_parse(at_limit.as_bytes(), "ZAU"),
            Err("preset header")
        );
        let over = format!("{}\n", "x".repeat(CA_PRESET_MAX_BYTES));
        assert_eq!(ca_preset_parse(over.as_bytes(), "ZAU"), Err(limit));
        assert_eq!(ca_preset_parse(b"OACA-PRESET-1", "ZAU"), Err(limit));
        for bad in [b'\t', 0x1f, 0x7f, 0x80, 0xff] {
            let mut bytes = body("ZAU", DEFAULT_SPEC, TAIL).into_bytes();
            bytes[3] = bad;
            assert_eq!(ca_preset_parse(&bytes, "ZAU"), Err(limit), "{bad:#x}");
        }
        let mut edge = body("ZAU", DEFAULT_SPEC, TAIL).into_bytes();
        edge[3] = 0x20;
        assert_eq!(ca_preset_parse(&edge, "ZAU"), Err("preset header"));
        edge[3] = 0x7e;
        assert_eq!(ca_preset_parse(&edge, "ZAU"), Err("preset header"));
    }

    // Derivation: a byte that is not printable ASCII (a stray 0xff, a cut multi-byte sequence) is
    // refused with the 1-based line that holds the first one, found by counting the line breaks
    // before it; a body whose only fault is its length or end of line names no line.
    // REQ: OA-CA-036
    #[test]
    fn a_byte_that_is_not_text_is_refused_with_its_line() {
        let body = body("ZAU", DEFAULT_SPEC, TAIL);
        let line_starts: Vec<usize> = std::iter::once(0)
            .chain(body.match_indices('\n').map(|(at, _)| at + 1))
            .collect();
        for (line, bad) in [(1, 0xffu8), (2, 0x80), (3, 0xc3), (4, 0x00)] {
            let mut bytes = body.clone().into_bytes();
            bytes[line_starts[line - 1] + 1] = bad;
            let error = super::ca_preset_parse(&bytes, "ZAU").expect_err("refused");
            assert_eq!(error.line, Some(line as u32), "{bad:#x}");
            assert_eq!(
                error.to_string(),
                format!("preset byte limit or encoding, line {line}")
            );
        }
        let error = super::ca_preset_parse(b"OACA-PRESET-1", "ZAU").expect_err("refused");
        assert_eq!(error.line, None);
        assert_eq!(error.to_string(), "preset byte limit or encoding");
        let error = super::ca_preset_parse(b"OACA-PRESET-2\n", "ZAU").expect_err("refused");
        assert_eq!(error.to_string(), "preset header");
    }

    // Derivation: the first four lines are fixed in order and each missing, misspelt or misplaced one
    // is its own reason; the facility must be the expected one, 1 to 8 upper-case letters or digits.
    // REQ: OA-CA-036
    #[test]
    fn the_fixed_lines_each_have_their_own_refusal() {
        assert_eq!(refusal("OACA-PRESET-2\n"), "preset header");
        assert_eq!(refusal("OACA-PRESET-1\n"), "preset facility");
        assert_eq!(refusal("OACA-PRESET-1\nfac=ZAU\n"), "preset facility");
        let mismatch = "preset facility mismatch or invalid identifier";
        assert_eq!(refusal(&body("ZAB", DEFAULT_SPEC, TAIL)), mismatch);
        assert_eq!(refusal(&body("zau", DEFAULT_SPEC, TAIL)), mismatch);
        assert_eq!(
            ca_preset_parse(body("", DEFAULT_SPEC, TAIL).as_bytes(), ""),
            Err(mismatch)
        );
        assert_eq!(
            ca_preset_parse(
                body("ABCDEFGHI", DEFAULT_SPEC, TAIL).as_bytes(),
                "ABCDEFGHI"
            ),
            Err(mismatch)
        );
        assert_eq!(
            ca_preset_parse(body("A-1", DEFAULT_SPEC, TAIL).as_bytes(), "A-1"),
            Err(mismatch)
        );
        assert_eq!(
            refusal("OACA-PRESET-1\nfacility=ZAU\n"),
            "preset default volume"
        );
        assert_eq!(
            refusal("OACA-PRESET-1\nfacility=ZAU\nbox,1\n"),
            "preset default volume"
        );
        let head = format!("OACA-PRESET-1\nfacility=ZAU\ndefault={DEFAULT_SPEC}\n");
        assert_eq!(refusal(&head), "preset suppression duration");
        assert_eq!(
            refusal(&format!("{head}other=1\n")),
            "preset suppression duration"
        );
        let duration = |v: &str| {
            format!("{head}max_alert_suppression_ns={v}\nallow_military_group_suppression=true\n")
        };
        for bad in ["0", "-1", "x", "", "1.5", "9223372036854775808"] {
            assert_eq!(
                refusal(&duration(bad)),
                "preset suppression duration",
                "{bad}"
            );
        }
        let one = ca_preset_parse(duration("1").as_bytes(), "ZAU").expect("one nanosecond");
        assert_eq!(one.max_alert_suppression_ns, Some(1));
        let none = ca_preset_parse(duration("none").as_bytes(), "ZAU").expect("none");
        assert_eq!(none.max_alert_suppression_ns, None);
        let max =
            ca_preset_parse(duration("9223372036854775807").as_bytes(), "ZAU").expect("i64 max");
        assert_eq!(max.max_alert_suppression_ns, Some(i64::MAX));
        let policy = format!("{head}max_alert_suppression_ns=none\n");
        assert_eq!(refusal(&policy), "preset group policy");
        for bad in [
            "allow_military_group_suppression=yes\n",
            "allow_military_group_suppression=\n",
            "allow=true\n",
            "allow_military_group_suppression=True\n",
        ] {
            assert_eq!(
                refusal(&format!("{policy}{bad}")),
                "preset group policy",
                "{bad}"
            );
        }
        let truth = ca_preset_parse(
            format!("{policy}allow_military_group_suppression=true\n").as_bytes(),
            "ZAU",
        )
        .expect("true");
        assert!(truth.allow_military_group_suppression);
    }

    // Derivation: a box has its own eight fields after the kind, each read in order, so a line cut
    // after k fields names field k + 1; a field that is not an integer (or not a number, or not
    // finite) and a ninth field are refused with their own reasons.
    // REQ: OA-CA-036
    #[test]
    fn a_box_volume_names_the_first_field_that_is_missing_or_wrong() {
        let names = [
            "box latitude minimum",
            "box latitude maximum",
            "box longitude minimum",
            "box longitude maximum",
            "altitude minimum",
            "altitude maximum",
            "horizontal minimum",
            "vertical minimum",
        ];
        let fields = ["1", "2", "3", "4", "5", "6", "7", "8"];
        for (k, name) in names.iter().enumerate() {
            let spec = std::iter::once("box")
                .chain(fields[..k].iter().copied())
                .collect::<Vec<_>>()
                .join(",");
            assert_eq!(refusal(&body("ZAU", &spec, TAIL)), *name, "{spec}");
        }
        let with = |index: usize, value: &str| {
            let mut f = [
                "-900000000",
                "900000000",
                "-1800000000",
                "1800000000",
                "-1000",
                "60000",
                "9260",
                "1000",
            ];
            f[index] = value;
            format!("box,{}", f.join(","))
        };
        for index in 0..6 {
            assert_eq!(
                refusal(&body("ZAU", &with(index, "x"), TAIL)),
                "invalid integer",
                "{index}"
            );
            assert_eq!(
                refusal(&body("ZAU", &with(index, "1.5"), TAIL)),
                "invalid integer",
                "{index}"
            );
        }
        for index in [6, 7] {
            assert_eq!(
                refusal(&body("ZAU", &with(index, "x"), TAIL)),
                "invalid number",
                "{index}"
            );
            assert_eq!(
                refusal(&body("ZAU", &with(index, "inf"), TAIL)),
                "number is not finite",
                "{index}"
            );
            assert_eq!(
                refusal(&body("ZAU", &with(index, "NaN"), TAIL)),
                "number is not finite",
                "{index}"
            );
        }
        assert_eq!(
            refusal(&body("ZAU", &format!("{DEFAULT_SPEC},1"), TAIL)),
            "too many box fields"
        );
    }

    // Derivation: the volume's own checks run after it is read: the horizontal minimum is positive
    // and at least 0.5 NM (926 m), the vertical one positive and at least 200 ft, the altitude band
    // not reversed; the boundary values are accepted.
    // REQ: OA-CA-036
    #[test]
    fn the_volume_minima_and_band_are_checked_at_their_boundaries() {
        let spec = |lo: i32, hi: i32, h: &str, v: &str| {
            format!("box,-900000000,900000000,-1800000000,1800000000,{lo},{hi},{h},{v}")
        };
        let go = |spec: String| ca_preset_parse(body("ZAU", &spec, TAIL).as_bytes(), "ZAU");
        assert_eq!(go(spec(0, 1, "0", "1000")), Err("volume h_m"));
        assert_eq!(go(spec(0, 1, "-5", "1000")), Err("volume h_m"));
        assert_eq!(
            go(spec(0, 1, "925.9", "1000")),
            Err("volume h_m below 0.5 NM")
        );
        assert!(go(spec(0, 1, "926", "1000")).is_ok());
        assert_eq!(go(spec(0, 1, "9260", "0")), Err("volume v_ft"));
        assert_eq!(
            go(spec(0, 1, "9260", "199.9")),
            Err("volume v_ft below 200 ft")
        );
        assert!(go(spec(0, 1, "9260", "200")).is_ok());
        assert_eq!(
            go(spec(2, 1, "9260", "1000")),
            Err("volume altitude band reversed")
        );
        assert!(go(spec(1, 1, "9260", "1000")).is_ok());
    }

    // Derivation: a polygon has four fields then vertices `lat:lon`; a line cut early names the field;
    // a vertex with no colon, a bad integer, fewer than 3 vertices, a collapsed one and one more than
    // the 32 allowed are each refused; 32 vertices on a circle are accepted.
    // REQ: OA-CA-036
    #[test]
    fn a_polygon_volume_names_what_is_missing_or_wrong() {
        let go = |spec: &str| ca_preset_parse(body("ZAU", spec, TAIL).as_bytes(), "ZAU");
        for (spec, name) in [
            ("polygon", "altitude minimum"),
            ("polygon,1", "altitude maximum"),
            ("polygon,1,2", "horizontal minimum"),
            ("polygon,1,2,3", "vertical minimum"),
        ] {
            assert_eq!(go(spec), Err(name), "{spec}");
        }
        let head = "polygon,-1000,60000,9260,1000";
        assert_eq!(
            go(&format!("{head},1:2,3")),
            Err("polygon vertex separator")
        );
        assert_eq!(go(&format!("{head},a:2")), Err("invalid integer"));
        assert_eq!(go(&format!("{head},1:b")), Err("invalid integer"));
        assert_eq!(go(&format!("{head},1:2,3:4")), Err("invalid polygon"));
        assert_eq!(go(head), Err("invalid polygon"));
        let ring = |n: usize| {
            (0..n)
                .map(|i| {
                    let a = 2.0 * std::f64::consts::PI * (i as f64) / (n as f64);
                    format!(
                        "{}:{}",
                        (a.sin() * 1_000_000.0) as i32 + 415_000_000,
                        (a.cos() * 1_000_000.0) as i32 - 879_000_000
                    )
                })
                .collect::<Vec<_>>()
                .join(",")
        };
        let ok = go(&format!("{head},{}", ring(32))).expect("32 vertices");
        assert!(matches!(ok.default_volume.area, Area::Polygon(_)));
        assert_eq!(
            go(&format!("{head},{}", ring(33))),
            Err("polygon vertex count")
        );
        let triangle = go(&format!("{head},{}", ring(3))).expect("triangle");
        assert_eq!(triangle.default_volume.alt_lo_ft, -1000);
        assert_eq!(triangle.default_volume.alt_hi_ft, 60000);
    }

    // Derivation: after the policy lines every line is a volume; one that is not is an unknown field,
    // 32 volumes (MAX_VOLUMES) are accepted and a 33rd is refused before it is read, a bad volume is
    // that volume's own refusal, the kind must be `box` or `polygon`, and the facility bytes are the
    // name padded with zeros with its length.
    // REQ: OA-CA-036
    #[test]
    fn volumes_after_the_policy_are_counted_bounded_and_read_by_kind() {
        let volume = "volume=box,415400000,415600000,-880100000,-879900000,0,40000,5556,1000\n";
        let go = |rest: &str| {
            ca_preset_parse(
                body("ZAU", DEFAULT_SPEC, &format!("{TAIL}{rest}")).as_bytes(),
                "ZAU",
            )
        };
        assert_eq!(go("other=1\n"), Err("unknown preset field"));
        assert_eq!(go("volume\n"), Err("unknown preset field"));
        assert_eq!(
            go(&volume.repeat(MAX_VOLUMES))
                .expect("32 volumes")
                .n_volumes,
            MAX_VOLUMES
        );
        assert_eq!(
            go(&volume.repeat(MAX_VOLUMES + 1)),
            Err("preset volume count")
        );
        let over_and_bad = format!("{}volume=circle\n", volume.repeat(MAX_VOLUMES));
        assert_eq!(go(&over_and_bad), Err("preset volume count"));
        assert_eq!(go("volume=circle,1\n"), Err("unknown volume kind"));
        assert_eq!(go("volume=\n"), Err("unknown volume kind"));
        assert_eq!(go("volume=box,1\n"), Err("box latitude maximum"));
        let parsed = go(volume).expect("one volume");
        assert_eq!(
            (parsed.facility, parsed.facility_len),
            (*b"ZAU\0\0\0\0\0", 3)
        );
        assert_eq!(parsed.volumes[1], parsed.default_volume);
        let long = ca_preset_parse(body("ABCD1234", DEFAULT_SPEC, TAIL).as_bytes(), "ABCD1234")
            .expect("8 bytes");
        assert_eq!((long.facility, long.facility_len), (*b"ABCD1234", 8));
        assert_eq!(long.n_volumes, 0);
    }
}
