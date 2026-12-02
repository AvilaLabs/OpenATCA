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

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use crate::core::assoc::assoc_scratch_new;
    use crate::core::coarse::{coarse_new, point_grid_new};
    use crate::core::coarse_polar::polar_new;
    use core::mem::size_of;

    /// Every vector of the scratch, as `(field path, element type)`, in the order the
    /// accounting lists them.
    macro_rules! scratch_fields {
        ($m:ident) => {
            $m! {
                (plot_track, u32), (pair_of, u32), (amb, bool), (alternate_pair, u32),
                (component_size, u32), (component_path, u8), (regret, f64),
                (regret_status, u8), (regret_dist, f64), (own, f64), (other, f64),
                (parent, u32), (by_root, (u32, u32)), (comp_tracks, u32), (comp_plots, u32),
                (t_mark, bool), (p_mark, bool), (order, u32), (track_used, bool),
                (hung.cost, f64), (hung.u, f64), (hung.v, f64), (hung.minv, f64),
                (hung.p, usize), (hung.way, usize), (hung.used, bool),
                (hung.row_to_col, usize)
            }
        };
    }

    /// A scratch whose every vector holds no storage at all.
    fn empty_scratch() -> AssocScratch {
        let mut sc = assoc_scratch_new(1, 1, 1);
        macro_rules! clear {
            ($(($($f:ident).+, $t:ty)),*) => { $(sc.$($f).+ = Vec::<$t>::new();)* };
        }
        scratch_fields!(clear);
        sc
    }

    #[test]
    fn an_empty_scratch_accounts_for_no_bytes_and_no_storage() {
        let sc = empty_scratch();
        assert_eq!(assoc_scratch_storage_bytes(&sc), 0);
        assert!(assoc_scratch_buffers(&sc).iter().all(|b| b.1 == 0));
    }

    #[test]
    fn each_vector_of_the_scratch_adds_exactly_its_own_size_times_capacity() {
        let mut checked = 0;
        macro_rules! one {
            ($(($($f:ident).+, $t:ty)),*) => {$({
                // One vector at a time, with a capacity no other term can imitate.
                let mut sc = empty_scratch();
                sc.$($f).+ = Vec::<$t>::with_capacity(13 + checked);
                let want = size_of::<$t>() as u64 * sc.$($f).+.capacity() as u64;
                assert!(want >= size_of::<$t>() as u64 * 13);
                assert_eq!(assoc_scratch_storage_bytes(&sc), want, stringify!($($f).+));
                checked += 1;
            })*};
        }
        scratch_fields!(one);
        assert_eq!(checked, 27);
    }

    #[test]
    fn the_scratch_total_is_the_sum_of_every_vector_with_a_distinct_capacity() {
        let mut sc = empty_scratch();
        let mut want = 0u64;
        let mut at = 0usize;
        macro_rules! all {
            ($(($($f:ident).+, $t:ty)),*) => {$({
                at += 1;
                sc.$($f).+ = Vec::<$t>::with_capacity(at);
                want += size_of::<$t>() as u64 * sc.$($f).+.capacity() as u64;
            })*};
        }
        scratch_fields!(all);
        assert_eq!(at, 27);
        assert_eq!(assoc_scratch_storage_bytes(&sc), want);
        // The element sizes themselves, so a term cannot be wrong in both places.
        assert_eq!(
            (size_of::<u32>(), size_of::<f64>(), size_of::<usize>()),
            (4, 8, 8)
        );
        assert_eq!(
            (size_of::<bool>(), size_of::<u8>(), size_of::<(u32, u32)>()),
            (1, 1, 8)
        );
    }

    #[test]
    fn a_fresh_scratch_reports_the_sum_of_its_vectors_and_their_buffers() {
        let sc = assoc_scratch_new(5, 7, 11);
        let mut want = 0u64;
        let mut buffers = Vec::new();
        macro_rules! sum {
            ($(($($f:ident).+, $t:ty)),*) => {$({
                want += size_of::<$t>() as u64 * sc.$($f).+.capacity() as u64;
                buffers.push((sc.$($f).+.as_ptr() as usize, sc.$($f).+.capacity()));
            })*};
        }
        scratch_fields!(sum);
        assert!(want > 0);
        assert_eq!(assoc_scratch_storage_bytes(&sc), want);
        assert_eq!(assoc_scratch_buffers(&sc), buffers);
        assert_eq!(buffers.len(), 27);
    }

    #[test]
    fn the_buffer_list_names_each_vector_in_order_with_its_address_and_capacity() {
        let mut sc = empty_scratch();
        let mut at = 0usize;
        macro_rules! all {
            ($(($($f:ident).+, $t:ty)),*) => {$({
                at += 1;
                sc.$($f).+ = Vec::<$t>::with_capacity(at);
            })*};
        }
        scratch_fields!(all);
        let got = assoc_scratch_buffers(&sc);
        let mut i = 0usize;
        macro_rules! check {
            ($(($($f:ident).+, $t:ty)),*) => {$({
                assert_eq!(got[i].0, sc.$($f).+.as_ptr() as usize, stringify!($($f).+));
                assert_eq!(got[i].1, sc.$($f).+.capacity(), stringify!($($f).+));
                assert!(got[i].0 > 1 && got[i].1 > i);
                i += 1;
            })*};
        }
        scratch_fields!(check);
        assert_eq!((i, got.len()), (27, 27));
    }

    #[test]
    fn the_table_buffer_is_the_slot_vectors_address_and_capacity() {
        let m = FixedMap::<u32, u32>::new(64);
        let b = fixed_map_buffer(&m);
        assert_eq!(b, (m.slots.as_ptr() as usize, m.slots.capacity()));
        assert!(b.0 > 1 && b.1 >= 64);
        let other = FixedMap::<u32, u32>::new(128);
        assert_ne!(fixed_map_buffer(&other).0, b.0);
        assert!(fixed_map_buffer(&other).1 >= 128);
    }

    #[test]
    fn the_index_buffers_are_each_vectors_address_and_capacity() {
        let c = coarse_new(37);
        assert_eq!(
            coarse_buffer(&c),
            (c.keys.as_ptr() as usize, c.keys.capacity())
        );
        assert!(coarse_buffer(&c).0 > 1 && coarse_buffer(&c).1 >= 37);

        let g = point_grid_new(41, 100.0);
        let (keys, radix) = (point_grid_buffer(&g), point_grid_radix_buffer(&g));
        assert_eq!(keys, (g.keys.as_ptr() as usize, g.keys.capacity()));
        assert_eq!(
            radix,
            (
                g.radix_scratch.as_ptr() as usize,
                g.radix_scratch.capacity()
            )
        );
        assert!(keys.0 > 1 && keys.1 >= 41 && radix.0 > 1 && radix.1 >= 41);
        assert_ne!(keys.0, radix.0);

        let p = polar_new(43);
        let [posting, order] = polar_buffers(&p);
        assert_eq!(posting, (p.keys.as_ptr() as usize, p.keys.capacity()));
        assert_eq!(
            order,
            (p.sort_scratch.as_ptr() as usize, p.sort_scratch.capacity())
        );
        assert!(posting.0 > 1 && posting.1 >= 43 && order.0 > 1 && order.1 >= 43);
        assert_ne!(posting.0, order.0);
    }
}
