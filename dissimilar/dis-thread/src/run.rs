//! The process: read a stream on one thread, run the engine on the other, write the record stream
//! (DIS-5, DIS-40, DIS-50, DIS-51).

use crate::ca;
use crate::engine::Engine;
use crate::oaf::{FrameReader, ReadCounts, Report};
use crate::record::{self, Extras};
use std::fs::File;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// What the command line gives.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The input file; `None` is standard input.
    pub input: Option<PathBuf>,
    /// The output file; `None` is standard output.
    pub out: Option<PathBuf>,
    /// At the end of a file, wait for more instead of ending.
    pub follow: bool,
    /// Keep reports with time from this Unix second (inclusive) ...
    pub from_s: Option<i64>,
    /// ... to this one (exclusive).
    pub to_s: Option<i64>,
    /// Stop after this many cycles (a bound for tests and drills); 0 is no bound.
    pub max_cycles: u64,
    /// Horizontal minimum of the conflict alert in metres; `None` is 5 NM.
    pub min_h_m: Option<i64>,
    /// Vertical minimum of the conflict alert in feet; `None` is 1,000 ft.
    pub min_v_ft: Option<i64>,
}

enum Msg {
    Reports(Vec<Report>, ReadCounts),
    End(ReadCounts, String),
}

fn wall_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

fn read_loop(mut input: Box<dyn Read + Send>, o: &Options, tx: &std::sync::mpsc::SyncSender<Msg>) {
    let mut reader = FrameReader::new();
    let mut buf = vec![0u8; 65_536];
    let (from, to) = (o.from_s.map(|s| s * 1000), o.to_s.map(|s| s * 1000));
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) if o.follow => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                reader.finish();
                let _ = tx.send(Msg::End(reader.counts, format!("read_error:{}", e.kind())));
                return;
            }
        };
        reader.push(buf.get(..n).unwrap_or(&[]));
        while let Some(mut reports) = reader.next_frame() {
            // Reports are in time order: past the window's end nothing more is wanted.
            if to.is_some_and(|t| reports.first().is_some_and(|r| r.time_ms >= t)) {
                reader.finish();
                let _ = tx.send(Msg::End(reader.counts, "end_of_window".to_string()));
                return;
            }
            if from.is_some() || to.is_some() {
                reports.retain(|r| {
                    from.is_none_or(|f| r.time_ms >= f) && to.is_none_or(|t| r.time_ms < t)
                });
            }
            if tx.send(Msg::Reports(reports, reader.counts)).is_err() {
                return;
            }
        }
    }
    reader.finish();
    let _ = tx.send(Msg::End(reader.counts, "end_of_input".to_string()));
}

/// Runs until the input ends. Returns the number of cycles written.
pub fn run(o: &Options) -> Result<u64, String> {
    let mut engine = match (o.min_h_m, o.min_v_ft) {
        (None, None) => Engine::new(),
        (h, v) => Engine::with_minima(
            h.map_or(ca::H_MIN_MM, |m| m.saturating_mul(1000)),
            v.map_or(ca::V_MIN_MFT, |f| f.saturating_mul(1000)),
        )
        .ok_or(
            "the minima are outside 926 m to 100 km horizontally and 200 to 100,000 ft vertically",
        )?,
    };
    let input: Box<dyn Read + Send> = match &o.input {
        Some(p) => Box::new(File::open(p).map_err(|e| format!("input {}: {e}", p.display()))?),
        None => Box::new(std::io::stdin()),
    };
    let mut out: Box<dyn Write> = match &o.out {
        Some(p) => Box::new(File::create(p).map_err(|e| format!("output {}: {e}", p.display()))?),
        None => Box::new(std::io::stdout()),
    };
    let (tx, rx) = sync_channel::<Msg>(256);
    let opts = o.clone();
    std::thread::spawn(move || read_loop(input, &opts, &tx));

    let mut put = |text: &str| -> Result<(), String> {
        out.write_all(text.as_bytes())
            .and_then(|()| out.flush())
            .map_err(|e| format!("output: {e}"))
    };
    put(&record::header())?;
    put(&record::config(engine.ca.h_min_mm, engine.ca.v_min_mft))?;
    let mut read = ReadCounts::default();
    let mut last_frame = Instant::now();
    let mut last_write = Instant::now();
    let mut last_cycle_ms = 0i64;
    let mut cycles = 0u64;
    let mut reason = "end_of_input".to_string();
    let mut batch = Vec::new();
    'outer: loop {
        let msg = rx.recv_timeout(Duration::from_millis(250));
        let ended = matches!(msg, Err(RecvTimeoutError::Disconnected) | Ok(Msg::End(..)));
        batch.clear();
        let started = Instant::now();
        match msg {
            Ok(Msg::Reports(reports, counts)) => {
                read = counts;
                last_frame = Instant::now();
                engine.feed(&reports, &mut batch);
                // Frames arriving that give no cycle (a clock fault) still get a heartbeat each second.
                if batch.is_empty() && last_write.elapsed() >= Duration::from_millis(1000) {
                    let age = i64::try_from(last_frame.elapsed().as_millis()).unwrap_or(i64::MAX);
                    put(&record::heartbeat(wall_ms(), age, last_cycle_ms))?;
                    last_write = Instant::now();
                }
            }
            Ok(Msg::End(counts, why)) => {
                read = counts;
                reason = why;
                engine.finish(&mut batch);
            }
            Err(RecvTimeoutError::Timeout) => {
                if last_write.elapsed() >= Duration::from_millis(1000) {
                    let age = i64::try_from(last_frame.elapsed().as_millis()).unwrap_or(i64::MAX);
                    put(&record::heartbeat(wall_ms(), age, last_cycle_ms))?;
                    last_write = Instant::now();
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => {
                engine.finish(&mut batch);
            }
        }
        let per = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
            / (batch.len().max(1) as u64);
        for c in &batch {
            let age = i64::try_from(last_frame.elapsed().as_millis()).unwrap_or(i64::MAX);
            let x = Extras {
                wall_ms: wall_ms(),
                input_age_ms: age,
                cycle_us: per,
                read,
            };
            put(&record::block(c, &x))?;
            last_write = Instant::now();
            last_cycle_ms = c.time_ms;
            cycles += 1;
            if o.max_cycles > 0 && cycles >= o.max_cycles {
                reason = "max_cycles".to_string();
                break 'outer;
            }
        }
        if ended {
            break;
        }
    }
    put(&record::end(last_cycle_ms, &reason))?;
    Ok(cycles)
}
