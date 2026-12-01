//! Pure, bounded constants and the fixed-width synthetic report row the demo engine consumes.

/// The first scenario's planned synthetic aircraft count.
pub const NORMAL_ORD_AIRCRAFT: u16 = 60;
/// Planned normal-push scenario duration, in virtual milliseconds.
pub const NORMAL_ORD_DURATION_MS: u64 = 45 * 60 * 1_000;
/// Fixed seed for the baseline normal-push source scenario (`ORD-NPV1` in ASCII bytes).
pub const NORMAL_ORD_SEED: u64 = 0x4F52_442D_4E50_5631;
/// Maximum accepted scenario duration (DEMO_SPEC: 20–60 minutes).
pub const MAX_DURATION_MS: u64 = 60 * 60 * 1_000;

/// Scenario-owned fixed-width synthetic sample. Time is signed virtual milliseconds from T0;
/// negative times represent route entry before the scenario window. It carries no address,
/// callsign, ADS-B quality claim, receiver metadata, or real-world identity.
/// A hot 32-byte record (A7.2 size guard satisfied): fixed-width fields and zero reserved flags.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntheticReport {
    pub virtual_time_ms: i64,
    pub aircraft_index: u16,
    /// Bit 0 marks a new route leg. Every other bit is reserved and must remain zero.
    /// Bit0 starts a route; bit1 explicitly completes this arrival at the final endpoint.
    pub flags: u16,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub altitude_ft: i32,
    pub ground_speed_dkt: u16,
    pub track_ddeg: u16,
    pub vertical_rate_fpm: i32,
}

const _: () = assert!(::core::mem::size_of::<SyntheticReport>() == 32);
