//! The words of a position row that say how good the report is (`ACCURACY ...`) and what kind of
//! report it is (`KIND ...`). Class: shell (B3).

use crate::input::{part, InputError, PositionAccuracy};
use oa_track::source_contract::ReportKind;

/// Parses the five tokens `ACCURACY <pos mm> <vel mm/s or -> <lag ms> <LOW|OK>`.
pub(crate) fn parse_accuracy_group(group: &[&str]) -> Result<PositionAccuracy, InputError> {
    let velocity = part(group, 2)?;
    let accuracy = PositionAccuracy {
        pos_sigma_mm: part(group, 1)?
            .parse()
            .map_err(|_| InputError::InvalidInteger)?,
        vel_sigma_mmps: if velocity == "-" {
            0
        } else {
            velocity.parse().map_err(|_| InputError::InvalidInteger)?
        },
        vel_lag_ms: part(group, 3)?
            .parse()
            .map_err(|_| InputError::InvalidInteger)?,
        has_velocity: velocity != "-",
        low_quality: match part(group, 4)? {
            "LOW" => true,
            "OK" => false,
            _ => return Err(InputError::InvalidInteger),
        },
        kind: ReportKind::Direct,
    };
    if !accuracy.is_valid() {
        return Err(InputError::InvalidInteger);
    }
    Ok(accuracy)
}

/// The text of a source kind in a position row (`KIND adsr`): the kind's own name.
pub fn kind_text(kind: ReportKind) -> &'static str {
    kind.name()
}

/// Parses the name of a source kind other than direct ADS-B (`adsb` is the default and is never
/// written, so it is refused here: one row, one spelling).
pub(crate) fn parse_kind(text: &str) -> Result<ReportKind, InputError> {
    ReportKind::ALL
        .iter()
        .copied()
        .find(|k| *k != ReportKind::Direct && kind_text(*k) == text)
        .ok_or(InputError::InvalidInteger)
}
