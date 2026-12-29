//! The comparison of one second of the session with the same second of the simple thread:
//! track agreement by address and conflict-alert pair agreement. Agreement is descriptive: neither
//! side is taken as truth (docs/design/DISSIMILAR_THREAD.md, evidence gate 3).

use crate::main_tail::{MFrame, MTrack};
use crate::simple_tail::{SCycle, STrack};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

/// What counts as the same place.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// Horizontal distance within which two positions of one address agree, metres.
    pub gate_m: f64,
    /// Altitude difference within which two altitudes agree, feet.
    pub alt_gate_ft: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            gate_m: 1852.0,
            alt_gate_ft: 500,
        }
    }
}

/// The counts of one second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Second {
    pub time_ms: i64,
    pub main_tracks: u64,
    pub simple_tracks: u64,
    pub both: u64,
    pub pos_ok: u64,
    pub pos_far: u64,
    pub only_main: u64,
    pub only_simple: u64,
    pub pairs_main: u64,
    pub pairs_simple: u64,
    pub pairs_both: u64,
    pub pairs_only_main: u64,
    pub pairs_only_simple: u64,
}

impl Second {
    pub fn line(&self, wall_ms: i64) -> String {
        format!(
            "R\ttime_ms={}\twall_ms={}\tmain={}\tsimple={}\tboth={}\tpos_ok={}\tpos_far={}\tonly_main={}\tonly_simple={}\tpairs_main={}\tpairs_simple={}\tpairs_both={}\tpairs_only_main={}\tpairs_only_simple={}",
            self.time_ms, wall_ms, self.main_tracks, self.simple_tracks, self.both, self.pos_ok, self.pos_far,
            self.only_main, self.only_simple, self.pairs_main, self.pairs_simple, self.pairs_both,
            self.pairs_only_main, self.pairs_only_simple
        )
    }
}

#[derive(Clone, Copy, Debug)]
struct Life {
    first: i64,
    last: i64,
}

type Pair = (u32, u32);

/// Everything counted over a run.
#[derive(Default)]
pub struct Totals {
    pub seconds: u64,
    pub sum: Second,
    /// Position differences of agreeing-address tracks, metres.
    dist_m: Vec<u32>,
    alt_diffs: Vec<u32>,
    pub alt_both: u64,
    pub alt_far: u64,
    pub alt_one_missing: u64,
    /// Aircraft-seconds by class, with the seconds of each address.
    classes: BTreeMap<&'static str, BTreeMap<u32, u32>>,
    /// Pair-seconds by class, with the seconds of each pair.
    pair_classes: BTreeMap<String, BTreeMap<Pair, u32>>,
    main_cur: BTreeMap<Pair, Life>,
    simple_cur: BTreeMap<Pair, Life>,
    main_done: Vec<(Pair, i64, i64)>,
    simple_done: Vec<(Pair, i64, i64)>,
    matched: BTreeSet<(Pair, i64, i64)>,
    /// Seconds present on one side only, never joined.
    pub unjoined_main: u64,
    pub unjoined_simple: u64,
    pub pairs_compared: bool,
}

fn flat_m(a_lat: i64, a_lon: i64, b_lat: i64, b_lon: i64) -> f64 {
    let lat = (a_lat + b_lat) as f64 / 2e7;
    let dn = (b_lat - a_lat) as f64 * 1e-7 * 111_195.0;
    let de = (b_lon - a_lon) as f64 * 1e-7 * 111_195.0 * lat.to_radians().cos();
    dn.hypot(de)
}

fn pct(sorted: &[u32], p: f64) -> u32 {
    if sorted.is_empty() {
        return 0;
    }
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted.get(i).copied().unwrap_or(0)
}

fn sep_class(m: f64) -> &'static str {
    match m / 1852.0 {
        x if x < 5.0 => "separation under 5 NM",
        x if x < 7.0 => "separation 5 to 7 NM",
        x if x < 10.0 => "separation 7 to 10 NM",
        x if x < 20.0 => "separation 10 to 20 NM",
        _ => "separation over 20 NM",
    }
}

impl Totals {
    pub fn new() -> Self {
        Self::default()
    }

