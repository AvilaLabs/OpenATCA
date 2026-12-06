//! `ppb-run`: reads a STARS plot/playback file and reports what it holds, or runs the radar
//! fusion on its plots and scores it against its ADS-B reports. Shell (B1).
//!
//! ```text
//! ppb-run inspect FILE [--ads NAME[,NAME]] [--from TIME] [--to TIME]
//! ppb-run lag     FILE [--ads NAME[,NAME]] [--from TIME] [--to TIME]
//! ppb-run score   FILE [--ads NAME[,NAME]] [--from TIME] [--to TIME] [--calibrate] [--only withheld|included]
//! ppb-run card LIST
//! ppb-run card-diff BEFORE AFTER
//! ppb-run incident FILE --ads NAME[,NAME] (--aircraft CALLSIGN|0xADDR [--with CALLSIGN|0xADDR] | --event TIME)
//!                  [--from TIME] [--to TIME] [--h-nm 3] [--v-ft 1000] [--pre-min 12] [--post-min 5] [--window-min 5]
//! ppb-run incident FILE --ads NAME --find TEXT
//! ```
//!
//! `card` prints the scorecard of each capture of LIST (lines of name, file and ADS-B names
//! separated by tabs; keep the list local); `card-diff` sets two such outputs side by side.
//!
//! `TIME` is the file's own form, such as `Apr 12 2024 20:00:00.000`. `score` runs the fusion on
//! the radar plots alone and again with the ADS-B reports added, and prints each scored. The data
//! files are read, never copied; the report quotes no row.

use oa_ppb::card;
use oa_ppb::incident_cmd;
use oa_ppb::inspect::{counts_report, sites_report};
use oa_ppb::plane::PlaneMap;
use oa_ppb::reader::{read_capture, Options};
use oa_ppb::row::parse_time;
use oa_ppb::run::run;
use oa_ppb::score::{render, score, DEFAULT_SCORE};
use oa_ppb::sites::fit_sites;
use std::io::{BufReader, Read};
use std::path::Path;

/// The card of one capture of the list: the network fusion without the ADS-B reports, scored
/// against them.
fn card_of(e: &card::Entry) -> Result<String, Box<dyn std::error::Error>> {
    let opts = Options {
        ads_sensors: e.ads.split(',').map(str::to_owned).collect(),
        ..Options::default()
    };
    let file = oa_sealed::open(Path::new(&e.path))?;
    let cap = read_capture(&mut BufReader::with_capacity(1 << 20, file), &opts)?;
    let map = PlaneMap::fit(cap.header.ref_lat_deg, cap.header.ref_lon_deg, &cap.plane)
        .ok_or("plane map fit failed")?;
    let fits = fit_sites(&cap, &map);
    let reg_on = std::env::var_os("OA_PPB_REGISTRATION").is_some();
    // With registration on, a pass with the ADS-B reports estimates each radar's range and azimuth
    // bias, and the radar-only pass the card scores applies those estimates, frozen.
    let frozen: Vec<oa_ppb::sites::SiteFit>;
    let (fits_used, calibrate) = if reg_on {
        let first = run(&cap, &fits, false, true)?;
        frozen = fits
            .iter()
            .zip(&first.registration)
            .map(|(f, r)| {
                eprintln!(
                    "{} {} registration: range {:.1} m (sigma {:.1}), azimuth {:.4} deg (sigma {:.4}), used {} rejected {} building {} inconsistent {} resets {} suspect {}; time {:.3} s (fit {:.3}, sigma {:.3}), restarts {}, warning {}",
                    e.name, f.name, r.range_m, r.sigma_range_m, r.az_deg, r.sigma_az_deg, r.used,
                    r.rejected, r.building, r.inconsistent, r.resets, r.suspect_events, r.time_s,
                    r.time_fit_s, r.time_sigma_s, r.time_restarts, r.warn
                );
                let mut g = f.clone();
                g.calib = oa_ppb::reader::Calib {
                    range_m: -r.range_m,
                    az_deg: -r.az_deg,
                    time_s: r.time_s,
                };
                g
            })
            .collect();
        (&frozen[..], true)
    } else {
        (&fits[..], false)
    };
    let res = run(&cap, fits_used, calibrate, false)?;
    Ok(card::block(
        &e.name,
        &score(&cap, &map, &fits, &res, &DEFAULT_SCORE),
    ))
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
    if cmd == "card" {
        let list = args.get(1).ok_or("usage: ppb-run card LIST")?;
        for e in card::parse_list(&read_text(list)?)? {
            print!("{}", card_of(&e)?);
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
    if cmd == "lag" {
        let samples = oa_ppb::lag::lag_samples(&cap, &fits);
        print!("{}", oa_ppb::lag::lag_report(&samples, &fits));
        print!("{}", oa_ppb::lag::bias_report(&samples, &fits));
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
