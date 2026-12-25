//! What the runtime keeps of controller entries, as bytes (OA-REG-152): who is signed in, the
//! entries that wait for their records, the operator's selection and queue, the counts of records
//! lost, and the rows an entry is checked against. Every type is taken apart with no `..`.

use oa_display::interaction::{interaction_decode, interaction_encode, TargetView};
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_relief::signin::{signin_decode, signin_encode};

use crate::entry_pending::{pending_decode, pending_encode};
use crate::input_log_codec::{decode_identity, decode_stamp, encode_identity, encode_stamp};
use crate::runtime::{
    AutomationDegradation, EffectiveAutomationMode, RegionalAutomationMode,
    RegionalAutomationStatus, RegionalRuntime,
};
use crate::state_column::{column_decode, column_encode, option_decode, option_encode};
use crate::surveillance::ObservedTrack;

const MODES: [RegionalAutomationMode; 3] = [
    RegionalAutomationMode::FlightDataOnly,
    RegionalAutomationMode::Surveillance,
    RegionalAutomationMode::Fusion,
];

const EFFECTIVE: [EffectiveAutomationMode; 2] = [
    EffectiveAutomationMode::FlightDataOnly,
    EffectiveAutomationMode::Surveillance,
];

const DEGRADATIONS: [AutomationDegradation; 5] = [
    AutomationDegradation::None,
    AutomationDegradation::OperatorSelectedFlightDataOnly,
    AutomationDegradation::SurveillanceUnavailable,
    AutomationDegradation::SurveillanceAndFlightDataUnavailable,
    AutomationDegradation::FusionUnavailable,
];

fn tag_decode<T: Copy, const N: usize>(
    dec: &mut Dec<'_>,
    all: [T; N],
    what: &'static str,
) -> Result<T, CodecError> {
    let tag = dec.u8()?;
    all.get(usize::from(tag))
        .copied()
        .ok_or(CodecError::UnknownTag(what, tag))
}

fn view_encode(enc: &mut Enc, view: TargetView) {
    let TargetView {
        address,
        generation,
        identity_claims,
        identity_present,
        reserved,
        identity,
    } = view;
    enc.u32(address);
    enc.u32(generation);
    enc.u16(identity_claims);
    enc.u8(identity_present);
    enc.u8(reserved);
    encode_identity(enc, &identity);
}

fn view_decode(dec: &mut Dec<'_>) -> Result<TargetView, CodecError> {
    Ok(TargetView {
        address: dec.u32()?,
        generation: dec.u32()?,
        identity_claims: dec.u16()?,
        identity_present: dec.u8()?,
        reserved: dec.u8()?,
        identity: decode_identity(dec)?,
    })
}

fn observed_encode(enc: &mut Enc, track: ObservedTrack) {
    let ObservedTrack {
        state_ns,
        newest_source_ns,
        address,
        lat_e7,
        lon_e7,
        altitude_ft,
        vertical_rate_fpm,
        east_mmps,
        north_mmps,
        r95_mm,
    } = track;
    enc.i64(state_ns);
    enc.i64(newest_source_ns);
    enc.u32(address);
    enc.i32(lat_e7);
    enc.i32(lon_e7);
    enc.i32(altitude_ft);
    enc.i32(vertical_rate_fpm);
    enc.i32(east_mmps);
    enc.i32(north_mmps);
    enc.u32(r95_mm);
}

fn observed_decode(dec: &mut Dec<'_>) -> Result<ObservedTrack, CodecError> {
    Ok(ObservedTrack {
        state_ns: dec.i64()?,
        newest_source_ns: dec.i64()?,
        address: dec.u32()?,
        lat_e7: dec.i32()?,
        lon_e7: dec.i32()?,
        altitude_ft: dec.i32()?,
        vertical_rate_fpm: dec.i32()?,
        east_mmps: dec.i32()?,
        north_mmps: dec.i32()?,
        r95_mm: dec.u32()?,
    })
}

