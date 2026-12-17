//! The dissimilar thread (`dissimilar/`) names no crate of the main workspace and no outside crate.
//! The same rules as `.github/scripts/check_dissimilar_isolation.py`, run with the workspace's tests.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// The directory names of the main workspace's members, from its manifest.
fn main_crates() -> Vec<String> {
    let text = std::fs::read_to_string(root().join("Cargo.toml")).unwrap();
    let list = text
        .split("members = [")
        .nth(1)
        .unwrap()
        .split(']')
        .next()
        .unwrap();
    list.lines()
        .filter_map(|l| {
            l.trim()
                .strip_prefix('"')?
                .split('"')
                .next()
                .map(str::to_string)
        })
        .map(|m| m.rsplit('/').next().unwrap().to_string())
        .collect()
}

fn has_word(line: &str, word: &str) -> bool {
    let b = line.as_bytes();
    let w = word.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'-';
    (0..b.len().saturating_sub(w.len() - 1)).any(|i| {
        b[i..].starts_with(w)
            && (i == 0 || !ident(b[i - 1]))
            && b.get(i + w.len()).is_none_or(|c| !ident(*c))
    })
}

// Derivation: every manifest under dissimilar/ has an empty dependency table and no path, git or
// registry dependency; the lock file lists the thread's own package only and no source; no Rust
// file has `extern crate` or a `use` outside std, core, alloc and the thread's own paths; and no
// non-comment line of any of them names a crate of the main workspace (the members of the root
// manifest), with a hyphen or an underscore. Prose in markdown files is not code and is not read.
// REQ: OA-DIS-019
#[test]
fn the_dissimilar_thread_depends_on_nothing() {
    let thread = root().join("dissimilar");
    let mut files = Vec::new();
    walk(&thread, &mut files);
    let crates = main_crates();
    assert!(crates.len() > 50 && crates.iter().any(|c| c == "oa-track"));
    let mut bad = Vec::new();
    let mut manifests = 0;
    for f in &files {
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        let ext = f
            .extension()
            .map(|e| e.to_string_lossy().to_string())
            .unwrap_or_default();
        if !(ext == "rs" || ext == "toml" || name == "Cargo.lock") {
            continue;
        }
        let text = std::fs::read_to_string(f).unwrap();
        let mut section = String::new();
        for (n, raw) in text.lines().enumerate() {
            let line = if ext == "rs" {
                raw.to_string()
            } else {
                raw.split('#').next().unwrap().to_string()
            };
            let s = line.trim();
            if ext == "rs" && s.starts_with("//") {
                continue;
            }
            let at = format!("{}:{}", f.display(), n + 1);
            if ext != "rs" && s.starts_with('[') {
                section = s.trim_matches(|c| c == '[' || c == ']').to_string();
                if section.starts_with("patch")
                    || section.starts_with("replace")
                    || section.starts_with("workspace.dependencies")
                {
                    bad.push(format!("{at}: table [{section}]"));
                }
            } else if name == "Cargo.toml" && section.contains("dependencies") && !s.is_empty() {
                bad.push(format!("{at}: a dependency: {s}"));
            }
            if name == "Cargo.lock" && s.starts_with("source") {
                bad.push(format!("{at}: a package source"));
            }
            if name == "Cargo.lock" {
                if let Some(n) = s.strip_prefix("name = \"") {
                    if n != "dis-thread\"" {
                        bad.push(format!("{at}: package {n}"));
                    }
                }
            }
            if ext == "rs" {
                if s.starts_with("extern crate") {
                    bad.push(format!("{at}: extern crate"));
                }
                let rest = s
                    .strip_prefix("pub use ")
                    .or_else(|| s.strip_prefix("use "));
                if let Some(rest) = rest {
                    let first: String = rest
                        .trim_start_matches("::")
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if ![
                        "std",
                        "core",
                        "alloc",
                        "crate",
                        "self",
                        "super",
                        "dis_thread",
                    ]
                    .contains(&first.as_str())
                    {
                        bad.push(format!("{at}: use of {first}"));
                    }
                }
            }
            for c in &crates {
                if has_word(s, c) || has_word(s, &c.replace('-', "_")) {
                    bad.push(format!("{at}: names {c}"));
                }
            }
        }
        if name == "Cargo.toml" {
            manifests += 1;
        }
    }
    assert!(manifests >= 2, "found {manifests} manifests");
    assert!(bad.is_empty(), "{bad:#?}");
}

