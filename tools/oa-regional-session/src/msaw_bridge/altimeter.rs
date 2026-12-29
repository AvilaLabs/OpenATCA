//! The altimeter settings of the session's terrain warning: the reports taken while it runs, the
//! log's record of them, and what is said of them (OA-MSAW-094 to OA-MSAW-097).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use oa_safety::net::{Area, NetReport, Reason};

use super::RegionalMsaw;
use crate::input_log::LogInput;
use crate::input_log_codec::{CodecError, Dec, Enc};
use crate::metar_watch::{
    MetarEvent, MetarWatch, TROUBLE_DIRECTORY, TROUBLE_FILE, TROUBLE_STOPPED, TROUBLE_TOO_MANY,
};
use crate::msaw_provider::qnh::decode::MAX_REPORTS;
use crate::msaw_provider::qnh::live::MetarObs;
use crate::msaw_provider::qnh::QnhStats;
use crate::runtime::RegionalRuntime;

/// The kind of the log record.
pub(crate) const RECORD_KIND: u8 = 62;
/// The bit of a standing trouble that says a file taken was not stored.
const NOT_RECORDED: u8 = 16;

/// The watched folder a session's MSAW files name, and the thread that reads it once the session
/// has begun to. A copy of the service shares the thread.
#[derive(Clone, Debug)]
// A7.2: cold struct, size guard waived; one per service.
pub(crate) struct Folder {
    pub dir: PathBuf,
    watch: Option<Arc<Mutex<MetarWatch>>>,
}

impl Folder {
    pub(crate) fn new(dir: PathBuf) -> Folder {
        Folder { dir, watch: None }
    }
}

/// One record of the input log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MetarRecord {
    /// The session takes reports from here on.
    Watched,
    /// One file, with what was read of it, so that a replay needs no directory and no store.
    File {
        size: u64,
        sha256: [u8; 32],
        /// Whether its bytes were put in the store beside the log.
        stored: bool,
        received_ms: i64,
        refused: u32,
        reports: Vec<MetarObs>,
    },
    /// Something wrong with the input began (`on`) or ended.
    Trouble { trouble: u8, on: bool },
}

pub(crate) fn encode(record: &MetarRecord, enc: &mut Enc) -> u8 {
    match record {
        MetarRecord::Watched => enc.u8(0),
        MetarRecord::File {
            size,
            sha256,
            stored,
            received_ms,
            refused,
            reports,
        } => {
            enc.u8(1);
            enc.u64(*size);
            enc.raw(sha256);
            enc.bool(*stored);
            enc.i64(*received_ms);
            enc.u32(*refused);
            enc.usize(reports.len());
            for r in reports {
                enc.u32(r.station);
                enc.i32(r.lat_e5);
                enc.i32(r.lon_e5);
                enc.u16(r.elev_m.cast_unsigned());
                enc.u16(r.temp_dc.cast_unsigned());
                enc.i64(r.obs_s);
                enc.f64(r.hpa);
                enc.bool(r.corrected);
            }
        }
        MetarRecord::Trouble { trouble, on } => {
            enc.u8(2);
            enc.u8(*trouble);
            enc.bool(*on);
        }
    }
    RECORD_KIND
}

pub(crate) fn decode(dec: &mut Dec<'_>) -> Result<LogInput, CodecError> {
    let record = match dec.u8()? {
        0 => MetarRecord::Watched,
        1 => {
            let size = dec.u64()?;
            let sha256 = dec.arr::<32>()?;
            let stored = dec.bool()?;
            let received_ms = dec.i64()?;
            let refused = dec.u32()?;
            let count = dec.len(MAX_REPORTS, "altimeter reports")?;
            let mut reports = Vec::with_capacity(count);
            for _ in 0..count {
                reports.push(MetarObs {
                    station: dec.u32()?,
                    lat_e5: dec.i32()?,
                    lon_e5: dec.i32()?,
                    elev_m: dec.u16()?.cast_signed(),
                    temp_dc: dec.u16()?.cast_signed(),
                    obs_s: dec.i64()?,
                    hpa: dec.f64()?,
                    corrected: dec.bool()?,
                });
            }
            MetarRecord::File {
                size,
                sha256,
                stored,
                received_ms,
                refused,
                reports,
            }
        }
        2 => MetarRecord::Trouble {
            trouble: dec.u8()?,
            on: dec.bool()?,
        },
        _ => return Err(CodecError::BadValue("altimeter record")),
    };
    Ok(LogInput::Metar(record))
}

