//! The causes of a difference that need more than the two values: what the aircraft itself had
//! reported by then, and what ERAM had published.

use std::collections::HashMap;

use oa_adsb::NON_ICAO;

use crate::feeds::{AdsbTimes, Eram, Named};
use crate::grade::{speed_track, Own, MMPS_PER_KT, POSITION_NM, SPEED_KT, TRACK_DEG};
use crate::shadow::{callsign, ended, our_form, Class, Ours, ADSB_NEAR_S, LAG_S};
use crate::stdds_extract::Track;

/// The flight names each address broadcast.
pub type Names = HashMap<u32, Vec<Named>>;

/// The tracker's drop time: a report older than this holds no track (OA-TRK-012).
const DROP_MS: i64 = 60_000;
/// A confirmed track is in the record at the next whole second after its second report.
const ROW_MS: i64 = 1000;
/// The reports of the aircraft that a speed or a track angle may be one of.
const OWN_MS: i64 = 15_000;

fn reports(adsb: &AdsbTimes, addr: u32, after: i64, until: i64) -> usize {
    adsb.all.get(&addr).map_or(0, |v| {
        v.iter().filter(|t| **t > after && **t <= until).count()
    })
}

/// Why the session could hold no track of the address at `t_ms`, by the reports it had by then.
pub fn no_track(adsb: &AdsbTimes, addr: u32, t_ms: i64) -> Option<Class> {
    if reports(adsb, addr, t_ms - DROP_MS, t_ms) == 0 {
        return Some(Class::NoReportYet);
    }
    (reports(adsb, addr, t_ms - DROP_MS, t_ms - ROW_MS) < 2).then_some(Class::Unconfirmed)
}

/// Why STARS has no record beside a sample of ours, when the sample is in its cover. Each is a
/// statement of what was looked up; the last two rest on the aircraft's own report. A track with no
/// report inside the tracker's drop time is unexplained: nothing should hold it.
pub fn not_recorded(adsb: &AdsbTimes, addr: u32, t_ms: i64, at_other_times: bool) -> Class {
    if addr >= NON_ICAO {
        Class::NoIcaoAddress
    } else if reports(adsb, addr, t_ms - DROP_MS, t_ms) == 0 {
        Class::Unexplained
    } else if reports(adsb, addr, t_ms - ADSB_NEAR_S * 1000, t_ms) == 0 {
        Class::OursCoasting
    } else if at_other_times {
        Class::StarsOtherTimes
    } else {
        Class::StarsNever
    }
}

/// Whether the aircraft reported a value within `near` of `v` within [`OWN_MS`] of `t_ms`.
fn said(of: Option<&Vec<(i64, u16)>>, t_ms: i64, (v, near): (f64, f64), circle: bool) -> bool {
    of.map_or(&[][..], Vec::as_slice)
        .iter()
        .filter(|r| (r.0 - t_ms).abs() <= OWN_MS)
        .any(|r| {
            let d = (f64::from(r.1) / 10.0 - v).abs();
            (if circle { d.min(360.0 - d) } else { d }) <= near
        })
}

/// [`Class::OwnTimes`] when the positions agree and both the reference's speed and track and ours
/// are ones the aircraft itself reported within [`OWN_MS`].
pub fn own_times(adsb: &AdsbTimes, addr: u32, record: &Track, own: &Own) -> Option<Class> {
    let (x, y) = (record.vx_e2?, record.vy_e2?);
    let theirs = speed_track(f64::from(x) * 0.01, f64::from(y) * 0.01);
    let ours = speed_track(
        f64::from(own.east_mmps) / MMPS_PER_KT,
        f64::from(own.north_mmps) / MMPS_PER_KT,
    );
    let apart = crate::grade::distance_nm((record.lat_e7, record.lon_e7), (own.lat_e7, own.lon_e7));
    let both = [theirs, ours].iter().all(|(kt, deg)| {
        said(adsb.gs.get(&addr), record.time_ms, (*kt, SPEED_KT), false)
            && said(adsb.trk.get(&addr), record.time_ms, (*deg, TRACK_DEG), true)
    });
    (apart <= POSITION_NM && both).then_some(Class::OwnTimes)
}

/// What one centre's copy of the flights published, by flight and by name.
pub struct Published<'a> {
    by_gufi: HashMap<u128, Vec<&'a Eram>>,
    first_of_call: HashMap<String, i64>,
}

impl<'a> Published<'a> {
    pub fn new(sfdps: &'a [Eram], own: [u8; 4]) -> Self {
        let mut by_gufi: HashMap<u128, Vec<&Eram>> = HashMap::new();
        let mut first_of_call: HashMap<String, i64> = HashMap::new();
        for r in sfdps.iter().filter(|r| r.centre == own) {
            by_gufi.entry(r.gufi).or_default().push(r);
            let first = first_of_call
                .entry(callsign(&r.callsign))
                .or_insert(r.recv_ms);
            *first = (*first).min(r.recv_ms);
        }
        Self {
            by_gufi,
            first_of_call,
        }
    }

