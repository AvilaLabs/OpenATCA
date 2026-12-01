//! Allocation accounting for the core tables (RULESET B1, B3): shell. The bytes a `Vec` reserves
//! and the address it lives at are values the allocator chooses, so they are never read in the
//! core (B8). The core tables keep their own explicit bounds; this module reads their buffers
//! for the allocation check (C5) and for the capacity accounting of the fusion shell.

use crate::core::assoc::AssocScratch;
use crate::core::coarse::{CoarseIndex, PointGrid};
use crate::core::coarse_polar::PolarIndex;
use crate::core::fixed_map::{FixedMap, TableKey};

/// The address and slot count of the table's storage, for a test that it was never moved.
pub fn fixed_map_buffer<K: TableKey, V: Copy>(m: &FixedMap<K, V>) -> (usize, usize) {
    (m.slots.as_ptr() as usize, m.slots.capacity())
}

/// Exact heap bytes reserved by this scratch's fixed-capacity vectors. Used by capacity
/// accounting; it does not include the inline `AssocScratch` value or allocator metadata.
pub fn assoc_scratch_storage_bytes(sc: &AssocScratch) -> u64 {
    fn bytes<T>(capacity: usize) -> u128 {
        (capacity as u128) * (core::mem::size_of::<T>() as u128)
    }
    let total = bytes::<u32>(sc.plot_track.capacity())
        + bytes::<u32>(sc.pair_of.capacity())
        + bytes::<bool>(sc.amb.capacity())
        + bytes::<u32>(sc.alternate_pair.capacity())
        + bytes::<u32>(sc.component_size.capacity())
        + bytes::<u8>(sc.component_path.capacity())
        + bytes::<f64>(sc.regret.capacity())
        + bytes::<u8>(sc.regret_status.capacity())
        + bytes::<f64>(sc.regret_dist.capacity())
        + bytes::<f64>(sc.own.capacity())
        + bytes::<f64>(sc.other.capacity())
        + bytes::<u32>(sc.parent.capacity())
        + bytes::<(u32, u32)>(sc.by_root.capacity())
        + bytes::<u32>(sc.comp_tracks.capacity())
        + bytes::<u32>(sc.comp_plots.capacity())
        + bytes::<bool>(sc.t_mark.capacity())
        + bytes::<bool>(sc.p_mark.capacity())
        + bytes::<u32>(sc.order.capacity())
        + bytes::<bool>(sc.track_used.capacity())
        + bytes::<f64>(sc.hung.cost.capacity())
        + bytes::<f64>(sc.hung.u.capacity())
        + bytes::<f64>(sc.hung.v.capacity())
        + bytes::<f64>(sc.hung.minv.capacity())
        + bytes::<usize>(sc.hung.p.capacity())
        + bytes::<usize>(sc.hung.way.capacity())
        + bytes::<bool>(sc.hung.used.capacity())
        + bytes::<usize>(sc.hung.row_to_col.capacity());
    u64::try_from(total).unwrap_or(u64::MAX)
}

/// The address and capacity of every buffer the scratch owns. A test compares it before and
/// after a run: equal means nothing was reallocated (RULESET C5, checked on the buffers because
/// a counting allocator needs `unsafe`, which A0 forbids here).
pub fn assoc_scratch_buffers(sc: &AssocScratch) -> Vec<(usize, usize)> {
    fn of<T>(v: &Vec<T>) -> (usize, usize) {
        (v.as_ptr() as usize, v.capacity())
    }
    vec![
        of(&sc.plot_track),
        of(&sc.pair_of),
        of(&sc.amb),
        of(&sc.alternate_pair),
        of(&sc.component_size),
        of(&sc.component_path),
        of(&sc.regret),
        of(&sc.regret_status),
        of(&sc.regret_dist),
        of(&sc.own),
        of(&sc.other),
        of(&sc.parent),
        of(&sc.by_root),
        of(&sc.comp_tracks),
        of(&sc.comp_plots),
        of(&sc.t_mark),
        of(&sc.p_mark),
        of(&sc.order),
        of(&sc.track_used),
        of(&sc.hung.cost),
        of(&sc.hung.u),
        of(&sc.hung.v),
        of(&sc.hung.minv),
        of(&sc.hung.p),
        of(&sc.hung.way),
        of(&sc.hung.used),
        of(&sc.hung.row_to_col),
    ]
}

/// The address and capacity of the buffer, to check that nothing is reallocated.
pub fn coarse_buffer(ix: &CoarseIndex) -> (usize, usize) {
    (ix.keys.as_ptr() as usize, ix.keys.capacity())
}

/// The address and capacity of the buffer, to check that nothing is reallocated.
pub fn point_grid_buffer(g: &PointGrid) -> (usize, usize) {
    (g.keys.as_ptr() as usize, g.keys.capacity())
}

/// The address and capacity of the preallocated large-grid radix scratch.
pub fn point_grid_radix_buffer(g: &PointGrid) -> (usize, usize) {
    (
        g.radix_scratch.as_ptr() as usize,
        g.radix_scratch.capacity(),
    )
}

/// Addresses and capacities of the posting and ordering buffers, for the allocation check.
pub(crate) fn polar_buffers(ix: &PolarIndex) -> [(usize, usize); 2] {
    [
        (ix.keys.as_ptr() as usize, ix.keys.capacity()),
        (
            ix.sort_scratch.as_ptr() as usize,
            ix.sort_scratch.capacity(),
        ),
    ]
}
