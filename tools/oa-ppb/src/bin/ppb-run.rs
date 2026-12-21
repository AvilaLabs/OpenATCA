//! `ppb-run`: reads a STARS plot/playback file and reports what it holds, or runs the radar
//! fusion on its plots and scores it against its ADS-B reports. Shell (B1).
//!
//! ```text
//! ppb-run inspect FILE [--ads NAME[,NAME]] [--from TIME] [--to TIME]
//! ppb-run score   FILE [--ads NAME[,NAME]] [--from TIME] [--to TIME] [--calibrate] [--only withheld|included]
//! ppb-run card LIST
//! ppb-run card-session LIST
//! ppb-run adsb-check LIST [NAME] [--registration] [--quick]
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
//! side by side. Each block ends with the tracks that carry the two-aircraft flag.
//!
//! `TIME` is the file's own form, such as `Apr 12 2024 20:00:00.000`. `score` runs the fusion on
//! the radar plots alone and again with the ADS-B reports added, and prints each scored. The data
//! files are read, never copied; the report quotes no row.

use oa_ppb::adsb_check_run;
use oa_ppb::card;
use oa_ppb::incident_cmd;
use oa_ppb::inspect::{counts_report, sites_report};
use oa_ppb::plane::PlaneMap;
use oa_ppb::reader::{read_capture, Options};
use oa_ppb::row::parse_time;
use oa_ppb::run::{run, run_engine, Engine};
use oa_ppb::score::{render, score, DEFAULT_SCORE};
use oa_ppb::sites::fit_sites;
use oa_track::{O_CODE_CONFLICT, O_RADARS_SPLIT};
use std::io::{BufReader, Read};
use std::path::Path;

/// The card of one capture of the list: the network fusion without the ADS-B reports, scored
/// against them.
fn card_of(e: &card::Entry, engine: Engine) -> Result<String, Box<dyn std::error::Error>> {
    let opts = Options {
        ads_sensors: e.ads.split(',').map(str::to_owned).collect(),
        ..Options::default()
    };
    let file = oa_sealed::open(Path::new(&e.path))?;
    let cap = read_capture(&mut BufReader::with_capacity(1 << 20, file), &opts)?;
    let map = PlaneMap::fit(cap.header.ref_lat_deg, cap.header.ref_lon_deg, &cap.plane)
        .ok_or("plane map fit failed")?;
    let fits = fit_sites(&cap, &map);
    let res = run_engine(&cap, &fits, false, false, engine)?;
    let mut block = card::block(&e.name, &score(&cap, &map, &fits, &res, &DEFAULT_SCORE));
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
    if cmd == "card" || cmd == "card-session" {
        let list = args.get(1).ok_or("usage: ppb-run card|card-session LIST")?;
        let engine = if cmd == "card" {
            Engine::Offline
        } else {
            Engine::Session
        };
        for e in card::parse_list(&read_text(list)?)? {
            print!("{}", card_of(&e, engine)?);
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
    let mut opts = Options::default();
    let (mut calibrate, mut only) = (false, String::new());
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
            "--only" => only = it.next().ok_or("--only needs a value")?.clone(),
            other => return Err(format!("unknown argument {other}").into()),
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