    /// Whether the centre's first message of the flight came after the record's time less the
    /// lag: the flight of the GUFI when the record names one, else the first of the name.
    pub fn first_after(&self, gufi: Option<u128>, name: &str, t_ms: i64) -> bool {
        let first = match gufi {
            Some(g) => self
                .by_gufi
                .get(&g)
                .and_then(|rows| rows.iter().map(|r| r.recv_ms).min()),
            None => self.first_of_call.get(name).copied(),
        };
        first.is_some_and(|first| first > t_ms - LAG_S * 1000)
    }

    /// The class of finding no flight of ours for a plan: `missing`, unless that names nothing and
    /// the centre had published nothing of the flight by then, or only messages that end a plan.
    pub fn absent(&self, plan: (Option<u128>, &str), t_ms: i64, missing: Class) -> Class {
        if missing != Class::Unexplained {
            return missing;
        }
        if self.first_after(plan.0, plan.1, t_ms) {
            return Class::PublishedLater;
        }
        let heard = plan.0.and_then(|g| self.by_gufi.get(&g));
        let mut until = heard
            .into_iter()
            .flatten()
            .filter(|r| r.recv_ms <= t_ms)
            .peekable();
        let ends = until.peek().is_some() && until.all(|r| ended(r.status));
        if ends {
            Class::EndedOnFirstSight
        } else {
            missing
        }
    }

    /// [`Class::FeedAddressOther`] when every address we hold is the one ERAM last published for
    /// the flight and no aircraft at it broadcasts the name, while the one at STARS's does.
    pub fn address_class(
        &self,
        flights: &[&Ours],
        (theirs, name, t_ms): (u32, &str, i64),
        names: &Names,
    ) -> Class {
        let named = |a: u32| {
            names
                .get(&a)
                .is_some_and(|v| v.iter().any(|n| callsign(&n.name) == name))
        };
        let from_feed = flights.iter().filter(|f| f.addr.is_some()).all(|f| {
            let last = self.by_gufi.get(&f.gufi).and_then(|rows| {
                rows.iter()
                    .filter(|r| r.recv_ms <= t_ms)
                    .filter_map(|r| r.address)
                    .next_back()
            });
            last == f.addr && !f.addr.is_some_and(named)
        });
        if from_feed && named(theirs) {
            Class::FeedAddressOther
        } else {
            Class::Unexplained
        }
    }

    /// Where STARS's assigned altitude stands in what ERAM published, when what we hold is
    /// ERAM's newest (at the record's time or the lag before it).
    pub fn altitude_class(&self, flights: &[&Ours], theirs: i32, t_ms: i64) -> Option<Class> {
        let mut class = None;
        for f in flights {
            let rows = self.by_gufi.get(&f.gufi)?;
            let held = (f.assigned_form, f.assigned_a);
            let form = |r: &Eram| {
                our_form(r.assigned_form, r.assigned_ft, r.assigned_hi_ft).map(|v| (v.0, v.1))
            };
            let newest = |until: i64| {
                rows.iter()
                    .filter(|r| r.recv_ms <= until)
                    .filter(|r| r.assigned_form != 0)
                    .filter_map(|r| form(r))
                    .next_back()
            };
            let (now, before) = (newest(t_ms), newest(t_ms - LAG_S * 1000));
            if f.assigned_form == oa_flight::ALT_NONE && before.is_none() {
                class = Some(Class::NoneAssignedYet);
                continue;
            }
            if now != Some(held) && before != Some(held) {
                // A message stamped later, which ours holds, and received before one stamped
                // earlier that carries STARS's.
                let stamped = rows
                    .iter()
                    .filter(|r| r.recv_ms <= t_ms && r.assigned_form != 0)
                    .max_by_key(|r| r.ts_ms)
                    .and_then(|r| form(r));
                if stamped != Some(held) || now != Some((oa_flight::ALT_SIMPLE, theirs)) {
                    return None;
                }
                class = Some(Class::OutOfOrder);
                continue;
            }
            let same = |r: &&&Eram| form(r) == Some((oa_flight::ALT_SIMPLE, theirs));
            class = Some(match rows.iter().filter(same).map(|r| r.recv_ms).min() {
                Some(first) if first <= t_ms => Class::StarsAltitudeEarlier,
                Some(_) => Class::StarsAltitudeLater,
                None => Class::StarsAltitudeOwn,
            });
        }
        class
    }
}

#[cfg(test)]
#[path = "causes_tests.rs"]
mod tests;
