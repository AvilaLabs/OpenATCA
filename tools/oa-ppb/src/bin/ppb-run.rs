//! `ppb-run`: reads a STARS plot/playback file and reports what it holds, or runs the radar
//! fusion on its plots and scores it against its ADS-B reports. Shell (B1).
//!
//! ```text
//! ppb-run inspect FILE [--ads NAME[,NAME]] [--from TIME] [--to TIME]
//! ppb-run score   FILE [--ads NAME[,NAME]] [--from TIME] [--to TIME] [--calibrate] [--only withheld|included]
//! ```
//!
//! `TIME` is the file's own form, such as `Apr 12 2024 20:00:00.000`. `score` runs the fusion on
//! the radar plots alone and again with the ADS-B reports added, and prints each scored. The data
//! files are read, never copied; the report quotes no row.

use oa_ppb::inspect::{counts_report, sites_report};
use oa_ppb::plane::PlaneMap;
use oa_ppb::reader::{read_capture, Options};
use oa_ppb::row::parse_time;
use oa_ppb::run::run;
use oa_ppb::score::{render, score, DEFAULT_SCORE};
use oa_ppb::sites::fit_sites;
use std::io::BufReader;
use std::path::Path;

fn main() {
    if let Err(e) = real_main() {
        eprintln!("ppb-run: {e}");
        std::process::exit(2);
    }
}

fn real_main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("");
    let path = args
        .get(1)
        .ok_or("usage: ppb-run (inspect|score) FILE [options]")?;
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
