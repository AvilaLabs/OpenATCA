//! The three constants the input files and the surveillance code both need. They live here so the
//! input crate does not depend on the surveillance code; the surveillance module re-exports them.

pub const SECOND_NS: i64 = 1_000_000_000;
pub const MAX_FRAMES: usize = 512;
/// A 60-second gap emits at most 32 * 60 ticks plus 256 group updates, under 4096 rows (the default
/// profile; the offline profiles size their own, see `MAX_OFFLINE_DRAIN_ROWS`).
pub const MAX_FRAME_GAP_NS: i64 = 60 * SECOND_NS;