    fn note(&mut self, class: &'static str, addr: u32) {
        *self
            .classes
            .entry(class)
            .or_default()
            .entry(addr)
            .or_default() += 1;
    }

    fn note_pair(&mut self, class: String, pair: Pair) {
        *self
            .pair_classes
            .entry(class)
            .or_default()
            .entry(pair)
            .or_default() += 1;
    }

    /// Compares one second.
    pub fn second(&mut self, m: &MFrame, s: &SCycle, cfg: &Config) -> Second {
        let mut out = Second {
            time_ms: s.time_ms,
            main_tracks: m.tracks.len() as u64,
            simple_tracks: s.tracks.len() as u64,
            ..Second::default()
        };
        let mm: BTreeMap<u32, &MTrack> = m.tracks.iter().map(|t| (t.addr, t)).collect();
        let ss: BTreeMap<u32, &STrack> = s.tracks.iter().map(|t| (t.addr, t)).collect();
        for (addr, a) in &mm {
            match ss.get(addr) {
                Some(b) => {
                    out.both += 1;
                    let d = flat_m(a.lat_e7, a.lon_e7, b.lat_e7, b.lon_e7);
                    self.dist_m.push(d.min(4e9) as u32);
                    if d <= cfg.gate_m {
                        out.pos_ok += 1;
                    } else {
                        out.pos_far += 1;
                        self.note("track position over the gate", *addr);
                    }
                    match (a.alt_ft, b.alt_ft) {
                        (Some(x), Some(y)) => {
                            self.alt_both += 1;
                            self.alt_diffs
                                .push((x - y).unsigned_abs().min(u64::from(u32::MAX)) as u32);
                            if (x - y).abs() > cfg.alt_gate_ft {
                                self.alt_far += 1;
                                self.note("track altitude over the gate", *addr);
                            }
                        }
                        (None, None) => {}
                        _ => {
                            self.alt_one_missing += 1;
                            self.note("track altitude on one side only", *addr);
                        }
                    }
                }
                None => {
                    out.only_main += 1;
                    self.note(
                        if a.coasting() {
                            "track only in main (main coasting)"
                        } else {
                            "track only in main (main updating)"
                        },
                        *addr,
                    );
                }
            }
        }
        for (addr, b) in &ss {
            if !mm.contains_key(addr) {
                out.only_simple += 1;
                self.note(
                    if b.state == 'C' {
                        "track only in simple (simple coasting)"
                    } else {
                        "track only in simple (simple updating)"
                    },
                    *addr,
                );
            }
        }
        if let Some(mp) = &m.pairs {
            self.pairs_compared = true;
            let sp: BTreeMap<Pair, i64> = s
                .pairs
                .iter()
                .map(|&(a, b, f)| ((a.min(b), a.max(b)), f))
                .collect();
            let mset: BTreeSet<Pair> = mp.iter().copied().collect();
            out.pairs_main = mset.len() as u64;
            out.pairs_simple = sp.len() as u64;
            for pair in &mset {
                if sp.contains_key(pair) {
                    out.pairs_both += 1;
                } else {
                    out.pairs_only_main += 1;
                    let why = match (ss.get(&pair.0), ss.get(&pair.1)) {
                        (Some(a), Some(b)) => format!(
                            "pair only in main: simple picture has both aircraft, {}",
                            sep_class(flat_m(a.lat_e7, a.lon_e7, b.lat_e7, b.lon_e7))
                        ),
                        _ => "pair only in main: simple has no track for one of the aircraft"
                            .to_string(),
                    };
                    self.note_pair(why, *pair);
                }
            }
            for pair in sp.keys() {
                if !mset.contains(pair) {
                    out.pairs_only_simple += 1;
                    let why = match (mm.get(&pair.0), mm.get(&pair.1)) {
                        (Some(a), Some(b)) => format!(
                            "pair only in simple: main picture has both aircraft, {}",
                            sep_class(flat_m(a.lat_e7, a.lon_e7, b.lat_e7, b.lon_e7))
                        ),
                        _ => "pair only in simple: main has no track for one of the aircraft"
                            .to_string(),
                    };
                    self.note_pair(why, *pair);
                }
            }
            self.episodes(s.time_ms, &mset, &sp);
        }
        self.seconds += 1;
        let t = &mut self.sum;
        t.main_tracks += out.main_tracks;
        t.simple_tracks += out.simple_tracks;
        t.both += out.both;
        t.pos_ok += out.pos_ok;
        t.pos_far += out.pos_far;
        t.only_main += out.only_main;
        t.only_simple += out.only_simple;
        t.pairs_main += out.pairs_main;
        t.pairs_simple += out.pairs_simple;
        t.pairs_both += out.pairs_both;
        t.pairs_only_main += out.pairs_only_main;
        t.pairs_only_simple += out.pairs_only_simple;
        out
    }

