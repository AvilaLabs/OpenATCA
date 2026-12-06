//! Versioned per-facility conflict-alert adaptation data. Core: parses a bounded canonical body
//! into plain values; file access and manifest verification remain in the shell.

use crate::state::check_volume;
use crate::types::{Area, CaConfig, Volume, MAX_VOLUMES};
use oa_safety::geom::{polygon_new, MAX_VERTICES};

pub const CA_PRESET_MAX_BYTES: usize = 65_536;
const FACILITY_BYTES: usize = 8;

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
pub fn ca_preset_parse(bytes: &[u8], expected_facility: &str) -> Result<CaPreset, &'static str> {
    if bytes.is_empty()
        || bytes.len() > CA_PRESET_MAX_BYTES
        || !bytes.ends_with(b"\n")
        || !bytes
            .iter()
            .all(|b| *b == b'\n' || (0x20..=0x7e).contains(b))
    {
        return Err("preset byte limit or encoding");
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
        || facility.is_empty()
        || facility.len() > FACILITY_BYTES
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
        if v <= 0 {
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
    let inhibit_max_duration_ns = inhibit_limit(&mut lines, "inhibit_max_duration_ns=", 1)?;
    let inhibit_max_start_ahead_ns = inhibit_limit(&mut lines, "inhibit_max_start_ahead_ns=", 0)?;
    let inhibit_max_extent_e7 = inhibit_limit(&mut lines, "inhibit_max_extent_e7=", 1)?
        .map(i32::try_from)
        .transpose()
        .map_err(|_| "preset inhibit policy")?;
    let mut volumes = [default_volume; MAX_VOLUMES];
    let mut n_volumes = 0usize;
    for line in lines {
        let spec = line.strip_prefix("volume=").ok_or("unknown preset field")?;
        if n_volumes >= MAX_VOLUMES {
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
/// anything else must be an integer of at least `min`.
fn inhibit_limit(
    lines: &mut core::iter::Peekable<core::str::Lines<'_>>,
    key: &str,
    min: i64,
) -> Result<Option<i64>, &'static str> {
    let Some(text) = lines.peek().and_then(|line| line.strip_prefix(key)) else {
        return Ok(None);
    };
    lines.next();
    if text == "none" {
        return Ok(None);
    }
    match text.parse::<i64>() {
        Ok(v) if v >= min => Ok(Some(v)),
        _ => Err("preset inhibit policy"),
    }
}

/// Copies the default volume, ordered volumes and count only. Alert-control and inhibit policy
/// remain on the parsed preset, which the session reads for its operator commands; time horizons, capacities and budgets remain in the runtime configuration.
pub fn ca_preset_apply(cfg: &mut CaConfig, preset: &CaPreset) {
    cfg.default_volume = preset.default_volume;
    cfg.volumes = preset.volumes;
    cfg.n_volumes = preset.n_volumes;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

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
}
