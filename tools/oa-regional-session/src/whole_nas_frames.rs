//! Saving some of the whole-NAS run's scope frames (OA-REG-097). Shell (B1, B3, B7).
//!
//! `--frames-dir DIR [--frames-every N]` writes the drawn scope frame after every Nth update as a
//! binary PPM, `frame-000000.ppm` on, with `frames.csv` naming the update, the recording's time and
//! two counts of each. The write comes after the update is measured and before the next feed's
//! clock starts, so no update time holds it; its own time is counted apart and printed in the
//! report. Nothing here is read by a frame, a hash or a decision (RULESET B6).

use crate::runtime::{regional_frame_spec, regional_pixels, RegionalRuntime};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Updates between saved frames when `--frames-every` is not given.
pub const DEFAULT_EVERY: u32 = 2;
/// The header of `frames.csv`. The open count is the conflict alerts open at that update.
pub const CSV_HEADER: &str = "frame,update,recording_time_utc,live_tracks,ca_alerts_open\n";

/// Where frames go and how often. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FramesConfig {
    pub dir: PathBuf,
    /// Whole updates between saved frames, at least 1.
    pub every: u32,
}

impl FramesConfig {
    /// The configuration of the two options, refusing a zero step and a directory that is not
    /// there: the run does not make it, so that a mistyped path is not written to silently.
    pub fn new(dir: &Path, every: Option<u32>) -> Result<Self, String> {
        let every = every.unwrap_or(DEFAULT_EVERY);
        if every == 0 {
            return Err(
                "regional-scale-load: --frames-every 0 saves no frame; give 1 or more".to_string(),
            );
        }
        if !dir.is_dir() {
            return Err(format!(
                "regional-scale-load: --frames-dir {} is not a directory; create it first (mkdir -p {})",
                dir.display(),
                dir.display()
            ));
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            every,
        })
    }
}

/// What a run saved. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FramesReport {
    pub dir: PathBuf,
    pub every: u32,
    pub written: u64,
    /// Nanoseconds spent making and writing the frames and their rows, outside every update time.
    pub write_ns: u64,
}

/// The one update's figures `frames.csv` holds.
#[derive(Clone, Copy, Debug)]
pub struct FrameRow {
    pub update: u32,
    pub receipt_ns: i64,
    pub live_tracks: u32,
    pub ca_alerts_open: usize,
}

/// Writes the frames of a run. A7.2: cold struct.
pub struct FrameWriter {
    config: FramesConfig,
    written: u64,
    write_ns: u64,
    csv: String,
}

impl FrameWriter {
    pub fn new(config: &FramesConfig) -> Self {
        Self {
            config: config.clone(),
            written: 0,
            write_ns: 0,
            csv: CSV_HEADER.to_string(),
        }
    }

    /// Saves the runtime's frame when `updates_done`, the updates run so far, is a multiple of the
    /// step.
    pub fn after_update(
        &mut self,
        runtime: &RegionalRuntime,
        updates_done: u64,
        row: &FrameRow,
    ) -> Result<(), String> {
        if updates_done % u64::from(self.config.every) != 0 {
            return Ok(());
        }
        let before = Instant::now();
        let saved = self.save(runtime, row);
        self.write_ns = self
            .write_ns
            .saturating_add(u64::try_from(before.elapsed().as_nanos()).unwrap_or(u64::MAX));
        saved
    }

    fn save(&mut self, runtime: &RegionalRuntime, row: &FrameRow) -> Result<(), String> {
        let time = oa_feed::record::utc_iso(row.receipt_ns.div_euclid(1_000_000_000))
            .ok_or("the recording's time is outside the years 1 to 9999")?;
        let spec = regional_frame_spec(runtime)?;
        let mut ppm = Vec::new();
        oa_display::ppm::write_ppm(&mut ppm, &spec, regional_pixels(runtime)?)
            .map_err(|error| format!("frame encoding: {error}"))?;
        let name = format!("frame-{:06}.ppm", self.written);
        crate::cli::write_new(&self.config.dir.join(name), &ppm)?;
        self.csv.push_str(&format!(
            "{},{},{},{},{}\n",
            self.written, row.update, time, row.live_tracks, row.ca_alerts_open
        ));
        self.written += 1;
        Ok(())
    }

    /// Writes `frames.csv` and gives what the run saved.
    pub fn finish(self) -> Result<FramesReport, String> {
        let before = Instant::now();
        crate::cli::write_new(&self.config.dir.join("frames.csv"), self.csv.as_bytes())?;
        let write_ns = self
            .write_ns
            .saturating_add(u64::try_from(before.elapsed().as_nanos()).unwrap_or(u64::MAX));
        Ok(FramesReport {
            dir: self.config.dir,
            every: self.config.every,
            written: self.written,
            write_ns,
        })
    }
}