    fn episodes(&mut self, t: i64, mset: &BTreeSet<Pair>, sp: &BTreeMap<Pair, i64>) {
        let gone: Vec<Pair> = self
            .main_cur
            .keys()
            .filter(|p| !mset.contains(p))
            .copied()
            .collect();
        for p in gone {
            if let Some(l) = self.main_cur.remove(&p) {
                self.main_done.push((p, l.first, l.last));
            }
        }
        for p in mset {
            match self.main_cur.get_mut(p) {
                Some(l) => l.last = t,
                None => {
                    self.main_cur.insert(*p, Life { first: t, last: t });
                }
            }
        }
        let gone: Vec<Pair> = self
            .simple_cur
            .keys()
            .filter(|p| !sp.contains_key(p))
            .copied()
            .collect();
        for p in gone {
            if let Some(l) = self.simple_cur.remove(&p) {
                self.simple_done.push((p, l.first, l.last));
            }
        }
        for (p, first) in sp {
            match self.simple_cur.get(p).copied() {
                Some(l) if l.first == *first => {
                    if let Some(l) = self.simple_cur.get_mut(p) {
                        l.last = t;
                    }
                }
                Some(l) => {
                    self.simple_done.push((*p, l.first, l.last));
                    self.simple_cur.insert(
                        *p,
                        Life {
                            first: *first,
                            last: t,
                        },
                    );
                }
                None => {
                    self.simple_cur.insert(
                        *p,
                        Life {
                            first: *first,
                            last: t,
                        },
                    );
                }
            }
        }
        for p in mset {
            if let (Some(a), Some(b)) = (self.main_cur.get(p), self.simple_cur.get(p)) {
                self.matched.insert((*p, a.first, b.first));
            }
        }
    }

