//! The overlays of a frame that are read from the runtime and not from the surveillance picture.
//!
//! Class: shell. A child of the presentation module.

use super::{push_status, Presentation, RegionalRuntime};
use crate::sectors::{name_text, SectorSession, Source};
use oa_display_interface as dif;

/// What the text of the legacy sectors begins with, and the most bytes of names after it before
/// they are counted instead.
const ON_LEGACY: &str = "ON LEGACY - DO NOT WORK: ";
const NAMES_MAX: usize = 70;

/// The statuses that lead the frame: the word of a training session, then the sectors of this
/// scope that are on the legacy system.
pub(super) fn first_statuses(p: &mut Presentation, rt: &RegionalRuntime) {
    training_status(p, rt);
    let Some(plan) = rt.sectors.as_deref() else {
        return;
    };
    let held = crate::surveillance::surveillance_scope_sectors(&rt.surveillance);
    if let Some(text) = legacy_text(plan, held) {
        push_status(p, dif::STATUS_SOURCE, 0, dif::FLAG_REQUIRED, &text);
    }
}

/// The text that names the sectors of `held`, or of the config when the scope holds no known
/// ones, that are on legacy; `None` when none is.
fn legacy_text(plan: &SectorSession, held: Option<&[[u8; 8]]>) -> Option<String> {
    let names: Vec<String> = plan
        .sector_names()
        .iter()
        .filter(|name| held.is_none_or(|held| held.contains(name)))
        .filter(|name| plan.source(name) == Some(Source::Legacy))
        .map(name_text)
        .collect();
    let all = names.join(" ");
    match names.len() {
        0 => None,
        count if all.len() > NAMES_MAX => Some(format!("{ON_LEGACY}{count} SECTORS")),
        _ => Some(format!("{ON_LEGACY}{all}")),
    }
}

/// The word TRAINING as a status of kind 26 in every frame of a training session (OA-REG-126,
/// OA-TRN-004). A live session writes nothing, so its frames are the bytes they always were.
fn training_status(p: &mut Presentation, rt: &RegionalRuntime) {
    if rt.session.mode().is_training() {
        push_status(
            p,
            dif::STATUS_TRAINING,
            0,
            dif::FLAG_REQUIRED,
            crate::training::TRAINING_TEXT,
        );
    }
}

/// The config's lists (OA-DIF-066), and the final monitor's markers and state when one is configured.
pub(super) fn overlays(p: &mut Presentation, rt: &RegionalRuntime) {
    if !rt.profile.surveillance.render_scope {
        return;
    }
    sector_list(rt, &mut p.frame.overlays);
    crate::meter::overlays(
        &rt.meter,
        p.frame.header.engine_time_ns,
        &mut p.frame.overlays,
    );
    if !rt.final_monitor.is_configured() {
        return;
    }
    let display = &rt.final_monitor_display;
    let not_monitored = display.not_monitored();
    p.frame.overlays.push(dif::Overlay {
        kind: dif::OVERLAY_FINAL_STATE,
        state: u8::from(matches!(
            display.status,
            crate::final_monitor::FinalMonitorStatus::Degraded(_)
        )),
        a: i32::from(not_monitored.stale),
        b: i32::from(not_monitored.uncertain),
        c: i32::from(not_monitored.capacity),
        first_point: u32::try_from(p.frame.overlay_points.len()).unwrap_or(u32::MAX),
        ..dif::Overlay::default()
    });
    for marker in display.markers().unwrap_or_default() {
        p.frame.overlays.push(dif::Overlay {
            kind: dif::OVERLAY_FINAL_MARKER,
            state: marker.severity,
            a: marker.lat_e7,
            b: marker.lon_e7,
            e: marker.address,
            first_point: u32::try_from(p.frame.overlay_points.len()).unwrap_or(u32::MAX),
            ..dif::Overlay::default()
        });
    }
}

/// The positions of the sector config and its sectors, each with the position that holds it now.
/// Nothing without a config.
fn sector_list(rt: &RegionalRuntime, overlays: &mut Vec<dif::Overlay>) {
    let Some(plan) = rt.sectors.as_deref() else {
        return;
    };
    let record = |kind, number, id, other| dif::Overlay {
        kind,
        a: number,
        id,
        other,
        ..dif::Overlay::default()
    };
    if plan.switches_over() {
        overlays.push(record(dif::OVERLAY_SWITCHOVER, 0, [0; 8], [0; 8]));
    }
    for (number, name) in (1..).zip(plan.positions()) {
        overlays.push(record(dif::OVERLAY_POSITION, number, *name, [0; 8]));
    }
    for (number, name) in (1..).zip(plan.sector_names()) {
        let holder = plan.holder_of(name).unwrap_or_default();
        let state = match plan.source(name) {
            Some(Source::Legacy) => dif::SOURCE_LEGACY,
            Some(Source::OpenAtca) => dif::SOURCE_OPENATCA,
            None => 0,
        };
        overlays.push(dif::Overlay {
            state,
            ..record(dif::OVERLAY_SECTOR, number, *name, holder)
        });
    }
}
