//! Synthetic conflict vectors: scenario text in, report stream out, verdict by the engine.
//!
//! The scenario file (`dissimilar/vectors/VECTORS.txt`) is frozen before the first run and its
//! SHA-256 is recorded beside it. Positions here are computed with floating point and a spherical
//! earth on purpose: they are the independent reference the engine's fixed-point geometry is
//! tested against, and nothing in the thread uses this module.

use crate::engine::{Cycle, Engine};
use crate::oaf::{encode_frame, encode_payload, FrameReader, Report};
use std::collections::BTreeMap;

const M_PER_DEG: f64 = 111_194.926_6;
const KT_MPS: f64 = 1852.0 / 3600.0;

/// One aircraft of a vector.
#[derive(Clone, Debug)]
pub struct Ac {
    pub addr: u32,
    pub trk_deg: f64,
    pub gs_kt: f64,
    pub alt_ft: Option<f64>,
    pub vr_fpm: Option<f64>,
    pub pass_s: f64,
    pub n_m: f64,
    pub e_m: f64,
    pub ground: bool,
    pub source: u8,
    pub no_posvel: bool,
    pub squawk: Option<u16>,
}

/// What the vector expects.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Positive,
    Clear,
}

/// One scenario.
#[derive(Clone, Debug)]
pub struct Vector {
    pub id: String,
    pub kind: Kind,
    pub text: String,
    pub duration_s: i64,
    pub open_by_s: Option<f64>,
    pub clear_until_s: Option<f64>,
    pub pair: Option<(u32, u32)>,
    pub only_pair: bool,
    pub base_lat: f64,
    pub base_lon: f64,
    pub epoch_s: i64,
    pub aircraft: Vec<Ac>,
}

/// The outcome of one vector.
#[derive(Clone, Debug)]
pub struct Verdict {
    pub id: String,
    pub kind: Kind,
    pub passed: bool,
    /// First cycle (seconds after the epoch) with an open pair, if any.
    pub first_open_s: Option<i64>,
    pub detail: String,
}

fn kv(tok: &str) -> Option<(&str, &str)> {
    tok.split_once('=')
}

