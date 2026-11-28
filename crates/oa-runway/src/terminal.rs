//! Bounded, versioned terminal-area suppression profiles derived from runway thresholds.
//!
//! This module stores runway-end references and explicit dimensions, never caller-supplied
//! polygons. The shell resolves the two published thresholds from the verified model and calls
//! [`derive_footprint`]; runtime eligibility then checks both aircraft against the same derived
//! footprint, corrected altitude band and half-open time window.

use crate::plane::{plane_new, to_local, Geo, Plane};

pub const TERMINAL_PROFILE_MAX_BYTES: usize = 16 * 1024;
pub const TERMINAL_RULE_CAP: usize = 64;
const IDENT_BYTES: usize = 8;
const REASON_BYTES: usize = 32;
const AUTHOR_BYTES: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived (one-shot issued-adaptation loading).
struct Rule {
    id: u32,
    airport: [u8; IDENT_BYTES],
    end_a: [u8; IDENT_BYTES],
    end_b: [u8; IDENT_BYTES],
    half_width_m: u32,
    extend_a_m: u32,
    extend_b_m: u32,
    altitude_low_ft: i32,
    altitude_high_ft: i32,
    start_ns: i64,
    end_ns: i64,
    reason: [u8; REASON_BYTES],
    author: [u8; AUTHOR_BYTES],
}

const EMPTY_RULE: Rule = Rule {
    id: 0,
    airport: [0; IDENT_BYTES],
    end_a: [0; IDENT_BYTES],
    end_b: [0; IDENT_BYTES],
    half_width_m: 0,
    extend_a_m: 0,
    extend_b_m: 0,
    altitude_low_ft: 0,
    altitude_high_ft: 0,
    start_ns: 0,
    end_ns: 0,
    reason: [0; REASON_BYTES],
    author: [0; AUTHOR_BYTES],
};

/// A strictly parsed, fixed-capacity terminal suppression component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived (one-shot issued-adaptation loading).
pub struct TerminalProfile {
    rules: [Rule; TERMINAL_RULE_CAP],
    len: u8,
}

/// One runway-derived footprint. Fields are private so callers cannot label an arbitrary box as
/// a terminal runway area.
#[derive(Clone, Copy, Debug)]
// A7.2: cold struct, size guard waived (immutable issued runway configuration).
// A9: retain derived runway-plane coefficients; no aircraft filter state is stored here.
pub struct TerminalFootprint {
    id: u32,
    plane: Plane,
    axis_east: f64,
    axis_north: f64,
    length_m: f64,
    half_width_m: f64,
    extend_a_m: f64,
    extend_b_m: f64,
    altitude_low_ft: i32,
    altitude_high_ft: i32,
    start_ns: i64,
    end_ns: i64,
    reason: [u8; REASON_BYTES],
    author: [u8; AUTHOR_BYTES],
}

#[derive(Clone, Copy, Debug)]
// A7.2: cold struct, size guard waived (one-shot issued-adaptation loading).
pub struct TerminalRuleView<'a> {
    pub id: u32,
    pub airport: &'a str,
    pub end_a: &'a str,
    pub end_b: &'a str,
}

impl TerminalProfile {
    /// Read immutable runway references for binding the component to a verified airspace model.
    pub fn rules(&self) -> impl Iterator<Item = Result<TerminalRuleView<'_>, &'static str>> {
        self.rules.iter().take(usize::from(self.len)).map(|rule| {
            Ok(TerminalRuleView {
                id: rule.id,
                airport: fixed_text(&rule.airport)?,
                end_a: fixed_text(&rule.end_a)?,
                end_b: fixed_text(&rule.end_b)?,
            })
        })
    }