/// Applies one record; the words of the log's evidence. A training session refuses the reports:
/// they are real and its traffic is not.
pub(crate) fn apply(runtime: &mut RegionalRuntime, record: &MetarRecord) -> Result<String, String> {
    crate::training::LinkGuard::new(crate::runtime::regional_session_mode(runtime))
        .admit(&crate::training::Link::Input {
            source: crate::training::InputSource::Live,
            name: "the altimeter reports of the MSAW files' METAR-DIR",
        })
        .map_err(|refused| refused.text)?;
    let service = crate::runtime::regional_msaw_mut(runtime)
        .ok_or("altimeter reports for a session without MSAW")?;
    let qnh = &mut service.qnh;
    qnh.go_live();
    Ok(match record {
        MetarRecord::Watched => "altimeter reports watched".to_owned(),
        MetarRecord::File {
            sha256,
            stored,
            received_ms,
            refused,
            reports,
            ..
        } => {
            let refused = u64::from(*refused).saturating_add(qnh.admit(reports, *received_ms));
            qnh.refuse(*received_ms, refused);
            qnh.set_trouble(NOT_RECORDED, !stored);
            format!(
                "altimeter file {} reports {} refused {refused}",
                oa_sha256::to_hex(sha256),
                reports.len(),
            )
        }
        MetarRecord::Trouble { trouble, on } => {
            qnh.set_trouble(*trouble, *on);
            format!("altimeter trouble {trouble} {}", u8::from(*on))
        }
    })
}

/// The records of what the watched folder has at the cutoff at `receipt_ns`, to be logged and
/// applied before it: none without a `METAR-DIR`. A live run never waits for the thread.
pub(crate) fn poll(
    runtime: &mut RegionalRuntime,
    receipt_ns: i64,
    log: Option<&Path>,
    wait: bool,
) -> Vec<LogInput> {
    let Some(folder) = crate::runtime::regional_msaw_mut(runtime).and_then(|s| s.folder.as_mut())
    else {
        return Vec::new();
    };
    let mut records = Vec::new();
    let watch = folder.watch.get_or_insert_with(|| {
        records.push(MetarRecord::Watched);
        let store = log.map(crate::metar_watch::store_of);
        let watch = crate::metar_watch::watch(folder.dir.clone(), store, wait);
        Arc::new(Mutex::new(watch))
    });
    let events = watch
        .lock()
        .map_or_else(|_| Vec::new(), |mut watch| watch.before_cutoff(receipt_ns));
    records.extend(events.into_iter().map(|event| match event {
        MetarEvent::File {
            size,
            sha256,
            stored,
            found,
        } => MetarRecord::File {
            size,
            sha256,
            stored,
            received_ms: receipt_ns.div_euclid(1_000_000),
            refused: found.refused,
            reports: found.reports,
        },
        MetarEvent::Trouble(trouble, on) => MetarRecord::Trouble { trouble, on },
    }));
    records.into_iter().map(LogInput::Metar).collect()
}

/// What the strip says of the reports: the first thing wrong with the input. `None` when nothing
/// is, and always in a session that takes no report.
pub(crate) fn notice(service: &RegionalMsaw) -> Option<String> {
    let trouble = service.qnh.trouble()?;
    [
        (TROUBLE_STOPPED, "METAR READER STOPPED"),
        (TROUBLE_DIRECTORY, "METAR FOLDER NOT READ"),
        (TROUBLE_FILE, "METAR FILE NOT READ"),
        (TROUBLE_TOO_MANY, "METAR FOLDER FULL"),
        (NOT_RECORDED, "METAR NOT RECORDED"),
    ]
    .into_iter()
    .find(|(bit, _)| trouble & bit != 0)
    .map(|(_, text)| text.to_owned())
}

/// The METAR records behind the datum that the parser refused or whose altimeter setting
/// disagreed with the report text.
pub(super) fn weather_doubt(stats: &QnhStats) -> u64 {
    stats.metar_refused.saturating_add(stats.altim_disagree)
}

/// The report of a cycle with the weather doubt counted in: a running net with `doubt` records
/// refused or disagreeing reads degraded, `AltimeterRefused`, with that count. A report that is
/// already degraded or unavailable is kept; it is already shown.
pub(super) fn weather_degraded(report: NetReport, doubt: u64) -> NetReport {
    if doubt > 0 && report == NetReport::Running {
        NetReport::Degraded {
            reason: Reason::AltimeterRefused,
            area: Area::Whole,
            count: u32::try_from(doubt).unwrap_or(u32::MAX),
        }
    } else {
        report
    }
}

#[cfg(test)]
#[path = "altimeter_age_tests.rs"]
mod age_tests;
#[cfg(test)]
#[path = "altimeter_tests.rs"]
mod tests;
