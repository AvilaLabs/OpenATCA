#![forbid(unsafe_code)]
//! oa-wx: the weather of the scope, from one public NOAA product. Class `shell` (see Cargo.toml):
//! bytes in, plain values out, and no I/O; the caller reads the file and the clock.
//!
//! * [`mrms`]: the NOAA MRMS merged reflectivity QC composite (GRIB2, grid 3.0, PNG packing 5.41):
//!   one message in, a [`Mosaic`] out, every refusal named and every point counted.
//! * [`png`]: the PNG of that packing, bounded and checked.
//! * [`levels`]: reflectivity to the levels of JO 7110.65BB 2-6-4, the FAA's dBZ bands quoted.
//! * [`layer`]: the mosaic cut to a window and published as overlay records of the presentation
//!   frame, with its age and, past its limit, a stale notice and no cells.
//! * [`feed`]: what a session holds between frames: the last good file, the refusals, the clock
//!   that never goes back.
//! * [`notice`]: the words.
//!
//! A feed and a layer are written as bytes and read back for a session's saved state.
//!
//! Every input is bounded by the constants below and refused with a typed error when it exceeds
//! them or is inconsistent (RULESET E5, OA-GEN-003). The ASR-9/11 weather channel and ITWS are not
//! read: their feeds are not public (OA-WX-001).

mod blocks;
pub mod error;
pub mod feed;
pub mod layer;
pub mod levels;
pub mod mrms;
pub mod notice;
pub mod png;
mod state;

#[cfg(test)]
mod hole_tests;
/// Test encoder for this crate's tests and for downstream crates' (feature `testenc`).
#[cfg(any(test, feature = "testenc"))]
pub mod testenc;
#[cfg(test)]
mod tests;

pub use error::WxError;
pub use feed::WeatherFeed;
pub use layer::{
    build, cut, Cell, Config, Cut, Freshness, Layer, Window, BASE_FACTOR, DEPARTURE_NM,
    FUTURE_TOLERANCE_S, MAX_CELLS, MAX_CELLS_EN_ROUTE, MAX_CELLS_LIMIT, MAX_FACTOR,
    MAX_WINDOW_POINTS, RUN_FACTOR_MAX, RUN_MAX, STALE_LIMIT_MAX_S, STALE_LIMIT_S,
};
pub use levels::{descriptor, en_route_level, level_of, terminal_level, Mode, NO_COVERAGE_LEVEL};
pub use mrms::{
    decode, decode_gz, gunzip, Counts, Grid, Mosaic, Sample, LAST_POINT_TOLERANCE, MAX_TENTHS,
    MIN_TENTHS,
};
pub use notice::Trouble;

/// Limit: largest message accepted, 32 MiB. The CONUS composite is 2.1 MB (7000 x 3500 points,
/// 16 bits, PNG), so about 15x headroom; the whole file is held once.
pub const MAX_MESSAGE_BYTES: u64 = 32 * 1024 * 1024;
/// Limit: most grid points in one field, 32 Mi. The CONUS grid is 24.5 M; the decoded samples are
/// at most 2 bytes a point, so 64 MiB, and the inflated image 64 MiB beside them while it is
/// unfiltered (the filtered rows are unfiltered and packed in the same buffer).
pub const MAX_GRID_POINTS: u64 = 32 * 1024 * 1024;
/// Limit: most points along one side of the grid.
pub const MAX_SIDE: u32 = 16_384;
