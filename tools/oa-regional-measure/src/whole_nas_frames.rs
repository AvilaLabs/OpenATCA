//! Saving some of the whole-NAS run's scope frames (OA-REG-097). Shell (B1, B3, B7).
//!
//! `--frames-dir DIR [--frames-every N]` writes the drawn scope frame after every Nth update as a
//! binary PPM, `frame-000000.ppm` on, with `frames.csv` naming the update, the recording's time and
//! two counts of each. The write comes after the update is measured and before the next feed's
//! clock starts, so no update time holds it; its own time is counted apart and printed in the
//! report. Nothing here is read by a frame, a hash or a decision (RULESET B6).

use crate::runtime::{
    regional_frame_spec, regional_pixels, regional_scope_rows_for_images, RegionalRuntime,
};
use crate::whole_nas_writer::RecordWriter;
use oa_display::core::list::{list_clear, list_new, DisplayList};
use oa_display::core::project::{projection_new, Projection};
use oa_display::core::raster::{frame_len, rasterize, FrameSpec};
use oa_display::core::traffic::{
    build_symbols_not_operational_for_images, caps_add, targets_clear, targets_new, traffic_caps,
    TargetSet, DEFAULT_STYLE,
};
use oa_scope_replay::rows::{targets_at, Callsigns, DEFAULT_CONVERT};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// Updates between saved frames when `--frames-every` is not given.
pub const DEFAULT_EVERY: u32 = 2;
/// The header of `frames.csv`. The open count is the conflict alerts open at that update.
pub const CSV_HEADER: &str = "frame,update,recording_time_utc,live_tracks,ca_alerts_open\n";

/// Which picture a saved frame is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FramesView {
    /// The scope as the run drew it.
    #[default]
    Operational,
    /// A second picture for posting: the lower 48 edge to edge, the update's own tracks as their
    /// symbols, and no text. Not an operational display; for images only.
    Post,
}

impl FramesView {
    /// The view a `--frames-view` value names, refusing any other.
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "operational" => Ok(Self::Operational),
            "post" => Ok(Self::Post),
            other => Err(format!(
                "regional-scale-load: --frames-view {other} is not a view; give operational or post"
            )),
        }
    }
}

/// Where frames go and how often. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FramesConfig {
    pub dir: PathBuf,
    /// Whole updates between saved frames, at least 1.
    pub every: u32,
    pub view: FramesView,
}

/// The post picture's size, pixels.
pub const POST_SIZE: (u32, u32) = (1920, 1080);
/// The post picture's centre, degrees: the middle of the lower 48.
pub const POST_CENTRE: (f64, f64) = (39.0, -97.0);
/// The post picture's range, nautical miles from the centre to the nearest edge of the picture
/// (the top and bottom edges: the picture is wider than it is high).
///
/// Derivation. The projection puts the centre at the middle of the 1920 x 1080 picture (no rows
/// are kept for a legend) and scales so that `range` nautical miles reach the nearer edges, which
/// are the top and bottom ones, 540 px away; the picture is wider than it is high. The lower 48's
/// extreme points (Cape Flattery, Cape Mendocino, San Diego, Brownsville, Key West, Cape Sable,
/// West Quoddy Head, Estcourt Station and the Northwest Angle) are projected with the product's own
/// projection about 39 N 97 W and the least distance from any of them to an edge is taken. Across
/// the picture the outline needs far less than the 1920 px (Cape Mendocino is 165 px from the left
/// edge and West Quoddy Head 150 px from the right at the range below), so the height limits it: Key
/// West, the southernmost point, is the one that comes within [`POST_MARGIN_PX`] of the bottom edge
/// first as the range shrinks. At 850 NM it is 25 px above the bottom edge and at 849 NM it is
/// within 24. The test `the_post_range_is_the_smallest_whole_range_with_the_margin` repeats this
/// and fails if the number is not the smallest whole range with the margin.
pub const POST_RANGE_NM: f64 = 850.0;
/// The margin between the lower 48 and every edge of the post picture, pixels.
pub const POST_MARGIN_PX: f64 = 24.0;
/// Radius of the ring round an aircraft in an open conflict alert, pixels.
const POST_RING_PX: i32 = 12;

