//! How flights crossed their meter fix against the frozen scheduled time of the metering
//! publication (OA-REG-159), from one recorded window. Build and run in release.
//!
//! `meter-figure TBFM[,TBFM] SFDPS[,SFDPS] NASR_CSV_DIR CENTRE[,CENTRE] FROM_UNIX_S TO_UNIX_S [N
//! [SNAPSHOT]]`
//!
//! With the airspace SNAPSHOT of one CENTRE, the same recording is also run through the importer
//! and a session of that centre, and what its frames show of the window's pairs is counted.
//!
//! The population is each flight and meter fix of the centres whose scheduled time was first said
//! to be frozen between FROM and TO, so that windows end to end count each once. Every one of them
//! is counted: within a minute, outside it, or why it could not be judged. A crossing is timed
//! from the flight feed's reported positions: the nearest point to the fix on the line between two
//! reports no more than 60 s apart, within 2.5 nmi and with the track going on both sides. The
//! crossing is of the route's scheduling fix, which the times are at; pairs whose scheduling fix
//! is not the meter fix are counted apart. The figure is the publication's own plan against what the aircraft did; it is not an error of this
//! software. Counts only, unless N asks for that many of those outside to be written out.

#[path = "meter_figure/session.rs"]
mod session;

use oa_fixm::{clear_events, has_field, new_events, Decoder, Field};
use oa_fresh_day::centre::Centre;
use oa_regional_input::input::{parse_event_line, EventKind};
use oa_regional_input::meter::{meter_line, meter_of, Frozen, Meter, MeterChange, TIME_CLEARED};
use oa_regional_input::recordings_reader::RecordingSource;
use oa_regional_input::recordings_stream::{stream_oaf_segments_days, StreamInput};
use oa_regional_measure::whole_nas_pace::RealAdaptation;
use oa_tbfm::{clear_rows, decode_doc, name_str, new_rows, row_at, rows_len};
use std::collections::{BTreeMap, HashMap};

const S: i64 = 1_000_000_000;
/// Read past the window for the crossings of the times given in it.
const AFTER_S: i64 = 3600;
const GAP_MS: i64 = 60_000;
const NEAR_NMI: f64 = 2.5;
const WITHIN_S: u64 = 60;

/// Callsign and both airports, the airports without the K of the contiguous states.
type Flight = [String; 3];
/// Position time in ms, latitude and longitude in degrees.
type Track = Vec<(i64, f64, f64)>;
/// Receipt second, the scheduled time (0 taken back) and the freeze word, as a row said them.
type Said = (i64, Option<i64>, Option<bool>);

/// What the publication said of one flight at one meter fix.
#[derive(Default)]
struct Pair {
    flight: Flight,
    callsign: [u8; 8],
    plan_id: [u8; 12],
    scheduling_fix: [u8; 8],
    said: Vec<Said>,
}

fn airport(name: &str) -> String {
    match name.strip_prefix('K') {
        Some(rest) if rest.len() == 3 => rest.to_string(),
        _ => name.to_string(),
    }
}

