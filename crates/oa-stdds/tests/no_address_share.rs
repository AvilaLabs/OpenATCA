//! What share of terminal traffic has no Mode S address (the only aircraft the close-pair problem
//! can touch), measured on a recorded STDDS day. Counts and distributions only: no row, callsign,
//! address or code is printed, and nothing recorded is committed. Run (laptop only):
//! `OPENATCA_DATA=<data root> RE_STDDS_DIR=<directory of .oaf.gz files> cargo test --release -p
//! oa-stdds --test no_address_share -- --ignored --nocapture`. `RE_STDDS_DIR` is the one variable
//! naming the recording; the report skips when it is unset. Every file is opened through the seal
//! guard (`oa_sealed::open`), which refuses the hold-out days. Terminal tracks are not en route
//! traffic, and STARS has already fused (and possibly filtered) them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_feed::frame::MAX_FRAME_LEN;
use oa_feed::reader::{FrameReader, FrameWorkBudget};
use oa_feed::replay::REPLAY_LIMITS;
use oa_feed::Kind as FrameKind;
use oa_stdds::tais::tais_bit;
use oa_stdds::{new_stats, parse_message, Limits, Message, TaisField, TaisRecord};
use oa_xml::{Limits as XmlLimits, Parser};
use oa_zip::GzipReader;
use std::collections::{BTreeMap, HashMap};
use std::io::Read;

/// One track segment's airborne reports: time (s), east and north (m), altitude (ft).
type Series = Vec<(f64, f32, f32, i32)>;

const NM: f64 = 1852.0;
/// Airborne: reported altitude above this, feet. (The record's own airborne flag is not read.)
const AIRBORNE_FT: i32 = 1500;
const NO_ADDR: u32 = u32::MAX;

/// What one record carried, in the fields this report needs.
#[derive(Clone, Copy)]
struct Rec {
    t: f64,
    x: f32,
    y: f32,
    alt: i32,
    track: u32,
    addr: u32,
    acid: u32,
    fac: u16,
    rec_type: u16,
    /// 0 valid address, 1 element present and empty, 2 refused, 3 marked invalid, 4 absent, 5 the
    /// all-zero value (STARS's placeholder: half the records of the recorded day carry it).
    addr_state: u8,
    /// 0 no code, 1 code 1200, 2 another (discrete) code.
    code: u8,
    /// 0 flag absent, 1 false, 2 true.
    adsb: u8,
}

#[derive(Default)]
struct Acc {
    files: usize,
    first_ms: Option<i64>,
    last_ms: i64,
    frames: u64,
    other_frames: u64,
    sealed_frames: u64,
    messages_tais: u64,
    messages_other: u64,
    messages_refused: u64,
    records: u64,
    records_with_field_errors: u64,
    no_position_or_altitude: u64,
    pseudo: u64,
    facs: Vec<[u8; 8]>,
    frames_origin: HashMap<[u8; 8], (f64, f64)>,
    rec_types: Vec<[u8; 8]>,
    recs: Vec<Rec>,
    /// Frames received outside `[from, to)` (Unix ns) are skipped unparsed.
    window_ns: Option<(i64, i64)>,
}

fn hash8(c: &[u8; 8]) -> u32 {
    if c[0] == 0 {
        return 0;
    }
    c.iter().fold(2166136261u32, |h, b| {
        (h ^ u32::from(*b)).wrapping_mul(16777619)
    })
}

impl Acc {
    fn record(&mut self, fac: usize, r: &TaisRecord) {
        self.records += 1;
        self.records_with_field_errors += u64::from(r.errors != 0);
        let (Some(t), Some(lat), Some(lon), Some(alt)) =
            (r.mrt_time_ms, r.lat_e7, r.lon_e7, r.reported_alt_ft)
        else {
            self.no_position_or_altitude += 1;
            return;
        };
        if r.pseudo == Some(true) {
            self.pseudo += 1;
            return;
        }
        self.first_ms = Some(self.first_ms.map_or(t, |f| f.min(t)));
        self.last_ms = self.last_ms.max(t);
        let (la, lo) = (f64::from(lat) * 1e-7, f64::from(lon) * 1e-7);
        let org = *self.frames_origin.entry(self.facs[fac]).or_insert((la, lo));
        let x = (lo - org.1) * org.0.to_radians().cos() * 111_320.0;
        let y = (la - org.0) * 110_574.0;
        let rt = match self.rec_types.iter().position(|c| *c == r.rec_type) {
            Some(i) => i,
            None => {
                self.rec_types.push(r.rec_type);
                self.rec_types.len() - 1
            }
        };
        let bit = |f: TaisField| tais_bit(f);
        let addr_state = if r.mode_s_addr == Some(0) {
            5
        } else if r.mode_s_addr.is_some() {
            0
        } else if r.present_empty & bit(TaisField::AcAddress) != 0 {
            1
        } else if r.errors & bit(TaisField::AcAddress) != 0 {
            2
        } else if r.invalidated & bit(TaisField::AcAddress) != 0 {
            3
        } else {
            4
        };
        self.recs.push(Rec {
            t: t as f64 / 1000.0,
            x: x as f32,
            y: y as f32,
            alt,
            track: r.track_num.unwrap_or(u32::MAX),
            addr: r.mode_s_addr.filter(|a| *a != 0).unwrap_or(NO_ADDR),
            acid: hash8(&r.acid),
            fac: fac as u16,
            rec_type: rt as u16,
            addr_state,
            code: match r.reported_beacon {
                None => 0,
                Some(1200) => 1,
                Some(_) => 2,
            },
            adsb: match r.adsb {
                None => 0,
                Some(false) => 1,
                Some(true) => 2,
            },
        });
    }

