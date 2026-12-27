//! `shadow-compare --run DIR --adsb CLIP --out NEWDIR [--stdds-capture DIR | --stdds-extract DIR]
//! [--sfdps DIR] [--center ID[,ID...]] [--cut-to-center] [--piece-min N] [--pairs]`: the shadow comparison of a recorded run (row w5-03,
//! docs/design/SHADOW_COMPARISON.md). `--center` is the center the run was of, ZJX when not given.
//! With several centers the record of each is `DIR/ID` and its report `NEWDIR/ID`. `--cut-to-center`
//! takes of the clip only the reports inside each center's box, as the session run with it did.
//! The record's tracks, STARS and ADS-B are read `--piece-min` minutes at a time, 60 when not given.
//! `--adsb` is given once for each clip of the run, in time order.
//!
//! `DIR` is the record a whole-NAS run wrote with `--record DIR --grade-files` (`tracks-*.bin.gz`,
//! `flights.tsv`, `alerts.tsv`), `CLIP` the ADS-B cut it replayed, `--stdds-capture` the capture
//! folder of STDDS (or a folder of its `.oaf.gz` files), `--stdds-extract` a compact extract of the
//! day (tracks only: no flight plan fields, so no flight-data comparison against STARS), `--sfdps`
//! the capture folder of SFDPS. The window is the time the run covered. Needs OPENATCA_DATA.
use oa_fresh_day::by_hour::{self, StarsFrom};
use oa_fresh_day::centre::Centre;
use oa_fresh_day::feeds::{
    eram_rows, recordings_for, sfdps_text_gufis, AdsbTimes, Eram, ReadCounts, Stars, Window,
};
use oa_fresh_day::judges::{self, Drawn, Judges};
use oa_fresh_day::own_path::PAIR_COLUMNS;
use oa_fresh_day::shadow::{
    compare_flight_data, compare_handoffs, compare_with_stars, hole, parse_flights, Report, Table,
};
use oa_fresh_day::shadow_scope::handoffs_on_scope;
use oa_fresh_day::stdds_extract::read_tracks;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Clone)]
struct Args {
    run: PathBuf,
    adsb: Vec<PathBuf>,
    /// The minutes of the run compared at a time.
    piece_min: i64,
    out: PathBuf,
    capture: Option<PathBuf>,
    extract: Option<PathBuf>,
    sfdps: Option<PathBuf>,
    /// The centre the run was of; the first one, until each is compared in turn.
    centre: Centre,
    /// Every centre to compare.
    centres: Vec<Centre>,
    /// Whether the clip is cut to each centre's box.
    cut: bool,
    /// Whether the pairs the paths saw are written to `pairs.tsv`.
    pairs: bool,
    /// Print the messages and our lines of these flights (GUFIs in hex) and stop.
    trace: Vec<u128>,
}

fn parse() -> Result<Args, String> {
    let usage = "usage: shadow-compare --run DIR --adsb CLIP --out NEWDIR [--stdds-capture DIR | --stdds-extract DIR] [--sfdps DIR] [--center ID[,ID...]] [--cut-to-center] [--piece-min N] [--pairs]";
    let (mut run, mut adsb, mut out) = (None, Vec::new(), None);
    let mut piece_min = 60;
    let (mut capture, mut extract, mut sfdps) = (None, None, None);
    let mut trace: Vec<u128> = Vec::new();
    let mut centres = vec![Centre::default()];
    let mut args = std::env::args().skip(1);
    let (mut cut, mut pairs) = (false, false);
    while let Some(a) = args.next() {
        if a == "--cut-to-center" {
            cut = true;
            continue;
        }
        if a == "--pairs" {
            pairs = true;
            continue;
        }
        let v = args.next().map(PathBuf::from);
        match a.as_str() {
            "--run" => run = v,
            "--adsb" => adsb.extend(v),
            "--piece-min" => {
                piece_min = v
                    .and_then(|p| p.to_str()?.parse().ok())
                    .filter(|n| *n > 0)
                    .ok_or(usage)?
            }
            "--out" => out = v,
            "--stdds-capture" => capture = v,
            "--stdds-extract" => extract = v,
            "--sfdps" => sfdps = v,
            "--center" => {
                let ids = v.as_deref().and_then(Path::to_str).unwrap_or("");
                centres = ids
                    .split(',')
                    .map(Centre::named)
                    .collect::<Result<_, _>>()?
            }
            "--trace" => {
                trace = v
                    .and_then(|p| p.to_str().map(str::to_string))
                    .map(|t| {
                        t.split(',')
                            .filter_map(|g| u128::from_str_radix(g, 16).ok())
                            .collect()
                    })
                    .unwrap_or_default()
            }
            _ => return Err(format!("unknown option {a}\n{usage}")),
        }
    }
    match (run, out) {
        (Some(run), Some(out)) if !adsb.is_empty() && (capture.is_none() || extract.is_none()) => {
            Ok(Args {
                run,
                adsb,
                piece_min,
                out,
                capture,
                extract,
                sfdps,
                centre: centres.first().copied().unwrap_or_default(),
                centres,
                cut,
                pairs,
                trace,
            })
        }
        _ => Err(usage.to_string()),
    }
}