/// Gives `visit` each recorded message received before `until_s`.
fn messages(
    paths: &str,
    until_s: i64,
    mut visit: impl FnMut(i64, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let inputs: Vec<StreamInput> = paths
        .split(',')
        .map(|path| StreamInput {
            source: RecordingSource::Sfdps,
            path: path.into(),
        })
        .collect();
    // The caps of two days: the recording of 14 November runs into the next.
    let read = stream_oaf_segments_days(&inputs, None, 2, |frame| {
        if frame.receipt_ns >= until_s.saturating_mul(S) {
            return Err("done".into());
        }
        visit(frame.receipt_ns, &frame.payload)
    });
    match read {
        Err(error) if error != "done" => Err(error),
        _ => Ok(()),
    }
}

type Pairs = BTreeMap<([u8; 4], [u8; 8], [u8; 8]), Pair>;

/// What the publication of `centres` said of each pair, each row read as a session reads it, and
/// the rows a session would refuse.
fn publication(paths: &str, centres: &[&str], until_s: i64) -> Result<(Pairs, u32), String> {
    let (mut pairs, mut refused) = (Pairs::new(), 0);
    let mut parser =
        oa_xml::Parser::new(oa_xml::Limits::default()).map_err(|e| format!("{e:?}"))?;
    let mut rows = new_rows(4096, oa_sealed::sealed_drop_window());
    messages(paths, until_s, |receipt_ns, payload| {
        clear_rows(&mut rows);
        let Ok(doc) = parser.parse(payload) else {
            return Ok(());
        };
        if decode_doc(&doc, &mut rows).is_err() {
            return Ok(());
        }
        for row in (0..rows_len(&rows)).filter_map(|i| row_at(&rows, i)) {
            let centre = name_str(&row.center);
            let Some(meter) = meter_of(&row).filter(|_| centres.contains(&centre)) else {
                continue;
            };
            let source_ns = row.msg_ms.saturating_mul(1_000_000);
            let line = meter_line(&meter, receipt_ns, source_ns, 1, &format!("{centre}1"));
            match parse_event_line(&line).map(|event| event.kind) {
                Ok(EventKind::Meter(read)) => said(&mut pairs, &read, row.tma_id, receipt_ns / S),
                _ => refused += 1,
            }
        }
        Ok(())
    })?;
    Ok((pairs, refused))
}

fn said(pairs: &mut Pairs, meter: &Meter, id: [u8; 8], at_s: i64) {
    if meter.change != MeterChange::Set {
        let whole = meter.change == MeterChange::DeleteFlight;
        let flight = (meter.source, id, [0; 8])..=(meter.source, id, [u8::MAX; 8]);
        for ((_, _, fix), pair) in pairs.range_mut(flight) {
            if whole || *fix == meter.fix {
                pair.said.push((at_s, Some(0), None));
            }
        }
        return;
    }
    if meter.fix == [0; 8] {
        return;
    }
    let pair = pairs.entry((meter.source, id, meter.fix)).or_default();
    pair.flight = [
        name_str(&meter.callsign).to_string(),
        airport(name_str(&meter.departure)),
        airport(name_str(&meter.arrival)),
    ];
    pair.callsign = meter.callsign;
    if meter.plan_id != [0; 12] {
        pair.plan_id = meter.plan_id;
    }
    if meter.scheduling_fix != [0; 8] {
        // Times at the old point are not times at the new one.
        if pair.scheduling_fix != [0; 8] && pair.scheduling_fix != meter.scheduling_fix {
            pair.said.push((at_s, Some(0), None));
        }
        pair.scheduling_fix = meter.scheduling_fix;
    }
    let sta = match meter.sta_s {
        TIME_CLEARED => Some(0),
        sta_s => (sta_s > 0).then_some(sta_s),
    };
    let frozen = (meter.frozen != Frozen::NotStated).then_some(meter.frozen == Frozen::Yes);
    pair.said.push((at_s, sta, frozen));
}

/// The scheduled time standing after `said`, whether it is frozen, and the last one that was.
fn after((sta, frozen, frozen_sta): (i64, bool, i64), said: &Said) -> (i64, bool, i64) {
    let sta = said.1.unwrap_or(sta);
    let frozen = said.2.unwrap_or(frozen) && sta != 0;
    let frozen_sta = match (sta, frozen) {
        (0, _) => 0,
        (_, true) => sta,
        _ => frozen_sta,
    };
    (sta, frozen, frozen_sta)
}

/// The last scheduled time said before `at_s`, and the last one said to be frozen; 0 none.
fn standing(said: &[Said], at_s: i64) -> (i64, i64) {
    let before = said.iter().take_while(|s| s.0 < at_s);
    let (sta, _, frozen_sta) = before.fold((0, false, 0), after);
    (sta, frozen_sta)
}

/// The second a scheduled time of the pair was first said to be frozen.
fn first_frozen(said: &[Said]) -> Option<i64> {
    let mut held = (0, false, 0);
    said.iter().find_map(|row| {
        held = after(held, row);
        (held.2 != 0).then_some(row.0)
    })
}

/// When the last frozen time of the pair fell due.
fn due(said: &[Said]) -> i64 {
    let mut held = (0, false, 0);
    for row in said {
        if held.2 != 0 && row.0 >= held.2 {
            break;
        }
        let next = after(held, row);
        held = (next.0, next.1, if next.2 == 0 { held.2 } else { next.2 });
    }
    held.2
}

/// Each fix and navaid of the FAA's file of them, by name; a name can be of several places.
fn fixes(dir: &str) -> Result<HashMap<String, Vec<(f64, f64)>>, String> {
    let mut out: HashMap<String, Vec<(f64, f64)>> = HashMap::new();
    for (file, id) in [("FIX_BASE.csv", "FIX_ID"), ("NAV_BASE.csv", "NAV_ID")] {
        let text = oa_sealed::read(format!("{dir}/{file}")).map_err(|e| format!("{file}: {e}"))?;
        let text = String::from_utf8_lossy(&text);
        let mut lines = text.lines().map(csv);
        let head = lines.next().unwrap_or_default();
        let column = |name: &str| head.iter().position(|h| h == name).ok_or("column missing");
        let (id, lat, lon) = (column(id)?, column("LAT_DECIMAL")?, column("LONG_DECIMAL")?);
        for line in lines {
            let number = |at: usize| {
                let e7 = oa_fixm::parse_scaled(line.get(at)?.as_bytes(), 7)?;
                Some(e7 as f64 * 1e-7)
            };
            if let (Some(name), Some(lat), Some(lon)) = (line.get(id), number(lat), number(lon)) {
                out.entry(name.clone()).or_default().push((lat, lon));
            }
        }
    }
    Ok(out)
}

/// The values of a line of comma-separated, possibly quoted, values.
fn csv(line: &str) -> Vec<String> {
    let (mut values, mut quoted) = (vec![String::new()], false);
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => values.push(String::new()),
            c => values.last_mut().into_iter().for_each(|v| v.push(c)),
        }
    }
    values
}

