//! The identity claims of the live session (OA-TRK-448, row w2-63): an address reported from two
//! places no aircraft could have flown between, out and back (`ADR?`), a callsign that changed and
//! changed back within the window (`CS?`), and one usable callsign held by two live addresses that
//! are not a formation (`CS2?`). Shell (B1, B3). The book reads the position reports as they arrive
//! and changes no track, gate, alert or output row; it only answers which claims a track has.
//!
//! Two ADS-B sources cannot be told apart today: a normalized position event carries no source
//! identity (`NormalizedEvent` has the source kind and the centre only) and the session gives every
//! ADS-B measurement sensor 1. The claims are therefore found from the reports themselves, whichever
//! feed carried them.
//!
//! Bounds: at most `max_addresses` addresses are kept (a report of another is counted in
//! `refused_full` and gets no claim) and each callsign has [`HOLDERS`] holder places (a holder that
//! finds none is counted in `holders_full`). Nothing is allocated after construction beyond the
//! map nodes, which `prune` frees as addresses go quiet.

use crate::identity_claims::{callsign_usable, is_formation};
use oa_display::core::traffic::{CLAIM_ADDRESS, CLAIM_CALLSIGN, CLAIM_CS_CHANGED};
use std::collections::BTreeMap;

const SECOND_NS: i64 = 1_000_000_000;
/// How long a claim lasts after its condition, ns: the drop age (OA-TRK-012). Ours.
pub const CLAIM_WINDOW_NS: i64 = 60 * SECOND_NS;
/// A jump and the jump back count as one claim only inside this time, ns. Ours: one confirmation
/// interval of the live profile is 20 s (`ADSB_CONFIRM_WINDOW_NS`); 30 s keeps both jumps inside it
/// with margin.
pub const OUT_AND_BACK_NS: i64 = 30 * SECOND_NS;
/// A jump needs more than this speed, m/s: 1,000 kt, the ground-speed field maximum the repository
/// takes from RTCA DO-260B (`MAX_TRACK_SPEED_MPS`); the paragraph has not been checked against the
/// standard itself, so the figure is ours until it is.
pub const JUMP_SPEED_MPS: f64 = 1_000.0 * 0.514_444_444_444;
/// A jump needs more than this distance, m: 1 nm. Ours: the figure the tag audit already uses for
/// two places of one address.
pub const JUMP_MIN_M: f64 = 1_852.0;
/// Holder places of one callsign.
pub const HOLDERS: usize = 4;
/// Nothing remembered of an address for longer than this after its last report, ns.
pub const KEEP_NS: i64 = 2 * CLAIM_WINDOW_NS;

use crate::state_column::{map_decode, map_encode, option_decode, option_encode};
use oa_field_codec::{CodecError, Dec, Enc};

#[derive(Clone, Copy, Debug)]
struct Rec {
    last_ns: i64,
    lat_e7: i32,
    lon_e7: i32,
    jumped_from: (i32, i32),
    /// When the last unmatched jump happened; `i64::MIN` for none.
    jumped_at_ns: i64,
    adr_until_ns: i64,
    callsign: Option<[u8; 8]>,
    callsign_at_ns: i64,
    prior: Option<[u8; 8]>,
    changed_at_ns: i64,
    back_until_ns: i64,
}

/// The counts of the book, published beside the other session counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IdentityCounts {
    /// Out-and-back address claims raised.
    pub address_claims: u64,
    /// Callsigns that changed back within the window.
    pub callsign_change_backs: u64,
    /// Reports whose callsign another live address held but that has no usable shape.
    pub callsign_not_usable: u64,
    /// Addresses not kept for want of a place.
    pub refused_full: u64,
    /// Holders not kept for want of a place on their callsign.
    pub holders_full: u64,
}

/// The claims book.
#[derive(Clone, Debug)]
pub struct IdentityBook {
    max_addresses: usize,
    air: BTreeMap<u32, Rec>,
    holders: BTreeMap<[u8; 8], [(u32, i64); HOLDERS]>,
    counts: IdentityCounts,
}

