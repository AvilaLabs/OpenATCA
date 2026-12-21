#![forbid(unsafe_code)]
//! oa-sensorsim: simulated radar plots, generated from `oa-truth`
//! (docs/M3_DESIGN.md sections 1, 2 and 4). Core (pure): every function is a function of its
//! arguments, the same seed and inputs give the same bytes; the `oa-sensorsim` binary is the
//! shell (it reads a clip and writes files).
//!
//! * [`profile`]: named error profiles, each constant citing its row of docs/BENCHMARKS.md 3.1
//!   "Simulated sensor inputs". No other number is used. What the table does not give (range
//!   and azimuth bias, split geometry, the earth-radius factor) is a field of
//!   [`radar::RadarSite`] with no default.
//! * [`radar`]: the rotating-beam simulation: crossing time solved against the moving target,
//!   range and azimuth noise and bias, coverage and 4/3-earth line of sight, altitude
//!   quantisation, Mode A and Mode S identity, detection probability, false and split plots.
//! * [`plots`]: the plot table (struct-of-arrays, with scoring labels) and CAT048 output through
//!   `oa-asterix`.
//! * [`realism`]: opt-in real-radar behaviour (fades in runs, range and blind-spot detection,
//!   clustered clutter, ghosts, garbled replies, registration drift, timing jitter), a field of
//!   the profile and off in the sourced ones.
//! * [`wam`]: a wide area multilateration system over the same truth: position reports at a fixed
//!   update period with Gaussian position errors, written as CAT020 target reports with CAT019
//!   periodic status messages (an output kind of its own, written only when asked for).
//! * [`prng`]: xoshiro256** seeded by SplitMix64, with the published test vectors.
//! * [`geom`]: WGS-84 radar frame and line of sight.
//! * [`grid`]: a generated hex grid of en-route (and optionally terminal) radars over the
//!   conterminous US, with seeded registration biases and unique SAC/SIC.

pub mod clip;
pub mod error;
pub mod geom;
pub mod grid;
pub mod plots;
pub mod prng;
pub mod profile;
pub mod radar;
pub mod realism;
pub mod wam;

pub use error::SimError;
