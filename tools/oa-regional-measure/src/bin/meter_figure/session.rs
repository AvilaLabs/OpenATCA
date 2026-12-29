//! The session's own figure (OA-REG-159): the recording of both feeds through the importer and a
//! session of one centre, and what its frames show of the pairs asked about. A flight is judged
//! by the plan identifier the flight feed gives it, not by the session's match.

use oa_display_interface as dif;
use oa_regional_input::input::{EventKind, FlightOperation};
use oa_regional_input::meter::Meter;
use oa_regional_input::recordings_stream::{stream_normalized_events_days, StreamInput};
use oa_regional_measure::scale_clip::Ticker;
use oa_regional_measure::whole_nas::{keep_own_flight, whole_nas_runtime_with_pairs};
use oa_regional_measure::whole_nas_pace::RealAdaptation;
use oa_regional_session::meter::{named_by, of_session};
use oa_regional_session::runtime::regional_step_second;
use oa_regional_session::session::ReceiptBatch;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

const S: i64 = 1_000_000_000;
/// The session hears the flights this long before the window.
const WARM_S: i64 = 2 * 3600;

/// One pair of a flight and meter fix: what the frame before `check_s` is to show of it.
pub struct Asked {
    pub fix: [u8; 8],
    pub callsign: [u8; 8],
    pub plan_id: [u8; 12],
    /// The crossing where the track times one, else the frozen time itself.
    pub check_s: i64,
    pub sta_s: i64,
    pub timed: bool,
}

