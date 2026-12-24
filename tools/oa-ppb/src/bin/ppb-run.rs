//! `ppb-run`: reads a STARS plot/playback file and reports what it holds, or runs the radar
//! fusion on its plots and scores it against its ADS-B reports. Shell (B1).
//!
//! ```text
//! ppb-run inspect FILE [--ads NAME[,NAME]] [--from TIME] [--to TIME]
//! ppb-run score   FILE [--ads NAME[,NAME]] [--from TIME] [--to TIME] [--calibrate] [--only withheld|included]
//! ppb-run split   FILE [--ads NAME[,NAME]] [--from TIME] [--to TIME] [--offline] [--plant METRES [--along] [--every N]
//!                 [--codes own|vfr|both-vfr|none] [--dalt FEET] [--both-seen]] [--flat-threshold] [--code-apart] [--time-align] [--views] [--swaps] [--untracked] [--tail]
//! ppb-run primary FILE --ads NAME[,NAME] [--silence N]
//! ppb-run card LIST
//! ppb-run card-session LIST [--time-align]
//! ppb-run adsb-check LIST [NAME] [--registration] [--quick]
//! ppb-run self-alerts LIST
//! ppb-run card-diff BEFORE AFTER
//! ppb-run incident FILE --ads NAME[,NAME] (--aircraft CALLSIGN|0xADDR [--with CALLSIGN|0xADDR] | --event TIME)
//!                  [--from TIME] [--to TIME] [--h-nm 3] [--v-ft 1000] [--pre-min 12] [--post-min 5] [--window-min 5]
//!                  [--msaw MANIFEST] [--rate-calibration]
//! ppb-run incident FILE --ads NAME --find TEXT
//! ```
//!
//! `card` prints the scorecard of each capture of LIST (lines of name, file and ADS-B names
//! separated by tabs; keep the list local); `card-session` is the same card with the fusion the regional session builds
//! (the session's sensor profile and settings) in place of the offline one, and `card-diff` sets two such outputs
//! side by side. Each block ends with the tracks that carry the two-aircraft flag. `self-alerts` counts the conflict
//! alerts two tracks of one aircraft raise against each other on each capture of LIST.
//!
//! `split` runs the session's fusion on the radar plots alone and scores the two-aircraft flag of
//! the radars-split detector: each stretch of flagged rows against the ADS-B reports and the STARS
//! track records, the pairs of tracks that lie on one another, and, with `--plant`, pairs made of
//! every N-th (3rd) ADS-B aircraft two radars see, the second radar's plots moved that far beside
//! (or behind) it (`oa_ppb::split_score`); the detector's calibrations are then those the plots
//! as recorded teach, whatever is planted.
//!
//! `primary` runs the session's fusion with ADS-B and counts the targets the paths in the primary
//! returns it left would begin (`oa_ppb::primary`).
//!
//! `TIME` is the file's own form, such as `Apr 12 2024 20:00:00.000`. `score` runs the fusion on
//! the radar plots alone and again with the ADS-B reports added, and prints each scored. The data
//! files are read, never copied; the report quotes no row.

use oa_ppb::adsb_check_run;
use oa_ppb::card;
use oa_ppb::incident_cmd;
use oa_ppb::inspect::{counts_report, sites_report};
use oa_ppb::plane::PlaneMap;
use oa_ppb::reader::{read_capture, Capture, Options};
use oa_ppb::row::parse_time;
use oa_ppb::run::{run, run_plots_with, site_plots, Engine, Tweaks};
use oa_ppb::score::{render, score, DEFAULT_SCORE};
use oa_ppb::self_alert;
use oa_ppb::sites::{fit_sites, SiteFit};
use oa_ppb::split_score::{self, PlantCodes, PlantSpec, DEFAULT_SPLIT};
use oa_track::{O_CODE_CONFLICT, O_RADARS_SPLIT};
use std::io::{BufReader, Read};
use std::path::Path;

/// The conflict alerts of two tracks of one aircraft on one capture of the list.
fn self_alerts_of(e: &card::Entry) -> Result<String, Box<dyn std::error::Error>> {
    let opts = Options {
        ads_sensors: e.ads.split(',').map(str::to_owned).collect(),
        ..Options::default()
    };
    let file = oa_sealed::open(Path::new(&e.path))?;
    let cap = read_capture(&mut BufReader::with_capacity(1 << 20, file), &opts)?;
    let map = PlaneMap::fit(cap.header.ref_lat_deg, cap.header.ref_lon_deg, &cap.plane)
        .ok_or("plane map fit failed")?;
    Ok(self_alert::measure(&e.name, &cap, &fit_sites(&cap, &map))?)
}