/// Parses the scenario text.
pub fn parse(text: &str) -> Result<Vec<Vector>, String> {
    let mut out: Vec<Vector> = Vec::new();
    let (mut base_lat, mut base_lon, mut epoch) = (30.0, -82.0, 1_800_000_000i64);
    let mut seen_header = false;
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let at = |m: &str| format!("line {}: {m}", n + 1);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !seen_header {
            if line != "vectors-v1" {
                return Err(at("first line must be vectors-v1"));
            }
            seen_header = true;
            continue;
        }
        let mut toks = line.split_whitespace();
        match toks.next() {
            Some("base") => {
                base_lat = toks
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(|| at("base lat"))?;
                base_lon = toks
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(|| at("base lon"))?;
            }
            Some("epoch") => {
                epoch = toks
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(|| at("epoch"))?
            }
            Some("vector") => {
                let id = toks.next().ok_or_else(|| at("vector id"))?.to_string();
                let mut v = Vector {
                    id,
                    kind: Kind::Clear,
                    text: String::new(),
                    duration_s: 240,
                    open_by_s: None,
                    clear_until_s: None,
                    pair: None,
                    only_pair: false,
                    base_lat,
                    base_lon,
                    epoch_s: epoch,
                    aircraft: Vec::new(),
                };
                let rest: Vec<&str> = toks.collect();
                let mut i = 0;
                while let Some(t) = rest.get(i) {
                    i += 1;
                    if let Some(("text", first)) = kv(t) {
                        let tail = rest.get(i..).unwrap_or(&[]).join(" ");
                        v.text = format!("{first} {tail}").trim().to_string();
                        break;
                    }
                    match kv(t) {
                        Some(("kind", "positive")) => v.kind = Kind::Positive,
                        Some(("kind", "clear")) => v.kind = Kind::Clear,
                        Some(("duration", d)) => {
                            v.duration_s = d.parse().map_err(|_| at("duration"))?
                        }
                        Some(("open_by", d)) => {
                            v.open_by_s = Some(d.parse().map_err(|_| at("open_by"))?)
                        }
                        Some(("clear_until", d)) => {
                            v.clear_until_s = Some(d.parse().map_err(|_| at("clear_until"))?);
                        }
                        Some(("pair", p)) => {
                            let (a, b) = p.split_once(',').ok_or_else(|| at("pair"))?;
                            v.pair = Some((
                                a.parse().map_err(|_| at("pair"))?,
                                b.parse().map_err(|_| at("pair"))?,
                            ));
                        }
                        Some(("only_pair", "1")) => v.only_pair = true,
                        _ => return Err(at(&format!("unknown vector field {t}"))),
                    }
                }
                out.push(v);
            }
            Some("ac") => {
                let v = out.last_mut().ok_or_else(|| at("ac before vector"))?;
                let addr: u32 = toks
                    .next()
                    .and_then(|a| a.parse().ok())
                    .ok_or_else(|| at("ac address"))?;
                let mut ac = Ac {
                    addr: 0xA0_0000 + addr,
                    trk_deg: 0.0,
                    gs_kt: 0.0,
                    alt_ft: None,
                    vr_fpm: Some(0.0),
                    pass_s: 0.0,
                    n_m: 0.0,
                    e_m: 0.0,
                    ground: false,
                    source: 0,
                    no_posvel: false,
                    squawk: None,
                };
                for t in toks {
                    let f = |s: &str| s.parse::<f64>().map_err(|_| at(&format!("number in {t}")));
                    match kv(t) {
                        Some(("trk", s)) => ac.trk_deg = f(s)?,
                        Some(("gs", s)) => ac.gs_kt = f(s)?,
                        Some(("alt", "none")) => ac.alt_ft = None,
                        Some(("alt", s)) => ac.alt_ft = Some(f(s)?),
                        Some(("vr", "none")) => ac.vr_fpm = None,
                        Some(("vr", s)) => ac.vr_fpm = Some(f(s)?),
                        Some(("pass", s)) => ac.pass_s = f(s)?,
                        Some(("n", s)) => ac.n_m = f(s)?,
                        Some(("e", s)) => ac.e_m = f(s)?,
                        Some(("ground", "1")) => ac.ground = true,
                        Some(("source", s)) => ac.source = s.parse().map_err(|_| at("source"))?,
                        Some(("noposvel", "1")) => ac.no_posvel = true,
                        Some(("sq", s)) => ac.squawk = Some(s.parse().map_err(|_| at("sq"))?),
                        _ => return Err(at(&format!("unknown aircraft field {t}"))),
                    }
                }
                v.aircraft.push(ac);
            }
            _ => return Err(at("unknown line")),
        }
    }
    if !seen_header {
        return Err("empty scenario file".into());
    }
    Ok(out)
}

/// The reports of a vector, one per aircraft per second, sorted by time then address.
pub fn reports(v: &Vector) -> Vec<Report> {
    let cos_lat = v.base_lat.to_radians().cos();
    let mut out = Vec::new();
    for t in 0..=v.duration_s {
        for ac in &v.aircraft {
            let ts = t as f64;
            let spd = ac.gs_kt * KT_MPS;
            let (e, n) = (
                spd * ac.trk_deg.to_radians().sin(),
                spd * ac.trk_deg.to_radians().cos(),
            );
            let (pn, pe) = (ac.n_m + n * (ts - ac.pass_s), ac.e_m + e * (ts - ac.pass_s));
            let lat = v.base_lat + pn / M_PER_DEG;
            let lon = v.base_lon + pe / (M_PER_DEG * cos_lat);
            let alt = ac
                .alt_ft
                .map(|a| a + ac.vr_fpm.unwrap_or(0.0) * (ts - ac.pass_s) / 60.0);
            let ms = (v.epoch_s + t) * 1000 + i64::from(ac.addr % 100) * 7;
            out.push(Report {
                addr: ac.addr,
                lat_e7: (lat * 1e7).round() as i32,
                lon_e7: (lon * 1e7).round() as i32,
                baro_ft: if ac.ground {
                    None
                } else {
                    alt.map(|a| a.round() as i32)
                },
                vrate_fpm: ac.vr_fpm.map(|r| r.round() as i32),
                time_ms: ms,
                gs_tenth_kt: (!ac.no_posvel).then(|| (ac.gs_kt * 10.0).round() as u16),
                track_tenth: (!ac.no_posvel).then(|| (ac.trk_deg * 10.0).round() as u16 % 3600),
                stale: false,
                ground: ac.ground,
                source: ac.source,
                nic: Some(9),
                nac_p: Some(10),
                nac_v: Some(4),
                squawk: ac.squawk,
            });
        }
    }
    out.sort_by_key(|r| (r.time_ms, r.addr));
    out
}

