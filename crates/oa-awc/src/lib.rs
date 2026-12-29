#![forbid(unsafe_code)]
//! oa-awc: parsers for the Aviation Weather Center data API (`aviationweather.gov/api/data`,
//! `format=json`) into struct-of-arrays tables, built on `oa-json`. The data is public domain
//! (NOAA/NWS); fields and null patterns come from the files in `raw/awc` (see its SOURCE.md).
//!
//! * [`metar`]: METAR and SPECI observations, sorted by station and time, with
//!   [`indicated_altitude_ft`] (pressure altitude to indicated altitude for a given setting).
//!   Needed by MSAW to compare ADS-B or Mode C pressure altitude with terrain below the
//!   transition level.
//! * [`units`]: unit conversions and bounds, [`error`]: typed refusals.
//!
//! The parser is a pure function of its input bytes into a table (RULESET B1). File level is
//! all or nothing ([`ParseError`]); record level refuses the bad record alone and counts it by
//! [`Reason`] (E5). Overlapping files are de-duplicated by [`finalize_metar`], which states its
//! key and gives the same result whatever the order of the files.

pub mod error;
mod json;
pub mod metar;
pub mod pool;
pub mod units;

#[cfg(test)]
mod tests;

pub use error::{count_refusal, ParseError, Reason, Refusal, RefusedCounts, REASON_COUNT};
pub use metar::{
    finalize_metar, metar_altim_hpa, metar_len, metar_raw, new_metar_table, parse_metar,
    DedupeReport, MetarStats, MetarTable, ALTIM_AGREE_TOL_DHPA, WDIR_VRB,
};
pub use units::{
    indicated_altitude_ft, pack_ident, parse_iso_ms, unpack_ident, ALTIM_MAX_HPA, ALTIM_MIN_HPA,
};

/// Bound: records in one file. The API caps a METAR response at 400 and a PIREP response at a
/// few hundred; 100 000 leaves room for a CONUS-wide TAF or SIGMET dump and still bounds memory.
pub const MAX_RECORDS_PER_FILE: usize = 100_000;
/// Bound: rows in one table (all files together), 4 Mi. A month of CONUS METARs is about 2 M.
pub const MAX_TABLE_ROWS: usize = 4 * 1024 * 1024;
/// Bound: bytes of one raw report text.
pub const MAX_RAW_BYTES: usize = 4096;