/// The card of one capture of the list: the network fusion without the ADS-B reports, scored
/// against them.
fn card_of(
    e: &card::Entry,
    engine: Engine,
    time_align: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let opts = Options {
        ads_sensors: e.ads.split(',').map(str::to_owned).collect(),
        ..Options::default()
    };
    let file = oa_sealed::open(Path::new(&e.path))?;
    let cap = read_capture(&mut BufReader::with_capacity(1 << 20, file), &opts)?;
    let map = PlaneMap::fit(cap.header.ref_lat_deg, cap.header.ref_lon_deg, &cap.plane)
        .ok_or("plane map fit failed")?;
    let fits = fit_sites(&cap, &map);
    let tweaks = Tweaks {
        time_align,
        ..Tweaks::default()
    };
    let plots = site_plots(&cap, &fits, false);
    let res = run_plots_with(
        &cap,
        &fits,
        (plots.as_slice(), None),
        (false, engine),
        &tweaks,
    )?;
    let mut block = card::block(&e.name, &score(&cap, &map, &fits, &res, &DEFAULT_SCORE));
    // The radars the time alignment moved, with the seconds it uses for each.
    for (fit, t) in fits.iter().zip(&res.time_align) {
        if t.shift_ns != 0 {
            let shift_s = t.shift_ns as f64 / 1e9;
            block.push_str(&format!("time shift in use, {}\t{shift_s:+.4}\n", fit.name));
        }
    }
    // Distinct tracks that ever carried the two-aircraft flag (code conflict or radars split).
    let mut flagged: Vec<u32> = res
        .out
        .addr
        .iter()
        .zip(&res.out.flags)
        .filter(|(_, f)| **f & (O_CODE_CONFLICT | O_RADARS_SPLIT) != 0)
        .map(|(a, _)| *a)
        .collect();
    flagged.sort_unstable();
    flagged.dedup();
    block.push_str(&format!("two-aircraft flag, tracks\t{}\n", flagged.len()));
    Ok(block)
}

/// A text file read through the sealed opener.
fn read_text(path: &str) -> Result<String, Box<dyn std::error::Error>> {
    let mut s = String::new();
    oa_sealed::open(Path::new(path))?.read_to_string(&mut s)?;
    Ok(s)
}

/// The planting options of `ppb-run split`.
struct PlantOptions {
    on: bool,
    spec: PlantSpec,
    tweaks: Tweaks,
    swaps: bool,
    tail: bool,
}

impl Default for PlantOptions {
    fn default() -> Self {
        PlantOptions {
            on: false,
            swaps: false,
            tail: false,
            tweaks: Tweaks::default(),
            spec: PlantSpec {
                sep_m: 0.0,
                along: false,
                every: 3,
                min_plots: 20,
                codes: PlantCodes::Recorded,
                dalt_ft: 0,
                both_seen: false,
            },
        }
    }
}