    fn payload(&mut self, parser: &mut Parser, payload: &[u8]) {
        let limits = Limits::new(oa_sealed::sealed_drop_window());
        let mut st = new_stats();
        match parse_message(parser, payload, &limits, &mut st) {
            Ok(Message::Tais(m)) => {
                self.messages_tais += 1;
                let fac = match self.facs.iter().position(|c| *c == m.src) {
                    Some(i) => i,
                    None => {
                        self.facs.push(m.src);
                        self.facs.len() - 1
                    }
                };
                for r in &m.records {
                    self.record(fac, r);
                }
            }
            Ok(_) => self.messages_other += 1,
            Err(_) => self.messages_refused += 1,
        }
    }
}

/// Reads one `.oaf.gz` through the seal guard into `acc`.
fn read_file(path: &std::path::Path, acc: &mut Acc, parser: &mut Parser) {
    let mut f = oa_sealed::open(path).unwrap();
    let mut storage = vec![0u8; 2 * MAX_FRAME_LEN];
    let mut reader = FrameReader::new(&mut storage).unwrap();
    let mut gz = GzipReader::new(REPLAY_LIMITS);
    let mut chunk = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut chunk).unwrap();
        if n == 0 {
            break;
        }
        gz.push(&chunk[..n], &mut |b: &[u8]| -> Result<(), String> {
            let mut off = 0;
            while off < b.len() {
                let budget = FrameWorkBudget::for_capacity(reader.capacity());
                let took = reader
                    .push_with_budget(&b[off..], budget)
                    .map_err(|e| format!("{e:?}"))?;
                off += took;
                loop {
                    let budget = FrameWorkBudget::for_capacity(reader.capacity());
                    let Some(ev) = reader
                        .next_with_budget(budget)
                        .map_err(|e| format!("{e:?}"))?
                    else {
                        break;
                    };
                    let Ok(fr) = ev else { continue };
                    acc.frames += 1;
                    if oa_sealed::in_sealed_window(fr.recv_unix_ns) {
                        acc.sealed_frames += 1;
                        continue;
                    }
                    if acc
                        .window_ns
                        .is_some_and(|(a, b)| fr.recv_unix_ns < a || fr.recv_unix_ns >= b)
                    {
                        continue;
                    }
                    if fr.kind == FrameKind::Message {
                        acc.payload(parser, fr.payload);
                    } else {
                        acc.other_frames += 1;
                    }
                }
                if took == 0 {
                    break;
                }
            }
            Ok(())
        })
        .unwrap();
    }
    acc.files += 1;
}

fn pct(a: u64, b: u64) -> String {
    format!("{:.2} % ({a} of {b})", 100.0 * a as f64 / b.max(1) as f64)
}

fn med(v: &mut [f64]) -> (f64, f64, f64) {
    v.sort_by(|a, b| a.total_cmp(b));
    (v[0], v[v.len() / 2], v[v.len() - 1])
}

/// Linear position of a series at `t`; `None` across a gap over 15 s or outside it.
fn interp(s: &[(f64, f32, f32, i32)], t: f64) -> Option<(f64, f64, f64)> {
    let i = s.partition_point(|p| p.0 <= t);
    if i == 0 || i >= s.len() {
        return None;
    }
    let (a, b) = (s[i - 1], s[i]);
    let dt = b.0 - a.0;
    if dt > 15.0 || dt <= 0.0 {
        return None;
    }
    let f = (t - a.0) / dt;
    Some((
        f64::from(a.1) + f * f64::from(b.1 - a.1),
        f64::from(a.2) + f * f64::from(b.2 - a.2),
        f64::from(a.3) + f * f64::from(b.3 - a.3),
    ))
}

/// Pairs of series within `h_m` and `v_ft` of each other for `min_s` seconds or more (steps of 2 s,
/// both interpolable): (a, b, start, end).
fn find_pairs(
    ss: &[Vec<(f64, f32, f32, i32)>],
    h_m: f64,
    v_ft: f64,
    min_s: f64,
) -> Vec<(usize, usize, f64, f64)> {
    if ss.is_empty() {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..ss.len()).collect();
    order.sort_by(|a, b| ss[*a][0].0.total_cmp(&ss[*b][0].0));
    let hi = ss.iter().map(|s| s[s.len() - 1].0).fold(f64::MIN, f64::max);
    let mut t = ss[order[0]][0].0;
    let (mut next, mut active) = (0usize, Vec::<usize>::new());
    let mut open: HashMap<(usize, usize), (f64, f64)> = HashMap::new();
    let mut done = Vec::new();
    while t <= hi {
        while next < order.len() && ss[order[next]][0].0 <= t {
            active.push(order[next]);
            next += 1;
        }
        active.retain(|&i| ss[i][ss[i].len() - 1].0 >= t);
        let here: Vec<(usize, (f64, f64, f64))> = active
            .iter()
            .filter_map(|&i| interp(&ss[i], t).map(|p| (i, p)))
            .collect();
        let mut grid: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (n, (_, p)) in here.iter().enumerate() {
            grid.entry(((p.0 / h_m).floor() as i32, (p.1 / h_m).floor() as i32))
                .or_default()
                .push(n);
        }
        let mut touched = Vec::new();
        for (&(cx, cy), cell) in &grid {
            for dx in -1..=1 {
                for dy in -1..=1 {
                    let Some(other) = grid.get(&(cx + dx, cy + dy)) else {
                        continue;
                    };
                    for &m in cell {
                        for &n in other {
                            if m >= n {
                                continue;
                            }
                            let (pa, pb) = (here[m].1, here[n].1);
                            if (pa.0 - pb.0).hypot(pa.1 - pb.1) > h_m || (pa.2 - pb.2).abs() > v_ft
                            {
                                continue;
                            }
                            let key = (here[m].0.min(here[n].0), here[m].0.max(here[n].0));
                            touched.push(key);
                            open.entry(key).or_insert((t, t)).1 = t;
                        }
                    }
                }
            }
        }
        touched.sort_unstable();
        let ended: Vec<_> = open
            .iter()
            .filter(|(k, r)| r.1 < t && touched.binary_search(k).is_err())
            .map(|(k, _)| *k)
            .collect();
        for k in ended {
            let r = open.remove(&k).unwrap();
            if r.1 - r.0 >= min_s {
                done.push((k.0, k.1, r.0, r.1));
            }
        }
        t += 2.0;
    }
    for (k, r) in open {
        if r.1 - r.0 >= min_s {
            done.push((k.0, k.1, r.0, r.1));
        }
    }
    done
}

