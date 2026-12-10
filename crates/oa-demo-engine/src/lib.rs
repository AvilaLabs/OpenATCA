#![forbid(unsafe_code)]
//! Deterministic demonstration engine. Pure state transitions live in `core`; artifact I/O and
//! decoding live in `shell` (RULESET B1, B7).
// B10: 64-bit native targets and the audited wasm32-unknown-unknown target are supported.
#[cfg(not(any(
    target_pointer_width = "64",
    all(
        target_arch = "wasm32",
        target_pointer_width = "32",
        target_os = "unknown",
        target_vendor = "unknown"
    )
)))]
compile_error!("oa-demo-engine supports 64-bit targets and audited wasm32-unknown-unknown only");

pub mod core;
pub mod shell;

pub use crate::core::bar::BarPress;
pub use crate::core::drill::Drill;
pub use crate::core::flyout::{Choice, FlyoutView, Kind, Press, Section, Zone};
pub use crate::core::handoff::{Handoff, HandoffTable};
pub use crate::core::script::{Action, Event, Input, InputLog, Scenario, Session, SCENARIOS};
pub use crate::core::{
    encode_frame_packet, normalize_host_key_modifiers, DemoEngine, DemoEngineConfig,
    EngineCounters, EngineError, FlightPlan, FrameView, MapData, SectorPosition, SlotIdentity,
    DEMO_FRAME_HEIGHT, DEMO_FRAME_STRIDE, DEMO_FRAME_WIDTH, ENDS_ARR_ROUTE, ENDS_ARR_SEEN,
    ENDS_ARR_VRS, ENDS_DEP_ROUTE, ENDS_DEP_SEEN, ENDS_DEP_VRS, ENGINE_CAPACITY,
    FRAME_PACKET_FORMAT_BGRX8_LE, FRAME_PACKET_HEADER_LEN, MAX_AIRCRAFT, MAX_SCENARIO_REPORTS,
    NORMAL_SAMPLE_INTERVAL_MS, PLAN_CDR, PLAN_DIRECT, PLAN_PFR, POINTER_CANCEL, POINTER_DOWN,
    POINTER_MOVE, POINTER_UP, RECORDED_TICK_MS, SCOPE_FRAME_PX, SCOPE_FRAME_STRIDE,
    SYNTHETIC_ADDRESS_BASE,
};
pub use crate::shell::cut::{
    demo_cut_traffic, denver_map, from_demo_assets, from_demo_assets_at,
    from_demo_assets_with_look_ahead, from_demo_cut, from_demo_cut_with_look_ahead, CutInfo,
};
pub use crate::shell::from_oasd;
pub use crate::shell::sector::{parse_demo_sector, DemoSector};
pub use crate::shell::web::{self, WebDemo};
