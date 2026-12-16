//! Placing the targets a display was given on its own map (**core**, B1, B2): the targets of a
//! published picture are in their own latitude and longitude, and which of them fall on this
//! display's map, and where, is the display's. A pure function of the targets and the projection.

use crate::core::project::Projection;
use crate::core::traffic::{
    map_position, targets_push_at, targets_seal_screen, MapPos, Target, TargetSet,
};

/// What placing the targets found. Plain record; A7.2: cold struct (one per frame).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlaceStats {
    /// Targets placed off the map area, kept out of the set so they cannot use its capacity. Not a
    /// loss.
    pub off_map: u32,
    /// Targets put in the set (the set counts those it refused itself).
    pub added: u32,
    /// LOSS: targets whose position is not on the globe.
    pub invalid_position: u32,
    /// LOSS: targets with a valid position that does not project, not the map's edge.
    pub unprojectable: u32,
}

/// Fills `set` (which the caller has cleared) with the targets that are on the map of `proj`, in
/// the order given, with the screen place of each, and seals the set to the projection. A set that
/// fills up counts what it refuses. Allocates nothing.
pub fn targets_place(set: &mut TargetSet, proj: &Projection, targets: &[Target]) -> PlaceStats {
    let mut st = PlaceStats::default();
    for t in targets {
        let screen = match map_position(proj, t.lat_e7, t.lon_e7) {
            MapPos::On(point) => point,
            MapPos::Off => {
                st.off_map += 1;
                continue;
            }
            MapPos::Invalid => {
                st.invalid_position += 1;
                continue;
            }
            MapPos::Unprojectable => {
                st.unprojectable += 1;
                continue;
            }
        };
        if targets_push_at(set, t, screen).is_ok() {
            st.added += 1;
        }
    }
    targets_seal_screen(set, proj);
    st
}