fn automation_encode(enc: &mut Enc, status: RegionalAutomationStatus) {
    let RegionalAutomationStatus {
        selected,
        effective,
        degradation,
        fusion_off,
    } = status;
    enc.u8(selected as u8);
    enc.u8(effective as u8);
    enc.u8(degradation as u8);
    enc.bool(fusion_off);
}

fn automation_decode(dec: &mut Dec<'_>) -> Result<RegionalAutomationStatus, CodecError> {
    Ok(RegionalAutomationStatus {
        selected: tag_decode(dec, MODES, "automation mode")?,
        effective: tag_decode(dec, EFFECTIVE, "effective mode")?,
        degradation: tag_decode(dec, DEGRADATIONS, "degradation")?,
        fusion_off: dec.bool()?,
    })
}

/// The bytes of the waiting entries, made before anything is appended because the table may hold
/// an entry that is not written; `Err` names it.
pub(super) fn waiting_encode(runtime: &RegionalRuntime) -> Result<Option<Enc>, &'static str> {
    let Some(pending) = runtime.pending_entries.as_ref() else {
        return Ok(None);
    };
    let mut enc = Enc::new();
    pending_encode(pending, &mut enc)?;
    Ok(Some(enc))
}

/// Appends what `runtime` keeps of entries, `waiting` being what [`waiting_encode`] made.
pub(super) fn entry_state_encode(runtime: &RegionalRuntime, waiting: Option<Enc>, enc: &mut Enc) {
    option_encode(enc, runtime.signin.as_deref(), |e, session| {
        signin_encode(session, e);
    });
    option_encode(enc, waiting, |e, waiting| e.raw(&waiting.bytes));
    // A sign-in and a view command change the profile the run started with.
    let surveillance = &runtime.profile.surveillance;
    option_encode(enc, surveillance.brightness_pct, Enc::u8);
    option_encode(enc, surveillance.pitch_um, Enc::u16);
    option_encode(enc, surveillance.distance_mm, Enc::u16);
    interaction_encode(&runtime.interaction, enc);
    column_encode(enc, &runtime.views, view_encode);
    column_encode(enc, &runtime.observed, observed_encode);
    enc.u64(runtime.entries_unrecorded);
    enc.u64(runtime.entries_acknowledged);
    enc.u8(runtime.selected_mode as u8);
    automation_encode(enc, runtime.last_automation);
    encode_stamp(enc, runtime.entry_stamp);
}

/// Reads into `runtime` what [`entry_state_encode`] wrote. The runtime is given the controller
/// registry, and defers its entries, as the writer's did.
pub(super) fn entry_state_decode(
    runtime: &mut RegionalRuntime,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    refuse_unless(dec.bool()? == runtime.signin.is_some(), "signin")?;
    if let Some(session) = runtime.signin.as_deref_mut() {
        signin_decode(session, dec)?;
    }
    refuse_unless(
        dec.bool()? == runtime.pending_entries.is_some(),
        "pending_entries",
    )?;
    if let Some(pending) = runtime.pending_entries.as_mut() {
        pending_decode(pending, dec)?;
    }
    let surveillance = &mut runtime.profile.surveillance;
    surveillance.brightness_pct = option_decode(dec, Dec::u8)?;
    surveillance.pitch_um = option_decode(dec, Dec::u16)?;
    surveillance.distance_mm = option_decode(dec, Dec::u16)?;
    interaction_decode(&mut runtime.interaction, dec)?;
    let tracks = runtime.profile.surveillance.max_tracks;
    let rows = 0..=tracks.max(runtime.profile.max_flights);
    column_decode(dec, &mut runtime.views, rows, "views", view_decode)?;
    let rows = 0..=tracks;
    column_decode(
        dec,
        &mut runtime.observed,
        rows,
        "observed",
        observed_decode,
    )?;
    runtime.entries_unrecorded = dec.u64()?;
    runtime.entries_acknowledged = dec.u64()?;
    runtime.selected_mode = tag_decode(dec, MODES, "automation mode")?;
    runtime.last_automation = automation_decode(dec)?;
    runtime.entry_stamp = decode_stamp(dec)?;
    Ok(())
}

#[cfg(test)]
#[path = "entry_state_tests.rs"]
pub(in crate::runtime::state_part) mod tests;