/// What the session made of one pair.
#[derive(Default)]
struct Seen {
    /// The second and the answer of the newest row with a scheduled time.
    row: Option<(i64, Result<(), &'static str>)>,
    frames: u64,
    stale: u64,
    rows: u64,
    rows_before_flight: u64,
    checked: Option<&'static str>,
}

#[derive(Default)]
struct Watch {
    seen: Vec<Seen>,
    /// The pair asked about by callsign and meter fix.
    by_name: HashMap<([u8; 8], [u8; 8]), usize>,
    /// The second each plan identifier was first heard, and the identifiers of each flight.
    first_heard: HashMap<[u8; 12], i64>,
    plans: HashMap<u128, HashSet<[u8; 12]>>,
    wrong: HashSet<(u128, [u8; 8])>,
}

impl Watch {
    /// Whether the feed's identifiers of flight `gufi` say it is the pair's flight; `None` where
    /// one of the two has none.
    fn right(&self, gufi: u128, asked: &Asked) -> Option<bool> {
        let plans = self.plans.get(&gufi).filter(|_| asked.plan_id != [0; 12])?;
        Some(plans.contains(&asked.plan_id))
    }
}

/// Runs the recording to the last check of `asked` and prints what was shown.
pub fn run(
    inputs: &[StreamInput],
    real: &RealAdaptation,
    asked: &[Asked],
    from_s: i64,
) -> Result<(), String> {
    let (mut runtime, _, _) = whole_nas_runtime_with_pairs((640, 480), None, false, Some(real))?;
    let mut watch = Watch::default();
    watch.seen.resize_with(asked.len(), Seen::default);
    watch.by_name = (0..)
        .zip(asked)
        .map(|(i, a)| ((a.callsign, a.fix), i))
        .collect();
    let (session_code, feed_code) = (real.centre.session_code(), real.centre.feed_code());
    let until_s = asked.iter().map(|a| a.check_s).max().unwrap_or(from_s);
    let mut step = |ns: i64, events: Vec<_>, route_text| {
        let now = ns / S;
        let batch = ReceiptBatch {
            receipt_ns: ns,
            source_clock_regressions: 0,
            events,
            route_text,
        };
        for event in &batch.events {
            if let EventKind::Flight(
                FlightOperation::SetPlan { plan_id, .. }
                | FlightOperation::SetPlanByKey { plan_id, .. }
                | FlightOperation::StatusFromFeed { plan_id, .. },
            ) = event.kind
            {
                let gufi = event.identity.flight_gufi;
                watch.first_heard.entry(plan_id).or_insert(now);
                watch.plans.entry(gufi).or_default().insert(plan_id);
            }
        }
        let rows: Vec<Meter> = batch
            .events
            .iter()
            .filter_map(
                |e: &oa_regional_input::input::NormalizedEvent| match e.kind {
                    EventKind::Meter(row) if row.source == feed_code && row.sta_s > 0 => Some(row),
                    _ => None,
                },
            )
            .collect();
        regional_step_second(&mut runtime, &batch)?;
        for row in rows {
            let Some(&i) = watch.by_name.get(&(row.callsign, row.fix)) else {
                continue;
            };
            let heard = watch.first_heard.contains_key(&row.plan_id);
            let answer = named_by(&runtime, &row);
            if let Some(seen) = watch.seen.get_mut(i) {
                seen.row = Some((now, answer));
                seen.rows += 1;
                seen.rows_before_flight += u64::from(answer.is_err() && !heard);
            }
        }
        let overlays = runtime
            .presentation_frame()
            .map(|f| f.overlays.as_slice())
            .unwrap_or_default();
        let times = || {
            overlays
                .iter()
                .filter(|o| o.kind == dif::OVERLAY_METER_TIME)
        };
        for overlay in times() {
            let seen = watch
                .by_name
                .get(&(overlay.id, overlay.other))
                .and_then(|i| watch.seen.get_mut(*i));
            if let Some(seen) = seen {
                seen.frames += 1;
                seen.stale += u64::from(overlay.state & dif::METER_STALE != 0);
            }
        }
        let held = of_session(&runtime);
        for h in held
            .iter()
            .filter(|h| h.source == feed_code && h.sta_s != 0)
        {
            let pair = watch
                .by_name
                .get(&(h.callsign, h.fix))
                .and_then(|i| asked.get(*i));
            if pair.is_some_and(|a| watch.right(h.key.gufi, a) == Some(false)) {
                watch.wrong.insert((h.key.gufi, h.fix));
            }
        }
        for (i, a) in asked.iter().enumerate() {
            if a.check_s != now + 1 {
                continue;
            }
            // The flight of the pair's plan identifier before one that only has its callsign.
            let of_pair = |h: &&_| {
                let h: &oa_regional_session::meter::Held = h;
                h.source == feed_code && h.fix == a.fix
            };
            let entry = held
                .iter()
                .filter(of_pair)
                .find(|h| watch.right(h.key.gufi, a) == Some(true))
                .or_else(|| {
                    held.iter()
                        .filter(of_pair)
                        .find(|h| h.callsign == a.callsign)
                });
            let shown = entry.and_then(|h| {
                let overlay = times().find(|o| o.id == h.callsign && o.other == h.fix)?;
                Some(match watch.right(h.key.gufi, a) {
                    Some(false) => "shown on a wrong flight",
                    _ if i64::from(overlay.a) == a.sta_s => "shown with the same time",
                    _ => "shown with another time",
                })
            });
            if let Some(seen) = watch.seen.get_mut(i) {
                seen.checked = shown;
            }
        }
        if now >= until_s {
            return Err("done".to_string());
        }
        Ok(())
    };
    let mut ticker = Ticker::default();
    let read =
        stream_normalized_events_days(inputs, None, session_code, 2, |mut event, _, texts| {
            let early = event.receipt_ns / S < from_s - WARM_S;
            if early || !keep_own_flight(&mut event, feed_code, session_code) {
                return Ok(());
            }
            ticker.push_with_text(event, texts, &mut step)
        });
    match read {
        Err(why) if why != "done" => return Err(why),
        _ => {}
    }
    report(asked, &watch);
    Ok(())
}

fn report(asked: &[Asked], watch: &Watch) {
    let mut tally: BTreeMap<String, u64> = BTreeMap::new();
    for (a, seen) in asked.iter().zip(&watch.seen) {
        let why = match seen.row {
            None => "not shown: no row in the session's run",
            Some((at, answer)) => match (watch.first_heard.get(&a.plan_id), answer) {
                (Some(heard), _) if *heard > at => "not shown: came before its flight was heard",
                (_, Err("flight not held")) => "not shown: flight not held",
                (_, Err("contradicted")) => "not shown: contradicted",
                (_, Err(_)) => "not shown: two by that callsign",
                (_, Ok(())) => "not shown: held, no time at the check",
            },
        };
        let timed = if a.timed {
            "crossing timed"
        } else {
            "no crossing"
        };
        let mut add = |what: &str, n: u64| *tally.entry(what.to_string()).or_default() += n;
        add("pairs asked", 1);
        add(&format!("{timed}: {}", seen.checked.unwrap_or(why)), 1);
        add("rows with a scheduled time", seen.rows);
        add(
            "of them before their flight was heard",
            seen.rows_before_flight,
        );
        add("frames showing the pair", seen.frames);
        add("of them marked stale", seen.stale);
    }
    for (what, count) in &tally {
        println!("session: {what}: {count}");
    }
    println!(
        "session: flight and fix held on a wrong flight: {}",
        watch.wrong.len()
    );
}