impl FramesConfig {
    /// The configuration of the two options, refusing a zero step and a directory that is not
    /// there: the run does not make it, so that a mistyped path is not written to silently.
    pub fn new(dir: &Path, every: Option<u32>, view: FramesView) -> Result<Self, String> {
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
            view,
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

/// The one update's figures `frames.csv` holds, and what the post picture is drawn from.
#[derive(Clone, Copy, Debug)]
pub struct FrameRow<'a> {
    pub update: u32,
    pub receipt_ns: i64,
    /// The frame's own time, which the post picture's tracks are taken at.
    pub time_ns: i64,
    pub live_tracks: u32,
    /// The conflict alerts open at the update.
    pub ca_open: &'a [oa_ca::Alert],
}

/// The post picture: its own projection, list and pixels, drawn from the rows the scope frame was
/// built from, so the operational frame is neither read for pixels nor changed. Not an operational
/// display; for images only.
struct PostPicture {
    proj: Projection,
    spec: FrameSpec,
    list: DisplayList,
    set: TargetSet,
    buf: Vec<u8>,
    ell: oa_geo::Ellipsoid,
}

impl PostPicture {
    fn new(max_targets: usize) -> Result<Self, String> {
        let err = |e: oa_display::core::list::DisplayError| format!("post picture: {e:?}");
        let proj = post_projection()?;
        let spec = FrameSpec {
            width: POST_SIZE.0,
            height: POST_SIZE.1,
            stride: POST_SIZE.0 * 4,
        };
        let rings = oa_display::core::list::ListCaps {
            lines: 0,
            rects: 0,
            circles: max_targets,
            polylines: 0,
            poly_vertices: 0,
            texts: 0,
            text_bytes: 0,
        };
        let caps = caps_add(
            &traffic_caps(max_targets, &DEFAULT_STYLE).map_err(err)?,
            &rings,
        )
        .map_err(err)?;
        Ok(Self {
            proj,
            buf: vec![0; frame_len(&spec)],
            spec,
            list: list_new(caps).map_err(err)?,
            set: targets_new(max_targets).map_err(err)?,
            ell: oa_geo::wgs84(),
        })
    }

    /// Draws the tracks of `rows` at `row.time_ns`; the conflict alerts' aircraft are ringed.
    fn draw(&mut self, runtime: &RegionalRuntime, row: &FrameRow<'_>) -> Result<(), String> {
        let err = |e: oa_display::core::list::DisplayError| format!("post picture: {e:?}");
        targets_clear(&mut self.set);
        targets_at(
            regional_scope_rows_for_images(runtime),
            &Callsigns::default(),
            row.time_ns,
            &DEFAULT_CONVERT,
            &self.proj,
            &mut self.set,
        );
        let mut ringed: Vec<u32> = row
            .ca_open
            .iter()
            .flat_map(|alert| [alert.addr_a, alert.addr_b])
            .collect();
        ringed.sort_unstable();
        ringed.dedup();
        list_clear(&mut self.list);
        build_symbols_not_operational_for_images(
            &mut self.list,
            &self.proj,
            &self.ell,
            &self.set,
            &DEFAULT_STYLE,
            &ringed,
            POST_RING_PX,
        )
        .map_err(err)?;
        rasterize(&self.list, &self.spec, &mut self.buf).map_err(|e| format!("post picture: {e:?}"))
    }
}

/// The projection of the post picture.
fn post_projection() -> Result<Projection, String> {
    projection_new(
        (POST_CENTRE.0 * 1e7) as i32,
        (POST_CENTRE.1 * 1e7) as i32,
        POST_RANGE_NM,
        POST_SIZE.0,
        POST_SIZE.1,
        0,
    )
    .map_err(|e| format!("post picture: {e:?}"))
}

/// Writes the frames of a run. A7.2: cold struct.
pub struct FrameWriter {
    config: FramesConfig,
    written: u64,
    write_ns: u64,
    /// The time the run's record writer spent on the frame files (row w2-67).
    file_ns: Arc<AtomicU64>,
    csv: String,
    /// Made at the first saved frame of the post view.
    post: Option<PostPicture>,
}

impl FrameWriter {
    pub fn new(config: &FramesConfig) -> Self {
        Self {
            config: config.clone(),
            written: 0,
            write_ns: 0,
            file_ns: Arc::new(AtomicU64::new(0)),
            csv: CSV_HEADER.to_string(),
            post: None,
        }
    }

    /// Saves the runtime's frame when `updates_done`, the updates run so far, is a multiple of the
    /// step.
    pub fn after_update(
        &mut self,
        runtime: &RegionalRuntime,
        updates_done: u64,
        row: &FrameRow<'_>,
        writer: &mut RecordWriter,
    ) -> Result<(), String> {
        if updates_done % u64::from(self.config.every) != 0 {
            return Ok(());
        }
        let before = Instant::now();
        let saved = self.save(runtime, row, writer);
        self.write_ns = self
            .write_ns
            .saturating_add(u64::try_from(before.elapsed().as_nanos()).unwrap_or(u64::MAX));
        saved
    }

