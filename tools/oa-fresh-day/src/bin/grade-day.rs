//! `grade-day --run DIR --stdds EXTRACTDIR [--out DIR]`: our tracks against the STDDS tracks of the day.
//! Needs OPENATCA_DATA. See docs/design/FRESH_DAY.md.
use oa_fresh_day::grade::{grade, report};
use oa_fresh_day::stdds_extract::read_tracks;
use oa_fresh_day::tracks_file::read_frames;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let (mut run, mut stdds, mut out) = (None, None, None);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--run" => run = args.next().map(PathBuf::from),
            "--stdds" => stdds = args.next().map(PathBuf::from),
            "--out" => out = args.next().map(PathBuf::from),
            _ => {
                eprintln!("grade-day: unknown option {a}");
                return ExitCode::from(2);
            }
        }
    }
    let (Some(run), Some(stdds)) = (run, stdds) else {
        eprintln!("usage: grade-day --run DIR --stdds EXTRACTDIR [--out DIR]");
        return ExitCode::from(2);
    };
    let result = (|| -> Result<(), String> {
        let frames = read_frames(&run)?;
        let mut records = read_tracks(&stdds)?;
        let mut totals = grade(&mut records, frames);
        let text = report(&mut totals);
        print!("{text}");
        if let Some(out) = out {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            std::fs::write(out.join("grade.txt"), &text).map_err(|e| e.to_string())?;
            let mut list = String::from("time_ms\taddr\ttrack\tindependent\tposition_nm\tspeed_kt\ttrack_deg\taltitude_ft\n");
            for (t, a, n, ind, d) in &totals.differences {
                list.push_str(&format!(
                    "{t}\t{}\t{}\t{}\t{:.3}\t{}\t{}\t{}\n",
                    a.map_or("-".into(), |a| format!("{a:06X}")),
                    n.map_or("-".into(), |n| n.to_string()),
                    u8::from(*ind),
                    d.position_nm,
                    d.speed_kt.map_or("-".into(), |v| format!("{v:.1}")),
                    d.track_deg.map_or("-".into(), |v| format!("{v:.1}")),
                    d.altitude_ft.map_or("-".into(), |v| v.to_string()),
                ));
            }
            std::fs::write(out.join("differences.tsv"), list).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("grade-day: {e}");
            ExitCode::from(1)
        }
    }
}
