#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! oa-safety: the state of the safety nets and the inhibition objects (docs/M5_DESIGN.md, the
//! five rules, rules 1 and 2). Class: core (RULESET B1, B7). The code is in `oa-net-state`, a crate
//! with no dependency that a display links in place of this one; the modules are re-exported here
//! under their own names, so `oa_safety::net` is `oa_net_state::net`.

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
compile_error!(
    "this crate supports 64-bit targets and the audited wasm32-unknown-unknown target only"
);

pub use oa_net_state::{geom, inhibit, keys, net};