    fn save(
        &mut self,
        runtime: &RegionalRuntime,
        row: &FrameRow<'_>,
        writer: &mut RecordWriter,
    ) -> Result<(), String> {
        let time = oa_feed::record::utc_iso(row.receipt_ns.div_euclid(1_000_000_000))
            .ok_or("the recording's time is outside the years 1 to 9999")?;
        let mut ppm = Vec::new();
        match self.config.view {
            FramesView::Operational => {
                let spec = regional_frame_spec(runtime)?;
                oa_display::ppm::write_ppm(&mut ppm, &spec, regional_pixels(runtime)?)
            }
            FramesView::Post => {
                if self.post.is_none() {
                    let max = crate::scale_run::profile_for(true).surveillance.max_tracks;
                    self.post = Some(PostPicture::new(max)?);
                }
                let Some(post) = self.post.as_mut() else {
                    return Err("the post picture was not made".to_string());
                };
                post.draw(runtime, row)?;
                oa_display::ppm::write_ppm(&mut ppm, &post.spec, &post.buf)
            }
        }
        .map_err(|error| format!("frame encoding: {error}"))?;
        let name = format!("frame-{:06}.ppm", self.written);
        let (dir, spent) = (self.config.dir.clone(), Arc::clone(&self.file_ns));
        writer.send(move || {
            let before = Instant::now();
            oa_regional_session::step_io::stall_point(&dir, "frame-write");
            let written = crate::cli::write_new(&dir.join(name), &ppm);
            spent.fetch_add(
                u64::try_from(before.elapsed().as_nanos()).unwrap_or(u64::MAX),
                Ordering::Relaxed,
            );
            written
        })?;
        self.csv.push_str(&format!(
            "{},{},{},{},{}\n",
            self.written,
            row.update,
            time,
            row.live_tracks,
            row.ca_open.len()
        ));
        self.written += 1;
        Ok(())
    }

    /// Writes `frames.csv` and gives what the run saved, once the record writer is drained.
    pub fn finish(self) -> Result<FramesReport, String> {
        let before = Instant::now();
        crate::cli::write_new(&self.config.dir.join("frames.csv"), self.csv.as_bytes())?;
        let write_ns = self
            .write_ns
            .saturating_add(self.file_ns.load(Ordering::Relaxed))
            .saturating_add(u64::try_from(before.elapsed().as_nanos()).unwrap_or(u64::MAX));
        Ok(FramesReport {
            dir: self.config.dir,
            every: self.config.every,
            written: self.written,
            write_ns,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use oa_display::core::project::project;

    /// The extreme points of the lower 48's outline, degrees north and east.
    const EXTREMES: [(&str, f64, f64); 9] = [
        ("Cape Flattery", 48.38, -124.73),
        ("Cape Mendocino", 40.44, -124.41),
        ("San Diego", 32.53, -117.12),
        ("Brownsville", 25.84, -97.42),
        ("Key West", 24.52, -81.81),
        ("Cape Sable", 25.12, -81.08),
        ("West Quoddy Head", 44.81, -66.95),
        ("Estcourt Station", 47.46, -69.23),
        ("Northwest Angle", 49.38, -95.15),
    ];

    /// The least distance, pixels, from any extreme point to an edge of the picture at `range`.
    fn room_px(range: f64) -> f64 {
        let proj = projection_new(
            (POST_CENTRE.0 * 1e7) as i32,
            (POST_CENTRE.1 * 1e7) as i32,
            range,
            POST_SIZE.0,
            POST_SIZE.1,
            0,
        )
        .unwrap();
        EXTREMES
            .iter()
            .map(|&(name, lat, lon)| {
                let (x, y) = project(&proj, (lat * 1e7) as i32, (lon * 1e7) as i32)
                    .unwrap_or_else(|| panic!("{name} does not project"));
                let (x, y) = (f64::from(x) / 16.0, f64::from(y) / 16.0);
                x.min(f64::from(POST_SIZE.0) - x)
                    .min(y)
                    .min(f64::from(POST_SIZE.1) - y)
            })
            .fold(f64::INFINITY, f64::min)
    }

    // REQ: OA-REG-097
    #[test]
    fn the_post_range_is_the_smallest_whole_range_with_the_margin() {
        let smallest = (1..=3000)
            .map(f64::from)
            .find(|range| room_px(*range) >= POST_MARGIN_PX)
            .unwrap();
        assert_eq!(POST_RANGE_NM, smallest, "room {}", room_px(smallest));
        assert!(room_px(POST_RANGE_NM - 1.0) < POST_MARGIN_PX);
    }
}
