//! The reference display draws from the decoded presentation frame, the adaptation and its own
//! state, and from nothing else the engine holds (OA-DIF-006, OA-DIF-007). The compiler holds the
//! line: this crate lists no engine crate as a dependency, so a drawing that reads the engine's
//! state does not build. These tests keep that list, and the source, from drifting back.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::fs;
use std::path::{Path, PathBuf};

/// The crates the drawing may depend on directly: the frame it reads, the display's own plain
/// scope inputs and build, and arithmetic.
const ALLOWED: [&str; 5] = [
    "oa-display-interface",
    "oa-display",
    "oa-scope-core",
    "oa-airspace",
    "oa-math",
];

/// The crates and names of the engine's own state, none of which the drawing may use.
const ENGINE_NAMES: [&str; 21] = [
    "oa_ca",
    "oa_safety",
    "oa_track",
    "oa_adsb",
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

/// The crates a display may reach, through everything it links: the frame and the report, the
/// drawing and the display's own plain inputs, the readers of the adaptation, arithmetic, the
/// state of the safety nets without their logic, and the kit and the stream a display is tested
/// and fed through. Nothing that tracks, runs a net, reads a feed or holds a session is here.
const DISPLAY_CLOSURE: [&str; 21] = [
    "oa-airspace",
    "oa-arinc424",
    "oa-csv",
    "oa-display",
    "oa-display-bridge",
    "oa-display-interface",
    "oa-display-kit",
    "oa-display-stream",
    "oa-field-codec",
    "oa-geo",
    "oa-ieee",
    "oa-math",
    "oa-nasr",
    "oa-net-state",
    "oa-reference-adapter",
    "oa-reference-display",
    "oa-scope-core",
    "oa-sealed",
    "oa-sha256",
    "oa-time-window",
    "oa-zip",
];

/// The crates that hold the engine: tracking, the nets, the feeds, the flight table and the
/// session. Named so a failure says which one came back.
const ENGINE_CRATES: [&str; 14] = [
    "oa-ca",
    "oa-safety",
    "oa-track",
    "oa-track-core",
    "oa-truth",
    "oa-workstation",
    "oa-flight",
    "oa-adsb",
    "oa-asterix",
    "oa-feed",
    "oa-msaw",
    "oa-scope-replay",
    "oa-regional-session",
    "oa-demo-engine",
];

/// The crates `package` links, from `cargo tree` (normal dependencies, not the tests').
fn closure(package: &str) -> Vec<String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let out = std::process::Command::new(cargo)
        .current_dir(crate_dir())
        .args([
            "tree",
            "-p",
            package,
            "-e",
            "normal",
            "--prefix",
            "none",
            "--offline",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut names: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_whitespace().next().map(str::to_owned))
        .collect();
    names.sort();
    names.dedup();
    names
}

// No engine crate is reachable from the reference display, its adapter or the web bridge: the
// drawing of the demo's page is the drawing of a display, and a change that links the tracker, a
// net or the session into it fails here by name.
// REQ: OA-DIF-028
#[test]
fn no_engine_crate_is_reachable_from_the_reference_display_or_the_web_bridge() {
    for package in [
        "oa-reference-display",
        "oa-reference-adapter",
        "oa-display-bridge",
    ] {
        let linked = closure(package);
        assert!(
            linked.len() >= 8,
            "{package}: the closure was not read: {linked:?}"
        );
        for engine in ENGINE_CRATES {
            assert!(
                !linked.iter().any(|name| name == engine),
                "{package} reaches the engine crate {engine}: {linked:?}"
            );
        }
        for name in &linked {
            assert!(
                DISPLAY_CLOSURE.contains(&name.as_str()),
                "{package} reaches {name}, which a display may not link; add it to DISPLAY_CLOSURE only if it holds no engine"
            );
        }
    }
}