/// Words whose presence in an element name would mean the feed carries an alert.
const ALERT_WORDS: [&str; 9] = [
    "alert",
    "conflict",
    "msaw",
    "mnsc",
    "intrusion",
    "intruder",
    "violation",
    "warning",
    "mci",
];
fn hits(names: &[String], words: &[&str]) -> Vec<String> {
    names
        .iter()
        .filter(|n| {
            let l = n.to_ascii_lowercase();
            words.iter().any(|w| l.contains(w))
        })
        .cloned()
        .collect()
}

fn line_count(path: &Path) -> Result<(u64, u64), String> {
    // seal-allow: reads back the alerts.tsv this run's own record holds
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let closed = text.lines().filter(|l| l.starts_with("closed\t")).count() as u64;
    let open = text
        .lines()
        .filter(|l| l.starts_with("open\t") || l.starts_with("held\t"))
        .count() as u64;
    Ok((closed, open))
}

/// The messages and the session's lines of one flight, in time order.
fn trace_flight(gufi: u128, rows: &[oa_fresh_day::feeds::Eram], table: &Table) {
    let unit =
        |u: &Option<[u8; 8]>| u.map_or("-".to_string(), |u| oa_fresh_day::shadow::unit_sector(&u));
    for r in rows.iter().filter(|r| r.gufi == gufi) {
        println!(
            "sfdps\trecv {}\tts {}\tcentre {}\tstatus {}\talt form {} {}\tctrl {}\thandoff {} xfer {} recv {} acpt {}",
            r.recv_ms,
            r.ts_ms,
            String::from_utf8_lossy(&r.centre).trim_end_matches('\0'),
            r.status,
            r.assigned_form,
            r.assigned_ft,
            unit(&r.controlling),
            r.handoff_event,
            unit(&r.transferring),
            unit(&r.receiving),
            unit(&r.accepting),
        );
    }
    for l in table.lines_of(gufi) {
        println!(
            "ours\ttime {}\tstate {}\talt form {} {} {}\towner {}\thandoff {} {} {} {}\tdoubt {}",
            l.time_ms,
            l.plan_state,
            l.assigned_form,
            l.assigned_a,
            l.assigned_b,
            l.owner,
            l.handoff_state,
            l.handoff_from,
            l.handoff_to,
            l.handoff_accepted,
            l.doubt
        );
    }
}

/// What the SFDPS capture holds of the run's window.
struct Sfdps {
    files: usize,
    rows: Vec<Eram>,
    counts: ReadCounts,
    stats: oa_fixm::Stats,
    /// The text GUFIs and how many clashed, read when STDDS is compared.
    gufis: Option<(HashMap<u64, u128>, u64)>,
}

fn read_sfdps(dir: &Path, window: Window, with_gufis: bool) -> Result<Sfdps, String> {
    let files = recordings_for(dir, window)?;
    let (rows, counts, stats) = eram_rows(&files, window)?;
    let gufis = with_gufis.then(|| sfdps_text_gufis(&files, window));
    Ok(Sfdps {
        files: files.len(),
        rows,
        counts,
        stats,
        gufis: gufis.transpose()?,
    })
}

/// SFDPS's flight data and handoffs against the session, and the plans STARS holds against what
/// SFDPS published. The names of the SFDPS fields examined.
fn compare_sfdps(
    sfdps: &Sfdps,
    (stars, adsb): (&[Stars], &AdsbTimes),
    table: &Table,
    report: &mut Report,
) -> Vec<String> {
    let eram = &sfdps.rows;
    compare_flight_data(eram, table, report);
    compare_handoffs(eram, table, report);
    if let Some((gufi_of, clash)) = sfdps.gufis.as_ref().filter(|_| !stars.is_empty()) {
        report.notes.push(format!(
            "SFDPS text GUFIs (FDPS_GUFI) paired with the UUID: {}, clashing {clash}",
            gufi_of.len()
        ));
        compare_with_stars(stars, eram, gufi_of, (table, &adsb.names), report);
    }
    let unknown = sfdps.stats.unknown.iter();
    oa_fixm::FIELD_NAMES
        .iter()
        .map(|s| (*s).to_string())
        .chain(unknown.map(|u| oa_fixm::unknown_text(u).to_string()))
        .collect()
}

