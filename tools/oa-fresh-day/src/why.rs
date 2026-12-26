//! What surrounds each unexplained difference: the facts its cause is sorted by, one line a
//! difference, from the same inputs the figures were made of. Local output only.

use std::collections::HashMap;

use crate::feeds::{AdsbTimes, Eram, Stars};
use crate::grade::{distance_nm, Own};
use crate::shadow::{callsign, cell, Class, Difference, BAND_FT};

/// The inputs of one center's comparison.
pub struct Inputs<'a> {
    pub adsb: &'a AdsbTimes,
    pub stars: &'a [Stars],
    pub sfdps: &'a [Eram],
    pub frames: &'a [(i64, Vec<(u32, Own)>)],
}

/// The seconds from `t` to the last time of `v` at or before it, and to the first after it.
fn around(v: Option<&Vec<i64>>, t: i64) -> (String, String) {
    let v = v.map_or(&[][..], Vec::as_slice);
    let before = v.iter().filter(|x| **x <= t).max();
    let after = v.iter().filter(|x| **x > t).min();
    let said = |x: Option<&i64>| x.map_or("-".to_string(), |x| ((x - t).abs() / 1000).to_string());
    (said(before), said(after))
}

/// The aircraft's own track or speed reports within `within_ms` of `t`.
fn reports(v: Option<&Vec<(i64, u16)>>, t: i64, within_ms: i64) -> Vec<(i64, f64)> {
    v.map_or(&[][..], Vec::as_slice)
        .iter()
        .filter(|r| (r.0 - t).abs() <= within_ms)
        .map(|r| (r.0, f64::from(r.1) / 10.0))
        .collect()
}

fn nearest(v: &[(i64, f64)], t: i64) -> String {
    v.iter()
        .min_by_key(|r| (r.0 - t).abs())
        .map_or("-".to_string(), |r| format!("{:.0}", r.1))
}

/// The widest angle between two of the track reports.
fn turn(v: &[(i64, f64)]) -> f64 {
    let mut widest = 0.0f64;
    for a in v {
        for b in v {
            let d = (a.1 - b.1).rem_euclid(360.0);
            widest = widest.max(d.min(360.0 - d));
        }
    }
    widest
}

