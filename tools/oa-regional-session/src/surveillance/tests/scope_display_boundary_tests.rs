//! The reference display's drawing of the scope reads the decoded presentation frame and its own
//! state, and nothing of the engine (OA-DIF-006): the module that draws is a child of the session
//! only to share the drawing code, so its source is read here and refused any name of the
//! engine's state.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

/// The names of the engine's own state and tables, none of which the display's source may use.
const ENGINE_NAMES: [&str; 14] = [
    "Surveillance",
    "oa_safety",
    "oa_track",
    "oa_adsb",
    "oa_airspace",
    "oa_ca::alert",
    "oa_ca::ca_",
    "crate::runtime",
    "crate::alert_control",
    "crate::plan_join",
    "ScopeRenderContext",
    "ScopeRenderOutput",
    ".raw.",
    ".published",
];

// REQ: OA-DIF-006
#[test]
fn the_display_source_names_nothing_of_the_engine() {
    let source = include_str!("../scope_display.rs");
    for name in ENGINE_NAMES {
        assert!(
            !source.contains(name),
            "the display's drawing names `{name}`"
        );
    }
    // What it draws from is the decoded frame.
    assert!(source.contains("oa_display_interface as dif"));
    assert!(source.contains("frame: &dif::PresentationFrame"));
}