/// Writes `judged.txt` and `judged-wrong.tsv`: each plan the run's record says stood on a track,
/// judged by the aircraft's broadcast name and ERAM's position, and what the messages with no plan
/// status are of.
fn write_judged(
    a: &Args,
    (judges, drawn): (&Judges<'_>, &[Drawn]),
    (rows, table): (&[Eram], &Table),
    (adsb, window): (&AdsbTimes, (i64, i64)),
) -> Result<(), String> {
    let (mut counts, wrong) = judges.finish(adsb);
    let own = a.centre.feed_code();
    counts.push_str(&judges::no_status(rows, table, own));
    counts.push_str(&handoffs_on_scope(drawn, rows, table, adsb, (own, window)));
    std::fs::write(a.out.join("judged.txt"), counts).map_err(|e| e.to_string())?;
    std::fs::write(a.out.join("judged-wrong.tsv"), wrong).map_err(|e| e.to_string())
}

/// Compares the run of one centre.
fn run(a: &Args) -> Result<(), String> {
    let table = Table::new(parse_flights(
        // seal-allow: reads back the flights.tsv this run's own record holds
        &std::fs::read_to_string(a.run.join("flights.tsv"))
            .map_err(|e| format!("flights.tsv: {e}"))?,
    )?);
    let window = by_hour::run_window(&a.run)?;
    let capture = match &a.capture {
        Some(dir) => Some(recordings_for(dir, window)?),
        None => None,
    };
    let sfdps = match &a.sfdps {
        Some(dir) => Some(read_sfdps(dir, window, capture.is_some())?),
        None => None,
    };
    if let (Some(sfdps), false) = (&sfdps, a.trace.is_empty()) {
        for g in &a.trace {
            println!("flight {g:032x}");
            trace_flight(*g, &sfdps.rows, &table);
        }
        return Ok(());
    }
    let joins = a.run.join("joins.tsv");
    let drawn = match sfdps.as_ref().filter(|_| joins.is_file()) {
        Some(_) => Some(judges::parse_joins(
            &oa_sealed::read_to_string(&joins).map_err(|e| format!("joins.tsv: {e}"))?,
        )?),
        None => None,
    };
    let rows = sfdps.as_ref().map(|s| s.rows.as_slice());
    let mut judged = drawn
        .as_deref()
        .zip(rows)
        .map(|(drawn, rows)| (Judges::new(drawn, &table, rows), drawn));
    let wanted = drawn.iter().flatten().map(|d| d.addr);
    let mut extracted = None;
    let stars = match (&capture, &a.extract) {
        (Some(files), _) => StarsFrom::Capture(files),
        (None, Some(dir)) => {
            let mut tracks = read_tracks(dir)?;
            tracks.retain(|t| window.contains(t.time_ms.saturating_mul(1_000_000)));
            extracted = Some(tracks.len());
            StarsFrom::Extract(tracks)
        }
        (None, None) => StarsFrom::None,
    };
    let got = by_hour::gather(
        &by_hour::Inputs {
            run: &a.run,
            clips: &a.adsb,
            stars,
            centre: a.centre,
            area: a.cut.then(|| a.centre.area()),
            sfdps: rows,
            wanted: wanted.chain(table.addresses()).collect(),
            piece_ns: a.piece_min.saturating_mul(60_000_000_000),
        },
        judged.as_mut().map(|j| &mut j.0),
    )?;
    let mut report = Report {
        centre: a.centre,
        updates_ms: Some(got.updates_ms),
        ..Report::default()
    };
    let [all, speed, ground, vfr] = got.seen.addresses.each_ref().map(|s| s.len());
    report.notes.extend([
        format!(
            "window {}..{} Unix s, {} updates, {} track-updates",
            window.from_ns / 1_000_000_000,
            window.to_ns / 1_000_000_000,
            got.seen.updates,
            got.seen.track_updates
        ),
        format!(
            "ADS-B clip: {all} addresses, {speed} with a ground speed of their own ({} reports), {ground} with a ground report, {vfr} with code 1200",
            got.seen.speed_reports
        ),
        format!("session flight table: {} flights", table.flights()),
    ]);
    let mut stdds_names: Vec<String> = Vec::new();
    if let Some(files) = &capture {
        let seen = &got.stars_seen;
        report.notes.push(format!(
            "STDDS capture: {} files, {} frames in the window, {} TAIS records in the box",
            files.len(),
            seen.counts.frames_in_window,
            seen.records
        ));
        stdds_names.extend(oa_stdds::TAIS_FIELD_NAMES.iter().map(|s| (*s).to_string()));
        stdds_names.extend(seen.unknown.iter().chain(&seen.skipped).cloned());
    } else if let Some(tracks) = extracted {
        report.notes.push(format!(
            "STDDS extract: {tracks} tracks in the window (no flight plan fields in the extract)"
        ));
    }
    by_hour::absorb(&mut report, got.tracks);
    let mut sfdps_names = Vec::new();
    if let Some(sfdps) = &sfdps {
        report.notes.push(format!(
            "SFDPS capture: {} files, {} frames in the window, {} rows, {} messages refused whole",
            sfdps.files,
            sfdps.counts.frames_in_window,
            sfdps.rows.len(),
            sfdps.stats.rejected.iter().sum::<u64>()
        ));
        by_hour::absorb(&mut report, got.positions);
        sfdps_names = compare_sfdps(sfdps, (&got.stars, &got.adsb), &table, &mut report);
    }

    // What neither feed publishes.
    let mut all_names = stdds_names.clone();
    all_names.extend(sfdps_names.iter().cloned());
    let (closed, open) = line_count(&a.run.join("alerts.tsv"))?;
    let alert_hits = hits(&all_names, &ALERT_WORDS);
    hole(
        "alerts: conflict alert, MSAW and the like, the feed against the session",
        format!(
            "{} distinct STDDS and SFDPS element and field names examined (the parsers' field lists and every unknown or unread element met in the window); names with an alert word: {}. The session raised {closed} closed and {open} open conflict alert episodes in the window, with nothing published to set them against.",
            all_names.len(),
            if alert_hits.is_empty() { "none".to_string() } else { alert_hits.join(", ") }
        ),
        &mut report,
    );
    hole(
        "handoff events: STDDS (STARS) against the session",
        if stdds_names.is_empty() {
            "no STDDS in this run".to_string()
        } else {
            format!(
                "{} STDDS element names examined. STDDS carries the position symbol (`flightPlan/cps`) and a handoff type (`flightPlan/ocr`) of a plan on each record, not an event with transferring, receiving and accepting units and a time of its own. The holder of the plan is compared in the ownership figure above; the handoff type has no definition in a document we hold (no TAIS specification is in the data directory), so it is not compared with our handoff state.",
                stdds_names.len()
            )
        },
        &mut report,
    );

    std::fs::create_dir(&a.out).map_err(|e| format!("{}: {e}", a.out.display()))?;
    if let (Some((judges, drawn)), Some(rows)) = (&judged, rows) {
        let window = (window.from_ns / 1_000_000, got.updates_ms.1);
        write_judged(a, (judges, drawn), (rows, &table), (&got.adsb, window))?;
    }
    if a.pairs {
        let rows = report.pairs.join("\n");
        std::fs::write(a.out.join("pairs.tsv"), format!("{PAIR_COLUMNS}\n{rows}\n"))
            .map_err(|e| e.to_string())?;
    }
    // The report is written last: a folder that has one is whole.
    std::fs::write(a.out.join("differences.tsv"), report.differences_tsv())
        .map_err(|e| e.to_string())?;
    std::fs::write(a.out.join("report.txt"), report.text()).map_err(|e| e.to_string())?;
    print!("{}", report.text());
    Ok(())
}

/// Each centre of `--center` in turn.
fn run_all(a: &Args) -> Result<(), String> {
    let several = a.centres.len() > 1;
    if several && a.trace.is_empty() {
        std::fs::create_dir(&a.out).map_err(|e| format!("{}: {e}", a.out.display()))?;
    }
    for centre in &a.centres {
        let mut of = a.clone();
        of.centre = *centre;
        if several {
            of.run = a.run.join(centre.id);
            of.out = a.out.join(centre.id);
        }
        run(&of).map_err(|e| format!("{}: {e}", centre.id))?;
    }
    Ok(())
}

fn main() -> ExitCode {
    match parse().and_then(|a| run_all(&a)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("shadow-compare: {e}");
            ExitCode::from(1)
        }
    }
}
