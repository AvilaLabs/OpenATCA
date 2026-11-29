//! Compatibility exports for the shared guarded file opener.
pub use oa_regional_session::msaw_bridge::guard::{
    is_refusal, open_guarded, open_guarded_with, refuse_sealed, OpenFail,
};

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
pub(crate) mod tests {
    use super::*;

    mod shared_guard {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/oa-sealed/src/test_support/sealed_guard.rs"
        ));
    }
    pub(crate) use shared_guard::guard;

    // REQ: OA-MSAW-031
    #[test]
    fn the_clip_loader_refuses_a_sealed_path_in_a_form_the_tool_maps_to_exit_2() {
        let p = std::env::temp_dir()
            .join(format!("oa-msaw-guard-clip-{}", std::process::id()))
            .join("scds")
            .join("rec-20261119")
            .join("day2")
            .join("c.oaf");
        let e = oa_bench::input::load_adsb(&p).err().unwrap();
        assert!(is_refusal(&e.to_string()), "{e}");
        assert!(e.to_string().contains("rec-20261119"));
    }
}
