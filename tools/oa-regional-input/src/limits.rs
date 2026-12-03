//! The three constants the input files and the surveillance code both need. They live here so the
//! input crate does not depend on the surveillance code; the surveillance module re-exports them.

pub const SECOND_NS: i64 = 1_000_000_000;
pub const MAX_FRAMES: usize = 512;
/// A 60-second gap emits at most 32 * 60 ticks plus 256 group updates, under 4096 rows (the default
/// profile; the offline profiles size their own, see `MAX_OFFLINE_DRAIN_ROWS`).
pub const MAX_FRAME_GAP_NS: i64 = 60 * SECOND_NS;

#[cfg(test)]
mod tests {
    use super::*;

    // REQ: OA-REG-030
    // Derivation: one second is 1,000,000,000 ns; the outage limit is 60 s, so 60,000,000,000 ns.
    // The frame cap is the research envelope's 512.
    #[test]
    fn the_shared_constants_have_their_exact_values() {
        assert_eq!(SECOND_NS, 1_000_000_000);
        assert_eq!(MAX_FRAME_GAP_NS, 60_000_000_000);
        assert_eq!(MAX_FRAMES, 512);
    }
}
