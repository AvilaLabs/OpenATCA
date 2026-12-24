//! When an eligible track, flown straight, will be out of its radar's range for 3 NM (OA-CA-089).

use oa_ca::{CaTrack, NO_RANGE_END};
use oa_geo::aeqd::{frame_new, project, try_frame_from_true_velocity_at, unproject};

use super::{distance_m, Basis, SeparationMode};

/// The chart is of a sphere: a distance in it is within this part of the one on the ellipsoid.
const CHART_ERROR: f64 = 0.01;

/// The seconds until `track` is `limit_m` from `site`, degrees, along its velocity; `None` when that is
/// after `look_ahead_s`, by the least it can be. A track at the limit, or past it, gives 0.
fn range_ends_s(track: &CaTrack, site: (f64, f64), limit_m: f64, look_ahead_s: f64) -> Option<f64> {
    let frame = frame_new(track.lat_deg, track.lon_deg);
    let (x, y) = project(&frame, site.0, site.1);
    let (east, north) = (
        f64::from(track.vel_east_mps),
        f64::from(track.vel_north_mps),
    );
    let (vx, vy) = try_frame_from_true_velocity_at(&frame, 0.0, 0.0, east, north)?;
    let speed2 = vx * vx + vy * vy;
    if speed2 <= 0.0 {
        return None;
    }
    // The later root of |site - v t| = r.
    let leaves = |r: f64| {
        let along = x * vx + y * vy;
        let under = along * along + speed2 * (r * r - x * x - y * y);
        if under > 0.0 {
            ((along + under.sqrt()) / speed2).max(0.0)
        } else {
            0.0
        }
    };
    if leaves(limit_m * (1.0 - CHART_ERROR)) > look_ahead_s {
        return None;
    }
    // Once more, with the chart's distance put right by the true one of the place it gave.
    let first = leaves(limit_m);
    let there = unproject(&frame, vx * first, vy * first).and_then(|p| distance_m(site, p));
    let t = leaves(limit_m * limit_m / there.unwrap_or(limit_m).max(1.0));
    (t <= look_ahead_s).then_some(t)
}

impl SeparationMode {
    /// [`CaTrack::range_ends_ds`] of an eligible track: when the last of the radars that make it eligible
    /// now has it out of range. Direct ADS-B and the track's basis have no range (OA-CA-090, OA-CA-091).
    /// A radar whose range it would enter on the way is not looked for.
    pub(super) fn range_ends_ds(&self, row: &CaTrack) -> u16 {
        if self.settings.basis == Basis::Track || self.adsb_ok(row.addr) {
            return NO_RANGE_END;
        }
        let at = self.last.binary_search_by_key(&row.addr, |x| x.address);
        let Some(record) = at.ok().and_then(|at| self.last.get(at)) else {
            return NO_RANGE_END;
        };
        let track = (row.lat_deg, row.lon_deg);
        let look_ahead_s = self.cfg.look_ahead_ns as f64 / 1.0e9;
        let mut last_s = 0.0f64;
        for radar in record.held() {
            if !self.radar_makes_eligible(row.addr, radar, track) {
                continue;
            }
            let Some(site) = self.sites.get(usize::from(radar.sensor)) else {
                continue;
            };
            let place = (site.lat_deg, site.lon_deg);
            match range_ends_s(row, place, site.range_limit_m, look_ahead_s) {
                Some(end_s) => last_s = last_s.max(end_s),
                None => return NO_RANGE_END,
            }
        }
        // Rounded down, and never the 0 that says there is no end.
        (last_s * 10.0).clamp(1.0, f64::from(u16::MAX)) as u16
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use oa_geo::{wgs84, LatLon};

    /// A track `metres` from the site at 41 N 88 W on `bearing`, flying `(east, north)`.
    fn track(metres: f64, bearing: f64, (east, north): (f32, f32)) -> CaTrack {
        let site = LatLon::new(41.0, -88.0).unwrap();
        let at = wgs84().direct(site, bearing, metres).unwrap().position;
        CaTrack {
            lat_deg: at.lat(),
            lon_deg: at.lon(),
            vel_east_mps: east,
            vel_north_mps: north,
            ..CaTrack::BARE
        }
    }

    // Derivation: a geodesic from the site, so the distance grows by the speed alone: 10 km short of the
    // limit at 200 m/s is 50 s, whichever way out; the chart's metre is up to 1 in 200 off, a quarter of a
    // second here. Toward the site, still, and 30 km short there is no end in 120 s. Flying across at 50 km
    // from the site the limit is sqrt(74.08^2 - 50^2) = 54.66 km on: 273.3 s.
    // REQ: OA-CA-089
    #[test]
    fn a_track_flown_straight_out_reaches_the_limit_when_its_distance_says() {
        let site = (41.0, -88.0);
        let limit = 74_080.0;
        let ends = |track: &CaTrack, within_s| range_ends_s(track, site, limit, within_s);
        for (bearing, v) in [
            (0.0, (0.0, 200.0)),
            (180.0, (0.0, -200.0)),
            (90.0, (200.0, 0.0)),
            (270.0, (-200.0, 0.0)),
        ] {
            let t = ends(&track(limit - 10_000.0, bearing, v), 120.0).unwrap();
            assert!((t - 50.0).abs() < 0.3, "{bearing}: {t}");
            assert_eq!(ends(&track(limit - 30_000.0, bearing, v), 120.0), None);
            let back = (-v.0, -v.1);
            assert_eq!(ends(&track(limit - 10_000.0, bearing, back), 120.0), None);
        }
        assert_eq!(ends(&track(limit - 1.0, 0.0, (0.0, 0.0)), 120.0), None);
        let across = track(50_000.0, 0.0, (200.0, 0.0));
        let t = ends(&across, 300.0).unwrap();
        assert!((t - 273.3).abs() < 1.5, "{t}");
        assert_eq!(ends(&across, 270.0), None);
    }
    // Derivation: at 0.6 degree north, 66.3 km, flying north at 200 m/s, the track is 7.7 km short of the
    // 40 NM of a radar at 0 N 0 E: 38.6 s. An MSSR there, 60 NM, has it in range for the 120 s, also with the
    // other. In the track-based mode there is no range, and a track that is not eligible is given no end.
    // REQ: OA-CA-089, OA-CA-091
    #[test]
    fn an_eligible_track_is_given_the_end_of_the_range_of_the_last_radar_that_makes_it_so() {
        use crate::separation_mode::tests::{mode, row, warm};
        use crate::separation_mode::{MSSR_RANGE_LIMIT_M, RANGE_LIMIT_M};
        let given = |limit_m: f64, basis: Basis, address: u32| {
            let mut m = mode();
            m.sites.get_mut(0).unwrap().range_limit_m = limit_m;
            m.settings.basis = basis;
            warm(&mut m, &[1], 100);
            let mut rows = [row(address, 0.6, 0.0, 10_000.0)];
            rows[0].vel_north_mps = 200.0;
            m.classify(&mut rows);
            (rows[0].range_ends_ds, rows[0].flags)
        };
        let (ds, flags) = given(RANGE_LIMIT_M, Basis::Radar, 1);
        assert!((383..=389).contains(&ds) && flags == 0, "{ds} {flags}");
        let none = (NO_RANGE_END, 0);
        assert_eq!(given(MSSR_RANGE_LIMIT_M, Basis::Radar, 1), none);
        assert_eq!(given(RANGE_LIMIT_M, Basis::Track, 1), none);
        let held = (NO_RANGE_END, oa_ca::F_SEP_INELIGIBLE);
        assert_eq!(given(RANGE_LIMIT_M, Basis::Radar, 2), held);
    }
}
