//! What the tests that draw through the display's own [`Display`] share: the display, the projection
//! it draws with, aircraft at places of the scope, and the report of a draw.
use oa_airspace::model::{empty_model, Meta};
use oa_display::core::profile::TEXT_SIZES_TODAY;
use oa_display::core::project::{projection_new, unproject, Projection};
use oa_display::core::scene::Layers;
use oa_display::core::traffic::{NO_IDENT, NO_REACQ, NO_U16};
use oa_display_interface as dif;
use oa_reference_display::display::{Display, DisplaySetup};
use oa_reference_display::report::ReportId;
use oa_reference_display::setup::{scope_top_inset_px, ScopeProfile, ScopeView};

const VIEW: ScopeView = ScopeView {
    centre_lat_e7: 410_000_000,
    centre_lon_e7: -870_000_000,
    range_nm: 60.0,
};
pub const WIDTH: u32 = 1_200;
pub const HEIGHT: u32 = 604;
/// The outcome and the reason of an alert that is on the scope.
pub const YES: (u8, u8) = (dif::OUTCOME_PRESENTED, dif::REASON_NONE);

pub fn display() -> Display {
    let model = empty_model(Meta {
        nasr_effective: 20_261_101,
        cifp_cycle: 2_611,
        artcc: "TEST".into(),
        buffer_m: 0,
        nasr_sha256: [0; 32],
        cifp_sha256: [0; 32],
    });
    Display::new(&DisplaySetup {
        snapshot: &oa_airspace::snapshot::encode(&model).unwrap(),
        view: VIEW,
        profile: ScopeProfile {
            max_tracks: 1_024,
            max_open_alerts: 128,
            render_scope: true,
            frame_width: WIDTH,
            frame_height: HEIGHT,
            map_layers: Layers {
                own_boundary: false,
                neighbour_boundaries: false,
                high_airways: false,
                low_airways: false,
                vors: false,
                airports: false,
                fixes: false,
                labels: false,
                rings: false,
            },
            ifr_airports_only: false,
            fixes_to_view_range: false,
            scope_unit: None,
            furniture: false,
            pitch_um: None,
            distance_mm: None,
            weather_cells: 0,
        },
        msaw_marker_budget: 0,
    })
    .unwrap()
}

/// The rows above the radar picture, and the projection the display draws with.
pub fn projection() -> (i32, Projection) {
    let inset = scope_top_inset_px(&TEXT_SIZES_TODAY, HEIGHT).unwrap();
    let projection = projection_new(
        VIEW.centre_lat_e7,
        VIEW.centre_lon_e7,
        VIEW.range_nm,
        WIDTH,
        HEIGHT,
        inset,
    )
    .unwrap();
    (i32::try_from(inset).unwrap(), projection)
}

/// An aircraft at a pixel of the scope, with a detail and doubts.
pub fn aircraft(key: u32, (x, y): (i32, i32), detail: u8, flags: u16) -> dif::TrackRecord {
    let (lat_e7, lon_e7) = unproject(&projection().1, x * 16, y * 16).unwrap();
    dif::TrackRecord {
        key,
        lat_e7,
        lon_e7,
        scope: Some(dif::ScopeTarget {
            // A symbol alone is an aircraft whose altitude is not known.
            alt_ft: if detail == dif::DETAIL_SYMBOL_ONLY {
                dif::SCOPE_NO_ALT
            } else {
                27_000
            },
            track_ddeg: NO_U16,
            gs_dkt: NO_U16,
            reacq_age_s: NO_REACQ,
            ident: NO_IDENT,
            detail,
            flags,
            ..dif::ScopeTarget::default()
        }),
        ..dif::TrackRecord::default()
    }
}

/// The middle of the radar picture.
pub fn middle() -> (i32, i32) {
    let (top, _) = projection();
    (600, (top + HEIGHT as i32) / 2)
}

/// The report of the last draw of `display`, which drew `frame`.
pub fn report_of(display: &Display, frame: &dif::PresentationFrame) -> dif::PresentationReport {
    let mut report = dif::PresentationReport::default();
    let id = ReportId {
        frame_digest: [7; 32],
        position: 1,
        display_seq: 1,
        visible_ns: 0,
    };
    display.report(frame, &id, &mut report);
    report
}
