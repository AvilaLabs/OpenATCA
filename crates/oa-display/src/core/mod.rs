//! The core (RULESET B1, B2): pure functions of plain data. Nothing under this module reads a
//! file, a clock, the environment or a thread, and a frame allocates nothing after the tables are
//! built (C1). Every module states its class in its own header; the modules are re-exported at
//! the crate root, so `oa_display::traffic` is `oa_display::core::traffic`.

pub mod alert_markers;
pub mod font;
pub mod interaction;
pub mod list;
pub mod metering;
pub mod ownership;
pub mod palette;
pub mod project;
pub mod raster;
pub mod safety;
pub mod scene;
pub mod status_strip;
pub mod text;
pub mod traffic;
pub mod workstation;

// Checkpoint allocation belongs to the offline caller; no live update invokes this helper.
fn checkpoint_vec<T: Clone>(source: &[T], capacity: usize) -> Option<Vec<T>> {
    if source.len() > capacity {
        return None;
    }
    let mut copy = Vec::new();
    copy.try_reserve_exact(capacity).ok()?;
    copy.extend_from_slice(source);
    Some(copy)
}
