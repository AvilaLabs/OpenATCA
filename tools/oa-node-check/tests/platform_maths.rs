//! The engine a node runs calls no platform maths library (docs/NODE_NETWORK.md section 1).
//!
//! `sin`, `cos`, `exp`, `powf` and the rest of `f64` come from the C library of the machine, and
//! their last bit differs between CPUs and library versions. The engine takes them from `oa-math`
//! instead, whose results are the same bits on every IEEE-754 machine. This reads the sources of
//! every crate the node links (the path dependencies of `oa-node-check`, followed to the end,
//! normal dependencies only) and fails on a call of such a function outside test code that is not
//! in the short list below, each with the reason it cannot reach a hash. A new call, or a new
//! crate that has one, makes the check of the same state on x86-64 and arm64 a matter of luck, so
//! it fails here first.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The calls that remain, by file and number of lines that hold one, with why none reaches a hash.
const ALLOWED: [(&str, usize, &str); 3] = [
    (
        "crates/oa-adsb/src/summary.rs",
        2,
        "the haversine of the oa-adsb command line's summary of a recording; no node program calls it",
    ),
    (
        "crates/oa-display-kit/src/aural.rs",
        2,
        "`divergence`, by which the conformance kit judges a display's sounds; the session links the kit for the stream's socket and calls no judge",
    ),
    (
        "crates/oa-fixm/src/lib.rs",
        1,
        "`track_ddeg`, which only the crate's own tests call (its doc comment says it can differ from another platform's library on a tie)",
    ),
];

/// The `f64` methods whose results come from the platform's maths library. `powi` is not one: a
/// repeated multiplication the compiler's own routine does, the same on every machine.
const METHODS: [&str; 26] = [
    "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "sinh", "cosh", "tanh", "asinh", "acosh",
    "atanh", "exp", "exp2", "exp_m1", "ln", "ln_1p", "log2", "log10", "powf", "cbrt", "hypot",
    "mul_add", "sin_cos", "log",
];

