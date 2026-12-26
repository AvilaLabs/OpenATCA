//! `shadow-compare --run DIR --adsb CLIP --out NEWDIR [--stdds-capture DIR | --stdds-extract DIR]
//! [--sfdps DIR] [--center ID[,ID...]] [--cut-to-center]`: the shadow comparison of a recorded hour (row w5-03,
//! docs/design/SHADOW_COMPARISON.md). `--center` is the center the run was of, ZJX when not given.
//! With several centers the record of each is `DIR/ID` and its report `NEWDIR/ID`, and the feeds
//! of a window are read once for all of them. `--cut-to-center` takes of the clip only the reports
//! inside each center's box, as the session run with it did.
//!
//! `DIR` is the record a whole-NAS run wrote with `--record DIR --grade-files` (`tracks-*.bin.gz`,
//! `flights.tsv`, `alerts.tsv`), `CLIP` the ADS-B cut it replayed, `--stdds-capture` the capture
//! folder of STDDS (or a folder of its `.oaf.gz` files), `--stdds-extract` a compact extract of the
//! day (tracks only: no flight plan fields, so no flight-data comparison against STARS), `--sfdps`
//! the capture folder of SFDPS. The window is the time the run covered. Needs OPENATCA_DATA.
use oa_fresh_day::centre::Centre;
use oa_fresh_day::feeds::{
    adsb_times, eram_rows, recordings_for, sfdps_text_gufis, stars_records, AdsbTimes, Eram,
    ReadCounts, Stars, Window,
};
use oa_fresh_day::grade::Own;
use oa_fresh_day::judges;
use oa_fresh_day::own_path::judge_paths;
use oa_fresh_day::shadow::{
    compare_flight_data, compare_handoffs, compare_tracks, compare_with_stars, hole,
    ours_in_reference, parse_flights, samples, Cover, RefFlags, Report, Table, WARMUP_S,
};
use oa_fresh_day::shadow_scope::handoffs_on_scope;
use oa_fresh_day::stdds_extract::{read_tracks, Track};
use oa_fresh_day::tracks_file::read_frames;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Clone)]
struct Args {
    run: PathBuf,
    adsb: PathBuf,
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
    /// Print the messages and our lines of these flights (GUFIs in hex) and stop.
    trace: Vec<u128>,
}

