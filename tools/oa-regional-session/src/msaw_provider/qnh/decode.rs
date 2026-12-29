//! The altimeter settings of one file of reports: IWXXM (one METAR or SPECI) or the JSON the start
//! files are in.

use oa_awc::{
    finalize_metar, metar_altim_hpa, metar_len, metar_raw, new_metar_table, pack_ident,
    parse_metar, MetarStats, ALTIM_MAX_HPA, ALTIM_MIN_HPA,
};
use oa_iwxxm::{NilValue, NilValueObservation, PermissibleUsage, QuantityUnit, ReportKind};

use super::live::{MetarObs, NO_POSITION};
use super::NONE_I16;

/// The longest JSON file read; an IWXXM one is held to the decoder's own limit.
pub const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
/// The most reports one file gives.
pub const MAX_REPORTS: usize = 16_384;
/// How far past the cutoff a report may be dated, for a station's clock.
const FUTURE_S: i64 = 300;

/// What a file gave.
#[derive(Clone, Debug, Default, PartialEq)]
// A7.2: cold struct, size guard waived; one per file.
pub struct FileReports {
    pub reports: Vec<MetarObs>,
    /// Reports refused, a file that is not read at all counting as one.
    pub refused: u32,
    /// Whether the file parsed: one that did not may still be being written.
    pub parsed: bool,
}

/// Reads the file at the cutoff at `now_s`.
pub fn reports(bytes: &[u8], now_s: i64) -> FileReports {
    let iwxxm = bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'<');
    let mut found = if iwxxm {
        iwxxm_report(bytes)
    } else {
        json_reports(bytes)
    };
    let before = found.reports.len();
    found
        .reports
        .retain(|r| r.obs_s <= now_s.saturating_add(FUTURE_S));
    found.reports.truncate(MAX_REPORTS);
    let dropped = u32::try_from(before - found.reports.len()).unwrap_or(u32::MAX);
    found.refused = found.refused.saturating_add(dropped);
    found
}

fn refused(parsed: bool) -> FileReports {
    FileReports {
        reports: Vec::new(),
        refused: 1,
        parsed,
    }
}

/// The value of a nillable measure in `unit`; `Err` when it is in another.
fn measure(value: &Option<NilValue>, unit: QuantityUnit) -> Result<Option<f64>, ()> {
    match value {
        Some(NilValue::Measure { measure, .. }) if measure.unit == unit => {
            let scale = 10u64.checked_pow(u32::from(measure.scale)).ok_or(())?;
            Ok(Some(measure.mantissa as f64 / scale as f64))
        }
        Some(NilValue::Measure { .. }) => Err(()),
        _ => Ok(None),
    }
}

/// A report with no observation or no setting gives nothing and is not refused.
fn iwxxm_report(bytes: &[u8]) -> FileReports {
    let Ok(decoded) = oa_iwxxm::decode_report(bytes) else {
        return refused(false);
    };
    let report = decoded.report;
    let (Some(station), Some(obs_ms)) =
        (pack_ident(&report.station, 3), report.observation_time_ms)
    else {
        return refused(true);
    };
    if report.kind == ReportKind::Taf || report.permissible_usage != PermissibleUsage::Operational {
        return refused(true);
    }
    let empty = FileReports {
        parsed: true,
        ..FileReports::default()
    };
    let NilValueObservation::Observed(observed) = report.observation else {
        return empty;
    };
    let hpa = measure(&observed.qnh, QuantityUnit::Hectopascal);
    let temp = measure(&observed.air_temperature, QuantityUnit::Celsius);
    let (Ok(hpa), Ok(temp)) = (hpa, temp) else {
        return refused(true);
    };
    let Some(hpa) = hpa else {
        return empty;
    };
    // The bounds the JSON form is held to.
    if !(ALTIM_MIN_HPA..=ALTIM_MAX_HPA).contains(&hpa) {
        return refused(true);
    }
    let at = oa_iwxxm::aerodrome_position(bytes);
    let e5 = |v: f64| (v * 1e5).round() as i32;
    let report = MetarObs {
        station,
        lat_e5: at.map_or(NO_POSITION, |p| e5(p.lat_deg)),
        lon_e5: at.map_or(NO_POSITION, |p| e5(p.lon_deg)),
        elev_m: at
            .and_then(|p| p.elevation_m)
            .map_or(NONE_I16, |m| m.round() as i16),
        temp_dc: temp.map_or(NONE_I16, |t| (t * 10.0).round() as i16),
        obs_s: obs_ms.div_euclid(1000),
        hpa,
        corrected: report.status == oa_iwxxm::ReportStatus::Correction,
    };
    FileReports {
        reports: vec![report],
        ..empty
    }
}

fn json_reports(bytes: &[u8]) -> FileReports {
    let mut table = new_metar_table();
    let mut stats = MetarStats::default();
    if parse_metar(bytes, &mut table, &mut stats).is_err() {
        return refused(false);
    }
    finalize_metar(&mut table);
    let refused = stats
        .refused
        .iter()
        .fold(stats.altim_disagree, |sum, &n| sum.saturating_add(n));
    let reports = (0..metar_len(&table))
        .filter_map(|i| {
            Some(MetarObs {
                station: *table.station.get(i)?,
                lat_e5: *table.lat_e5.get(i)?,
                lon_e5: *table.lon_e5.get(i)?,
                elev_m: table.elev_m.get(i).copied().unwrap_or(NONE_I16),
                temp_dc: table.temp_dc.get(i).copied().unwrap_or(NONE_I16),
                obs_s: *table.obs_s.get(i)?,
                hpa: metar_altim_hpa(&table, i)?,
                corrected: metar_raw(&table, i)
                    .split_ascii_whitespace()
                    .take_while(|&word| word != "RMK")
                    .any(|word| word == "COR"),
            })
        })
        .collect();
    FileReports {
        reports,
        refused,
        parsed: true,
    }
}
