#![forbid(unsafe_code)]
//! oa-ppb: reads the STARS plot/playback (`.ppb`) files of public NTSB dockets and runs the
//! radar fusion on their plots. The format is in `docs/PPB_FORMAT.md`. Shell (B1): the data
//! files stay outside the repository and are only ever read.

pub mod adsb_check_run;
pub mod calendar;
pub mod card;
pub mod header;
pub mod incident;
pub mod incident_cmd;
pub mod incident_msaw;
pub mod inspect;
pub mod plane;
pub mod primary;
pub mod rate_calibration;
pub mod reader;
pub mod row;
pub mod run;
pub mod score;
pub mod self_alert;
pub mod sites;
pub mod split_score;
pub mod tail;
pub mod truth;