// Derivation: the checker is not vacuous: the word test finds a crate name as a whole word with a
// hyphen or underscore and not inside a longer name.
// REQ: OA-DIS-019
#[test]
fn the_name_test_finds_whole_words_only() {
    assert!(has_word("oa-track = { path }", "oa-track"));
    assert!(has_word("use oa_track::x;", "oa_track"));
    assert!(!has_word("oa-track-core", "oa-track"));
    assert!(!has_word("my_oa_track", "oa_track"));
}

// Derivation: the SPARK crate (`dissimilar/spark`) is held to the same rule as the Rust thread: its
// Alire manifest depends on the compiler, the prover and the builder only; it has no Cargo manifest and
// no Rust file; an Ada unit's context clauses name its own units, Ada.*, Interfaces and System only; no
// non-comment line of it names a crate of the main workspace; and nothing of the Rust thread names it.
// REQ: OA-DIS-033
#[test]
fn the_spark_crate_depends_on_nothing_else() {
    let spark = root().join("dissimilar").join("spark");
    let mut files = Vec::new();
    walk(&spark, &mut files);
    files.retain(|f| {
        !f.strip_prefix(&spark).unwrap().components().any(|c| {
            ["obj", "bin", "alire", "config"].contains(&c.as_os_str().to_string_lossy().as_ref())
        })
    });
    let own: Vec<String> = files
        .iter()
        .filter(|f| matches!(f.extension().and_then(|e| e.to_str()), Some("ads" | "adb")))
        .map(|f| f.file_stem().unwrap().to_string_lossy().to_lowercase())
        .collect();
    assert!(own.len() >= 10, "found {} Ada units", own.len());
    let crates = main_crates();
    let mut bad = Vec::new();
    for f in &files {
        let ext = f
            .extension()
            .map(|e| e.to_string_lossy().to_string())
            .unwrap_or_default();
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        if ext == "rs" || name == "Cargo.toml" {
            bad.push(format!("{}: Rust in the SPARK crate", f.display()));
        }
        if !["ads", "adb", "gpr", "toml"].contains(&ext.as_str()) {
            continue;
        }
        let text = std::fs::read_to_string(f).unwrap();
        let mut section = String::new();
        let mut context = true;
        for (n, raw) in text.lines().enumerate() {
            let line = if ext == "toml" {
                raw.split('#').next().unwrap()
            } else {
                raw
            };
            let s = line.trim();
            if ext != "toml" && s.starts_with("--") {
                continue;
            }
            let at = format!("{}:{}", f.display(), n + 1);
            for c in &crates {
                if has_word(s, c) || has_word(s, &c.replace('-', "_")) {
                    bad.push(format!("{at}: names {c}"));
                }
            }
            if ext == "toml" {
                if s.starts_with('[') {
                    section = s.trim_matches(|c| c == '[' || c == ']').to_string();
                } else if section == "depends-on" && s.contains('=') {
                    let dep = s.split('=').next().unwrap().trim();
                    if !["gnat_native", "gnatprove", "gprbuild"].contains(&dep) {
                        bad.push(format!("{at}: dependency {dep}"));
                    }
                }
            } else if ext != "gpr" {
                let lower = s.to_lowercase();
                if ["package", "procedure", "function", "generic"]
                    .iter()
                    .any(|k| lower.starts_with(k))
                {
                    context = false;
                }
                if context {
                    if let Some(rest) = lower.strip_prefix("with ") {
                        let head: String = rest
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                            .collect();
                        if !["ada", "interfaces", "system"].contains(&head.as_str())
                            && !own.contains(&head)
                        {
                            bad.push(format!("{at}: with of {head}"));
                        }
                    }
                }
            }
        }
    }
    // The Rust thread does not name the SPARK crate.
    let mut rust = Vec::new();
    walk(&root().join("dissimilar").join("dis-thread"), &mut rust);
    for f in &rust {
        let ext = f.extension().and_then(|e| e.to_str()).unwrap_or_default();
        if ext == "rs" || ext == "toml" {
            for (n, line) in std::fs::read_to_string(f).unwrap().lines().enumerate() {
                let s = line.trim();
                if !s.starts_with("//") && (s.contains("dis_spark") || s.contains("dis-spark")) {
                    bad.push(format!("{}:{}: names the SPARK crate", f.display(), n + 1));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
