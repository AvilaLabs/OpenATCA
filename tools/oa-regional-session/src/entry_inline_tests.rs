//! Nothing in the live path appends to the entry chain on the caller's thread, but the callers
//! listed here (OA-REG-116). The chain takes its records through the outbox; a call that appends
//! at once is allowed only where it is named, with why it is safe, and a new one fails this test
//! until someone has read it and named it.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// The calls that append to a chain at once, outside the tests: the file, the call, how many times
/// the file makes it, and why it is allowed.
const ALLOWED: &[(&str, &str, usize, &str)] = &[
    (
        "commands.rs",
        "append_entry",
        4,
        "point-out and handoff records of a session whose chain is not deferred, and the end of a \
         point-out with no outbox; a deferred chain refuses an inline append at the file \
         (INLINE_WHILE_DEFERRED), which tests/entry_commit.rs shows",
    ),
    (
        "entry_audit.rs",
        "append_receipt",
        2,
        "the one inline append itself, in append_entry and in the test hook that shows a deferred \
         chain refuses it",
    ),
    (
        "entry_held.rs",
        "append_receipt",
        1,
        "the direct sink of a command in a session that does not defer; a deferred chain refuses it",
    ),
    (
        "runtime.rs",
        "append_receipt",
        1,
        "the release of a quarantined flight, which stays direct by decision: the display learns \
         the final state at the next frame",
    ),
    (
        "runtime.rs",
        "append_entry",
        1,
        "an expired take that never reached the bridge, recorded by the engine's own caller after \
         the step; refused while the chain is deferred",
    ),
    (
        "refusal_writer.rs",
        "append_receipt",
        1,
        "the refusal record, a chain of its own in its own file on its own thread, not the entry \
         chain",
    ),
];

/// The calls looked for.
const CALLS: [&str; 2] = ["append_receipt", "append_entry"];

pub(crate) fn text_of(path: &Path) -> String {
    let (mut file, _) = oa_sealed::open_regular(path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    text
}

/// The source of `text` that is not test code: no comments, and no `#[cfg(test)]` module.
pub(crate) fn live_lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if line.trim() == "#[cfg(test)]" {
            // The item the attribute is on: more attributes, then its first line. It ends on that
            // line when the line ends with `;` or `}`, else at the closing brace in the first
            // column.
            while lines
                .peek()
                .is_some_and(|next| next.trim_start().starts_with("#["))
            {
                lines.next();
            }
            let first = lines.next().unwrap_or("").trim_end();
            if !(first.ends_with(';') || first.ends_with('}')) {
                for inner in lines.by_ref() {
                    if inner == "}" {
                        break;
                    }
                }
            }
            continue;
        }
        if line.trim_start().starts_with("//") {
            continue;
        }
        out.push(line);
    }
    out
}

/// The source files of the crate that are compiled outside the tests, found from the module
/// declarations of `lib.rs`.
pub(crate) fn live_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut work = vec![root.join("lib.rs")];
    while let Some(file) = work.pop() {
        let text = text_of(&file);
        let stem = file.file_stem().unwrap().to_string_lossy().into_owned();
        let dir = if matches!(stem.as_str(), "lib" | "mod") {
            file.parent().unwrap().to_path_buf()
        } else {
            file.parent().unwrap().join(&stem)
        };
        let mut path_attribute: Option<String> = None;
        for line in live_lines(&text) {
            // `#[path = "file.rs"]` names the module's file beside this one.
            if let Some(rest) = line.trim().strip_prefix("#[path = \"") {
                path_attribute = rest.strip_suffix("\"]").map(str::to_owned);
                continue;
            }
            let words: Vec<&str> = line.split_whitespace().collect();
            let name = match words.as_slice() {
                ["mod", name] | ["pub", "mod", name] | ["pub(crate)", "mod", name] => name,
                _ => continue,
            };
            let Some(name) = name.strip_suffix(';') else {
                continue;
            };
            if let Some(named) = path_attribute.take() {
                work.push(file.parent().unwrap().join(named));
                continue;
            }
            let plain = dir.join(format!("{name}.rs"));
            let nested = dir.join(name).join("mod.rs");
            work.push(if plain.exists() { plain } else { nested });
        }
        files.push(file);
    }
    files
}

// Derivation: the callers of the inline append in the code that is not a test are exactly those
// named in ALLOWED, with their counts. The families of commands go through a sink that queues, so
// none of them appears here. A new caller, or a second one in a file that has one, is a new way
// to put the disk on a step's path and must be read, then named with why it is safe.
// REQ: OA-REG-116
#[test]
fn every_live_caller_of_the_inline_append_is_named_and_a_new_one_fails() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found: BTreeMap<(String, &str), usize> = BTreeMap::new();
    let files = live_files(&root);
    assert!(
        files.len() > 50,
        "the module tree was walked: {}",
        files.len()
    );
    for file in files {
        let name = file
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        for line in live_lines(&text_of(&file)) {
            for call in CALLS {
                let mut rest = line;
                while let Some(at) = rest.find(&format!("{call}(")) {
                    let before = &rest[..at];
                    // A definition is not a call.
                    if !before.trim_end().ends_with("fn") {
                        *found.entry((name.clone(), call)).or_default() += 1;
                    }
                    rest = &rest[at + call.len()..];
                }
            }
        }
    }
    let allowed: BTreeMap<(String, &str), usize> = ALLOWED
        .iter()
        .map(|(file, call, count, _)| (((*file).to_owned(), *call), *count))
        .collect();
    assert_eq!(
        found, allowed,
        "a caller of the inline append that is not named (or one that is named and gone)"
    );
}

// Derivation: the walk of the module tree finds the files by the module declarations, so a caller
// in a new file cannot be missed, and it skips the files of tests; shown on a source with a test
// module that holds a call and a live one that does too.
// REQ: OA-REG-116
#[test]
fn the_scan_skips_comments_and_test_modules_and_sees_a_live_call() {
    let source = "fn live() { append_entry(a, b); }\n// append_receipt(x)\n#[cfg(test)]\nmod tests {\n    fn t() { append_receipt(p); }\n}\nfn after() { append_receipt(c); }\n";
    let live = live_lines(source);
    assert_eq!(
        live,
        vec![
            "fn live() { append_entry(a, b); }",
            "fn after() { append_receipt(c); }"
        ]
    );
}