    /// Parse `OA-TERMINAL-1` tab-delimited rows. Control IDs are strictly sorted and unique;
    /// duplicate IDs, malformed values and inverted windows are refused.
    pub fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.is_empty() || bytes.len() > TERMINAL_PROFILE_MAX_BYTES {
            return Err("terminal profile byte budget exceeded");
        }
        let source = core::str::from_utf8(bytes).map_err(|_| "terminal profile is not UTF-8")?;
        let mut lines = source.lines();
        if lines.next() != Some("OA-TERMINAL-1") {
            return Err("unsupported terminal profile header");
        }
        let mut profile = Self {
            rules: [EMPTY_RULE; TERMINAL_RULE_CAP],
            len: 0,
        };
        let mut prior_id = None;
        for line in lines {
            if line.is_empty() || line.len() > 192 || usize::from(profile.len) >= TERMINAL_RULE_CAP
            {
                return Err("terminal profile row/capacity invalid");
            }
            let mut fields = line.split('\t');
            if fields.next() != Some("RUNWAY") {
                return Err("expected RUNWAY row");
            }
            let id = number::<u32>(fields.next())?;
            let airport = ident(fields.next())?;
            let end_a = ident(fields.next())?;
            let end_b = ident(fields.next())?;
            let half_width_m = number::<u32>(fields.next())?;
            let extend_a_m = number::<u32>(fields.next())?;
            let extend_b_m = number::<u32>(fields.next())?;
            let altitude_low_ft = number::<i32>(fields.next())?;
            let altitude_high_ft = number::<i32>(fields.next())?;
            let start_ns = number::<i64>(fields.next())?;
            let end_ns = number::<i64>(fields.next())?;
            let reason = text::<REASON_BYTES>(fields.next())?;
            let author = text::<AUTHOR_BYTES>(fields.next())?;
            if fields.next().is_some()
                || id == 0
                || end_a == end_b
                || half_width_m == 0
                || half_width_m > 2_000
                || extend_a_m > 10_000
                || extend_b_m > 10_000
                || altitude_low_ft > altitude_high_ft
                || !(-100_000..=100_000).contains(&altitude_low_ft)
                || !(-100_000..=100_000).contains(&altitude_high_ft)
                || start_ns < 0
                || end_ns <= start_ns
            {
                return Err("terminal profile values invalid");
            }
            if prior_id.is_some_and(|previous| previous >= id) {
                return Err("terminal control IDs must be sorted and unique");
            }
            if profile
                .rules
                .iter()
                .take(usize::from(profile.len))
                .any(|existing| {
                    existing.airport == airport
                        && existing.end_a == end_a
                        && existing.end_b == end_b
                })
            {
                return Err("runway pair is duplicated in terminal profile");
            }
            prior_id = Some(id);
            let row = Rule {
                id,
                airport,
                end_a,
                end_b,
                half_width_m,
                extend_a_m,
                extend_b_m,
                altitude_low_ft,
                altitude_high_ft,
                start_ns,
                end_ns,
                reason,
                author,
            };
            let Some(slot) = profile.rules.get_mut(usize::from(profile.len)) else {
                return Err("terminal profile capacity exceeded");
            };
            *slot = row;
            profile.len += 1;
        }
        if profile.len == 0 {
            return Err("terminal profile has no runway rules");
        }
        Ok(profile)
    }

    /// Resolve an exact airport/runway-end pair against caller-supplied verified threshold
    /// coordinates. Unmatched, ambiguous-at-caller, or out-of-plane thresholds cannot suppress.
    pub fn derive_footprint(
        &self,
        airport: &str,
        end_a: &str,
        end_b: &str,
        threshold_a: Geo,
        threshold_b: Geo,
    ) -> Option<TerminalFootprint> {
        let key = (
            ident(Some(airport)).ok()?,
            ident(Some(end_a)).ok()?,
            ident(Some(end_b)).ok()?,
        );
        let rule = self
            .rules
            .iter()
            .take(usize::from(self.len))
            .find(|r| (r.airport, r.end_a, r.end_b) == key)?;
        let plane = plane_new(threshold_a.lat_deg, threshold_a.lon_deg)?;
        let end = to_local(&plane, threshold_b)?;
        let length_m = oa_ieee::sqrt(end.east_m * end.east_m + end.north_m * end.north_m);
        let far_along = length_m + f64::from(rule.extend_b_m);
        let far_back = f64::from(rule.extend_a_m);
        let far = oa_math::max_f64(far_along, far_back);
        let farthest_corner =
            oa_ieee::sqrt(far * far + f64::from(rule.half_width_m) * f64::from(rule.half_width_m));
        if !(length_m.is_finite()
            && length_m > 0.0
            && farthest_corner.is_finite()
            && farthest_corner <= crate::plane::EXTENT_M)
        {
            return None;
        }
        Some(TerminalFootprint {
            id: rule.id,
            plane,
            axis_east: end.east_m / length_m,
            axis_north: end.north_m / length_m,
            length_m,
            half_width_m: f64::from(rule.half_width_m),
            extend_a_m: f64::from(rule.extend_a_m),
            extend_b_m: f64::from(rule.extend_b_m),
            altitude_low_ft: rule.altitude_low_ft,
            altitude_high_ft: rule.altitude_high_ft,
            start_ns: rule.start_ns,
            end_ns: rule.end_ns,
            reason: rule.reason,
            author: rule.author,
        })
    }
}

impl TerminalFootprint {
    pub fn control_id(&self) -> u32 {
        self.id
    }

    pub fn reason(&self) -> &[u8; REASON_BYTES] {
        &self.reason
    }

    pub fn author(&self) -> &[u8; AUTHOR_BYTES] {
        &self.author
    }

