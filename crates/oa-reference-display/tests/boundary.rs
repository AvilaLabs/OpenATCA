//! The reference display draws from the decoded presentation frame, the adaptation and its own
//! state, and from nothing else the engine holds (OA-DIF-006, OA-DIF-007). The compiler holds the
//! line: this crate lists no engine crate as a dependency, so a drawing that reads the engine's
//! state does not build. These tests keep that list, and the source, from drifting back.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::fs;
use std::path::{Path, PathBuf};

/// The crates the drawing may depend on directly: the frame it reads, the display's own plain
/// scope inputs and build, and arithmetic.
const ALLOWED: [&str; 4] = [
    "oa-display-interface",
    "oa-display",
    "oa-scope-replay",
    "oa-math",
];

/// The crates and names of the engine's own state, none of which the drawing may use.
const ENGINE_NAMES: [&str; 22] = [
    "oa_ca",
    "oa_safety",
    "oa_track",
    "oa_adsb",
    "oa_airspace",
    "oa_flight",
    "oa_msaw",
    "oa_runway",
    "oa_terminal_aids",
    "oa_route_conform",
    "oa_regional",
    "oa_adapt",
    "oa_audit",
    "Surveillance",
    "ScopeRenderContext",
    "ScopeRenderOutput",
    "crate::runtime",
    "crate::alert_control",
    "crate::plan_join",
    "crate::surveillance",
    ".raw.",
    ".published",
];

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Whether `source` has `name` as a whole word (`Surveillance` is the engine's type; a stage named
/// `SurveillanceEvents` is not it).
fn names(source: &str, name: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    source.match_indices(name).any(|(at, _)| {
        let before = source[..at].chars().next_back();
        let after = source[at + name.len()..].chars().next();
        !before.is_some_and(word) && !after.is_some_and(word)
            || !name.chars().next().is_some_and(char::is_alphabetic)
            || !name.chars().all(word)
    })
}

// The direct dependencies of the drawing are the frame, the display's own crates and arithmetic:
// none of the engine's.
// REQ: OA-DIF-006, OA-DIF-007
#[test]
fn the_drawing_depends_on_no_engine_crate() {
    let manifest = fs::read_to_string(crate_dir().join("Cargo.toml")).unwrap();
    let mut section = "";
    let mut dependencies = Vec::new();
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = if line.contains("dependencies") {
                "dependencies"
            } else {
                ""
            };
            assert!(
                line == "[dependencies]" || !line.contains("dependencies"),
                "a dependency table other than [dependencies]: {line}"
            );
        } else if section == "dependencies" && !line.starts_with('#') && !line.is_empty() {
            let name = line.split(['=', ' ']).next().unwrap();
            dependencies.push(name.to_owned());
        }
    }
    dependencies.sort();
    let mut allowed: Vec<String> = ALLOWED.iter().map(|&n| n.to_owned()).collect();
    allowed.sort();
    assert_eq!(dependencies, allowed);
}

// REQ: OA-DIF-006, OA-DIF-007
#[test]
fn the_drawing_source_names_nothing_of_the_engine() {
    let mut files = Vec::new();
    sources(&crate_dir().join("src"), &mut files);
    assert!(files.len() >= 8, "the drawing's sources were not found");
    for file in files {
        let source = fs::read_to_string(&file).unwrap();
        for name in ENGINE_NAMES {
            assert!(
                !names(&source, name),
                "{} names `{name}`",
                file.file_name().unwrap().to_string_lossy()
            );
        }
    }
}

// What the base and the controls draw from is the decoded frame.
// REQ: OA-DIF-007
#[test]
fn the_base_and_the_controls_are_drawn_from_the_decoded_frame() {
    for name in ["scope.rs", "controls.rs"] {
        let source = fs::read_to_string(crate_dir().join("src").join(name)).unwrap();
        assert!(source.contains("oa_display_interface as dif"), "{name}");
        assert!(source.contains("frame: &dif::PresentationFrame"), "{name}");
    }
}