/// Miles east and north of `fix`, in a plane that touches the earth there.
fn from_fix(fix: (f64, f64), lat: f64, lon: f64) -> (f64, f64) {
    let east = (lon - fix.1) * 60.0 * oa_math::cos(fix.0.to_radians());
    (east, (lat - fix.0) * 60.0)
}

/// Why a crossing could not be judged, when the track is there to be looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Missed {
    /// The track came no nearer than 2.5 nmi.
    NotNear,
    /// Near the fix there is no report within 60 s on both sides.
    OneSided,
}

/// The nearest the track comes to `fix`, in miles squared, and the second it does.
fn crossing(track: &Track, fix: (f64, f64)) -> Result<(f64, i64), Missed> {
    let mut best: Option<(f64, i64, bool)> = None;
    let last = track.len().saturating_sub(2);
    for (i, pair) in track.windows(2).enumerate() {
        let (Some(&(t0, lat0, lon0)), Some(&(t1, lat1, lon1))) = (pair.first(), pair.get(1)) else {
            continue;
        };
        let (a, b) = (from_fix(fix, lat0, lon0), from_fix(fix, lat1, lon1));
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let along = -(a.0 * dx + a.1 * dy) / (dx * dx + dy * dy).max(1e-12);
        let u = along.clamp(0.0, 1.0);
        let (x, y) = (a.0 + u * dx, a.1 + u * dy);
        let miles2 = x * x + y * y;
        if best.is_none_or(|(least, _, _)| miles2 < least) {
            let ended = (i == 0 && along <= 0.0) || (i == last && along >= 1.0);
            let ms = t0.saturating_add((u * (t1 - t0) as f64) as i64);
            best = Some((miles2, ms / 1000, ended || t1 - t0 > GAP_MS));
        }
    }
    match best {
        None => Err(Missed::OneSided),
        Some((miles2, _, _)) if miles2 > NEAR_NMI * NEAR_NMI => Err(Missed::NotNear),
        Some((_, _, true)) => Err(Missed::OneSided),
        Some((miles2, second, false)) => Ok((miles2, second)),
    }
}

/// The reported positions of the flights wanted that are near a fix of theirs.
fn positions(
    paths: &str,
    until_s: i64,
    wanted: &HashMap<Flight, Vec<(f64, f64)>>,
) -> Result<HashMap<Flight, Track>, String> {
    let mut tracks: HashMap<Flight, Track> = HashMap::new();
    let limits = oa_xml::Limits {
        max_input_bytes: oa_feed::MAX_PAYLOAD,
        max_elements: 262_144,
        max_attributes: 524_288,
        max_text_nodes: 262_144,
        ..oa_xml::Limits::default()
    };
    let mut parser = oa_xml::Parser::new(limits).map_err(|e| format!("{e:?}"))?;
    let mut fixm = oa_fixm::Limits::new(oa_sealed::sealed_drop_window());
    fixm.max_elements = 262_144;
    let mut decoder = Decoder::new(fixm);
    let mut events = new_events(4096, 1 << 20);
    messages(paths, until_s, |_, payload| {
        clear_events(&mut events);
        let Ok(doc) = parser.parse(payload) else {
            return Ok(());
        };
        if decoder.decode_prefix(&doc, payload, &mut events).is_err() {
            return Ok(());
        }
        for row in 0..events.len {
            let needs = [Field::Position, Field::PositionTime, Field::Callsign];
            if !needs.iter().all(|f| has_field(&events, row, *f)) {
                continue;
            }
            let name = |n: Option<&[u8]>| name_str(n.unwrap_or_default()).to_string();
            let flight = [
                name(events.callsign.get(row).map(|n| n.as_slice())),
                airport(&name(events.departure.get(row).map(|n| n.as_slice()))),
                airport(&name(events.arrival.get(row).map(|n| n.as_slice()))),
            ];
            let (Some(near), Some(ms), Some(lat), Some(lon)) = (
                wanted.get(&flight),
                events.pos_time_ms.get(row),
                events.lat_e7.get(row),
                events.lon_e7.get(row),
            ) else {
                continue;
            };
            let (lat, lon) = (f64::from(*lat) * 1e-7, f64::from(*lon) * 1e-7);
            if near
                .iter()
                .any(|f| (lat - f.0).abs() < 1.0 && (lon - f.1).abs() < 1.5)
            {
                tracks.entry(flight).or_default().push((*ms, lat, lon));
            }
        }
        Ok(())
    })?;
    for track in tracks.values_mut() {
        track.sort_unstable_by_key(|p| p.0);
        track.dedup_by_key(|p| p.0);
    }
    Ok(tracks)
}