/// True if the pair looks like one aircraft twice: the same address or callsign, or a nearly
/// constant offset under 100 m.
fn same_aircraft(
    a: &[Rec],
    b: &[Rec],
    sa: &[(f64, f32, f32, i32)],
    sb: &[(f64, f32, f32, i32)],
    (t0, t1): (f64, f64),
) -> bool {
    if a[0].addr != NO_ADDR && a.iter().any(|r| r.addr == b[0].addr) && b[0].addr != NO_ADDR {
        return true;
    }
    if a[0].acid != 0 && a[0].acid == b[0].acid {
        return true;
    }
    let (mut n, mut sx, mut sy, mut sxx, mut syy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    let mut t = t0;
    while t <= t1 {
        if let (Some(p), Some(q)) = (interp(sa, t), interp(sb, t)) {
            let (dx, dy) = (p.0 - q.0, p.1 - q.1);
            n += 1.0;
            sx += dx;
            sy += dy;
            sxx += dx * dx;
            syy += dy * dy;
        }
        t += 2.0;
    }
    if n == 0.0 {
        return false;
    }
    let (mx, my) = (sx / n, sy / n);
    let sd = ((sxx / n - mx * mx).max(0.0) + (syy / n - my * my).max(0.0)).sqrt();
    mx.hypot(my) < 100.0 && sd < 30.0
}

/// The report. `RE_STDDS_DIR` is the directory of the recorded day's `.oaf.gz` files.
// REQ: OA-STD-001
#[test]
#[ignore = "report: needs a recorded STDDS day (RE_STDDS_DIR) and OPENATCA_DATA"]
#[allow(clippy::too_many_lines)]
fn no_address_share_report() {
    let Ok(dir) = std::env::var("RE_STDDS_DIR") else {
        println!("RE_STDDS_DIR is not set: skipped");
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.to_string_lossy().ends_with(".oaf.gz"))
        .collect();
    files.sort();
    let mut parser = Parser::new(XmlLimits::default()).unwrap();
    let mut acc = Acc::default();
    for f in &files {
        read_file(f, &mut acc, &mut parser);
    }
    let hours = (acc.last_ms - acc.first_ms.unwrap_or(0)) as f64 / 3.6e6;
    let mut out = format!(
        "FILES {} spanning {hours:.2} h of record times; frames {} (other kinds {}, in a sealed window {}); TAIS messages {}, other messages {}, refused messages {}; TAIS records {} (with a refused field {}, no position or altitude {}, pseudo tracks {}); facilities {}\n",
        acc.files, acc.frames, acc.other_frames, acc.sealed_frames, acc.messages_tais,
        acc.messages_other, acc.messages_refused, acc.records, acc.records_with_field_errors,
        acc.no_position_or_altitude, acc.pseudo, acc.facs.len()
    );
    let day0 = acc.first_ms.unwrap_or(0) as f64 / 1000.0;
    let mut recs = std::mem::take(&mut acc.recs);
    recs.sort_by(|a, b| {
        (a.fac, a.track)
            .cmp(&(b.fac, b.track))
            .then(a.t.total_cmp(&b.t))
    });
    // Segments: one track number's records, split at gaps over 120 s.
    let mut segs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < recs.len() {
        let mut j = i + 1;
        while j < recs.len()
            && recs[j].fac == recs[i].fac
            && recs[j].track == recs[i].track
            && recs[j].t - recs[j - 1].t <= 120.0
        {
            j += 1;
        }
        segs.push((i, j));
        i = j;
    }
    let seg_has_addr = |&(a, b): &(usize, usize)| recs[a..b].iter().any(|r| r.addr_state == 0);
    // Record types that ever carry an address.
    let mut carries = vec![false; acc.rec_types.len()];
    for r in &recs {
        if r.addr_state == 0 {
            carries[r.rec_type as usize] = true;
        }
    }
    // Sanity of the field itself, over every kept record (any altitude): address states, the
    // all-zero and all-ones values, and the codes the records carry.
    let mut st = [0u64; 6];
    let (mut ones, mut c1200, mut cnone, mut cdisc, mut low) = (0u64, 0u64, 0u64, 0u64, 0u64);
    for r in &recs {
        st[r.addr_state as usize] += 1;
        ones += u64::from(r.addr == 0x00FF_FFFF);
        low += u64::from(r.alt <= AIRBORNE_FT);
        match r.code {
            0 => cnone += 1,
            1 => c1200 += 1,
            _ => cdisc += 1,
        }
    }
    out += &format!(
        "FIELD over all {} kept records ({low} at or under {AIRBORNE_FT} ft): address valid {}, empty element {}, refused {}, marked invalid {}, absent {}, all-zero value {}; address value FFFFFF {ones}; reported code: discrete {cdisc}, 1200 {c1200}, none {cnone}\n",
        recs.len(), st[0], st[1], st[2], st[3], st[4], st[5]
    );
    // Airborne track-seconds, each (segment, second) once, classified by the first record in it.
    #[derive(Default, Clone, Copy)]
    struct C {
        total: u64,
        addr: u64,
        none: u64,
        none_discrete: u64,
        none_1200: u64,
        none_nocode: u64,
        none_empty_el: u64,
        none_refused: u64,
        none_absent: u64,
        none_zero: u64,
        none_in_addr_seg: u64,
        none_kind_never_carries: u64,
    }
    let mut all = C::default();
    let mut bands = [C::default(); 4];
    let mut by_adsb = [C::default(); 3];
    let mut per_fac: BTreeMap<u16, C> = BTreeMap::new();
    let mut rt_none: BTreeMap<u16, u64> = BTreeMap::new();
    let mut rt_addr: BTreeMap<u16, u64> = BTreeMap::new();
    for s in &segs {
        let has = seg_has_addr(s);
        let mut last_sec = i64::MIN;
        for r in &recs[s.0..s.1] {
            let sec = (r.t - day0).floor() as i64;
            if sec == last_sec || r.alt <= AIRBORNE_FT {
                continue;
            }
            last_sec = sec;
            let band = match r.alt {
                ..=2999 => 0,
                3000..=9999 => 1,
                10000..=17999 => 2,
                _ => 3,
            };
            for c in [
                &mut all,
                &mut bands[band],
                &mut by_adsb[r.adsb as usize],
                per_fac.entry(r.fac).or_default(),
            ] {
                c.total += 1;
                if r.addr_state == 0 {
                    c.addr += 1;
                    continue;
                }
                c.none += 1;
                match r.code {
                    0 => c.none_nocode += 1,
                    1 => c.none_1200 += 1,
                    _ => c.none_discrete += 1,
                }
                match r.addr_state {
                    1 => c.none_empty_el += 1,
                    5 => c.none_zero += 1,
                    2 | 3 => c.none_refused += 1,
                    _ => c.none_absent += 1,
                }
                c.none_in_addr_seg += u64::from(has);
                c.none_kind_never_carries += u64::from(!carries[r.rec_type as usize]);
            }
            if r.addr_state == 0 {
                *rt_addr.entry(r.rec_type).or_default() += 1;
            } else {
                *rt_none.entry(r.rec_type).or_default() += 1;
            }
        }
    }
    let show = |name: &str, c: &C| {
        format!(
            "{name}: track-seconds {}; with address {}; without {}; of those without: discrete code {}, code 1200 {}, no code {}\n",
            c.total,
            pct(c.addr, c.total),
            pct(c.none, c.total),
            pct(c.none_discrete, c.none),
            pct(c.none_1200, c.none),
            pct(c.none_nocode, c.none)
        )
    };
    out += &format!("AIRBORNE = reported altitude above {AIRBORNE_FT} ft (the record's own airborne flag is not read)\n");
    out += &show("ALL airborne", &all);
    for (n, c) in [
        "under 3,000 ft",
        "3,000-10,000",
        "10,000-18,000",
        "above 18,000",
    ]
    .iter()
    .zip(&bands)
    {
        out += &show(&format!("  band {n}"), c);
    }
    for (n, c) in ["ADS-B flag absent", "ADS-B flag false", "ADS-B flag true"]
        .iter()
        .zip(&by_adsb)
    {
        out += &show(&format!("  {n}"), c);
    }
    out += &format!(
        "WHAT 'NO ADDRESS' MEANS, of the record-seconds without an address: the all-zero value {}; element present and empty {}; present but refused or marked invalid {}; element absent {}; on a track segment that carries an address in another record {}; in a record type that never carries an address anywhere in the day (cannot tell no address from field absent for this kind) {}\n",
        pct(all.none_zero, all.none),
        pct(all.none_empty_el, all.none),
        pct(all.none_refused, all.none),
        pct(all.none_absent, all.none),
        pct(all.none_in_addr_seg, all.none),
        pct(all.none_kind_never_carries, all.none),
    );
    out += &format!(
        "  record types: {} seen; carrying an address anywhere {}; address-carrying record-seconds by type {:?}; no-address by type {:?}\n",
        acc.rec_types.len(),
        carries.iter().filter(|c| **c).count(),
        rt_addr.values().collect::<Vec<_>>(),
        rt_none.values().collect::<Vec<_>>()
    );
    let mut shares: Vec<f64> = per_fac
        .values()
        .filter(|c| c.total >= 1000)
        .map(|c| 100.0 * c.none as f64 / c.total as f64)
        .collect();
    if !shares.is_empty() {
        let (lo, m, hi) = med(&mut shares);
        out += &format!(
            "PER FACILITY no-address share, facilities with 1000 or more airborne track-seconds {} of {}: min {lo:.1} %, median {m:.1} %, max {hi:.1} %\n",
            shares.len(),
            per_fac.len()
        );
    }
    // Segment level: aircraft (airborne segments) without an address anywhere in them.
    let mut airborne_segs = 0u64;
    let mut no_addr_segs = 0u64;
    let mut by_fac: BTreeMap<u16, Vec<(usize, Series)>> = BTreeMap::new();
    for (si, s) in segs.iter().enumerate() {
        let series: Vec<(f64, f32, f32, i32)> = recs[s.0..s.1]
            .iter()
            .filter(|r| r.alt > AIRBORNE_FT)
            .map(|r| (r.t, r.x, r.y, r.alt))
            .collect();
        if series.len() < 3 {
            continue;
        }
        airborne_segs += 1;
        no_addr_segs += u64::from(!seg_has_addr(s));
        by_fac.entry(recs[s.0].fac).or_default().push((si, series));
    }
    out += &format!(
        "AIRCRAFT (airborne track segments with 3 or more airborne records): {airborne_segs}; with no address in any record {}\n",
        pct(no_addr_segs, airborne_segs)
    );
    let (mut pairs, mut rejected, mut involving_none, mut both_none, mut one_none) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    let mut none_aircraft_in_pair = std::collections::BTreeSet::new();
    let mut pair_none_total = 0u64;
    for list in by_fac.values() {
        let series: Vec<Vec<(f64, f32, f32, i32)>> = list.iter().map(|(_, s)| s.clone()).collect();
        let mut seen: HashMap<(usize, usize), f64> = HashMap::new();
        for (a, b, t0, t1) in find_pairs(&series, NM, 500.0, 30.0) {
            let (sa, sb) = (segs[list[a].0], segs[list[b].0]);
            if same_aircraft(
                &recs[sa.0..sa.1],
                &recs[sb.0..sb.1],
                &series[a],
                &series[b],
                (t0, t1),
            ) {
                rejected += 1;
                continue;
            }
            // The same pair again within 300 s counts once.
            if seen.get(&(a, b)).is_some_and(|t| (t0 - t).abs() < 300.0) {
                continue;
            }
            seen.insert((a, b), t0);
            pairs += 1;
            let (na, nb) = (!seg_has_addr(&sa), !seg_has_addr(&sb));
            if na || nb {
                involving_none += 1;
                one_none += u64::from(na != nb);
                both_none += u64::from(na && nb);
                for (x, n) in [(a, na), (b, nb)] {
                    if n {
                        none_aircraft_in_pair.insert((list[x].0, 0u8));
                    }
                }
            }
            pair_none_total += u64::from(na) + u64::from(nb);
        }
    }
    out += &format!(
        "PAIRS within 1 NM and 500 ft for 30 s or more (gaps over 15 s not bridged; same facility only): {pairs} kept after {rejected} rejected as one aircraft twice (same address, same callsign, or constant offset under 100 m); involving a no-address aircraft {involving_none}: both without an address {both_none}, only one {one_none}; no-address aircraft in at least one such pair {} of {no_addr_segs} ({:.2} %)\n",
        none_aircraft_in_pair.len(),
        100.0 * none_aircraft_in_pair.len() as f64 / no_addr_segs.max(1) as f64
    );
    let _ = pair_none_total;
    println!("\n{out}");
}

// REQ: OA-STD-001
#[test]
fn the_pair_finder_keeps_a_pair_that_stays_within_a_nautical_mile() {
    let line = |y: f32, alt: i32| -> Vec<(f64, f32, f32, i32)> {
        (0..100)
            .map(|k| (f64::from(k) * 3.0, k as f32 * 150.0, y, alt))
            .collect()
    };
    let near = [line(0.0, 5000), line(900.0, 5300)];
    assert_eq!(find_pairs(&near, NM, 500.0, 30.0).len(), 1);
    let apart = [line(0.0, 5000), line(900.0, 6000)];
    assert!(find_pairs(&apart, NM, 500.0, 30.0).is_empty());
    let wide = [line(0.0, 5000), line(3000.0, 5000)];
    assert!(find_pairs(&wide, NM, 500.0, 30.0).is_empty());
}

// REQ: OA-STD-001
#[test]
fn a_missing_stdds_directory_variable_skips_the_report() {
    if std::env::var("RE_STDDS_DIR").is_err() {
        no_address_share_report();
    }
}

// ---------------------------------------------------------------- cross-check against ADS-B

/// One airborne track segment of a facility, with what the matcher found.
#[derive(Clone, Copy)]
struct Sg {
    fac: u16,
    lo: usize,
    hi: usize,
    /// The segment's address, if any record carried a valid one.
    addr: u32,
    /// Airborne seconds with a record.
    secs: u64,
    band: usize,
    /// 0 discrete, 1 code 1200, 2 none.
    code: usize,
    /// Matched (3 or more samples) any ADS-B aircraft, at no shift and at the 10 minute shift.
    any: [bool; 2],
    /// Matched the segment's own address at no shift.
    own: bool,
}

fn band_of(alt: i32) -> usize {
    match alt {
        ..=2999 => 0,
        3000..=9999 => 1,
        10000..=17999 => 2,
        _ => 3,
    }
}

/// The cross-check of the no-address tracks against the recorded ADS-B of the same day. Needs
/// `RE_STDDS_DIR` (the `.oaf.gz` directory), `RE_ADSB_DIR` (the day archive directory with the two
/// tar parts `*.tar.aa` and `*.tar.ab`), and `OPENATCA_DATA`. `RE_DAY_UNIX_S` is the day's 00:00 UTC
/// (default 2026-11-24), `RE_WIN_FROM_S` and `RE_WIN_TO_S` the window in seconds of that day.
// REQ: OA-STD-001
#[test]
#[ignore = "report: needs RE_STDDS_DIR, RE_ADSB_DIR and OPENATCA_DATA"]
#[allow(clippy::needless_range_loop)]
#[allow(clippy::too_many_lines)]
fn address_crosscheck_report() {
    let (Ok(dir), Ok(adir)) = (std::env::var("RE_STDDS_DIR"), std::env::var("RE_ADSB_DIR")) else {
        println!("RE_STDDS_DIR or RE_ADSB_DIR is not set: skipped");
        return;
    };
    let var = |k: &str, d: i64| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let day = var("RE_DAY_UNIX_S", 1_795_478_400);
    let (w0, w1) = (
        day + var("RE_WIN_FROM_S", 7200),
        day + var("RE_WIN_TO_S", 14400),
    );
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.to_string_lossy().ends_with(".oaf.gz"))
        .collect();
    files.sort();
    let mut parser = Parser::new(XmlLimits::default()).unwrap();
    let mut acc = Acc {
        window_ns: Some((w0 * 1_000_000_000, w1 * 1_000_000_000)),
        ..Acc::default()
    };
    for f in &files {
        read_file(f, &mut acc, &mut parser);
    }
    let mut recs = std::mem::take(&mut acc.recs);
    recs.sort_by(|a, b| {
        (a.fac, a.track)
            .cmp(&(b.fac, b.track))
            .then(a.t.total_cmp(&b.t))
    });
    let mut out = format!(
        "WINDOW {} s of day, TAIS files {}, records kept in it {}, facilities with records {}\n",
        w1 - w0,
        acc.files,
        recs.len(),
        acc.facs.len()
    );
    // Segments and per-facility no-address share of airborne track-seconds.
    let mut segs: Vec<Sg> = Vec::new();
    let mut per_fac: BTreeMap<u16, (u64, u64)> = BTreeMap::new();
    let mut i = 0;
    while i < recs.len() {
        let mut j = i + 1;
        while j < recs.len()
            && recs[j].fac == recs[i].fac
            && recs[j].track == recs[i].track
            && recs[j].t - recs[j - 1].t <= 120.0
        {
            j += 1;
        }
        let air: Vec<&Rec> = recs[i..j].iter().filter(|r| r.alt > AIRBORNE_FT).collect();
        let addr = recs[i..j]
            .iter()
            .rev()
            .find(|r| r.addr_state == 0)
            .map_or(NO_ADDR, |r| r.addr);
        let mut secs = 0u64;
        let mut last = i64::MIN;
        for r in &air {
            let s = r.t.floor() as i64;
            if s != last {
                secs += 1;
                last = s;
                let e = per_fac.entry(r.fac).or_default();
                e.0 += 1;
                e.1 += u64::from(r.addr_state != 0);
            }
        }
        if air.len() >= 3 && air[air.len() - 1].t - air[0].t >= 60.0 {
            let mean = air.iter().map(|r| i64::from(r.alt)).sum::<i64>() / air.len() as i64;
            let code = if air.iter().any(|r| r.code == 2) {
                0
            } else if air.iter().any(|r| r.code == 1) {
                1
            } else {
                2
            };
            segs.push(Sg {
                fac: recs[i].fac,
                lo: i,
                hi: j,
                addr,
                secs,
                band: band_of(mean as i32),
                code,
                any: [false; 2],
                own: false,
            });
        }
        i = j;
    }
    // Ten facilities spread over the no-address share range.
    let mut facs: Vec<(f64, u16)> = per_fac
        .iter()
        .filter(|(_, c)| c.0 >= 3000)
        .map(|(f, c)| (c.1 as f64 / c.0 as f64, *f))
        .collect();
    facs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let n_pick = 10.min(facs.len());
    let pick: Vec<(f64, u16)> = (0..n_pick)
        .map(|k| facs[k * (facs.len() - 1) / (n_pick - 1).max(1)])
        .collect();
    out += &format!(
        "FACILITIES eligible (3000 or more airborne track-seconds in the window) {}; picked {} with no-address shares (%) {:?}\n",
        facs.len(),
        pick.len(),
        pick.iter().map(|p| (p.0 * 1000.0).round() / 10.0).collect::<Vec<_>>()
    );
    let origins: Vec<(f64, f64)> = pick
        .iter()
        .map(|p| acc.frames_origin[&acc.facs[p.1 as usize]])
        .collect();
    let (la0, la1) = origins
        .iter()
        .fold((90.0f64, -90.0f64), |a, o| (a.0.min(o.0), a.1.max(o.0)));
    let (lo0, lo1) = origins
        .iter()
        .fold((180.0f64, -180.0f64), |a, o| (a.0.min(o.1), a.1.max(o.1)));
    let e7 = |d: f64| (d * 1e7) as i32;
    let filter = oa_adsb::Filter {
        lat_min_e7: e7(la0 - 3.5),
        lat_max_e7: e7(la1 + 3.5),
        lon_min_e7: e7(lo0 - 5.0),
        lon_max_e7: e7(lo1 + 5.0),
        from_ns: (w0 - 700) * 1_000_000_000,
        to_ns: (w1 + 700) * 1_000_000_000,
    };
    let mut parts = Vec::new();
    for suffix in ["aa", "ab"] {
        let p = std::fs::read_dir(&adir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .find(|p| p.to_string_lossy().ends_with(&format!(".tar.{suffix}")))
            .expect("archive part");
        parts.push(std::io::BufReader::with_capacity(
            1 << 20,
            oa_sealed::open(&p).unwrap(),
        ));
    }
    let mut held = oa_adsb::Reports::default();
    let mut sealed = 0u64;
    let res = oa_adsb::scan_archive_counted(
        parts,
        &filter,
        &mut |r: &oa_adsb::Reports| -> Result<(), String> {
            oa_adsb::reports_extend(&mut held, r);
            Ok(())
        },
        &mut sealed,
    );
    assert!(res.is_ok(), "archive scan failed");
    out += &format!(
        "ADS-B archive rows kept in the box and window {} (rows in a sealed window {sealed}); scan {}\n",
        oa_adsb::reports_len(&held),
        match res.as_ref().map(|r| &r.end) {
            Ok(oa_adsb::ScanEnd::Complete) => "complete",
            _ => "ended early",
        }
    );
    // Per aircraft series (lat, lon in degrees as f64 pairs kept in Series later per facility).
    let mut by_icao: BTreeMap<u32, Vec<(f64, f64, f64, i32)>> = BTreeMap::new();
    for k in 0..oa_adsb::reports_len(&held) {
        let alt = held.baro_alt_ft[k];
        if alt == oa_adsb::NONE_I32 || held.flags[k] & oa_adsb::F_GROUND != 0 {
            continue;
        }
        by_icao.entry(held.icao[k]).or_default().push((
            held.time_ns[k] as f64 / 1e9,
            f64::from(held.lat_e7[k]) * 1e-7,
            f64::from(held.lon_e7[k]) * 1e-7,
            alt,
        ));
    }
    drop(held);
    out += &format!("ADS-B aircraft in the box {}\n", by_icao.len());
    // Per facility matching.
    let (mut pairs_tot, mut pairs_unm, mut pairs_both, mut pairs_unknown) =
        (0u64, 0u64, 0u64, 0u64);
    let mut unmatched_set = std::collections::BTreeSet::new();
    for (pi, &(_, fac)) in pick.iter().enumerate() {
        let (la, lo) = origins[pi];
        let k = la.to_radians().cos() * 111_320.0;
        let cand: Vec<(u32, Series)> = by_icao
            .iter()
            .filter_map(|(ic, v)| {
                let s: Series = v
                    .iter()
                    .map(|p| {
                        (
                            p.0,
                            ((p.2 - lo) * k) as f32,
                            ((p.1 - la) * 110_574.0) as f32,
                            p.3,
                        )
                    })
                    .collect();
                let near = s
                    .iter()
                    .any(|p| f64::from(p.1).hypot(f64::from(p.2)) < 250_000.0);
                (near && s.len() >= 3).then_some((*ic & 0x00FF_FFFF, s))
            })
            .map(|(ic, mut s)| {
                s.sort_by(|a, b| a.0.total_cmp(&b.0));
                (ic, s)
            })
            .collect();
        for si in 0..segs.len() {
            if segs[si].fac != fac {
                continue;
            }
            let sg = segs[si];
            for (shift_i, shift) in [0.0f64, 600.0].iter().enumerate() {
                let mut counts = vec![0u32; cand.len()];
                let mut last_s = i64::MIN;
                for r in recs[sg.lo..sg.hi].iter().filter(|r| r.alt > AIRBORNE_FT) {
                    let sec = (r.t / 3.0).floor() as i64; // samples at least 3 s apart
                    if sec == last_s {
                        continue;
                    }
                    last_s = sec;
                    for (ci, (_, s)) in cand.iter().enumerate() {
                        if let Some(p) = interp(s, r.t + shift) {
                            if (p.0 - f64::from(r.x)).hypot(p.1 - f64::from(r.y)) <= NM
                                && (p.2 - f64::from(r.alt)).abs() <= 300.0
                            {
                                counts[ci] += 1;
                            }
                        }
                    }
                }
                segs[si].any[shift_i] = counts.iter().any(|c| *c >= 3);
                if shift_i == 0 && sg.addr != NO_ADDR {
                    segs[si].own = cand
                        .iter()
                        .zip(&counts)
                        .any(|((ic, _), c)| *ic == (sg.addr & 0x00FF_FFFF) && *c >= 3);
                }
            }
        }
        // Close pairs of this facility in the window.
        let mut list: Vec<(usize, Series)> = Vec::new();
        let mut j = 0;
        while j < recs.len() {
            if recs[j].fac != fac {
                j += 1;
                continue;
            }
            let mut e = j + 1;
            while e < recs.len()
                && recs[e].fac == fac
                && recs[e].track == recs[j].track
                && recs[e].t - recs[e - 1].t <= 120.0
            {
                e += 1;
            }
            let s: Series = recs[j..e]
                .iter()
                .filter(|r| r.alt > AIRBORNE_FT)
                .map(|r| (r.t, r.x, r.y, r.alt))
                .collect();
            if s.len() >= 3 {
                list.push((j, s));
            }
            j = e;
        }
        let series: Vec<Series> = list.iter().map(|(_, s)| s.clone()).collect();
        let mut seen: HashMap<(usize, usize), f64> = HashMap::new();
        for (a, b, t0, t1) in find_pairs(&series, NM, 500.0, 30.0) {
            let (ja, jb) = (list[a].0, list[b].0);
            let end = |j: usize| {
                let mut e = j + 1;
                while e < recs.len()
                    && recs[e].fac == fac
                    && recs[e].track == recs[j].track
                    && recs[e].t - recs[e - 1].t <= 120.0
                {
                    e += 1;
                }
                e
            };
            if same_aircraft(
                &recs[ja..end(ja)],
                &recs[jb..end(jb)],
                &series[a],
                &series[b],
                (t0, t1),
            ) {
                continue;
            }
            if seen.get(&(a, b)).is_some_and(|t| (t0 - t).abs() < 300.0) {
                continue;
            }
            seen.insert((a, b), t0);
            pairs_tot += 1;
            let st = |j: usize| segs.iter().position(|s| s.fac == fac && s.lo == j);
            let unm = |j: usize| st(j).map(|x| segs[x].addr == NO_ADDR && !segs[x].any[0]);
            match (unm(ja), unm(jb)) {
                (Some(x), Some(y)) => {
                    pairs_unm += u64::from(x || y);
                    pairs_both += u64::from(x && y);
                }
                (Some(x), None) | (None, Some(x)) => {
                    pairs_unknown += 1;
                    pairs_unm += u64::from(x);
                }
                (None, None) => pairs_unknown += 1,
            }
        }
        for s in segs
            .iter()
            .filter(|s| s.fac == fac && s.addr == NO_ADDR && !s.any[0])
        {
            unmatched_set.insert((s.fac, s.lo));
        }
    }
    // Tables, over the picked facilities.
    let in_pick = |s: &&Sg| pick.iter().any(|p| p.1 == s.fac);
    let sel: Vec<&Sg> = segs.iter().filter(in_pick).collect();
    let (with, without): (Vec<&Sg>, Vec<&Sg>) = sel.iter().partition(|s| s.addr != NO_ADDR);
    let rate = |v: &[&Sg], f: &dyn Fn(&Sg) -> bool| {
        let n = v.len() as f64;
        v.iter().filter(|s| f(s)).count() as f64 / n.max(1.0)
    };
    out += &format!(
        "SEGMENTS (airborne, 60 s or more) in the picked facilities {}: with an address {}, without {}\n",
        sel.len(),
        with.len(),
        without.len()
    );
    out += &format!(
        "MATCHER hit rate on tracks WITH an address: finds that same address {:.1} %; finds any aircraft {:.1} %\n",
        100.0 * rate(&with, &|s| s.own),
        100.0 * rate(&with, &|s| s.any[0])
    );
    out += &format!(
        "NO-ADDRESS tracks: matched {:.1} % (n {}); chance (times shifted 10 minutes) {:.1} %\n",
        100.0 * rate(&without, &|s| s.any[0]),
        without.len(),
        100.0 * rate(&without, &|s| s.any[1])
    );
    let (mut lower, mut upper, mut total_secs) = (0.0f64, 0.0f64, 0u64);
    for (bi, bn) in [
        "under 3,000",
        "3,000-10,000",
        "10,000-18,000",
        "above 18,000",
    ]
    .iter()
    .enumerate()
    {
        let w: Vec<&Sg> = without.iter().copied().filter(|s| s.band == bi).collect();
        let a: Vec<&Sg> = with.iter().copied().filter(|s| s.band == bi).collect();
        let (h, m, c) = (
            rate(&a, &|s| s.own),
            rate(&w, &|s| s.any[0]),
            rate(&w, &|s| s.any[1]),
        );
        let net = (m - c).max(0.0);
        let secs_w: u64 = w.iter().map(|s| s.secs).sum();
        let secs_all: u64 = sel.iter().filter(|s| s.band == bi).map(|s| s.secs).sum();
        total_secs += secs_all;
        let lo_b = if h > 0.0 {
            (1.0 - net / h).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let hi_b = 1.0 - net;
        lower += lo_b * secs_w as f64;
        upper += hi_b * secs_w as f64;
        out += &format!(
            "  band {bn}: with-address {} (own-address hit {:.1} %), no-address {} (matched {:.1} %, chance {:.1} %), no-address share of track-seconds {:.1} %, unmatched after correction {:.1} to {:.1} % of no-address\n",
            a.len(), 100.0 * h, w.len(), 100.0 * m, 100.0 * c,
            100.0 * secs_w as f64 / secs_all.max(1) as f64, 100.0 * lo_b, 100.0 * hi_b
        );
    }
    for (ci, cn) in ["discrete code", "code 1200", "no code"].iter().enumerate() {
        let w: Vec<&Sg> = without.iter().copied().filter(|s| s.code == ci).collect();
        out += &format!(
            "  code class {cn}: no-address {} matched {:.1} %, chance {:.1} %\n",
            w.len(),
            100.0 * rate(&w, &|s| s.any[0]),
            100.0 * rate(&w, &|s| s.any[1])
        );
    }
    out += &format!(
        "UNMATCHED AFTER CORRECTION, share of airborne track-seconds (segments of 60 s or more): {:.1} % to {:.1} % (lower: unmatched no-address time scaled by the own-address hit rate per band, minus chance; upper: matcher assumed perfect)\n",
        100.0 * lower / total_secs.max(1) as f64,
        100.0 * upper / total_secs.max(1) as f64
    );
    out += &format!(
        "PAIRS (1 NM, 500 ft, 30 s, same facility) in the picked facilities {pairs_tot}: with at least one aircraft in the unmatched no-address set {pairs_unm}, both in it {pairs_both}; pairs with an aircraft too short to classify {pairs_unknown}; unmatched no-address segments {}\n",
        unmatched_set.len()
    );
    println!("\n{out}");
}
