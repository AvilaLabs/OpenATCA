//! The core (RULESET B1, B2): pure functions of plain data. Nothing under this module reads a
//! file, a clock, the environment or a thread, and a frame allocates nothing after the tables are
//! built (C1). Every module states its class in its own header; the modules are re-exported at
//! the crate root, so `oa_display::traffic` is `oa_display::core::traffic`.

pub mod alert_list;
pub mod alert_markers;
pub mod block_places;
pub mod coast_list;
pub mod console;
pub mod crda_ghosts;
pub mod ctl_tools;
pub mod entry_line;
pub mod eram;
pub mod fit;
pub mod flyout;
pub mod font;
pub mod interaction;
pub mod list;
pub mod ownership;
pub mod palette;
pub mod place;
pub mod profile;
pub mod project;
pub mod raster;
pub mod raster_cache;
pub mod raster_inc;
pub mod safety;
pub mod scene;
pub mod status_area;
pub mod status_strip;
pub mod sua_outline;
pub mod text;
pub mod toolbar;
pub mod traffic;
pub mod wake_cue;
pub mod weather;
#[cfg(feature = "workstation-demo")]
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

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
mod checkpoint_tests {
    use super::checkpoint_vec;

    // Mutation: return None/empty or change the source-length `>` capacity comparison.
    #[test]
    fn checkpoint_vec_copies_exact_and_spare_capacity_and_refuses_short_capacity() {
        let source = [19_u32, 23];
        let exact = checkpoint_vec(&source, source.len()).expect("exact capacity is valid");
        let spare_capacity = source.len() + 1;
        let spare = checkpoint_vec(&source, spare_capacity).expect("spare capacity is valid");

        assert_eq!(exact.as_slice(), source.as_slice());
        assert_eq!(spare.as_slice(), source.as_slice());
        assert!(exact.capacity() >= source.len());
        assert!(spare.capacity() >= spare_capacity);
        assert!(checkpoint_vec(&source, source.len() - 1).is_none());
    }
}
