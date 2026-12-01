//! The Kani proof registry (`tools/rust_proofs.json`): which harnesses the proof runner runs.
//!
//! A `#[kani::proof]` tag counts as proof coverage only when its harness is an enabled entry. An
//! entry is matched by package (read from the crate directory, `crates/<pkg>/` or `tools/<pkg>/`)
//! and the harness function name, the last segment of the entry's `harness` module path.

use super::hazard_trace::{parse_document, JsonValue};
use std::collections::BTreeMap;
use std::path::Path;

/// Registry path relative to the repository root.
pub const REGISTRY_PATH: &str = "tools/rust_proofs.json";

const NO_REASON: &str = "reason not recorded";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    harness: String,
    /// `None` when the entry is enabled, else the recorded reason it is not.
    disabled: Option<String>,
}

/// The registry, keyed by (package, function name).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProofRegistry {
    entries: BTreeMap<(String, String), Vec<Entry>>,
}

/// How the registry classifies one tagged harness.
#[derive(Debug, PartialEq, Eq)]
pub enum Standing {
    /// Exactly one enabled entry: the proof runner runs it.
    Runs,
    /// No enabled entry; the reason is for the "never run" list.
    NeverRuns(String),
    /// Two enabled entries share the package and function name; the message names both.
    Ambiguous(String),
}

impl ProofRegistry {
    /// Reads and parses the registry under `root`; any failure is a clear error string.
    pub fn load(root: &Path) -> Result<ProofRegistry, String> {
        let path = root.join(REGISTRY_PATH);
        let bytes = std::fs::read(&path)
            .map_err(|e| format!("cannot read proof registry {}: {e}", path.display()))?;
        Self::parse(&bytes).map_err(|e| format!("{REGISTRY_PATH}: {e}"))
    }

    /// Parses registry JSON.
    pub fn parse(bytes: &[u8]) -> Result<ProofRegistry, String> {
        let doc = parse_document(bytes).map_err(|e| format!("invalid JSON: {e}"))?;
        let JsonValue::Object(top) = &doc else {
            return Err("top level is not an object".to_string());
        };
        let Some(JsonValue::Array(proofs)) = top.get("proofs") else {
            return Err("missing `proofs` array".to_string());
        };
        let mut reg = ProofRegistry::default();
        for (i, proof) in proofs.iter().enumerate() {
            let JsonValue::Object(p) = proof else {
                return Err(format!("proofs[{i}] is not an object"));
            };
            let text = |key: &str| match p.get(key) {
                Some(JsonValue::String(s)) => Some(s.clone()),
                _ => None,
            };
            let (Some(package), Some(harness)) = (text("package"), text("harness")) else {
                return Err(format!("proofs[{i}] lacks a string `package` or `harness`"));
            };
            let Some(JsonValue::Bool(enabled)) = p.get("enabled") else {
                return Err(format!("proofs[{i}] ({harness}) lacks a boolean `enabled`"));
            };
            let name = harness.rsplit("::").next().unwrap_or(&harness).to_string();
            let disabled = (!enabled).then(|| text("disabled_reason").unwrap_or(NO_REASON.into()));
            reg.entries
                .entry((package, name))
                .or_default()
                .push(Entry { harness, disabled });
        }
        Ok(reg)
    }

    /// Classifies the harness `name` defined in the repository file `file` (`/`-separated).
    pub fn standing(&self, file: &str, name: &str) -> Standing {
        let Some(package) = package_of(file) else {
            return Standing::NeverRuns("Kani harness not in the registry".to_string());
        };
        let entries = self
            .entries
            .get(&(package.to_string(), name.to_string()))
            .map_or(&[][..], Vec::as_slice);
        let enabled: Vec<&Entry> = entries.iter().filter(|e| e.disabled.is_none()).collect();
        match (enabled.as_slice(), entries.first()) {
            ([_], _) => Standing::Runs,
            ([a, b, ..], _) => Standing::Ambiguous(format!(
                "Kani harness {name} in {package} matches two enabled registry entries: {} and {}",
                a.harness, b.harness
            )),
            ([], Some(e)) => Standing::NeverRuns(format!(
                "Kani harness disabled in the registry: {}",
                e.disabled.as_deref().unwrap_or(NO_REASON)
            )),
            ([], None) => Standing::NeverRuns("Kani harness not in the registry".to_string()),
        }
    }
}

/// The package a source file belongs to: `crates/<pkg>/...` or `tools/<pkg>/...`.
fn package_of(file: &str) -> Option<&str> {
    let mut parts = file.split('/');
    match (parts.next()?, parts.next()?, parts.next()) {
        ("crates" | "tools", pkg, Some(_)) => Some(pkg),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    const REG: &str = r#"{"proofs":[
      {"package":"oa-x","harness":"a::proofs::on","enabled":true},
      {"package":"oa-x","harness":"a::proofs::off","enabled":false,"disabled_reason":"too big"},
      {"package":"oa-x","harness":"a::proofs::dup","enabled":true},
      {"package":"oa-x","harness":"b::proofs::dup","enabled":true}]}"#;

    // REQ: OA-TRC-100
    #[test]
    fn standing_follows_enabled_flag_package_and_name() {
        let r = ProofRegistry::parse(REG.as_bytes()).unwrap();
        assert_eq!(r.standing("crates/oa-x/src/p.rs", "on"), Standing::Runs);
        assert_eq!(
            r.standing("crates/oa-x/src/p.rs", "off"),
            Standing::NeverRuns("Kani harness disabled in the registry: too big".into())
        );
        for (file, name) in [
            ("crates/oa-y/src/p.rs", "on"),
            ("crates/oa-x/src/p.rs", "zz"),
        ] {
            assert_eq!(
                r.standing(file, name),
                Standing::NeverRuns("Kani harness not in the registry".into())
            );
        }
        assert!(matches!(
            r.standing("tools/oa-y/src/p.rs", "on"),
            Standing::NeverRuns(_)
        ));
        let Standing::Ambiguous(m) = r.standing("crates/oa-x/src/p.rs", "dup") else {
            panic!("expected ambiguity");
        };
        assert!(
            m.contains("a::proofs::dup") && m.contains("b::proofs::dup"),
            "{m}"
        );
    }

    // REQ: OA-TRC-100
    #[test]
    fn malformed_registry_is_an_error() {
        for bad in ["", "[]", "{}", r#"{"proofs":[{"package":"p"}]}"#] {
            assert!(ProofRegistry::parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