/// The header and the lines of `why.tsv`.
pub fn facts(differences: &[Difference], of: &Inputs<'_>) -> String {
    let mut ours: HashMap<u32, Vec<i64>> = HashMap::new();
    let mut ours_at: HashMap<(u32, i64), (i32, i32, i32)> = HashMap::new();
    for (t_ns, tracks) in of.frames {
        let t = t_ns.div_euclid(1_000_000);
        for (addr, o) in tracks {
            ours.entry(*addr).or_default().push(t);
            ours_at.insert((*addr, t), (o.lat_e7, o.lon_e7, o.alt_ft));
        }
    }
    let mut theirs: HashMap<u32, Vec<i64>> = HashMap::new();
    let mut record: HashMap<(u32, i64), &Stars> = HashMap::new();
    let mut began: HashMap<([u8; 4], u32), i64> = HashMap::new();
    let mut covered: HashMap<(i32, i32, i32), u64> = HashMap::new();
    for s in of.stars {
        let r = &s.track;
        if let Some(a) = r.addr.filter(|a| *a != 0) {
            theirs.entry(a).or_default().push(r.time_ms);
            record.insert((a, r.time_ms), s);
        }
        if let Some(n) = r.track_num {
            let first = began.entry((r.src, n)).or_insert(r.time_ms);
            *first = (*first).min(r.time_ms);
        }
        if let Some(alt) = r.alt_ft.filter(|a| *a > 0) {
            let (la, lo) = cell(r.lat_e7, r.lon_e7);
            *covered
                .entry((la, lo, alt.div_euclid(BAND_FT)))
                .or_insert(0) += 1;
        }
    }
    let mut flown: HashMap<String, Vec<&Eram>> = HashMap::new();
    for r in of.sfdps {
        flown.entry(callsign(&r.callsign)).or_default().push(r);
    }
    let mut out = String::new();
    for d in differences.iter().filter(|d| d.class == Class::Unexplained) {
        let t = d.time_ms;
        let words: Vec<&str> = d.key.split(' ').collect();
        let last = words.last().copied().unwrap_or("");
        let mut said = vec![
            d.output.to_string(),
            t.to_string(),
            d.key.clone(),
            d.detail.clone(),
        ];
        let mut put = |name: &str, value: String| said.push(format!("{name}={value}"));
        let addr = (last.len() == 6)
            .then(|| u32::from_str_radix(last, 16).ok())
            .flatten();
        if let Some(a) = addr {
            let adsb = of.adsb;
            let (b, f) = around(adsb.all.get(&a), t);
            put("adsb_before", b);
            put("adsb_after", f);
            let count = adsb.all.get(&a).map_or(0, |v| {
                v.iter().filter(|x| (**x - t).abs() <= 10_000).count()
            });
            put("adsb_near", count.to_string());
            put("gs", nearest(&reports(adsb.gs.get(&a), t, 5_000), t));
            put("trk", nearest(&reports(adsb.trk.get(&a), t, 5_000), t));
            put(
                "turn",
                format!("{:.0}", turn(&reports(adsb.trk.get(&a), t, 15_000))),
            );
            put("vfr", adsb.vfr.contains_key(&a).to_string());
            put("ground", adsb.ground.contains_key(&a).to_string());
            let (b, f) = around(ours.get(&a), t);
            put("ours_before", b);
            put("ours_after", f);
            let first = ours.get(&a).and_then(|v| v.first());
            put(
                "ours_age",
                first.map_or("-".to_string(), |x| ((t - x) / 1000).to_string()),
            );
            let (b, f) = around(theirs.get(&a), t);
            put("stars_before", b);
            put("stars_after", f);
            if let Some(s) = record.get(&(a, t)) {
                let age = s.track.track_num.and_then(|n| began.get(&(s.track.src, n)));
                put(
                    "record_age",
                    age.map_or("-".to_string(), |x| ((t - x) / 1000).to_string()),
                );
                put("record_adsb", format!("{:?}", s.track.adsb));
                put("record_new_or_drop", s.placeholder.to_string());
            }
            if let Some((lat, lon, alt)) = ours_at.get(&(a, t)) {
                let (la, lo) = cell(*lat, *lon);
                let n = covered
                    .get(&(la, lo, alt.div_euclid(BAND_FT)))
                    .copied()
                    .unwrap_or(0);
                put("cover", n.to_string());
                let close = of
                    .stars
                    .iter()
                    .filter(|s| (s.track.time_ms - t).abs() <= 30_000)
                    .map(|s| {
                        (
                            distance_nm((s.track.lat_e7, s.track.lon_e7), (*lat, *lon)),
                            s,
                        )
                    })
                    .min_by(|x, y| x.0.total_cmp(&y.0));
                if let Some((nm, s)) = close {
                    put("close_nm", format!("{nm:.1}"));
                    put(
                        "close_has_address",
                        s.track.addr.is_some_and(|a| a != 0).to_string(),
                    );
                }
            }
        }
        let name = words.first().copied().unwrap_or("");
        if let Some(rows) = flown.get(name) {
            let first = rows.iter().map(|r| r.recv_ms).min().unwrap_or(t);
            put("eram_first_s", ((first - t) / 1000).to_string());
            let flights: std::collections::HashSet<u128> = rows.iter().map(|r| r.gufi).collect();
            put("eram_flights", flights.len().to_string());
            let stars_ft = d
                .detail
                .strip_prefix("STARS ")
                .and_then(|x| x.split(',').next())
                .and_then(|x| x.parse::<i32>().ok());
            if let Some(ft) = stars_ft {
                let same: Vec<i64> = rows
                    .iter()
                    .filter(|r| r.assigned_form != 0 && r.assigned_ft == ft)
                    .map(|r| r.recv_ms - t)
                    .collect();
                let when = if same.iter().any(|x| *x <= 0) {
                    "before"
                } else if same.is_empty() {
                    "never"
                } else {
                    "after"
                };
                put("eram_same_altitude", when.to_string());
            }
            if let Some(a) = addr {
                let named = |a: u32| {
                    of.adsb
                        .names
                        .get(&a)
                        .is_some_and(|v| v.iter().any(|n| callsign(n) == name))
                };
                put("stars_address_broadcasts_name", named(a).to_string());
                let ours_named = d.detail.strip_prefix("ours hold ").map(|x| {
                    x.split(',')
                        .filter_map(|h| u32::from_str_radix(h, 16).ok())
                        .any(named)
                });
                put("our_address_broadcasts_name", format!("{ours_named:?}"));
            }
        }
        out.push_str(&said.join("\t"));
        out.push('\n');
    }
    out
}