fn parse() -> Result<Args, String> {
    let usage = "usage: shadow-compare --run DIR --adsb CLIP --out NEWDIR [--stdds-capture DIR | --stdds-extract DIR] [--sfdps DIR] [--center ID[,ID...]] [--cut-to-center]";
    let (mut run, mut adsb, mut out) = (None, None, None);
    let (mut capture, mut extract, mut sfdps) = (None, None, None);
    let mut trace: Vec<u128> = Vec::new();
    let mut centres = vec![Centre::default()];
    let mut args = std::env::args().skip(1);
    let mut cut = false;
    while let Some(a) = args.next() {
        if a == "--cut-to-center" {
            cut = true;
            continue;
        }
        let v = args.next().map(PathBuf::from);
        match a.as_str() {
            "--run" => run = v,
            "--adsb" => adsb = v,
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
    match (run, adsb, out) {
        (Some(run), Some(adsb), Some(out)) if capture.is_none() || extract.is_none() => Ok(Args {
            run,
            adsb,
            out,
            capture,
            extract,
            sfdps,
            centre: centres.first().copied().unwrap_or_default(),
            centres,
            cut,
            trace,
        }),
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

/// What the SFDPS capture holds of a window.
struct Sfdps {
    files: Vec<PathBuf>,
    rows: Vec<Eram>,
    counts: ReadCounts,
    stats: oa_fixm::Stats,
    /// The text GUFIs and how many clashed, read when STDDS is compared.
    gufis: Option<(HashMap<u64, u128>, u64)>,
}

/// What the STDDS capture holds of a window, the records of each centre apart.
struct Stdds {
    files: usize,
    records: Vec<Vec<Stars>>,
    counts: ReadCounts,
    stats: oa_stdds::Stats,
}

/// The feeds of one window, read once for every centre compared over it.
struct Feeds {
    window: (i64, i64),
    adsb: Vec<AdsbTimes>,
    stdds: Option<Stdds>,
    sfdps: Option<Sfdps>,
}

impl Feeds {
    /// The aircraft reports of the centre at place `at` of `--center`.
    fn adsb(&self, at: usize) -> Result<&AdsbTimes, String> {
        self.adsb
            .get(at)
            .ok_or_else(|| "no ADS-B of this center was read".to_string())
    }

    /// The STARS records of that centre, none without STDDS.
    fn stars(&self, at: usize) -> &[Stars] {
        self.stdds
            .as_ref()
            .and_then(|stdds| stdds.records.get(at))
            .map_or(&[], Vec::as_slice)
    }
}

fn read_feeds(a: &Args, window: Window) -> Result<Feeds, String> {
    let areas: Vec<_> = a.centres.iter().map(|c| a.cut.then(|| c.area())).collect();
    let adsb = adsb_times(&a.adsb, window, &areas)?;
    let stdds = match &a.capture {
        Some(dir) => {
            let files = recordings_for(dir, window)?;
            let (records, counts, stats) = stars_records(&files, window, &a.centres)?;
            Some(Stdds {
                files: files.len(),
                records,
                counts,
                stats,
            })
        }
        None => None,
    };
    let sfdps = match &a.sfdps {
        Some(dir) => {
            let files = recordings_for(dir, window)?;
            let (rows, counts, stats) = eram_rows(&files, window)?;
            let gufis = match stdds {
                Some(_) => Some(sfdps_text_gufis(&files, window)?),
                None => None,
            };
            Some(Sfdps {
                files,
                rows,
                counts,
                stats,
                gufis,
            })
        }
        None => None,
    };
    Ok(Feeds {
        window: (window.from_ns, window.to_ns),
        adsb,
        stdds,
        sfdps,
    })
}

/// SFDPS: positions, flight data and handoffs against the session. The names of the SFDPS fields
/// examined, or `None` when only the flights asked for by `--trace` were printed.
fn compare_sfdps(
    a: &Args,
    frames: &[(i64, Vec<(u32, oa_fresh_day::grade::Own)>)],
    window: Window,
    (feeds, at): (&Feeds, usize),
    table: &Table,
    report: &mut Report,
) -> Result<Option<Vec<String>>, String> {
    let (adsb, stars) = (feeds.adsb(at)?, feeds.stars(at));
    let mut sfdps_names: Vec<String> = Vec::new();
    let (w0, w1) = (window.from_ns / 1_000_000, window.to_ns / 1_000_000);
    let warm_ms = w0 + WARMUP_S * 1000;
    if let Some(sfdps) = &feeds.sfdps {
        let Sfdps {
            files,
            rows: eram,
            counts,
            stats,
            gufis,
        } = sfdps;
        report.notes.push(format!(
            "SFDPS capture: {} files, {} frames in the window, {} rows, {} messages refused whole",
            files.len(),
            counts.frames_in_window,
            eram.len(),
            stats.rejected.iter().sum::<u64>()
        ));
        sfdps_names.extend(oa_fixm::FIELD_NAMES.iter().map(|s| (*s).to_string()));
        sfdps_names.extend(
            stats
                .unknown
                .iter()
                .map(|u| oa_fixm::unknown_text(u).to_string()),
        );
        if !a.trace.is_empty() {
            for g in &a.trace {
                println!("flight {g:032x}");
                trace_flight(*g, eram, table);
            }
            return Ok(None);
        }
        let address_of: HashMap<u128, u32> = eram
            .iter()
            .filter_map(|r| r.address.map(|a| (r.gufi, a)))
            .collect();
        let mut positions: Vec<Track> = eram
            .iter()
            .filter_map(|r| {
                let (t, lat, lon, alt) = r.position?;
                if !report.centre.holds(lat, lon) || !(warm_ms..w1).contains(&t) {
                    return None;
                }
                Some(Track {
                    time_ms: t,
                    lat_e7: lat,
                    lon_e7: lon,
                    alt_ft: alt,
                    vx_e2: r.velocity_dkt.map(|v| i32::from(v.0) * 10),
                    vy_e2: r.velocity_dkt.map(|v| i32::from(v.1) * 10),
                    vvert: None,
                    addr: address_of.get(&r.gufi).copied(),
                    track_num: None,
                    beacon: None,
                    adsb: None,
                    src: *b"ERAM",
                })
            })
            .collect();
        compare_tracks(
            (
                "tracks: SFDPS positions, independent set (none: the feed carries no independence flag)",
                "tracks: SFDPS positions against the session",
            ),
            false,
            &mut positions,
            frames.iter().cloned(),
            adsb,
            &RefFlags::default(),
            report,
        );
        judge_paths(&positions, frames, adsb, report);
        compare_flight_data(eram, table, report);
        compare_handoffs(eram, table, report);
        if let Some((gufi_of, clash)) = gufis.as_ref().filter(|_| !stars.is_empty()) {
            report.notes.push(format!(
                "SFDPS text GUFIs (FDPS_GUFI) paired with the UUID: {}, clashing {clash}",
                gufi_of.len()
            ));
            compare_with_stars(stars, eram, gufi_of, (table, &adsb.names), report);
        }
    }
    Ok(Some(sfdps_names))
}

/// Writes `judged.txt` and `judged-wrong.tsv` beside the report: each plan the run's record says
/// stood on a track, judged by the aircraft's broadcast name and ERAM's position, and what the
/// messages with no plan status are of. Nothing without SFDPS or a record of joins.
fn judge_joins(
    a: &Args,
    feeds: &Feeds,
    adsb: &AdsbTimes,
    table: &Table,
    frames: &[(i64, Vec<(u32, Own)>)],
) -> Result<(), String> {
    let joins = a.run.join("joins.tsv");
    let Some(sfdps) = feeds.sfdps.as_ref().filter(|_| joins.is_file()) else {
        return Ok(());
    };
    let text = oa_sealed::read_to_string(&joins).map_err(|e| format!("joins.tsv: {e}"))?;
    let drawn = judges::parse_joins(&text)?;
    let (mut counts, wrong) = judges::judge(&drawn, table, adsb, &sfdps.rows, frames);
    let own = a.centre.feed_code();
    counts.push_str(&judges::no_status(&sfdps.rows, table, own));
    let window = frames.first().zip(frames.last());
    let window = window.map_or((0, 0), |(a, b)| (a.0 / 1_000_000, b.0 / 1_000_000));
    counts.push_str(&handoffs_on_scope(
        &drawn,
        &sfdps.rows,
        table,
        adsb,
        (own, window),
    ));
    std::fs::write(a.out.join("judged.txt"), counts).map_err(|e| e.to_string())?;
    std::fs::write(a.out.join("judged-wrong.tsv"), wrong).map_err(|e| e.to_string())
}

/// Compares the run of the centre at place `at` of `--center`, reading the feeds of its window
/// into `feeds` when they are not those held.
fn run(a: &Args, at: usize, feeds: &mut Option<Feeds>) -> Result<(), String> {
    let frames: Vec<_> = read_frames(&a.run)?.collect();
    let (Some(first), Some(last)) = (frames.first(), frames.last()) else {
        return Err("the run record has no updates".to_string());
    };
    let window = Window {
        from_ns: first.0,
        to_ns: last.0.saturating_add(1_000_000_000),
    };
    let (w0, w1) = (window.from_ns / 1_000_000, window.to_ns / 1_000_000);
    let mut report = Report {
        centre: a.centre,
        updates_ms: Some((first.0 / 1_000_000, last.0 / 1_000_000)),
        ..Report::default()
    };
    report.notes.push(format!(
        "window {}..{} Unix s, {} updates, {} track-updates",
        window.from_ns / 1_000_000_000,
        window.to_ns / 1_000_000_000,
        frames.len(),
        frames.iter().map(|f| f.1.len()).sum::<usize>()
    ));
    if feeds
        .as_ref()
        .is_none_or(|f| f.window != (window.from_ns, window.to_ns))
    {
        *feeds = Some(read_feeds(a, window)?);
    }
    let feeds = feeds.as_ref().ok_or("no feeds were read")?;
    let adsb = feeds.adsb(at)?;
    report.notes.push(format!(
        "ADS-B clip: {} addresses, {} with a ground speed of their own ({} reports), {} with a ground report, {} with code 1200",
        adsb.all.len(),
        adsb.gs.len(),
        adsb.gs.values().map(Vec::len).sum::<usize>(),
        adsb.ground.len(),
        adsb.vfr.len()
    ));
    let table = Table::new(parse_flights(
        // seal-allow: reads back the flights.tsv this run's own record holds
        &std::fs::read_to_string(a.run.join("flights.tsv"))
            .map_err(|e| format!("flights.tsv: {e}"))?,
    )?);
    report
        .notes
        .push(format!("session flight table: {} flights", table.flights()));

    // STDDS: the reference of the tracks, and of the flights STARS holds a plan for.
    let mut tracks: Vec<Track> = Vec::new();
    let mut stdds_names: Vec<String> = Vec::new();
    let mut flags = RefFlags::default();
    if let Some(stdds) = &feeds.stdds {
        let rows = feeds.stars(at);
        report.notes.push(format!(
            "STDDS capture: {} files, {} frames in the window, {} TAIS records in the box",
            stdds.files,
            stdds.counts.frames_in_window,
            rows.len()
        ));
        stdds_names.extend(oa_stdds::TAIS_FIELD_NAMES.iter().map(|s| (*s).to_string()));
        stdds_names.extend(stdds.stats.unknown.iter().map(|u| u.text.clone()));
        stdds_names.extend(stdds.stats.skipped.iter().map(|(p, _)| p.clone()));
        tracks = rows.iter().map(|s| s.track).collect();
        let key = |s: &Stars| Some((s.track.time_ms, s.track.src, s.track.track_num?));
        flags.coasting = rows.iter().filter(|s| s.coasting).filter_map(key).collect();
        flags.placeholder = rows
            .iter()
            .filter(|s| s.placeholder)
            .filter_map(key)
            .collect();
    } else if let Some(dir) = &a.extract {
        tracks = read_tracks(dir)?
            .into_iter()
            .filter(|t| (w0..w1).contains(&t.time_ms))
            .collect();
        report.notes.push(format!(
            "STDDS extract: {} tracks in the window (no flight plan fields in the extract)",
            tracks.len()
        ));
    }
    let warm_ms = w0 + WARMUP_S * 1000;
    tracks.retain(|t| (warm_ms..w1).contains(&t.time_ms));
    if !tracks.is_empty() {
        let cover = Cover::from_records(tracks.iter());
        let mut records = tracks.clone();
        compare_tracks(
            (
                "tracks: STDDS records with adsb false against the session",
                "tracks: STDDS records with adsb true against the session",
            ),
            true,
            &mut records,
            frames.iter().cloned(),
            adsb,
            &flags,
            &mut report,
        );
        judge_paths(&records, &frames, adsb, &mut report);
        let mut ours = samples(&frames);
        ours.retain(|s| s.time_ms >= warm_ms);
        ours_in_reference(&ours, &tracks, adsb, &cover, &mut report);
    }

    // SFDPS: positions, flight data, handoffs.
    let Some(sfdps_names) = compare_sfdps(a, &frames, window, (feeds, at), &table, &mut report)?
    else {
        return Ok(());
    };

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
    judge_joins(a, feeds, adsb, &table, &frames)?;
    std::fs::write(a.out.join("report.txt"), report.text()).map_err(|e| e.to_string())?;
    std::fs::write(a.out.join("differences.tsv"), report.differences_tsv())
        .map_err(|e| e.to_string())?;
    print!("{}", report.text());
    Ok(())
}

/// Each centre of `--center` in turn, over feeds read once.
fn run_all(a: &Args) -> Result<(), String> {
    let several = a.centres.len() > 1;
    if several && a.trace.is_empty() {
        std::fs::create_dir(&a.out).map_err(|e| format!("{}: {e}", a.out.display()))?;
    }
    let mut feeds = None;
    for (at, centre) in a.centres.iter().enumerate() {
        let mut of = a.clone();
        of.centre = *centre;
        if several {
            of.run = a.run.join(centre.id);
            of.out = a.out.join(centre.id);
        }
        run(&of, at, &mut feeds).map_err(|e| format!("{}: {e}", centre.id))?;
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
