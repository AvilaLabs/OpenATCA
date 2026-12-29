//! The overlays of a frame that are read from the runtime and not from the surveillance picture.
//!
//! Class: shell. A child of the presentation module.

use super::{Presentation, RegionalRuntime};
use oa_display_interface as dif;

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
    for (number, name) in (1..).zip(plan.positions()) {
        overlays.push(record(dif::OVERLAY_POSITION, number, *name, [0; 8]));
    }
    for (number, name) in (1..).zip(plan.sector_names()) {
        let holder = plan.holder_of(name).unwrap_or_default();
        overlays.push(record(dif::OVERLAY_SECTOR, number, *name, holder));
    }
}
