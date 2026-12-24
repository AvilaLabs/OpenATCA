#![forbid(unsafe_code)]
//! CORE: private adaptation command boundary; reusable models live in oa-airspace.
pub mod approval;
pub mod cli;
pub mod fleet_cli;
pub mod local_inventory;
pub mod manifest;
pub mod route_cli;
#[cfg(test)]
mod test_scratch {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/oa-sealed/src/test_support/scratch.rs"
    ));
}