/// The vector as an OAF1 stream of one-second frames.
pub fn stream(v: &Vector) -> Vec<u8> {
    let mut by_sec: BTreeMap<i64, Vec<Report>> = BTreeMap::new();
    for r in reports(v) {
        by_sec
            .entry(r.time_ms.div_euclid(1000))
            .or_default()
            .push(r);
    }
    let mut out = Vec::new();
    for (seq, (_, rs)) in by_sec.iter().enumerate() {
        let first = rs.first().map_or(0, |r| r.time_ms);
        out.extend(encode_frame(
            seq as u64,
            first * 1_000_000,
            &encode_payload(rs),
        ));
    }
    out
}

/// Runs a vector through the frame reader and the engine and judges it.
pub fn judge(v: &Vector) -> (Verdict, Vec<Cycle>) {
    let bytes = stream(v);
    let mut rd = FrameReader::new();
    rd.push(&bytes);
    let mut eng = Engine::new();
    let mut cycles = Vec::new();
    while let Some(rs) = rd.next_frame() {
        eng.feed(&rs, &mut cycles);
    }
    eng.finish(&mut cycles);
    let epoch_ms = v.epoch_s * 1000;
    let mut first_open: Option<i64> = None;
    let mut first_wanted: Option<i64> = None;
    let mut other_pair = false;
    for c in &cycles {
        let rel = (c.time_ms - epoch_ms) / 1000;
        for p in &c.pairs {
            first_open.get_or_insert(rel);
            let wanted = v
                .pair
                .is_none_or(|(a, b)| p.a == 0xA0_0000 + a && p.b == 0xA0_0000 + b);
            if wanted {
                first_wanted.get_or_insert(rel);
            } else {
                other_pair = true;
            }
        }
    }
    let early = v.clear_until_s.and_then(|u| {
        cycles
            .iter()
            .find(|c| (c.time_ms - epoch_ms) as f64 / 1000.0 < u && !c.pairs.is_empty())
            .map(|c| (c.time_ms - epoch_ms) / 1000)
    });
    let (passed, detail) = match v.kind {
        Kind::Positive => {
            let limit = v.open_by_s.unwrap_or(f64::MAX);
            let on_time = first_wanted.is_some_and(|t| t as f64 <= limit);
            let ok = on_time && early.is_none() && !(v.only_pair && other_pair);
            (
                ok,
                format!(
                    "alert opened at {} s (must be by {} s){}{}",
                    first_wanted.map_or("never".to_string(), |t| t.to_string()),
                    v.open_by_s.map_or("-".to_string(), |t| t.to_string()),
                    early.map_or(String::new(), |t| format!("; open too early at {t} s")),
                    if v.only_pair && other_pair {
                        "; another pair opened"
                    } else {
                        ""
                    },
                ),
            )
        }
        Kind::Clear => (
            first_open.is_none(),
            format!(
                "first open pair: {}",
                first_open.map_or("none".to_string(), |t| format!("{t} s"))
            ),
        ),
    };
    (
        Verdict {
            id: v.id.clone(),
            kind: v.kind.clone(),
            passed,
            first_open_s: first_open,
            detail,
        },
        cycles,
    )
}