/// What became of one pair of the population: the second it crossed with the frozen time standing
/// and the last time sent, or why it could not be judged.
fn judge(
    pair: &Pair,
    fixes: &HashMap<String, Vec<(f64, f64)>>,
    track: Option<&Track>,
) -> Result<(i64, i64, i64), &'static str> {
    if pair.scheduling_fix == [0; 8] {
        return Err("scheduling fix not heard");
    }
    let places = fixes
        .get(name_str(&pair.scheduling_fix))
        .ok_or("no fix position")?;
    let track = track.ok_or("no position report of the flight near the fix")?;
    let tried: Vec<_> = places.iter().map(|place| crossing(track, *place)).collect();
    let nearest = tried
        .iter()
        .filter_map(|t| t.ok())
        .min_by(|a, b| oa_math::cmp_canon_f64(a.0, b.0));
    let Some((_, crossed)) = nearest else {
        return Err(if tried.contains(&Err(Missed::OneSided)) {
            "no report within 60 s on both sides"
        } else {
            "track never within 2.5 nmi"
        });
    };
    match standing(&pair.said, crossed) {
        (_, 0) => Err("no frozen time standing at the crossing"),
        (sta, frozen) => Ok((crossed, frozen, sta)),
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let [tbfm, sfdps, nasr, centres, from, to, rest @ ..] = args else {
        return Err("usage: meter-figure TBFM SFDPS NASR_CSV_DIR CENTRES FROM_S TO_S [N]".into());
    };
    let number = |text: &str| text.parse::<i64>().map_err(|e| format!("{text}: {e}"));
    let (from_s, to_s) = (number(from)?, number(to)?);
    let mut shown = rest.first().map_or(Ok(0), |n| number(n))?;
    let centres: Vec<&str> = centres.split(',').collect();
    let until_s = to_s.saturating_add(AFTER_S);
    let (pairs, refused) = publication(tbfm, &centres, until_s)?;
    let population: Vec<(&str, [u8; 8], &Pair)> = pairs
        .iter()
        .filter(|(_, p)| first_frozen(&p.said).is_some_and(|t| (from_s..to_s).contains(&t)))
        .map(|((centre, _, fix), pair)| (name_str(centre), *fix, pair))
        .collect();
    let fixes = fixes(nasr)?;
    let mut wanted: HashMap<Flight, Vec<(f64, f64)>> = HashMap::new();
    for (_, _, pair) in &population {
        let near = fixes
            .get(name_str(&pair.scheduling_fix))
            .cloned()
            .unwrap_or_default();
        wanted.entry(pair.flight.clone()).or_default().extend(near);
    }
    let tracks = positions(sfdps, until_s, &wanted)?;
    let mut tally: BTreeMap<(&str, String), u32> = BTreeMap::new();
    let mut off = [Vec::new(), Vec::new()];
    let mut asked = Vec::new();
    for (centre, fix, pair) in &population {
        let mut what = vec!["frozen pairs".to_string()];
        let judged = judge(pair, &fixes, tracks.get(&pair.flight));
        let frozen_at = first_frozen(&pair.said).unwrap_or_default();
        what.push(format!("first frozen in hour {}", frozen_at / 3600));
        let check = judged.map_or_else(|_| (due(&pair.said), false), |j| (j.0, true));
        asked.push(session::Asked {
            fix: *fix,
            callsign: pair.callsign,
            plan_id: pair.plan_id,
            check_s: check.0,
            sta_s: standing(&pair.said, check.0).1,
            timed: check.1,
        });
        match judged {
            Err(why) => what.push(format!("not judged, {why}")),
            Ok((crossed, frozen, last)) => {
                let apart = usize::from(*fix != pair.scheduling_fix);
                let judged = match apart {
                    0 => "judged",
                    _ => "judged at a scheduling fix not the meter fix",
                };
                if let Some(off) = off.get_mut(apart) {
                    off.push(crossed - frozen);
                }
                let side = |sta: i64| match crossed.abs_diff(sta) <= WITHIN_S {
                    true => "within 60 s",
                    false => "outside",
                };
                what.push(judged.into());
                what.push(format!("{judged}, frozen STA {}", side(frozen)));
                what.push(format!("{judged}, last STA sent {}", side(last)));
                if crossed.abs_diff(frozen) > WITHIN_S && shown > 0 {
                    shown -= 1;
                    write_out(
                        name_str(&pair.scheduling_fix),
                        pair,
                        crossed,
                        frozen,
                        &tracks,
                    );
                }
            }
        }
        for what in what {
            for of in ["all", centre] {
                *tally.entry((of, what.clone())).or_default() += 1;
            }
        }
    }
    println!("TBFM's own plan against what the aircraft did, not an error of this software.");
    println!("rows a session would refuse: {refused}");
    for ((centre, what), count) in &tally {
        println!("{centre}: {what}: {count}");
    }
    for (of, mut off) in ["the meter fix", "another fix"].into_iter().zip(off) {
        off.sort_unstable();
        let at = |percent: usize| off.get(off.len().saturating_sub(1) * percent / 100);
        let spread = (at(5), at(50), at(95));
        println!("crossing less frozen STA at {of}, s (p5, p50, p95): {spread:?}");
    }
    if let (Some(snapshot), [centre]) = (rest.get(1), centres.as_slice()) {
        let inputs: Vec<StreamInput> = [
            (sfdps, RecordingSource::Sfdps),
            (tbfm, RecordingSource::Tbfm),
        ]
        .into_iter()
        .flat_map(|(paths, source)| {
            paths.split(',').map(move |path| StreamInput {
                source,
                path: path.into(),
            })
        })
        .collect();
        let real = RealAdaptation::new(snapshot.into(), Centre::named(centre)?);
        session::run(&inputs, &real, &asked, from_s)?;
    }
    Ok(())
}