    /// The text of the run: totals, the classes, the alert episodes.
    pub fn summary(&self, top: usize) -> String {
        let mut s = String::new();
        let t = &self.sum;
        let _ = writeln!(
            s,
            "SECONDS compared {}  unjoined: only in main {}, only in simple {}",
            self.seconds, self.unjoined_main, self.unjoined_simple
        );
        let main_ts = t.main_tracks.max(1) as f64;
        let _ = writeln!(
            s,
            "TRACKS aircraft-seconds: main {} simple {} both {}",
            t.main_tracks, t.simple_tracks, t.both
        );
        let _ = writeln!(
            s,
            "  both present, position within the gate {} ({:.2} per cent of both), over it {}",
            t.pos_ok,
            100.0 * t.pos_ok as f64 / t.both.max(1) as f64,
            t.pos_far
        );
        let _ = writeln!(s, "  only in main {} ({:.2} per cent of main), only in simple {} ({:.2} per cent of simple)", t.only_main, 100.0 * t.only_main as f64 / main_ts, t.only_simple, 100.0 * t.only_simple as f64 / t.simple_tracks.max(1) as f64);
        let _ = writeln!(s, "  picture agreement (both present and within the gate over the larger picture): {:.2} per cent", 100.0 * t.pos_ok as f64 / (t.both + t.only_main + t.only_simple).max(1) as f64);
        let mut d = self.dist_m.clone();
        d.sort_unstable();
        let _ = writeln!(
            s,
            "  position difference of both-present tracks, metres: median {} p95 {} p99 {} max {}",
            pct(&d, 0.5),
            pct(&d, 0.95),
            pct(&d, 0.99),
            d.last().copied().unwrap_or(0)
        );
        let mut a = self.alt_diffs.clone();
        a.sort_unstable();
        let _ = writeln!(s, "  altitude: both known {} (difference ft median {} p95 {} max {}), over the gate {}, known on one side only {}", self.alt_both, pct(&a, 0.5), pct(&a, 0.95), a.last().copied().unwrap_or(0), self.alt_far, self.alt_one_missing);
        let _ = writeln!(
            s,
            "CLASSES of track disagreement, aircraft-seconds (distinct aircraft; largest five):"
        );
        let mut classes: Vec<(&&str, &BTreeMap<u32, u32>)> = self.classes.iter().collect();
        classes.sort_by_key(|(_, m)| {
            std::cmp::Reverse(m.values().map(|v| u64::from(*v)).sum::<u64>())
        });
        for (name, m) in classes {
            let total: u64 = m.values().map(|v| u64::from(*v)).sum();
            let mut top_a: Vec<(&u32, &u32)> = m.iter().collect();
            top_a.sort_by_key(|(_, v)| std::cmp::Reverse(**v));
            let list: Vec<String> = top_a
                .iter()
                .take(5)
                .map(|(a, v)| format!("{a:06x}:{v}"))
                .collect();
            let _ = writeln!(
                s,
                "  {name}: {total} ({} aircraft) {}",
                m.len(),
                list.join(" ")
            );
        }
        if self.pairs_compared {
            let _ = writeln!(s, "ALERT PAIRS pair-seconds: main {} simple {} both {} only in main {} only in simple {}", t.pairs_main, t.pairs_simple, t.pairs_both, t.pairs_only_main, t.pairs_only_simple);
            let _ = writeln!(
                s,
                "  agreement (both over both + only one side): {:.2} per cent",
                100.0 * t.pairs_both as f64
                    / (t.pairs_both + t.pairs_only_main + t.pairs_only_simple).max(1) as f64
            );
            let mut pc: Vec<(&String, &BTreeMap<Pair, u32>)> = self.pair_classes.iter().collect();
            pc.sort_by_key(|(_, m)| {
                std::cmp::Reverse(m.values().map(|v| u64::from(*v)).sum::<u64>())
            });
            let _ = writeln!(
                s,
                "CLASSES of pair disagreement, pair-seconds (distinct pairs; largest five):"
            );
            for (name, m) in pc {
                let total: u64 = m.values().map(|v| u64::from(*v)).sum();
                let mut top_p: Vec<(&Pair, &u32)> = m.iter().collect();
                top_p.sort_by_key(|(_, v)| std::cmp::Reverse(**v));
                let list: Vec<String> = top_p
                    .iter()
                    .take(top.min(5))
                    .map(|((a, b), v)| format!("{a:06x}-{b:06x}:{v}"))
                    .collect();
                let _ = writeln!(
                    s,
                    "  {name}: {total} ({} pairs) {}",
                    m.len(),
                    list.join(" ")
                );
            }
            s.push_str(&self.episode_summary());
        } else {
            let _ = writeln!(
                s,
                "ALERT PAIRS not compared: the session was not asked for its open alerts"
            );
        }
        let _ = writeln!(s, "{}", self.counts_line());
        s
    }

    /// The counts of the run that field monitoring names (OA-REG-163), one `name=value` each; the
    /// pair count is `unknown` where the session was not asked for its open alerts.
    fn counts_line(&self) -> String {
        let t = &self.sum;
        let pairs = match self.pairs_compared {
            true => (t.pairs_only_main + t.pairs_only_simple).to_string(),
            false => "unknown".to_owned(),
        };
        format!(
            "COUNTS\tdis.tracks_one_side={}\tdis.position_over_gate={}\tdis.alert_pairs_one_side={pairs}",
            t.only_main + t.only_simple,
            t.pos_far
        )
    }

