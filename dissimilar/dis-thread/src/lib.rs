//! The simple thread of OpenATCA: a deliberately plain tracker and conflict alert, written apart
//! from `oa-track` and `oa-ca` (see `README.md` and `SPEC.md`). std only, no dependencies.
#![forbid(unsafe_code)]

pub mod ca;
pub mod engine;
pub mod fixed;
pub mod oaf;
pub mod record;
pub mod run;
pub mod track;
pub mod vectors;