/// Great-circle distance, metres, of two points in 1e-7 degrees.
pub(crate) fn distance_m(a: (i32, i32), b: (i32, i32)) -> f64 {
    let rad = |e7: i32| f64::from(e7) * 1.0e-7_f64.to_radians();
    let (la, lb) = (rad(a.0), rad(b.0));
    let dl = rad(b.1) - rad(a.1);
    // The project's own sine, cosine and arcsine: the platform's differ in the last bit between
    // CPUs and C libraries, and a distance this near a threshold would then differ in its verdict.
    let (s_lat, s_lon) = (oa_math::sin((lb - la) / 2.0), oa_math::sin(dl / 2.0));
    let h = s_lat * s_lat + oa_math::cos(la) * oa_math::cos(lb) * s_lon * s_lon;
    2.0 * 6_371_000.0 * oa_math::asin(h.sqrt().min(1.0))
}

impl IdentityBook {
    /// Appends the claims (a session's state).
    pub(crate) fn encode(&self, enc: &mut Enc) {
        let IdentityBook {
            max_addresses: _,
            air,
            holders,
            counts,
        } = self;
        map_encode(enc, air, |e, address, rec| {
            let Rec {
                last_ns,
                lat_e7,
                lon_e7,
                jumped_from,
                jumped_at_ns,
                adr_until_ns,
                callsign,
                callsign_at_ns,
                prior,
                changed_at_ns,
                back_until_ns,
            } = *rec;
            e.u32(*address);
            e.i64(last_ns);
            for at in [lat_e7, lon_e7, jumped_from.0, jumped_from.1] {
                e.i32(at);
            }
            e.i64(jumped_at_ns);
            e.i64(adr_until_ns);
            option_encode(e, callsign, |e, c| e.raw(&c));
            e.i64(callsign_at_ns);
            option_encode(e, prior, |e, c| e.raw(&c));
            e.i64(changed_at_ns);
            e.i64(back_until_ns);
        });
        map_encode(enc, holders, |e, callsign, held| {
            e.raw(callsign);
            for (address, at_ns) in held {
                e.u32(*address);
                e.i64(*at_ns);
            }
        });
        let IdentityCounts {
            address_claims,
            callsign_change_backs,
            callsign_not_usable,
            refused_full,
            holders_full,
        } = counts;
        for count in [
            address_claims,
            callsign_change_backs,
            callsign_not_usable,
            refused_full,
            holders_full,
        ] {
            enc.u64(*count);
        }
    }