    pub fn expired_at(&self, time_ns: i64) -> bool {
        time_ns >= self.end_ns
    }

    /// Both spatial and vertical checks must pass at an instant in `[start_ns, end_ns)`.
    pub fn contains(&self, position: Geo, corrected_altitude_ft: i32, time_ns: i64) -> bool {
        if time_ns < self.start_ns
            || time_ns >= self.end_ns
            || corrected_altitude_ft < self.altitude_low_ft
            || corrected_altitude_ft > self.altitude_high_ft
        {
            return false;
        }
        let Some(point) = to_local(&self.plane, position) else {
            return false;
        };
        let along = point.east_m * self.axis_east + point.north_m * self.axis_north;
        let across = -point.east_m * self.axis_north + point.north_m * self.axis_east;
        along >= -self.extend_a_m
            && along <= self.length_m + self.extend_b_m
            && across.abs() <= self.half_width_m
    }
}

fn ident(value: Option<&str>) -> Result<[u8; IDENT_BYTES], &'static str> {
    let value = value.ok_or("missing terminal identifier")?;
    if value.is_empty()
        || value.len() > IDENT_BYTES
        || !value
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Err("invalid terminal identifier");
    }
    let mut out = [0; IDENT_BYTES];
    out.get_mut(..value.len())
        .ok_or("invalid terminal identifier length")?
        .copy_from_slice(value.as_bytes());
    Ok(out)
}

fn text<const N: usize>(value: Option<&str>) -> Result<[u8; N], &'static str> {
    let value = value.ok_or("missing terminal text")?;
    if value.is_empty() || value.len() > N || !value.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        return Err("invalid terminal text");
    }
    let mut out = [0; N];
    out.get_mut(..value.len())
        .ok_or("invalid terminal text length")?
        .copy_from_slice(value.as_bytes());
    Ok(out)
}

fn fixed_text(value: &[u8]) -> Result<&str, &'static str> {
    let end = value
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(value.len());
    let bytes = value.get(..end).ok_or("invalid terminal text range")?;
    core::str::from_utf8(bytes).map_err(|_| "terminal profile text is not UTF-8")
}

fn number<T: core::str::FromStr>(value: Option<&str>) -> Result<T, &'static str> {
    value
        .ok_or("missing terminal number")?
        .parse()
        .map_err(|_| "invalid terminal number")
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROFILE: &[u8] = b"OA-TERMINAL-1\nRUNWAY\t1\tKXYZ\t09\t27\t250\t100\t300\t500\t1800\t1000000000\t2000000000\tRWY OPS\tSUPERVISOR\n";

    // REQ: OA-RWY-025
    #[test]
    fn runway_terminal_profile_derives_footprint_and_enforces_time_band() -> Result<(), &'static str>
    {
        let profile = TerminalProfile::parse(PROFILE)?;
        let area = profile
            .derive_footprint(
                "KXYZ",
                "09",
                "27",
                Geo {
                    lat_deg: 40.0,
                    lon_deg: -75.0,
                },
                Geo {
                    lat_deg: 40.0,
                    lon_deg: -74.99,
                },
            )
            .ok_or("matching synthetic runway thresholds")?;
        assert!(area.contains(
            Geo {
                lat_deg: 40.0,
                lon_deg: -74.995
            },
            1000,
            1_500_000_000
        ));
        assert!(!area.contains(
            Geo {
                lat_deg: 40.0,
                lon_deg: -74.995
            },
            1801,
            1_500_000_000
        ));
        assert!(!area.contains(
            Geo {
                lat_deg: 40.0,
                lon_deg: -74.995
            },
            1000,
            2_000_000_000
        ));
        assert!(!area.contains(
            Geo {
                lat_deg: 40.01,
                lon_deg: -74.995
            },
            1000,
            1_500_000_000
        ));
        Ok(())
    }

    // REQ: OA-RWY-025
    #[test]
    fn runway_terminal_profile_rejects_duplicate_and_malformed_rows() -> Result<(), &'static str> {
        let row = PROFILE
            .get(b"OA-TERMINAL-1\n".len()..)
            .ok_or("terminal profile header has a row")?;
        let duplicate = [PROFILE, row].concat();
        assert!(TerminalProfile::parse(&duplicate).is_err());
        assert!(TerminalProfile::parse(
            b"OA-TERMINAL-1\nRUNWAY\t1\tKXYZ\t09\t09\t1\t0\t0\t0\t1\t0\t1\tOPS\tSUP\n"
        )
        .is_err());
        assert!(TerminalProfile::parse(b"OA-TERMINAL-2\n").is_err());
        Ok(())
    }
}
