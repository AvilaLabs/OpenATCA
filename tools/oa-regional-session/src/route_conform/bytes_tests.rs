#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;

fn setup() -> RouteConformSetup {
    RouteConformSetup {
        limit_mm: 1_000_000,
        raise_after: 2,
        clear_after: 2,
        gap_s: 60,
        work_cap: 3,
    }
}

/// Every flight's route runs along the equator from 0 to 1 degree; `version` is flight 2's.
struct Equator {
    version: u64,
}

impl RouteSource for Equator {
    fn associated(&mut self, address: u32) -> bool {
        address < 5
    }
    fn route(&mut self, address: u32, scratch: &mut Vec<LatLon>) -> RouteAssoc {
        scratch.extend([0.0, 1.0].map(|lon| LatLon::new(0.0, lon).unwrap()));
        let version = if address == 2 { self.version } else { 1 };
        RouteAssoc::Route { version }
    }
}

/// One cutoff over five aircraft, four with a route and three judged: each is on the route or
/// 11 km off it by the second; the fourth's track is gone for a while.
fn cutoff(route: &mut RouteConform, second: i64) -> Vec<BlockAlertMark> {
    let mut source = Equator {
        version: if second < 45 { 1 } else { 2 },
    };
    let tracks: Vec<ObservedTrack> = (1..=5)
        .filter(|&address| !(address == 4 && (30..50).contains(&second)))
        .map(|address| {
            let off = match address {
                1 => !(25..40).contains(&second),
                2 => second > 10,
                3 => second > 48,
                _ => second > 60,
            };
            ObservedTrack {
                state_ns: second * CUTOFF_NS,
                newest_source_ns: second * CUTOFF_NS,
                address,
                lat_e7: if off { 1_000_000 } else { 0 },
                lon_e7: 5_000_000,
                altitude_ft: i32::MIN,
                vertical_rate_fpm: i32::MIN,
                east_mmps: 0,
                north_mmps: 0,
                r95_mm: 0,
            }
        })
        .collect();
    route.run(&tracks, &[], &mut source)
}

fn made() -> RouteConform {
    RouteConform::new(setup(), 8).unwrap()
}

fn bytes(route: &RouteConform) -> Vec<u8> {
    let mut enc = Enc::new();
    route.encode(&mut enc);
    enc.bytes
}

fn read(bytes: &[u8]) -> Result<RouteConform, CodecError> {
    let mut route = made();
    let mut dec = Dec::new(bytes);
    route.decode(&mut dec)?;
    dec.finish()?;
    Ok(route)
}

// Derivation: at 20 s the first two aircraft are off their routes with their alerts raised, and a
// flight is put off each cutoff. The 60 cutoffs after it see the first alert end and be raised
// again, the second end by a new route, two more raised and a track go and come back.
// REQ: OA-REG-153, OA-FLT-062
#[test]
fn the_route_conformance_read_back_raises_in_sixty_cutoffs_what_the_written_one_does() {
    let mut route = made();
    for second in 1..=20 {
        cutoff(&mut route, second);
    }
    assert_eq!(route.status().raised.len(), 2);
    let written = bytes(&route);
    let mut back = read(&written).unwrap();
    assert!(bytes(&back) == written);
    for second in 21..=80 {
        let marks = cutoff(&mut route, second);
        assert_eq!(cutoff(&mut back, second), marks, "{second} s");
        assert_eq!(back.status(), route.status(), "{second} s");
        assert_eq!(back.last(), route.last(), "{second} s");
    }
    assert!(route.totals().raised >= 4, "{:?}", route.totals());
    assert!(route.totals().ended_route_changed >= 1);
    assert_eq!(back.totals(), route.totals());
    assert_eq!(back.raised_notes(), route.raised_notes());
    assert!(bytes(&back) == bytes(&route));
}

// Derivation: the first eight bytes count the tracks held, of which there may be 8.
// REQ: OA-REG-153
#[test]
fn bytes_that_do_not_fit_the_route_conformance_are_refused_by_field() {
    let mut route = made();
    for second in 1..=20 {
        cutoff(&mut route, second);
    }
    let written = bytes(&route);
    let mut bad = written.clone();
    bad[0] = 9;
    assert_eq!(read(&bad).err(), Some(CodecError::BadValue("route.slots")));
    // A note has 32 bytes and 9 a point, and their count stands before the first.
    let notes: usize = route
        .raised_notes()
        .iter()
        .map(|n| 32 + 9 * n.route.len())
        .sum();
    let mut bad = written.clone();
    bad[written.len() - notes - 8] = 25;
    assert_eq!(read(&bad).err(), Some(CodecError::BadValue("route.notes")));
    let cut = written.len() - 1;
    assert_eq!(read(&written[..cut]).err(), Some(CodecError::Truncated));
}