    /// Reads what [`IdentityBook::encode`] wrote into a book of the same room.
    pub(crate) fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        let max = self.max_addresses;
        map_decode(dec, &mut self.air, max, "identity.air", |d| {
            let address = d.u32()?;
            let rec = Rec {
                last_ns: d.i64()?,
                lat_e7: d.i32()?,
                lon_e7: d.i32()?,
                jumped_from: (d.i32()?, d.i32()?),
                jumped_at_ns: d.i64()?,
                adr_until_ns: d.i64()?,
                callsign: option_decode(d, |d| d.arr())?,
                callsign_at_ns: d.i64()?,
                prior: option_decode(d, |d| d.arr())?,
                changed_at_ns: d.i64()?,
                back_until_ns: d.i64()?,
            };
            Ok((address, rec))
        })?;
        map_decode(dec, &mut self.holders, max, "identity.holders", |d| {
            let callsign = d.arr()?;
            let mut held = [(0, 0); HOLDERS];
            for holder in &mut held {
                *holder = (d.u32()?, d.i64()?);
            }
            Ok((callsign, held))
        })?;
        self.counts = IdentityCounts {
            address_claims: dec.u64()?,
            callsign_change_backs: dec.u64()?,
            callsign_not_usable: dec.u64()?,
            refused_full: dec.u64()?,
            holders_full: dec.u64()?,
        };
        Ok(())
    }

    /// An empty book that keeps at most `max_addresses` addresses.
    #[must_use]
    pub fn new(max_addresses: usize) -> Self {
        Self {
            max_addresses,
            air: BTreeMap::new(),
            holders: BTreeMap::new(),
            counts: IdentityCounts::default(),
        }
    }

    /// The counts.
    #[must_use]
    pub fn counts(&self) -> IdentityCounts {
        self.counts
    }

    /// Addresses held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.air.len()
    }

    /// Whether no address is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.air.is_empty()
    }

    /// Forgets everything (a step back of the source clock).
    pub fn clear(&mut self) {
        self.air.clear();
        self.holders.clear();
    }

    /// Takes one position report of `address` at `at_ns`.
    pub fn push(
        &mut self,
        address: u32,
        at_ns: i64,
        lat_e7: i32,
        lon_e7: i32,
        callsign: Option<[u8; 8]>,
    ) {
        if !self.air.contains_key(&address) {
            if self.air.len() >= self.max_addresses {
                self.counts.refused_full += 1;
                return;
            }
            self.air.insert(
                address,
                Rec {
                    last_ns: at_ns,
                    lat_e7,
                    lon_e7,
                    jumped_from: (0, 0),
                    jumped_at_ns: i64::MIN,
                    adr_until_ns: i64::MIN,
                    callsign: None,
                    callsign_at_ns: i64::MIN,
                    prior: None,
                    changed_at_ns: i64::MIN,
                    back_until_ns: i64::MIN,
                },
            );
        } else if let Some(r) = self.air.get_mut(&address) {
            if at_ns > r.last_ns {
                let dt = (at_ns - r.last_ns) as f64 / SECOND_NS as f64;
                let d = distance_m((r.lat_e7, r.lon_e7), (lat_e7, lon_e7));
                if d > JUMP_MIN_M && d / dt > JUMP_SPEED_MPS {
                    let back = r.jumped_at_ns != i64::MIN
                        && at_ns - r.jumped_at_ns <= OUT_AND_BACK_NS
                        && distance_m(r.jumped_from, (lat_e7, lon_e7)) <= JUMP_MIN_M;
                    if back {
                        r.jumped_at_ns = i64::MIN;
                        r.adr_until_ns = at_ns.saturating_add(CLAIM_WINDOW_NS);
                        self.counts.address_claims += 1;
                    } else {
                        r.jumped_from = (r.lat_e7, r.lon_e7);
                        r.jumped_at_ns = at_ns;
                    }
                }
                r.last_ns = at_ns;
                r.lat_e7 = lat_e7;
                r.lon_e7 = lon_e7;
            }
        }
        let Some(call) = callsign else {
            return;
        };
        let Some(r) = self.air.get_mut(&address) else {
            return;
        };
        if r.callsign.is_some_and(|held| held != call) {
            if r.prior == Some(call) && at_ns - r.changed_at_ns <= CLAIM_WINDOW_NS {
                r.back_until_ns = at_ns.saturating_add(CLAIM_WINDOW_NS);
                self.counts.callsign_change_backs += 1;
            }
            r.prior = r.callsign;
            r.changed_at_ns = at_ns;
            if let Some(old) = r.callsign {
                if let Some(h) = self.holders.get_mut(&old) {
                    for place in h.iter_mut().filter(|p| p.0 == address) {
                        *place = (0, i64::MIN);
                    }
                }
            }
        }
        r.callsign = Some(call);
        r.callsign_at_ns = at_ns;
        let h = self.holders.entry(call).or_insert([(0, i64::MIN); HOLDERS]);
        let mut shared = false;
        let mut free = None;
        let mut own = None;
        for (i, p) in h.iter().enumerate() {
            if p.0 == address && p.1 != i64::MIN {
                own = Some(i);
            } else if p.1 == i64::MIN || at_ns - p.1 > CLAIM_WINDOW_NS {
                free = free.or(Some(i));
            } else {
                shared = true;
            }
        }
        match own.or(free).and_then(|i| h.get_mut(i)) {
            Some(place) => *place = (address, at_ns),
            None => self.counts.holders_full += 1,
        }
        if shared && !callsign_usable(&call) {
            self.counts.callsign_not_usable += 1;
        }
    }

    /// The claims of `address` at `now_ns`: [`CLAIM_ADDRESS`], [`CLAIM_CS_CHANGED`] and
    /// [`CLAIM_CALLSIGN`] bits. Zero for an address the book does not hold.
    #[must_use]
    pub fn claims(&self, address: u32, now_ns: i64) -> u8 {
        let Some(r) = self.air.get(&address) else {
            return 0;
        };
        let mut claims = 0;
        if now_ns <= r.adr_until_ns {
            claims |= CLAIM_ADDRESS;
        }
        if now_ns <= r.back_until_ns {
            claims |= CLAIM_CS_CHANGED;
        }
        if let Some(call) = r.callsign.filter(callsign_usable) {
            if now_ns - r.callsign_at_ns <= CLAIM_WINDOW_NS
                && self.shares(address, r, &call, now_ns)
            {
                claims |= CLAIM_CALLSIGN;
            }
        }
        claims
    }

    fn shares(&self, address: u32, r: &Rec, call: &[u8; 8], now_ns: i64) -> bool {
        let Some(h) = self.holders.get(call) else {
            return false;
        };
        h.iter().any(|&(other, t)| {
            other != address
                && t != i64::MIN
                && now_ns - t <= CLAIM_WINDOW_NS
                && self.air.get(&other).is_some_and(|o| {
                    !is_formation(
                        address,
                        other,
                        distance_m((r.lat_e7, r.lon_e7), (o.lat_e7, o.lon_e7)),
                    )
                })
        })
    }

    /// Forgets the addresses silent for [`KEEP_NS`] and the holders silent for the claim window.
    pub fn prune(&mut self, now_ns: i64) {
        self.air.retain(|_, r| now_ns - r.last_ns <= KEEP_NS);
        let air = &self.air;
        self.holders.retain(|_, h| {
            for p in h.iter_mut() {
                if p.1 != i64::MIN && (now_ns - p.1 > CLAIM_WINDOW_NS || !air.contains_key(&p.0)) {
                    *p = (0, i64::MIN);
                }
            }
            h.iter().any(|p| p.1 != i64::MIN)
        });
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    const S: i64 = SECOND_NS;
    const U: [u8; 8] = *b"UAL123\0\0";

    // Derivation: 1 degree of latitude is 111.2 km, so 5_000_000 (0.5 degree) is 55.6 km, and a
    // jump of it in 1 s is 55,600 m/s over both limits. Out at 1 s and back at 21 s (20 s later,
    // inside 30 s) is the claim, held to 81 s: the last second at 81 s shows it, 81 s + 1 ns does
    // not. Back at 32 s (31 s after the jump) is a second jump, not the claim.
    // REQ: OA-TRK-448
    #[test]
    fn an_address_claim_is_a_jump_and_a_jump_back_within_30_s_and_lasts_60_s() {
        let mut b = IdentityBook::new(8);
        b.push(1, 0, 0, 0, None);
        b.push(1, S, 5_000_000, 0, None);
        assert_eq!(b.claims(1, S), 0, "one jump is a move, not a claim");
        b.push(1, 21 * S, 0, 0, None);
        assert_eq!(b.claims(1, 21 * S), CLAIM_ADDRESS);
        assert_eq!(b.claims(1, 81 * S), CLAIM_ADDRESS);
        assert_eq!(b.claims(1, 81 * S + 1), 0);
        assert_eq!(b.counts().address_claims, 1);
        let mut late = IdentityBook::new(8);
        late.push(2, 0, 0, 0, None);
        late.push(2, S, 5_000_000, 0, None);
        late.push(2, 32 * S, 0, 0, None);
        assert_eq!(late.claims(2, 32 * S), 0);
        // Exactly 30 s after the jump is inside.
        let mut edge = IdentityBook::new(8);
        edge.push(3, 0, 0, 0, None);
        edge.push(3, S, 5_000_000, 0, None);
        edge.push(3, 31 * S, 0, 0, None);
        assert_eq!(edge.claims(3, 31 * S), CLAIM_ADDRESS);
        assert_eq!(late.counts().address_claims, 0);
    }

    // Derivation: 1 nm is 1,852 m; 0.0167 degree of latitude is 1,857 m (over) and 0.0166 degree is
    // 1,846 m (under). At 1 s apart both are far over 514 m/s only for the 1,857 m step if the time
    // is short enough: 1,857 m in 3 s is 619 m/s (jump) and in 4 s is 464 m/s (not a jump).
    // REQ: OA-TRK-448
    #[test]
    fn a_jump_needs_over_a_nautical_mile_and_over_1000_knots() {
        let run = |dlat: i32, dt: i64| {
            let mut b = IdentityBook::new(8);
            b.push(1, 0, 0, 0, None);
            b.push(1, dt * S, dlat, 0, None);
            b.push(1, (dt + 1) * S, 0, 0, None);
            b.counts().address_claims
        };
        assert_eq!(run(167_000, 1), 1);
        assert_eq!(run(167_000, 3), 1);
        assert_eq!(run(167_000, 4), 0, "464 m/s is under 1,000 kt");
        assert_eq!(run(166_000, 1), 0, "1,846 m is under 1 nm");
    }

    // Derivation: UAL123, UAL124, UAL123 is a change back after 20 s, inside 60 s; the same after 61 s
    // is not; one change alone is not.
    // REQ: OA-TRK-448
    #[test]
    fn a_callsign_that_changes_back_within_60_s_is_a_claim_for_60_s() {
        let u4 = *b"UAL124\0\0";
        let mut b = IdentityBook::new(8);
        b.push(1, 0, 0, 0, Some(U));
        b.push(1, 10 * S, 0, 0, Some(u4));
        assert_eq!(b.claims(1, 10 * S), 0, "one change is normal");
        b.push(1, 30 * S, 0, 0, Some(U));
        assert_eq!(b.claims(1, 30 * S), CLAIM_CS_CHANGED);
        assert_eq!(b.claims(1, 90 * S), CLAIM_CS_CHANGED);
        assert_eq!(b.claims(1, 90 * S + 1), 0);
        let mut slow = IdentityBook::new(8);
        slow.push(1, 0, 0, 0, Some(U));
        slow.push(1, 10 * S, 0, 0, Some(u4));
        slow.push(1, 71 * S, 0, 0, Some(U));
        assert_eq!(slow.claims(1, 71 * S), 0);
        let mut edge = IdentityBook::new(8);
        edge.push(1, 0, 0, 0, Some(U));
        edge.push(1, 10 * S, 0, 0, Some(u4));
        edge.push(1, 70 * S, 0, 0, Some(U));
        assert_eq!(edge.claims(1, 70 * S), CLAIM_CS_CHANGED);
    }

    // Derivation: two civil addresses with UAL123 show CS2? while both reported within 60 s of now
    // (address 1 last at 0 s: to 60 s; address 2 last at 10 s: to 70 s), so at 60 s both do and at
    // 61 s only address 2... which then has no live partner and shows nothing. A callsign of no
    // usable shape and a military pair within 5 nm show nothing; the pair at 5 nm + 1 m shows.
    // REQ: OA-TRK-448
    #[test]
    fn two_live_addresses_with_one_usable_callsign_show_cs2_unless_a_formation() {
        let mut b = IdentityBook::new(8);
        b.push(1, 0, 0, 0, Some(U));
        b.push(2, 10 * S, 90_000, 0, Some(U));
        assert_eq!(b.claims(1, 10 * S), CLAIM_CALLSIGN);
        assert_eq!(b.claims(2, 10 * S), CLAIM_CALLSIGN);
        assert_eq!(b.claims(1, 60 * S), CLAIM_CALLSIGN);
        assert_eq!(b.claims(2, 60 * S), CLAIM_CALLSIGN);
        assert_eq!(b.claims(2, 61 * S), 0);
        assert_eq!(b.claims(1, 61 * S), 0);
        let mut test = IdentityBook::new(8);
        test.push(1, 0, 0, 0, Some(*b"TEST\0\0\0\0"));
        test.push(2, 10 * S, 90_000, 0, Some(*b"TEST\0\0\0\0"));
        assert_eq!((test.claims(1, 10 * S), test.claims(2, 10 * S)), (0, 0));
        assert_eq!(test.counts().callsign_not_usable, 1);
        // 5 nm is 9,260 m: 0.0832 degree of latitude is 9,251 m, 0.0834 degree is 9,274 m.
        let mil = |dlat: i32| {
            let mut m = IdentityBook::new(8);
            m.push(0xAE_0001, 0, 0, 0, Some(U));
            m.push(0xAE_0002, 10 * S, dlat, 0, Some(U));
            m.claims(0xAE_0001, 10 * S)
        };
        assert_eq!(mil(832_000), 0);
        assert_eq!(mil(834_000), CLAIM_CALLSIGN);
    }

    // REQ: OA-TRK-448
    #[test]
    fn a_full_book_counts_the_address_it_cannot_keep_and_prune_frees_the_quiet() {
        let mut b = IdentityBook::new(2);
        b.push(1, 0, 0, 0, Some(U));
        b.push(2, 0, 0, 0, None);
        b.push(3, 0, 0, 0, None);
        assert_eq!((b.len(), b.counts().refused_full), (2, 1));
        assert_eq!(b.claims(3, 0), 0);
        b.prune(KEEP_NS);
        assert_eq!(b.len(), 2);
        b.prune(KEEP_NS + 1);
        assert!(b.is_empty());
        b.push(4, 0, 0, 0, Some(U));
        b.clear();
        assert!(b.is_empty());
    }
    // Derivation: the haversine of the sphere of radius 6,371,000 m, computed independently. One degree
    // of latitude, and one of longitude on the equator, is 6,371,000 x pi / 180 = 111,194.9266 m; one degree of
    // longitude at 45 degrees north is 111,194.9266 x cos 45 = 78,626.19 m; (10, 20) to (13, 18) degrees is
    // 398,444.30 m whichever way it is taken, which needs both the latitude and the longitude terms and
    // their signs.
    // REQ: OA-TRK-448
    #[test]
    fn the_distance_is_the_great_circle_of_the_sphere_to_a_metre() {
        let near = |a: f64, b: f64| (a - b).abs() < 0.5;
        assert!(near(distance_m((0, 0), (10_000_000, 0)), 111_194.93));
        assert!(near(distance_m((0, 0), (0, 10_000_000)), 111_194.93));
        assert!(near(
            distance_m((450_000_000, 0), (450_000_000, 10_000_000)),
            78_626.19
        ));
        let (a, b) = ((100_000_000, 200_000_000), (130_000_000, 180_000_000));
        assert!(near(distance_m(a, b), 398_444.30));
        assert!(near(distance_m(b, a), 398_444.30));
    }

    // Derivation: a report with the time of the last one is not newer and is ignored whatever its
    // position, so a far position at the same instant makes no jump (a zero interval would read as
    // an infinite speed). Out and back with that report between them is therefore no claim.
    // REQ: OA-TRK-448
    #[test]
    fn a_report_at_the_time_of_the_last_one_is_ignored() {
        let mut b = IdentityBook::new(8);
        b.push(1, 0, 0, 0, None);
        b.push(1, S, 0, 0, None);
        b.push(1, S, 5_000_000, 0, None);
        b.push(1, 2 * S, 0, 0, None);
        assert_eq!(b.claims(1, 2 * S), 0);
        assert_eq!(b.counts().address_claims, 0);
    }

    // Derivation: A, then B, then A again within 60 s is one change back (counted 1); a second round
    // makes 2. A count that is added to is 1 then 2, one that is multiplied stays at 0.
    // REQ: OA-TRK-448
    #[test]
    fn each_callsign_that_changes_back_is_counted_once() {
        let mut b = IdentityBook::new(8);
        let v: [u8; 8] = *b"DAL456\0\0";
        b.push(1, 0, 0, 0, Some(U));
        b.push(1, S, 0, 0, Some(v));
        assert_eq!(b.counts().callsign_change_backs, 0);
        b.push(1, 2 * S, 0, 0, Some(U));
        assert_eq!(b.counts().callsign_change_backs, 1);
        b.push(1, 3 * S, 0, 0, Some(v));
        b.push(1, 4 * S, 0, 0, Some(U));
        assert_eq!(b.counts().callsign_change_backs, 3);
    }

    // Derivation: an address last reported at 100 s is kept for 120 s more (KEEP_NS): pruned at 220 s
    // it stays, at 220 s + 1 ns it goes. Two addresses with one callsign, reported at 0 and 1 s, stay
    // holders at 30 s (inside 60 s), the first goes at 61 s (61 s after its report), both at 62 s.
    // REQ: OA-TRK-448
    #[test]
    fn prune_forgets_an_address_after_the_keep_time_and_a_holder_after_the_window() {
        let mut b = IdentityBook::new(8);
        b.push(7, 100 * S, 0, 0, None);
        b.prune(100 * S + KEEP_NS);
        assert_eq!(b.len(), 1);
        b.prune(100 * S + KEEP_NS + 1);
        assert_eq!(b.len(), 0);
        let mut b = IdentityBook::new(8);
        b.push(1, 0, 0, 0, Some(U));
        b.push(2, S, 0, 0, Some(U));
        b.prune(30 * S);
        assert_eq!(b.holders.len(), 1);
        let held = |b: &IdentityBook| {
            b.holders
                .values()
                .flat_map(|h| h.iter())
                .filter(|p| p.1 != i64::MIN)
                .count()
        };
        assert_eq!(held(&b), 2);
        b.prune(61 * S);
        assert_eq!(held(&b), 1);
        b.prune(62 * S);
        assert_eq!(b.holders.len(), 0);
    }
}