/// One crossing outside the minute, to be looked at by hand. Names a flight: not to be kept.
fn write_out(fix: &str, pair: &Pair, crossed: i64, frozen: i64, tracks: &HashMap<Flight, Track>) {
    let [callsign, from, to] = &pair.flight;
    println!("OUTSIDE {callsign} {from}-{to} {fix}: crossed {crossed}, frozen {frozen}");
    println!("  said (s before the crossing, STA after it, frozen): ");
    for (at, sta, is) in &pair.said {
        if sta.is_some() || is.is_some() {
            println!("  {} {:?} {is:?}", crossed - at, sta.map(|s| s - crossed));
        }
    }
    let near = tracks.get(&pair.flight).into_iter().flatten();
    for (ms, lat, lon) in near.filter(|p| (p.0 / 1000 - crossed).abs() < 120) {
        println!("  {} s {lat:.3} {lon:.3}", ms / 1000 - crossed);
    }
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Derivation: a track due north through the fix, a report a minute, crosses halfway between
    // the reports 1 mile short and 1 mile past: second 90. With the two reports after the fix
    // gone it has one side only; 3 miles east it is never near. The frozen time stands after a
    // later one not frozen, and the pair is of the window of the second it was first frozen.
    // REQ: OA-REG-159
    #[test]
    fn a_crossing_is_the_nearest_point_between_reports_and_a_frozen_time_stays_the_last_frozen() {
        let at = |ms: i64, miles: f64| (ms, miles / 60.0, 0.0);
        let north = [-3.0, -1.0, 1.0, 3.0];
        let track: Track = (0i64..)
            .zip(north)
            .map(|(i, m)| at(i * 60_000, m))
            .collect();
        assert_eq!(crossing(&track, (0.0, 0.0)).map(|c| c.1), Ok(90));
        let short = track.iter().take(2).copied().collect();
        assert_eq!(crossing(&short, (0.0, 0.0)), Err(Missed::OneSided));
        assert_eq!(crossing(&track, (0.0, 0.05)), Err(Missed::NotNear));
        let said = [
            (1, Some(100), None),
            (2, None, Some(true)),
            (3, Some(200), Some(false)),
        ];
        assert_eq!(standing(&said, 4), (200, 100));
        assert_eq!(standing(&said, 2), (100, 0));
        assert_eq!(first_frozen(&said), Some(2));
    }
}
