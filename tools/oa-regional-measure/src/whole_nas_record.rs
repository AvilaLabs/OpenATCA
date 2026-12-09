//! What a day's replay writes for the grader (OA-REG-097, row w2-66, docs/design/FRESH_DAY.md,
//! "What the replay must also write"). Shell (B1, B3).
//!
//! * `tracks-HHHH.bin.gz`, one file per hour of updates, compressed with `oa-deflate`: for every
//!   update a block of a 16-byte header (update number u32, the frame's time in Unix ns i64,
//!   track count u32, all little-endian) and then one 28-byte record per live track: address u32,
//!   latitude and longitude (1e-7 degree) i32, altitude (feet) i32, east and north velocity
//!   (millimetres a second) i32, the track's flags u16 (`O_*` of the tracker) and two zero bytes.
//! * `alerts.tsv`, a line for every conflict-alert episode the session closed (and, at the end of
//!   the run, those still open): the two addresses, the start, the end and the peak time in Unix
//!   ns, the first and peak time to loss in seconds, the horizontal separation at the peak and
//!   the smallest predicted horizontal miss in metres, the smallest predicted vertical miss in
//!   feet and the midpoint of the pair in 1e-7 degree.
//!
//! The terrain, final-monitor and Mode C alerts are not in `alerts.tsv` yet: the day runs
//! terrain warning without terrain, and the others have no real adaptation values.

use crate::runtime::RegionalFrame;
use crate::scale_memory::{Bytes, Rows};
use oa_deflate::GzipWriter;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Updates in one hourly track file.
const HOUR: u32 = 3_600;
/// The header of `alerts.tsv`.
pub const ALERTS_HEADER: &str = "state\taddr_a\taddr_b\tstart_ns\tend_ns\tpeak_ns\tttl_first_s\tttl_peak_s\th_now_peak_m\tmin_h_miss_m\tmin_v_miss_ft\tlat_e7\tlon_e7\n";

/// The writer of the grader's files. A7.2: cold struct.
pub struct DayRecorder {
    dir: PathBuf,
    gz: Option<(GzipWriter, File, u32)>,
    alerts: File,
    block: Vec<u8>,
    /// Compressed bytes written to the track files.
    pub track_bytes: u64,
    last_open: Vec<oa_ca::Alert>,
}

impl DayRecorder {
    /// The recorder's buffers, for the memory series.
    pub fn memory_rows(&self, rows: &mut Rows) {
        rows.vec(
            "run",
            "recorder block buffer (DayRecorder.block)",
            &self.block,
        );
        rows.vec(
            "run",
            "recorder open alerts (DayRecorder.last_open)",
            &self.last_open,
        );
        let gz = self
            .gz
            .as_ref()
            .map_or(0, |(gz, _, _)| gz.reserved_bytes() as u64);
        rows.counted(
            "run",
            "recorder track compressor (GzipWriter, fixed)",
            Bytes {
                reserved: gz,
                used: gz,
            },
        );
    }
}

fn create(path: &Path) -> Result<File, String> {
    oa_sealed::refuse(path)?;
    // seal-allow: create-new run record after path refusal; write only, never reads an input
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("create {}: {e}", path.display()))
}

fn alert_line(state: &str, a: &oa_ca::Alert) -> String {
    format!(
        "{state}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
        a.addr_a,
        a.addr_b,
        a.start_ns,
        a.end_ns,
        a.peak_ns,
        a.ttl_first_s,
        a.ttl_peak_s,
        a.h_now_peak_m,
        a.min_h_miss_m,
        a.min_v_miss_ft,
        a.lat_e7,
        a.lon_e7
    )
}

impl DayRecorder {
    /// Starts the files in the existing directory `dir`.
    pub fn start(dir: &Path) -> Result<Self, String> {
        let mut alerts = create(&dir.join("alerts.tsv"))?;
        alerts
            .write_all(ALERTS_HEADER.as_bytes())
            .map_err(|e| format!("alerts.tsv: {e}"))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            gz: None,
            alerts,
            block: Vec::new(),
            track_bytes: 0,
            last_open: Vec::new(),
        })
    }

    /// Writes update `index` and the alerts it closed.
    pub fn update(&mut self, index: u32, frame: &RegionalFrame) -> Result<(), String> {
        let s = &frame.surveillance;
        let hour = index / HOUR;
        if self.gz.as_ref().is_none_or(|(_, _, h)| *h != hour) {
            self.close_hour()?;
            let file = create(&self.dir.join(format!("tracks-{hour:04}.bin.gz")))?;
            self.gz = Some((GzipWriter::new(1), file, hour));
        }
        self.block.clear();
        self.block.extend_from_slice(&index.to_le_bytes());
        self.block.extend_from_slice(&s.time_ns.to_le_bytes());
        self.block.extend_from_slice(
            &u32::try_from(s.tracks.len())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        for (i, t) in s.tracks.iter().enumerate() {
            let flags = s.flags.get(i).copied().unwrap_or(0);
            for v in [
                t.address as i32,
                t.lat_e7,
                t.lon_e7,
                t.altitude_ft,
                t.east_mmps,
                t.north_mmps,
            ] {
                self.block.extend_from_slice(&v.to_le_bytes());
            }
            self.block.extend_from_slice(&flags.to_le_bytes());
            self.block.extend_from_slice(&[0, 0]);
        }
        let Some((gz, file, _)) = self.gz.as_mut() else {
            return Err("no track file".into());
        };
        let mut written = 0u64;
        gz.write(&self.block, &mut |b| {
            written += b.len() as u64;
            file.write_all(b)
        })
        .map_err(|e| format!("track file: {e}"))?;
        // A sync flush each second, so a run that stops loses at most the second it was in.
        gz.flush(&mut |b| {
            written += b.len() as u64;
            file.write_all(b)
        })
        .map_err(|e| format!("track file: {e}"))?;
        self.track_bytes += written;
        let mut text = String::new();
        for a in &s.ca_closed {
            text.push_str(&alert_line("closed", a));
        }
        if !text.is_empty() {
            self.alerts
                .write_all(text.as_bytes())
                .map_err(|e| format!("alerts.tsv: {e}"))?;
        }
        self.last_open.clone_from(&s.ca_open);
        Ok(())
    }

    fn close_hour(&mut self) -> Result<(), String> {
        if let Some((mut gz, mut file, _)) = self.gz.take() {
            let mut written = 0u64;
            gz.finish(&mut |b| {
                written += b.len() as u64;
                file.write_all(b)
            })
            .map_err(|e| format!("track file: {e}"))?;
            self.track_bytes += written;
            file.sync_all().map_err(|e| format!("track file: {e}"))?;
        }
        Ok(())
    }

    /// Ends the files: the open hour is closed and the alerts still open are written.
    pub fn finish(mut self) -> Result<u64, String> {
        self.close_hour()?;
        let mut text = String::new();
        for a in &self.last_open {
            text.push_str(&alert_line("open", a));
        }
        self.alerts
            .write_all(text.as_bytes())
            .map_err(|e| format!("alerts.tsv: {e}"))?;
        self.alerts
            .sync_all()
            .map_err(|e| format!("alerts.tsv: {e}"))?;
        Ok(self.track_bytes)
    }
}