impl PlantOptions {
    /// Takes the option `a` (and its value from `it`) if it is one of these; false if not.
    fn take<'a>(
        &mut self,
        a: &str,
        it: &mut impl Iterator<Item = &'a String>,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        match a {
            "--along" => self.spec.along = true,
            "--both-seen" => self.spec.both_seen = true,
            "--flat-threshold" => self.tweaks.flat_threshold = true,
            "--code-apart" => self.tweaks.code_apart = true,
            "--time-align" => self.tweaks.time_align = true,
            "--views" => self.tweaks.views = true,
            "--untracked" => self.tweaks.trace = true,
            "--swaps" => self.swaps = true,
            "--tail" => {
                self.tail = true;
                self.tweaks.views = true;
            }
            "--plant" => {
                self.on = true;
                self.spec.sep_m = it
                    .next()
                    .and_then(|v| v.parse::<u32>().ok())
                    .filter(|v| *v > 0)
                    .map(f64::from)
                    .ok_or("--plant needs a separation in whole metres")?;
            }
            "--every" => {
                self.spec.every = it
                    .next()
                    .and_then(|v| v.parse::<usize>().ok())
                    .filter(|v| *v > 0)
                    .ok_or("--every needs a count")?;
            }
            "--dalt" => {
                self.spec.dalt_ft = it
                    .next()
                    .and_then(|v| v.parse::<i32>().ok())
                    .filter(|v| v.abs() <= 10_000)
                    .ok_or("--dalt needs a height difference in feet")?;
            }
            "--codes" => {
                self.spec.codes = match it.next().map(String::as_str) {
                    Some("own") => PlantCodes::Own,
                    Some("vfr") => PlantCodes::OneVfr,
                    Some("both-vfr") => PlantCodes::BothVfr,
                    Some("none") => PlantCodes::OneNone,
                    _ => return Err("--codes needs own, vfr, both-vfr or none".into()),
                };
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn spec(&self) -> Option<PlantSpec> {
        self.on.then_some(self.spec)
    }
}

/// `ppb-run split`: the session's fusion (the offline one with `offline`) on the radar plots
/// alone, as recorded or with pairs planted (`plant`: the separation in metres, behind in place
/// of beside, and every which aircraft), scored by `oa_ppb::split_score`.
fn split_cmd(
    (cap, map, fits): (&Capture, &PlaneMap, &[SiteFit]),
    offline: bool,
    (plant, tweaks, (swaps, tail)): (Option<PlantSpec>, Tweaks, (bool, bool)),
) -> Result<(), Box<dyn std::error::Error>> {
    let engine = if offline {
        Engine::Offline
    } else {
        Engine::Session
    };
    let recorded = site_plots(cap, fits, false);
    let (with_pairs, planted) = match plant {
        Some(spec) => {
            let (plots, set) = split_score::plant(cap, map, fits, &DEFAULT_SPLIT, &spec);
            (Some(plots), set)
        }
        None => (None, split_score::PlantSet::default()),
    };
    // With pairs planted, the detector's calibrations are those the recording teaches.
    let (plots, cal_from) = match &with_pairs {
        Some(plots) => (plots.as_slice(), Some(recorded.as_slice())),
        None => (recorded.as_slice(), None),
    };
    let res = run_plots_with(cap, fits, (plots, cal_from), (false, engine), &tweaks)?;
    println!("detector: {:?}", res.split);
    println!(
        "settings: {tweaks:?}; pairs of a plot and a track refused by the code: {}",
        res.code_apart_refused
    );
    let rep = split_score::score_split(cap, map, &res, &DEFAULT_SPLIT, &planted);
    let name = match plant {
        Some(spec) => format!(
            "planted {:.0} m {}, codes {:?}, {} ft above{}",
            spec.sep_m,
            if spec.along { "behind" } else { "beside" },
            spec.codes,
            spec.dalt_ft,
            if spec.both_seen {
                ", the kept radar sees both"
            } else {
                ""
            }
        ),
        None => "as recorded".to_owned(),
    };
    print!("{}", split_score::render_split(&name, &rep, &DEFAULT_SPLIT));
    if tweaks.views {
        print!("{}", split_score::render_null(&res, &planted));
    }
    if tail {
        print!("{}", oa_ppb::tail::render_tail((cap, map), fits, &res));
        print!("{}", oa_ppb::tail::render_primary((cap, map), fits, &res));
    }
    if tweaks.trace {
        print!(
            "{}",
            split_score::render_untracked(&res, &planted, &DEFAULT_SPLIT, (30, 4, fits))
        );
        print!("{}", split_score::render_few(&res, &planted, &rep.few, 3));
    }
    if swaps {
        let general = score(cap, map, fits, &res, &DEFAULT_SCORE);
        print!(
            "{}",
            split_score::render_swaps(
                cap,
                &res.out,
                &DEFAULT_SPLIT,
                &general.swaps,
                DEFAULT_SCORE.swap_near_ns
            )
        );
    }
    Ok(())
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("ppb-run: {e}");
        std::process::exit(2);
    }
}