    fn episode_summary(&self) -> String {
        let mut main_eps: Vec<(Pair, i64, i64)> = self.main_done.clone();
        main_eps.extend(self.main_cur.iter().map(|(p, l)| (*p, l.first, l.last)));
        let mut simple_eps: Vec<(Pair, i64, i64)> = self.simple_done.clone();
        simple_eps.extend(self.simple_cur.iter().map(|(p, l)| (*p, l.first, l.last)));
        let mset: BTreeSet<(Pair, i64)> = self.matched.iter().map(|(p, a, _)| (*p, *a)).collect();
        let sset: BTreeSet<(Pair, i64)> = self.matched.iter().map(|(p, _, b)| (*p, *b)).collect();
        let only_main = main_eps
            .iter()
            .filter(|(p, f, _)| !mset.contains(&(*p, *f)))
            .count();
        let only_simple = simple_eps
            .iter()
            .filter(|(p, f, _)| !sset.contains(&(*p, *f)))
            .count();
        let mut diffs: Vec<i64> = self.matched.iter().map(|(_, m, s)| m - s).collect();
        diffs.sort_unstable();
        let mut s = String::new();
        let _ = writeln!(
            s,
            "ALERT EPISODES: main {} simple {} matched {} only in main {} only in simple {}",
            main_eps.len(),
            simple_eps.len(),
            self.matched.len(),
            only_main,
            only_simple
        );
        if !diffs.is_empty() {
            let at = |p: f64| {
                diffs
                    .get(((diffs.len() as f64 - 1.0) * p).round() as usize)
                    .copied()
                    .unwrap_or(0)
            };
            let simple_earlier = diffs.iter().filter(|d| **d >= 1000).count();
            let main_earlier = diffs.iter().filter(|d| **d <= -1000).count();
            let _ = writeln!(s, "  first-alert time, main minus simple, seconds: median {} p05 {} p95 {} min {} max {}; simple earlier by 1 s or more {}, main earlier by 1 s or more {}, within 1 s {}", at(0.5) / 1000, at(0.05) / 1000, at(0.95) / 1000, diffs.first().copied().unwrap_or(0) / 1000, diffs.last().copied().unwrap_or(0) / 1000, simple_earlier, main_earlier, diffs.len() - simple_earlier - main_earlier);
        }
        s
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn mt(addr: u32, lat: i64, lon: i64, flags: u16) -> MTrack {
        MTrack {
            addr,
            lat_e7: lat,
            lon_e7: lon,
            alt_ft: (flags & 2 != 0).then_some(35_000),
            flags,
        }
    }
    fn st(addr: u32, lat: i64, lon: i64, state: char) -> STrack {
        STrack {
            addr,
            lat_e7: lat,
            lon_e7: lon,
            alt_ft: Some(35_000),
            state,
        }
    }

    // Derivation: three aircraft: one at the same place in both pictures (agree), one 2 km north in
    // the simple picture (the gate is 1 NM, 1,852 m: over it), one only in the simple picture
    // (coasting) and one only in main (updating). The counts and the classes follow from that. A
    // difference of 1,800 m (under the gate) agrees.
    // REQ: OA-DIS-015
    #[test]
    fn tracks_are_classed_by_address() {
        let m = MFrame {
            index: 0,
            time_ms: 5000,
            tracks: vec![
                mt(1, 300_000_000, -820_000_000, 2),
                mt(2, 300_000_000, -819_000_000, 2),
                mt(4, 301_000_000, -820_000_000, 2),
                mt(5, 302_000_000, -820_000_000, 3),
            ],
            pairs: None,
        };
        let s = SCycle {
            time_ms: 5000,
            tracks: vec![
                st(1, 300_000_000, -820_000_000, 'A'),
                st(2, 300_180_000, -819_000_000, 'A'),
                st(3, 301_000_000, -820_000_000, 'C'),
                st(5, 302_000_000, -820_000_000, 'A'),
            ],
            ..SCycle::default()
        };
        let mut t = Totals::new();
        let r = t.second(&m, &s, &Config::default());
        assert_eq!(
            (r.both, r.pos_ok, r.pos_far, r.only_main, r.only_simple),
            (3, 2, 1, 1, 1)
        );
        let text = t.summary(5);
        assert!(text.contains("track position over the gate: 1"), "{text}");
        assert!(
            text.contains("track only in simple (simple coasting): 1"),
            "{text}"
        );
        assert!(
            text.contains("track only in main (main updating): 1"),
            "{text}"
        );
    }

    // Derivation: a pair open in both; one only in main whose aircraft are both in the simple picture
    // 0.1 degree of latitude apart (11.1 km, 6.0 NM: the 5 to 7 NM class); one only in main with an
    // aircraft the simple picture lacks; one only in simple with an aircraft main lacks.
    // REQ: OA-DIS-015
    #[test]
    fn pairs_are_classed_and_explained() {
        let m = MFrame {
            index: 0,
            time_ms: 5000,
            tracks: vec![
                mt(1, 300_000_000, -820_000_000, 2),
                mt(2, 300_000_000, -819_900_000, 2),
            ],
            pairs: Some(vec![(1, 2), (1, 3), (1, 9)]),
        };
        let s = SCycle {
            time_ms: 5000,
            tracks: vec![
                st(1, 300_000_000, -820_000_000, 'A'),
                st(2, 300_000_000, -819_900_000, 'A'),
                st(3, 301_000_000, -820_000_000, 'A'),
            ],
            pairs: vec![(1, 2, 4000), (1, 4, 4000)],
            ..SCycle::default()
        };
        let mut t = Totals::new();
        let r = t.second(&m, &s, &Config::default());
        assert_eq!(
            (r.pairs_both, r.pairs_only_main, r.pairs_only_simple),
            (1, 2, 1)
        );
        let text = t.summary(5);
        assert!(
            text.contains("simple picture has both aircraft, separation 5 to 7 NM: 1"),
            "{text}"
        );
        assert!(
            text.contains("simple has no track for one of the aircraft: 1"),
            "{text}"
        );
        assert!(
            text.contains("main has no track for one of the aircraft: 1"),
            "{text}"
        );
    }

    // Derivation: the same pair is open in main from 10 s and in simple from 4 s (its own first-alert
    // time), over three seconds; the episode is matched and main minus simple is 6 s, with simple
    // earlier. A pair open only in main for a second is an episode only in main.
    // REQ: OA-DIS-015
    #[test]
    fn first_alert_times_are_matched_by_episode() {
        let mut t = Totals::new();
        for sec in [10_000i64, 11_000, 12_000] {
            let m = MFrame {
                index: 0,
                time_ms: sec,
                tracks: vec![],
                pairs: Some(if sec == 12_000 {
                    vec![(1, 2), (7, 8)]
                } else {
                    vec![(1, 2)]
                }),
            };
            let s = SCycle {
                time_ms: sec,
                pairs: vec![(1, 2, 4_000)],
                ..SCycle::default()
            };
            t.second(&m, &s, &Config::default());
        }
        let text = t.summary(5);
        assert!(
            text.contains(
                "ALERT EPISODES: main 2 simple 1 matched 1 only in main 1 only in simple 0"
            ),
            "{text}"
        );
        assert!(
            text.contains("median 6 p05 6 p95 6 min 6 max 6; simple earlier by 1 s or more 1"),
            "{text}"
        );
    }

    // Derivation: the summary ends with one line of the counts field monitoring names for this
    // program, each under the name the file gives it: two tracks on one side only and one over the
    // gate, and no pair count where no alerts were compared.
    // REQ: OA-REG-163
    #[test]
    fn the_summary_ends_with_the_counts_in_service() {
        let mut totals = Totals::default();
        totals.sum.only_main = 1;
        totals.sum.only_simple = 1;
        totals.sum.pos_far = 1;
        let text = totals.summary(5);
        let last = text.lines().last().unwrap();
        assert_eq!(
            last,
            "COUNTS\tdis.tracks_one_side=2\tdis.position_over_gate=1\tdis.alert_pairs_one_side=unknown"
        );
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/safety/field-monitoring.toml");
        let file = String::from_utf8(oa_sealed::read(file).unwrap()).unwrap();
        let named = file.split('"').filter(|name| name.starts_with("dis."));
        let mut count = 0;
        for name in named {
            assert!(
                last.contains(&format!("\t{name}=")),
                "{name} is not written"
            );
            count += 1;
        }
        assert!(count > 0);
    }

    // Derivation: percentiles of 1..=100 by nearest rank are 51 (median, index 50 by the rounding of
    // 99 x 0.5), 95 and 99; an empty list is 0.
    // REQ: OA-DIS-015
    #[test]
    fn percentiles() {
        let v: Vec<u32> = (1..=100).collect();
        assert_eq!((pct(&v, 0.5), pct(&v, 0.95), pct(&v, 0.99)), (51, 95, 99));
        assert_eq!(pct(&[], 0.5), 0);
    }
}