/// `text` with comments and the insides of string and character literals blanked, newlines kept.
fn blank(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let keep = |ch: char| if ch == '\n' { '\n' } else { ' ' };
    while i < c.len() {
        match (c[i], c.get(i + 1).copied()) {
            ('/', Some('/')) => {
                while i < c.len() && c[i] != '\n' {
                    out.push(' ');
                    i += 1;
                }
            }
            ('/', Some('*')) => {
                let mut depth = 0;
                while i < c.len() {
                    if c[i] == '/' && c.get(i + 1) == Some(&'*') {
                        depth += 1;
                        out.push_str("  ");
                        i += 2;
                    } else if c[i] == '*' && c.get(i + 1) == Some(&'/') {
                        depth -= 1;
                        out.push_str("  ");
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        out.push(keep(c[i]));
                        i += 1;
                    }
                }
            }
            ('r', Some('"' | '#'))
                if i == 0 || !(c[i - 1].is_alphanumeric() || c[i - 1] == '_') =>
            {
                let mut j = i + 1;
                let mut hashes = 0;
                while c.get(j) == Some(&'#') {
                    hashes += 1;
                    j += 1;
                }
                if c.get(j) != Some(&'"') {
                    out.push(c[i]);
                    i += 1;
                    continue;
                }
                let end: Vec<char> = std::iter::once('"')
                    .chain(std::iter::repeat_n('#', hashes))
                    .collect();
                j += 1;
                while j < c.len() && c[j..].iter().take(end.len()).ne(end.iter()) {
                    j += 1;
                }
                let stop = (j + end.len()).min(c.len());
                out.push_str("\"\"");
                out.extend(c[i + 2..stop].iter().map(|ch| keep(*ch)));
                i = stop;
            }
            ('"', _) => {
                out.push('"');
                i += 1;
                while i < c.len() && c[i] != '"' {
                    if c[i] == '\\' {
                        out.push(' ');
                        i += 1;
                    }
                    if i < c.len() {
                        out.push(keep(c[i]));
                        i += 1;
                    }
                }
                out.push('"');
                i += 1;
            }
            ('\'', _) => {
                // A character literal is at most four characters long (`'\u{..}'` is longer, and
                // holds no call); a lifetime has no closing quote.
                let close = (i + 2..(i + 4).min(c.len())).find(|k| c[*k] == '\'');
                match close {
                    Some(k) if c[i + 1] != '\'' => {
                        out.push_str("' '");
                        i = k + 1;
                    }
                    _ => {
                        out.push('\'');
                        i += 1;
                    }
                }
            }
            (ch, _) => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out
}

/// The lines of `text` outside items marked `#[cfg(test)]` (an item is skipped to its closing
/// brace, or to its semicolon when it has no body).
fn outside_tests(text: &str) -> Vec<(usize, String)> {
    let lines: Vec<String> = blank(text).lines().map(str::to_owned).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim_start().starts_with("#[cfg(test)]") {
            let (mut depth, mut started) = (0i32, false);
            let mut j = i + 1;
            while j < lines.len() {
                depth +=
                    lines[j].matches('{').count() as i32 - lines[j].matches('}').count() as i32;
                started |= lines[j].contains('{');
                if (started && depth <= 0) || (!started && lines[j].trim_end().ends_with(';')) {
                    break;
                }
                j += 1;
            }
            i = j + 1;
        } else {
            out.push((i + 1, lines[i].clone()));
            i += 1;
        }
    }
    out
}

/// The lines of `text` that call a platform maths function, as method or as `f64::name`.
fn platform_calls(text: &str) -> Vec<usize> {
    outside_tests(text)
        .into_iter()
        .filter(|(_, line)| {
            METHODS.iter().any(|name| {
                // `.log(` takes an argument; `.log()` is a field-like accessor of the session.
                let method = format!(".{name}(");
                let bare = line
                    .match_indices(&method)
                    .any(|(at, _)| name != &"log" || !line[at + method.len()..].starts_with(')'));
                bare || ["f64", "f32"].iter().any(|ty| {
                    line.match_indices(&format!("{ty}::{name}")).any(|(at, _)| {
                        !line[at + ty.len() + 2 + name.len()..]
                            .starts_with(|ch: char| ch.is_alphanumeric() || ch == '_')
                    })
                })
            })
        })
        .map(|(n, _)| n)
        .collect()
}

/// The directories of the crates `manifest` depends on by path under `[dependencies]`.
fn path_dependencies(manifest: &Path) -> Vec<PathBuf> {
    let text = std::fs::read_to_string(manifest).unwrap();
    let base = manifest.parent().unwrap();
    let mut table = String::new();
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            table = line.to_owned();
        } else if table == "[dependencies]" && !line.starts_with('#') {
            if let Some(rest) = line.split("path = \"").nth(1) {
                out.push(base.join(rest.split('"').next().unwrap()));
            }
        }
    }
    out
}

/// Every crate the node links: `oa-node-check` and its normal path dependencies, followed.
fn engine_crates() -> BTreeSet<PathBuf> {
    let mut seen = BTreeSet::new();
    let mut todo = vec![repo().join("tools/oa-node-check")];
    while let Some(dir) = todo.pop() {
        let dir = dir.canonicalize().unwrap();
        if seen.insert(dir.clone()) {
            todo.extend(path_dependencies(&dir.join("Cargo.toml")));
        }
    }
    seen
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.map(|e| e.unwrap().path()) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "tests" {
                rs_files(&path, out);
            }
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            out.push(path);
        }
    }
}