fn real_main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("");
    if cmd == "card-diff" {
        let (Some(x), Some(y)) = (args.get(1), args.get(2)) else {
            return Err("usage: ppb-run card-diff BEFORE AFTER".into());
        };
        print!("{}", card::diff(&read_text(x)?, &read_text(y)?));
        return Ok(());
    }
    if cmd == "adsb-check" {
        let list = args.get(1).ok_or("usage: ppb-run adsb-check LIST [NAME]")?;
        for e in card::parse_list(&read_text(list)?)? {
            if args
                .get(2)
                .is_some_and(|n| !n.starts_with("--") && *n != e.name)
            {
                continue;
            }
            let opts = Options {
                ads_sensors: e.ads.split(',').map(str::to_owned).collect(),
                ..Options::default()
            };
            let file = oa_sealed::open(Path::new(&e.path))?;
            let cap = read_capture(&mut BufReader::with_capacity(1 << 20, file), &opts)?;
            let map = PlaneMap::fit(cap.header.ref_lat_deg, cap.header.ref_lon_deg, &cap.plane)
                .ok_or("plane map fit failed")?;
            let fits = fit_sites(&cap, &map);
            let registration = args.iter().any(|a| a == "--registration");
            let quick = args.iter().any(|a| a == "--quick");
            print!(
                "{}",
                adsb_check_run::measure(&e.name, &cap, &fits, registration, quick)?
            );
        }
        return Ok(());
    }
    if cmd == "self-alerts" {
        let list = args.get(1).ok_or("usage: ppb-run self-alerts LIST")?;
        for e in card::parse_list(&read_text(list)?)? {
            print!("{}", self_alerts_of(&e)?);
        }
        return Ok(());
    }
    if cmd == "card" || cmd == "card-session" {
        let list = args.get(1).ok_or("usage: ppb-run card|card-session LIST")?;
        let engine = if cmd == "card" {
            Engine::Offline
        } else {
            Engine::Session
        };
        let time_align = args.iter().any(|a| a == "--time-align");
        for e in card::parse_list(&read_text(list)?)? {
            print!("{}", card_of(&e, engine, time_align)?);
        }
        return Ok(());
    }
    let path = args
        .get(1)
        .ok_or("usage: ppb-run (inspect|score|incident) FILE [options]")?;
    if cmd == "incident" {
        let parsed = incident_cmd::parse(args.get(2..).unwrap_or(&[]))?;
        print!("{}", incident_cmd::command(path, &parsed)?);
        return Ok(());
    }
    if cmd == "primary" {
        let rest = args.get(2..).unwrap_or(&[]);
        print!("{}", oa_ppb::primary::command(path, rest)?);
        return Ok(());
    }
    let mut opts = Options::default();
    let (mut calibrate, mut only) = (false, String::new());
    let (mut offline, mut plant) = (false, PlantOptions::default());
    let mut it = args.iter().skip(2);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--ads" => {
                let v = it.next().ok_or("--ads needs names")?;
                opts.ads_sensors = v.split(',').map(str::to_owned).collect();
            }
            "--from" => {
                opts.from_ns = Some(
                    parse_time(it.next().ok_or("--from needs a time")?).ok_or("bad --from time")?,
                )
            }
            "--to" => {
                opts.to_ns =
                    Some(parse_time(it.next().ok_or("--to needs a time")?).ok_or("bad --to time")?)
            }
            "--calibrate" => calibrate = true,
            "--offline" => offline = true,
            "--only" => only = it.next().ok_or("--only needs a value")?.clone(),
            other => {
                if !plant.take(other, &mut it)? {
                    return Err(format!("unknown argument {other}").into());
                }
            }
        }
    }
    let file = oa_sealed::open(Path::new(path))?;
    let mut r = BufReader::with_capacity(1 << 20, file);
    let cap = read_capture(&mut r, &opts)?;
    print!("{}", counts_report(&cap));
    let map = PlaneMap::fit(cap.header.ref_lat_deg, cap.header.ref_lon_deg, &cap.plane)
        .ok_or("plane map fit failed")?;
    let fits = fit_sites(&cap, &map);
    print!("{}", sites_report(&map, &fits));
    if cmd == "inspect" {
        return Ok(());
    }
    if cmd == "split" {
        return split_cmd(
            (&cap, &map, fits.as_slice()),
            offline,
            (plant.spec(), plant.tweaks, (plant.swaps, plant.tail)),
        );
    }
    if cmd != "score" {
        return Err("unknown command".into());
    }
    println!("registration offsets applied to the plots: {calibrate}");
    for (label, with_ads) in [
        ("radar plots only, ADS-B withheld", false),
        ("radar plots with ADS-B", true),
    ] {
        if (only == "withheld" && with_ads) || (only == "included" && !with_ads) {
            continue;
        }
        let res = run(&cap, &fits, calibrate, with_ads)?;
        println!(
            "fusion: {} radar plots and {} ADS-B reports offered, {} rows written, {} plot assignments logged; plots in {}, refused {}, late {}, applied {}, held {}, unassigned {}, pending overflow {}, track-table overflow rows {}",
            res.radar_plots_offered, res.adsb_offered, res.out.t_ns.len(), res.assign_logged,
            res.stats.plots_in, res.stats.plots_refused, res.stats.late, res.stats.applied_assoc,
            res.stats.held, res.stats.unassigned, res.stats.pending_overflow, res.out.overflow
        );
        let rep = score(&cap, &map, &fits, &res, &DEFAULT_SCORE);
        print!("{}", render(&rep, &DEFAULT_SCORE, label));
    }
    Ok(())
}