// REQ: OA-NOD-016
#[test]
fn the_scan_finds_a_platform_call_and_ignores_comments_strings_and_test_modules() {
    // Derivation: each of these is a call (or not) by the definition above. A scan that missed the
    // calls would pass the engine whatever it called; one that took the others for calls would
    // fail it for nothing.
    for (text, want) in [
        ("let a = x.sin();", vec![1]),
        ("let a = (x + y).atan2(z).to_degrees();", vec![1]),
        ("let a = f64::exp(x);\nlet b = x.hypot(y);", vec![1, 2]),
        ("let a = x\n    .powf(0.5);", vec![2]),
        ("let a = self.session.log().records();", vec![]),
        ("let a = log.log(x);", vec![1]),
        ("// x.sin()\n/// y.cos()\nlet a = 1; /* z.tan() */", vec![]),
        (
            "let a = \"x.sin()\"; let b = r#\"y.cos()\"#; let c = '\\'';",
            vec![],
        ),
        ("let a = x.powi(2) + oa_math::sin(y) + x.sqrt();", vec![]),
        ("let a = f64::EPSILON; let b = f64::exp_something;", vec![]),
        (
            "fn a() {}\n#[cfg(test)]\nmod t {\n    fn b() { x.sin(); }\n}\nfn c() { y.cos(); }",
            vec![6],
        ),
        (
            "#[cfg(test)]\nuse std::f64::consts::PI;\nfn c() { y.cos(); }",
            vec![3],
        ),
    ] {
        assert_eq!(platform_calls(text), want, "{text}");
    }
}

// REQ: OA-NOD-016
#[test]
fn the_engine_calls_no_platform_maths_but_the_listed() {
    // Derivation: the crates are the node's normal dependencies, followed from `oa-node-check`
    // (a crate it only tests with is not run in a node). The calls found must be exactly the
    // listed ones, by file and number of lines: a missing one means the list is stale.
    let crates = engine_crates();
    assert!(
        crates.len() > 60
            && crates
                .iter()
                .any(|c| c.ends_with("tools/oa-regional-session")),
        "{} crates found",
        crates.len()
    );
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    for krate in &crates {
        let mut files = Vec::new();
        rs_files(&krate.join("src"), &mut files);
        for file in files {
            let calls = platform_calls(&std::fs::read_to_string(&file).unwrap());
            if !calls.is_empty() {
                let rel = file.strip_prefix(repo().canonicalize().unwrap()).unwrap();
                found.insert(rel.display().to_string(), calls.len());
            }
        }
    }
    let allowed: BTreeMap<String, usize> = ALLOWED
        .iter()
        .map(|(file, count, _)| ((*file).to_owned(), *count))
        .collect();
    assert_eq!(
        found, allowed,
        "a call of the platform's maths library in a crate the node links (use `oa_math`: its results are the \
         same bits on every machine), or a listed call that is gone"
    );
}

/// The lines of `text` outside test code that take the build directory as a value. Inside
/// `include!(concat!(` it only tells the compiler where a file is and reaches no program.
fn build_directory_values(text: &str) -> Vec<usize> {
    let raw: Vec<&str> = text.lines().collect();
    outside_tests(text)
        .into_iter()
        .map(|(n, _)| n)
        .filter(|n| raw[n - 1].contains("env!(\"CARGO_MANIFEST_DIR\")"))
        .filter(|n| *n < 2 || !raw[n - 2].trim_end().ends_with("concat!("))
        .collect()
}

// REQ: OA-NOD-015
#[test]
fn no_program_takes_its_build_directory_as_a_value() {
    // Derivation: a program that holds the directory it was built in differs between two builds of
    // one commit, which the cross-host reproducible build refuses, but only after a landing.
    // This is the same rule at the source, for every crate of the workspace.
    assert_eq!(
        build_directory_values(
            "fn a() { Path::new(env!(\"CARGO_MANIFEST_DIR\")) }\ninclude!(concat!(\n    env!(\"CARGO_MANIFEST_DIR\"),\n    \"/x\"));\n#[cfg(test)]\nmod t {\n    fn b() { env!(\"CARGO_MANIFEST_DIR\") }\n}"
        ),
        [1]
    );
    let mut files = Vec::new();
    for group in ["crates", "tools"] {
        for krate in std::fs::read_dir(repo().join(group)).unwrap() {
            rs_files(&krate.unwrap().path().join("src"), &mut files);
        }
    }
    assert!(files.len() > 300, "{} files read", files.len());
    let found: Vec<String> = files
        .iter()
        .flat_map(|file| {
            build_directory_values(&std::fs::read_to_string(file).unwrap())
                .into_iter()
                .map(|n| format!("{}:{n}", file.display()))
        })
        .collect();
    assert_eq!(found, Vec::<String>::new(), "take the path as an argument");
}
