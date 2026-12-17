#![forbid(unsafe_code)]
//! oa-trace — requirements traceability checker (OA-TRC-001). See docs/M0_DESIGN.md.
//!
//! Requirements are list items `- **OA-XXX-NNN**` in the area files under `docs/requirements/`;
//! `REQUIREMENTS.md` is the index and holds none. `docs/requirements/RETIRED.txt` lists IDs that are
//! never reused. Rust tests carry a
//! `// REQ: ID[, ID...]` line above the test; Python tests in `test_*.py` modules carry
//! `# REQ: ID[, ID...]` directly above `def test_*`; Ada sources (`.ads`, `.adb`) carry `-- REQ: ID[, ID...]`
//! above a package, procedure or function (see `parse_ada_tags`). A Kani proof harness carries its Rust tag the same
//! way and counts as a proof, reported apart from tests.
//!
//! A Rust tag attaches to the next code item: comments, blank lines and further attributes
//! (`#[ignore]`, `#[should_panic]`, `#[cfg(..)]`, an optional `#[kani::unwind(n)]`) may sit between,
//! and that item must be a `#[test]` or `#[kani::proof]` fn, read by [`rust_items::scan_items`], the
//! scanner the accreditation checker uses. A tag on a test that never runs (a `cfg(any())` gate at
//! item, module or file level, or any `#[ignore]` other than the data-run reason) is listed under
//! "Tags on tests that never run" and gives no coverage. A tag on a test ignored with exactly
//! [`DATA_RUN_REASON`] is data-run evidence: it links its requirements as a class of its own,
//! "verified only by a data run, not in CI", and never counts as a test in CI. [`analyze`] joins
//! the tags to the register.

pub mod accreditation;
pub mod classcheck;
pub mod floatscan;
pub mod hazard_trace;
pub mod proof_registry;
pub mod rust_items;

use proof_registry::{ProofRegistry, Standing};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The `#[ignore]` reason that marks a test as a data run: it runs only on request against the real
/// data, and fails if the data is missing.
pub const DATA_RUN_REASON: &str = "needs OPENATCA_DATA real data";

/// A requirement as defined in the register.
#[derive(Debug, Clone, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Requirement {
    pub id: String,
    /// 1-based line in the register.
    pub line: usize,
    pub withdrawn: bool,
    pub historical: bool,
}

/// A test or proof harness that names a requirement.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
// A7.2: cold struct, size guard waived
pub struct TestRef {
    /// Path relative to the root, with `/` separators.
    pub file: String,
    pub line: usize,
    pub name: String,
    /// True for a Kani proof harness, false for a test.
    pub proof: bool,
}

/// A tag problem (malformed ID, or not followed by `#[test]` or `#[kani::proof]`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
// A7.2: cold struct, size guard waived
pub struct TagError {
    pub file: String,
    pub line: usize,
    pub message: String,
}

/// A tag on a test that a plain run never reaches.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
// A7.2: cold struct, size guard waived
pub struct NeverRun {
    pub id: String,
    pub test: TestRef,
    /// `disabled by cfg`, `#[ignore]`, or why the proof registry does not run the harness.
    pub why: String,
}

/// Result of scanning a workspace.
#[derive(Debug, Default)]
// A7.2: cold struct, size guard waived
pub struct Report {
    /// Requirement ID -> tests and proofs naming it (sorted).
    pub covered: BTreeMap<String, Vec<TestRef>>,
    /// Requirement ID -> data-run tests naming it (sorted). Not CI coverage.
    pub data_run: BTreeMap<String, Vec<TestRef>>,
    /// Active requirements whose only evidence is a data run (sorted).
    pub data_run_only: Vec<String>,
    /// Active requirements with no test, no proof and no data run (sorted).
    pub untested: Vec<String>,
    /// Withdrawn requirements (sorted).
    pub withdrawn: Vec<String>,
    /// Unknown ID -> tests naming it.
    pub unknown: BTreeMap<String, Vec<TestRef>>,
    /// Warnings: tests naming a withdrawn requirement.
    pub withdrawn_tested: BTreeMap<String, Vec<TestRef>>,
    /// Source references for historical requirements, excluded from current coverage.
    pub historical_tested: BTreeMap<String, Vec<TestRef>>,
    /// Historical requirement IDs, never counted as current untested or covered.
    pub historical: Vec<String>,
    pub malformed: Vec<TagError>,
    /// Tags on tests that never run (disabled by `cfg`, or `#[ignore]`): no coverage.
    pub never_run: Vec<NeverRun>,
    /// Duplicate ID -> lines where it is defined.
    pub duplicates: BTreeMap<String, Vec<usize>>,
    /// Register layout problems: a requirement line in the index, an ID in two files, a current
    /// ID that is retired, or an area file missing from the index.
    pub register_errors: Vec<String>,
    /// Area file -> how many requirements it defines, in file order. The index does not state
    /// counts (lanes adding requirements would all edit it); this report does.
    pub area_counts: Vec<(String, usize)>,
    /// Retired ID -> tests naming it. A retired ID is never used again, so each is a failure.
    pub retired_tested: BTreeMap<String, Vec<TestRef>>,
    /// I/O problems (unreadable files); treated as failures.
    pub io_errors: Vec<String>,
}

impl Report {
    /// True when the check passes.
    pub fn ok(&self) -> bool {
        self.untested.is_empty()
            && self.unknown.is_empty()
            && self.malformed.is_empty()
            && self.duplicates.is_empty()
            && self.register_errors.is_empty()
            && self.retired_tested.is_empty()
            && self.io_errors.is_empty()
    }
}

/// True if `s` is `OA-<UPPER/DIGITS>+-<3 digits>`.
pub fn is_valid_id(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("OA-") else {
        return false;
    };
    let Some((area, num)) = rest.split_once('-') else {
        return false;
    };
    !area.is_empty()
        && area
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && num.len() == 3
        && num.bytes().all(|b| b.is_ascii_digit())
}

/// Parses requirement definitions out of register text.
pub fn parse_requirements(text: &str) -> Vec<Requirement> {
    let mut out: Vec<Requirement> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if let Some(rest) = line.trim_start().strip_prefix("- **") {
            if let Some((id, tail)) = rest.split_once("**") {
                if is_valid_id(id) {
                    out.push(Requirement {
                        id: id.to_string(),
                        line: i + 1,
                        withdrawn: tail.contains("WITHDRAWN"),
                        historical: tail.contains("HISTORICAL SOURCE ONLY"),
                    });
                    continue;
                }
            }
        }
        // Continuation line of the previous item (indented, non-empty).
        if line.starts_with(' ') && line.contains("WITHDRAWN") {
            if let Some(last) = out.last_mut() {
                last.withdrawn = true;
            }
        }
        if line.starts_with(' ') && line.contains("HISTORICAL SOURCE ONLY") {
            if let Some(last) = out.last_mut() {
                last.historical = true;
            }
        }
    }
    out
}

/// Directory holding the area files, relative to the root.
pub const REGISTER_DIR: &str = "docs/requirements";
/// The register index: intro text and the table of area files. It holds no requirement lines.
pub const REGISTER_INDEX: &str = "REQUIREMENTS.md";
/// File name, inside [`REGISTER_DIR`], of the retired IDs.
pub const RETIRED_FILE: &str = "RETIRED.txt";

/// The requirements defined in one area file.
#[derive(Debug, Clone, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct RegisterFile {
    /// Path relative to the root, with `/` separators.
    pub path: String,
    pub requirements: Vec<Requirement>,
}

/// Reads every `*.md` area file of the register, sorted by name. Unreadable entries go to
/// `io_errors`.
pub fn read_register(root: &Path, io_errors: &mut Vec<String>) -> Vec<RegisterFile> {
    let dir = root.join(REGISTER_DIR);
    let mut paths = Vec::new();
    match fs::read_dir(&dir) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(e) if e.path().extension().is_some_and(|x| x == "md") => {
                        paths.push(e.path())
                    }
                    Ok(_) => {}
                    Err(e) => io_errors.push(format!("{}: {e}", dir.display())),
                }
            }
        }
        Err(e) => io_errors.push(format!("{}: {e}", dir.display())),
    }
    paths.sort();
    let mut files = Vec::new();
    for path in paths {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        match fs::read(&path) {
            Ok(b) => files.push(RegisterFile {
                path: format!("{REGISTER_DIR}/{}", name.unwrap_or_default()),
                requirements: parse_requirements(&String::from_utf8_lossy(&b)),
            }),
            Err(e) => io_errors.push(format!("{}: {e}", path.display())),
        }
    }
    files
}

/// Reads the retired IDs: one per line, `#` lines and blank lines ignored. A line that is not an
/// ID goes to `errors`.
pub fn read_retired(root: &Path, errors: &mut Vec<String>) -> BTreeSet<String> {
    let path = root.join(REGISTER_DIR).join(RETIRED_FILE);
    let mut retired = BTreeSet::new();
    match fs::read(&path) {
        Ok(b) => {
            for (i, line) in String::from_utf8_lossy(&b).lines().enumerate() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if is_valid_id(line) {
                    retired.insert(line.to_string());
                } else {
                    errors.push(format!("{RETIRED_FILE}:{}: {line:?} is not an ID", i + 1));
                }
            }
        }
        Err(e) => errors.push(format!("{}: {e}", path.display())),
    }
    retired
}

/// Checks the index against the area files: it holds no requirement line and names every area
/// file once. It states no counts; the report gives them ([`Report::area_counts`]).
fn check_index(root: &Path, files: &[RegisterFile], errors: &mut Vec<String>) {
    let path = root.join(REGISTER_INDEX);
    let text = match fs::read(&path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => {
            errors.push(format!("{}: {e}", path.display()));
            return;
        }
    };
    for r in parse_requirements(&text) {
        errors.push(format!(
            "{REGISTER_INDEX}:{}: requirement {} belongs in an area file under {REGISTER_DIR}/",
            r.line, r.id
        ));
    }
    let mut rows: BTreeSet<&str> = BTreeSet::new();
    for line in text.lines().filter(|l| l.trim_start().starts_with('|')) {
        let cells: Vec<&str> = line
            .trim()
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect();
        let target = cells.get(1).and_then(|c| {
            let (_, rest) = c.split_once("](")?;
            let (target, _) = rest.split_once(')')?;
            target
                .strip_prefix(REGISTER_DIR)?
                .strip_prefix('/')
                .map(|_| target)
        });
        if let Some(target) = target {
            if !rows.insert(target) {
                errors.push(format!("{REGISTER_INDEX}: {target} is listed twice"));
            }
        }
    }
    for file in files {
        if !rows.contains(file.path.as_str()) {
            errors.push(format!(
                "{REGISTER_INDEX}: area file {} is not listed",
                file.path
            ));
        }
    }
    for target in &rows {
        if !files.iter().any(|f| f.path == *target) {
            errors.push(format!(
                "{REGISTER_INDEX}: lists {target}, which is not an area file"
            ));
        }
    }
}

/// Where one requirement is defined.
struct Place {
    file: String,
    line: usize,
    withdrawn: bool,
    historical: bool,
}

/// A definition's places by ID, and the retired IDs.
type Loaded = (BTreeMap<String, Vec<Place>>, BTreeSet<String>);

/// Reads and checks the whole register.
fn load_register(root: &Path, rep: &mut Report) -> Loaded {
    let files = read_register(root, &mut rep.io_errors);
    check_index(root, &files, &mut rep.register_errors);
    rep.area_counts = files
        .iter()
        .map(|f| (f.path.clone(), f.requirements.len()))
        .collect();
    let retired = read_retired(root, &mut rep.register_errors);
    let mut defs: BTreeMap<String, Vec<Place>> = BTreeMap::new();
    for file in &files {
        for r in &file.requirements {
            defs.entry(r.id.clone()).or_default().push(Place {
                file: file.path.clone(),
                line: r.line,
                withdrawn: r.withdrawn,
                historical: r.historical,
            });
        }
    }
    for (id, places) in &defs {
        let first = places.first().map(|p| p.file.as_str());
        let same_file = places.iter().all(|p| Some(p.file.as_str()) == first);
        if places.len() > 1 && same_file {
            rep.duplicates
                .insert(id.clone(), places.iter().map(|p| p.line).collect());
        } else if places.len() > 1 {
            let at: Vec<String> = places
                .iter()
                .map(|p| format!("{}:{}", p.file, p.line))
                .collect();
            rep.register_errors.push(format!(
                "{id} is defined in more than one file: {}",
                at.join(", ")
            ));
        }
        if retired.contains(id) {
            rep.register_errors
                .push(format!("{id} is current but listed in {RETIRED_FILE}"));
        }
    }
    (defs, retired)
}

/// A tag found in a source file.
#[derive(Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Tag {
    pub line: usize,
    pub ids: Vec<String>,
    pub test_name: String,
    /// True when the tag sits on a Kani proof harness.
    pub proof: bool,
    /// Why the tagged test never runs (disabled by `cfg`, or `#[ignore]`); `None` when it does.
    pub never_run: Option<&'static str>,
    /// True when the test is ignored with exactly [`DATA_RUN_REASON`]: data-run evidence.
    pub data_run: bool,
}

/// Extracts tags from one source file; problems go to `errors`.
///
/// A tag belongs to the next item of code after it, whatever comments or attributes sit between;
/// that item must be a `#[test]` or `#[kani::proof]` function, read by the same scanner the
/// accreditation checker uses. A tag on a disabled or `#[ignore]`d item is returned with
/// `never_run` set, and the caller gives it no coverage.
pub fn parse_tags(file: &str, text: &str, errors: &mut Vec<TagError>) -> Vec<Tag> {
    let items = rust_items::scan_items(text);
    let mut tags = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let Some(list) = raw.trim().strip_prefix("// REQ:") else {
            continue;
        };
        let line = i + 1;
        let mut err = |message: String| {
            errors.push(TagError {
                file: file.to_string(),
                line,
                message,
            })
        };
        let mut ids = Vec::new();
        let mut bad = false;
        for tok in list.split(',') {
            let tok = tok.trim();
            if is_valid_id(tok) {
                ids.push(tok.to_string());
            } else {
                bad = true;
                err(format!("malformed requirement ID {tok:?}"));
            }
        }
        // The item whose attribute run (comments aside) is unbroken from the tag down to its `fn`.
        let item = rust_items::next_code_line(text, line)
            .and_then(|next| {
                items
                    .iter()
                    .find(|item| item.fn_line >= next && item.first_line <= next)
            })
            .filter(|item| item.test || item.proof);
        let Some(item) = item else {
            err("tag is not directly followed by #[test] or #[kani::proof]".to_string());
            continue;
        };
        if bad {
            continue;
        }
        let data_run = item.ignore_line.is_some_and(|at| {
            text.lines()
                .nth(at - 1)
                .is_some_and(|raw| raw.trim() == format!("#[ignore = \"{DATA_RUN_REASON}\"]"))
        });
        let never_run = if item.dead() {
            Some("disabled by cfg")
        } else if item.ignored && !data_run {
            Some("#[ignore]")
        } else {
            None
        };
        tags.push(Tag {
            line,
            ids,
            test_name: item.name.clone(),
            proof: item.proof,
            never_run,
            data_run: data_run && never_run.is_none(),
        });
    }
    tags
}

/// Extract strict Python unit-test tags from one test module.
fn parse_python_tags(file: &str, text: &str, errors: &mut Vec<TagError>) -> Vec<Tag> {
    let lines: Vec<&str> = text.lines().collect();
    let mut tags = Vec::new();
    for (i, raw) in lines.iter().enumerate() {
        let Some(list) = raw.trim().strip_prefix("# REQ:") else {
            continue;
        };
        let line = i + 1;
        let mut bad = false;
        let mut ids = Vec::new();
        for tok in list.split(',') {
            let tok = tok.trim();
            if is_valid_id(tok) {
                ids.push(tok.to_string());
            } else {
                bad = true;
                errors.push(TagError {
                    file: file.to_string(),
                    line,
                    message: format!("malformed requirement ID {tok:?}"),
                });
            }
        }
        let next = lines.get(i + 1).map(|value| value.trim());
        let name = next.and_then(python_test_name);
        if name.is_none() {
            bad = true;
            errors.push(TagError {
                file: file.to_string(),
                line,
                message: "tag is not directly followed by def test_*".to_string(),
            });
        }
        if !bad {
            if let Some(test_name) = name {
                tags.push(Tag {
                    line,
                    ids,
                    test_name,
                    proof: false,
                    never_run: None,
                    data_run: false,
                });
            }
        }
    }
    tags
}

/// Extract the tags of an Ada source file (`.ads`, `.adb`): a `-- REQ: ID[, ID...]` comment that
/// sits above a `package`, `procedure` or `function`, with only comments, blank lines and
/// `with`/`use`/`pragma` lines between. A tag on a package or subprogram of a SPARK unit says the
/// unit's contracts carry the requirement and the CI proof step discharges them; a tag on a
/// `Test_*` procedure of a test program says the test shows it. Both count as covered here, as the
/// Ada test program and the proof run in the same CI job.
fn parse_ada_tags(file: &str, text: &str, errors: &mut Vec<TagError>) -> Vec<Tag> {
    let lines: Vec<&str> = text.lines().collect();
    let mut tags = Vec::new();
    for (i, raw) in lines.iter().enumerate() {
        let Some(list) = raw
            .trim()
            .strip_prefix("--")
            .and_then(|rest| rest.trim_start().strip_prefix("REQ:"))
        else {
            continue;
        };
        let line = i + 1;
        let mut bad = false;
        let mut ids = Vec::new();
        for tok in list.split(',') {
            let tok = tok.trim();
            if is_valid_id(tok) {
                ids.push(tok.to_string());
            } else {
                bad = true;
                errors.push(TagError {
                    file: file.to_string(),
                    line,
                    message: format!("malformed requirement ID {tok:?}"),
                });
            }
        }
        let name = lines
            .iter()
            .skip(i + 1)
            .map(|l| l.trim())
            .find(|l| {
                !l.is_empty()
                    && !l.starts_with("--")
                    && !l.starts_with("with ")
                    && !l.starts_with("use ")
                    && !l.starts_with("pragma ")
            })
            .and_then(ada_unit_name);
        if name.is_none() {
            bad = true;
            errors.push(TagError {
                file: file.to_string(),
                line,
                message: "tag is not directly followed by a package, procedure or function"
                    .to_string(),
            });
        }
        if !bad {
            if let Some(test_name) = name {
                tags.push(Tag {
                    line,
                    ids,
                    test_name,
                    proof: false,
                    never_run: None,
                    data_run: false,
                });
            }
        }
    }
    tags
}

/// The name declared by an Ada `package`, `procedure` or `function` line, if it is one.
fn ada_unit_name(line: &str) -> Option<String> {
    let rest = ["package body ", "package ", "procedure ", "function "]
        .iter()
        .find_map(|kw| line.strip_prefix(kw))?;
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
        .collect();
    (!name.is_empty()).then_some(name)
}

fn python_test_name(line: &str) -> Option<String> {
    let rest = line.strip_prefix("def ")?;
    let name = rest.split_once('(')?.0;
    if name.starts_with("test_")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        Some(name.to_string())
    } else {
        None
    }
}

fn collect_test_sources(dir: &Path, out: &mut Vec<PathBuf>, io: &mut Vec<String>) {
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) => {
            io.push(format!("{}: {e}", dir.display()));
            return;
        }
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            let name = entry.file_name();
            if name == "target" || name == ".git" || name == "__pycache__" {
                continue;
            }
            collect_test_sources(&path, out, io);
        } else if ft.is_file()
            && (path
                .extension()
                .is_some_and(|e| e == "rs" || e == "ads" || e == "adb")
                || (path.extension().is_some_and(|e| e == "py")
                    && path
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with("test_"))))
        {
            out.push(path);
        }
    }
}

/// Scans the workspace at `root` and joins requirements to tests. Reads the proof registry at
/// `root/tools/rust_proofs.json`: a Kani tag counts only on an enabled harness, and a missing or
/// malformed registry is an I/O error that gives no proof coverage.
pub fn analyze(root: &Path) -> Report {
    analyze_with_registry(root, ProofRegistry::load(root))
}

/// [`analyze`] with the registry supplied, so fixture tests need no registry file.
pub fn analyze_with_registry(root: &Path, registry: Result<ProofRegistry, String>) -> Report {
    let mut rep = Report::default();
    let registry = match registry {
        Ok(registry) => Some(registry),
        Err(e) => {
            rep.io_errors.push(e);
            None
        }
    };
    let (defs, retired) = load_register(root, &mut rep);

    let mut files = Vec::new();
    collect_test_sources(root, &mut files, &mut rep.io_errors);
    files.sort();
    for path in files {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let text = match fs::read(&path) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => {
                rep.io_errors.push(format!("{rel}: {e}"));
                continue;
            }
        };
        let tags = if path.extension().is_some_and(|ext| ext == "py") {
            parse_python_tags(&rel, &text, &mut rep.malformed)
        } else if path
            .extension()
            .is_some_and(|ext| ext == "ads" || ext == "adb")
        {
            parse_ada_tags(&rel, &text, &mut rep.malformed)
        } else {
            parse_tags(&rel, &text, &mut rep.malformed)
        };
        for tag in tags {
            for id in &tag.ids {
                let t = TestRef {
                    file: rel.clone(),
                    line: tag.line,
                    name: tag.test_name.clone(),
                    proof: tag.proof,
                };
                let mut why = tag.never_run.map(str::to_string);
                if tag.proof && why.is_none() {
                    match registry.as_ref().map(|r| r.standing(&rel, &tag.test_name)) {
                        Some(Standing::Runs) => {}
                        Some(Standing::NeverRuns(reason)) => why = Some(reason),
                        Some(Standing::Ambiguous(message)) => {
                            let message = format!("{rel}:{}: {message}", tag.line);
                            if !rep.io_errors.contains(&message) {
                                rep.io_errors.push(message.clone());
                            }
                            why = Some(message);
                        }
                        None => why = Some("proof registry unavailable".to_string()),
                    }
                }
                if let Some(why) = why {
                    rep.never_run.push(NeverRun {
                        id: id.clone(),
                        test: t,
                        why,
                    });
                    continue;
                }
                let bucket = match defs.get(id) {
                    None if retired.contains(id) => &mut rep.retired_tested,
                    None => &mut rep.unknown,
                    Some(p) if p.iter().any(|d| d.withdrawn) => &mut rep.withdrawn_tested,
                    Some(p) if p.iter().any(|d| d.historical) => &mut rep.historical_tested,
                    Some(_) if tag.data_run => &mut rep.data_run,
                    Some(_) => &mut rep.covered,
                };
                let v = bucket.entry(id.clone()).or_default();
                if !v.contains(&t) {
                    v.push(t);
                }
            }
        }
    }
    for v in rep
        .covered
        .values_mut()
        .chain(rep.unknown.values_mut())
        .chain(rep.withdrawn_tested.values_mut())
        .chain(rep.historical_tested.values_mut())
        .chain(rep.retired_tested.values_mut())
        .chain(rep.data_run.values_mut())
    {
        v.sort();
    }
    rep.malformed.sort();
    rep.never_run.sort();
    for (id, places) in &defs {
        let withdrawn = places.iter().any(|d| d.withdrawn);
        let historical = places.iter().any(|d| d.historical);
        if withdrawn {
            rep.withdrawn.push(id.clone());
        } else if historical {
            rep.historical.push(id.clone());
        } else if !rep.covered.contains_key(id) {
            if rep.data_run.contains_key(id) {
                rep.data_run_only.push(id.clone());
            } else {
                rep.untested.push(id.clone());
            }
        }
    }
    rep
}

fn fmt_tests(out: &mut String, tests: &[TestRef]) {
    for t in tests {
        let kind = if t.proof { " (proof)" } else { "" };
        out.push_str(&format!("    {}:{} {}{kind}\n", t.file, t.line, t.name));
    }
}

/// Plain-text report, deterministic.
pub fn render_text(rep: &Report) -> String {
    let mut o = String::new();
    o.push_str(&format!(
        "Requirements per area file ({}):\n",
        rep.area_counts.iter().map(|(_, n)| n).sum::<usize>()
    ));
    for (file, n) in &rep.area_counts {
        o.push_str(&format!("  {file}: {n}\n"));
    }
    o.push_str(&format!(
        "\nRequirements with tests ({}):\n",
        rep.covered.len()
    ));
    for (id, tests) in &rep.covered {
        o.push_str(&format!("  {id}\n"));
        fmt_tests(&mut o, tests);
    }
    o.push_str(&format!(
        "\nVerified only by a data run, not in CI ({}):\n",
        rep.data_run_only.len()
    ));
    for id in &rep.data_run_only {
        o.push_str(&format!("  {id}\n"));
        if let Some(tests) = rep.data_run.get(id) {
            fmt_tests(&mut o, tests);
        }
    }
    o.push_str(&format!(
        "\nRequirements WITHOUT tests ({}):\n",
        rep.untested.len()
    ));
    for id in &rep.untested {
        o.push_str(&format!("  {id}\n"));
    }
    o.push_str(&format!(
        "\nTags naming unknown IDs ({}):\n",
        rep.unknown.len()
    ));
    for (id, tests) in &rep.unknown {
        o.push_str(&format!("  {id}\n"));
        fmt_tests(&mut o, tests);
    }
    o.push_str(&format!("\nMalformed tags ({}):\n", rep.malformed.len()));
    for e in &rep.malformed {
        o.push_str(&format!("  {}:{}: {}\n", e.file, e.line, e.message));
    }
    o.push_str(&format!(
        "\nTags on tests that never run ({}):\n",
        rep.never_run.len()
    ));
    for n in &rep.never_run {
        o.push_str(&format!(
            "  {} {}:{} {} ({})\n",
            n.id, n.test.file, n.test.line, n.test.name, n.why
        ));
    }
    o.push_str(&format!(
        "\nDuplicate requirement IDs ({}):\n",
        rep.duplicates.len()
    ));
    for (id, lines) in &rep.duplicates {
        o.push_str(&format!("  {id} defined at lines {lines:?}\n"));
    }
    o.push_str(&format!(
        "\nRegister layout problems ({}):\n",
        rep.register_errors.len()
    ));
    for e in &rep.register_errors {
        o.push_str(&format!("  {e}\n"));
    }
    o.push_str(&format!(
        "\nTags naming retired IDs ({}):\n",
        rep.retired_tested.len()
    ));
    for (id, tests) in &rep.retired_tested {
        o.push_str(&format!("  {id} is retired and must not be used\n"));
        fmt_tests(&mut o, tests);
    }
    if !rep.io_errors.is_empty() {
        o.push_str(&format!("\nI/O errors ({}):\n", rep.io_errors.len()));
        for e in &rep.io_errors {
            o.push_str(&format!("  {e}\n"));
        }
    }
    if !rep.withdrawn_tested.is_empty() {
        o.push_str("\nWarnings: tests naming WITHDRAWN requirements:\n");
        for (id, tests) in &rep.withdrawn_tested {
            o.push_str(&format!("  {id}\n"));
            fmt_tests(&mut o, tests);
        }
    }
    if !rep.historical.is_empty() {
        o.push_str("\nHistorical source only (not current coverage):\n");
        for id in &rep.historical {
            o.push_str(&format!("  {id}\n"));
            if let Some(tests) = rep.historical_tested.get(id) {
                fmt_tests(&mut o, tests);
            }
        }
    }
    o.push_str(&format!(
        "\nRequirements verified only by a data run: {}\n",
        rep.data_run_only.len()
    ));
    o.push_str(&format!(
        "\nTraceability (every requirement linked, ids unique; no test or proof run): {}\n",
        if rep.ok() { "PASS" } else { "FAIL" }
    ));
    o
}

/// Markdown traceability matrix (requirement -> tests), deterministic.
pub fn render_markdown(rep: &Report) -> String {
    let mut o = String::from("# Traceability matrix\n\n");
    o.push_str("| Requirement | Status | Tests |\n|---|---|---|\n");
    let mut ids: Vec<&String> = rep
        .covered
        .keys()
        .chain(rep.data_run_only.iter())
        .chain(rep.untested.iter())
        .chain(rep.withdrawn.iter())
        .chain(rep.historical.iter())
        .collect();
    ids.sort();
    ids.dedup();
    for id in ids {
        if let Some(tests) = rep.covered.get(id) {
            let cell = tests
                .iter()
                .map(|t| {
                    let kind = if t.proof { "proof " } else { "" };
                    format!("{kind}`{}` ({}:{})", t.name, t.file, t.line)
                })
                .collect::<Vec<_>>()
                .join("<br>");
            let status = match (
                tests.iter().any(|t| !t.proof),
                tests.iter().any(|t| t.proof),
            ) {
                (true, true) => "test and proof harness linked",
                (false, true) => "proof harness linked",
                _ => "test linked",
            };
            o.push_str(&format!("| {id} | {status} | {cell} |\n"));
        } else if let Some(tests) = rep
            .data_run
            .get(id)
            .filter(|_| rep.data_run_only.contains(id))
        {
            let cell = tests
                .iter()
                .map(|t| format!("`{}` ({}:{})", t.name, t.file, t.line))
                .collect::<Vec<_>>()
                .join("<br>");
            o.push_str(&format!(
                "| {id} | verified by a data run only, not in CI | {cell} |\n"
            ));
        } else if rep.withdrawn.contains(id) {
            o.push_str(&format!("| {id} | withdrawn | |\n"));
        } else if rep.historical.contains(id) {
            o.push_str(&format!(
                "| {id} | historical source only | no current test credit |\n"
            ));
        } else {
            o.push_str(&format!("| {id} | **NO TEST** | |\n"));
        }
    }
    o
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static N: AtomicUsize = AtomicUsize::new(0);

    struct Tmp(PathBuf);
    impl Tmp {
        fn new() -> Tmp {
            let p = std::env::temp_dir().join(format!(
                "oa-trace-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir_all(&p).unwrap();
            Tmp(p)
        }
        fn write(&self, rel: &str, content: &str) {
            let p = self.0.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, content).unwrap();
        }
        /// Writes `content` as the one area file `docs/requirements/area.md`, with a matching
        /// index and an empty retired list.
        fn register(&self, content: &str) {
            self.write("docs/requirements/area.md", content);
            self.write("docs/requirements/RETIRED.txt", "# fixture\n");
            self.write(
                "REQUIREMENTS.md",
                "# Index\n\n| Area | File |\n| --- | --- |\n| Area | [area](docs/requirements/area.md) |\n",
            );
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// [`analyze_with_registry`] over a fixture with an empty proof registry.
    fn fixture_report(root: &Path) -> Report {
        analyze_with_registry(root, Ok(ProofRegistry::default()))
    }

    /// Proof registry JSON for fixtures: `(harness path, enabled)` in package `oa-k`.
    fn registry(entries: &[(&str, bool)]) -> ProofRegistry {
        let rows: Vec<String> = entries
            .iter()
            .map(|(h, on)| format!(
                "{{\"package\":\"oa-k\",\"harness\":\"{h}\",\"enabled\":{on},\"disabled_reason\":\"too slow\"}}"
            ))
            .collect();
        ProofRegistry::parse(format!("{{\"proofs\":[{}]}}", rows.join(",")).as_bytes()).unwrap()
    }

    const REG: &str =
        "- **OA-AAA-001** one\n- **OA-AAA-002** two\n  more\n- **OA-424-003** WITHDRAWN\n";

    fn tag(ids: &str, next: &str) -> String {
        format!("    // REQ: {ids}\n    {next}\n    fn t_one() {{}}\n")
    }

    // REQ: OA-TRC-001
    #[test]
    fn id_validation() {
        assert!(is_valid_id("OA-GEN-001"));
        assert!(is_valid_id("OA-424-007"));
        assert!(!is_valid_id("OA-gen-001"));
        assert!(!is_valid_id("OA-GEN-01"));
        assert!(!is_valid_id("OA--001"));
        assert!(!is_valid_id("GEN-001"));
        assert!(!is_valid_id(""));
    }

    // REQ: OA-TRC-001
    #[test]
    fn covered_untested_and_withdrawn() {
        let t = Tmp::new();
        t.register(REG);
        t.write("a/src/lib.rs", &tag("OA-AAA-001", "#[test]"));
        t.write("target/x.rs", &tag("OA-AAA-002", "#[test]"));
        let r = fixture_report(&t.0);
        assert_eq!(r.covered["OA-AAA-001"][0].name, "t_one");
        assert_eq!(r.covered["OA-AAA-001"][0].file, "a/src/lib.rs");
        assert_eq!(r.untested, vec!["OA-AAA-002"]);
        assert_eq!(r.withdrawn, vec!["OA-424-003"]);
        assert!(!r.ok());
    }

    // REQ: OA-TRC-001
    #[test]
    fn historical_tag_never_becomes_current_coverage() {
        let id = "OA-MIG-411";
        let linked = Tmp::new();
        linked.register(&format!(
            "- **{id}** HISTORICAL SOURCE ONLY: evidence runner scope\n"
        ));
        linked.write("a.rs", &tag(id, "#[test]"));
        let report = fixture_report(&linked.0);
        assert!(report.historical_tested.contains_key(id));
        assert!(!report.covered.contains_key(id));
        assert!(!report.untested.iter().any(|candidate| candidate == id));
        assert_eq!(report.historical, vec![id]);
        assert!(render_markdown(&report).contains("historical source only"));

        let absent = Tmp::new();
        absent.register(&format!(
            "- **{id}** HISTORICAL SOURCE ONLY: evidence runner scope\n"
        ));
        let absent_report = fixture_report(&absent.0);
        assert!(absent_report
            .historical
            .iter()
            .any(|candidate| candidate == id));
        assert!(!absent_report.covered.contains_key(id));
        assert!(!absent_report
            .untested
            .iter()
            .any(|candidate| candidate == id));
    }

    // REQ: OA-TRC-001
    #[test]
    fn all_covered_passes_and_withdrawn_is_warning() {
        let t = Tmp::new();
        t.register(REG);
        t.write(
            "a.rs",
            &tag("OA-AAA-001, OA-AAA-002, OA-424-003", "#[test]"),
        );
        let r = fixture_report(&t.0);
        assert!(r.ok());
        assert!(r.withdrawn_tested.contains_key("OA-424-003"));
        assert!(render_text(&r).contains("Warnings"));
    }

    // REQ: OA-TRC-001
    #[test]
    fn unknown_and_malformed_tags() {
        let t = Tmp::new();
        t.register(REG);
        t.write("a.rs", &tag("OA-ZZZ-009", "#[test]"));
        t.write("b.rs", &tag("bogus", "#[test]"));
        t.write("c.rs", &tag("OA-AAA-001", "#[ignore]"));
        t.write("d.rs", "// REQ:\n");
        let r = fixture_report(&t.0);
        assert!(r.unknown.contains_key("OA-ZZZ-009"));
        let files: Vec<&str> = r.malformed.iter().map(|e| e.file.as_str()).collect();
        assert_eq!(files, vec!["b.rs", "c.rs", "d.rs", "d.rs"]);
        assert!(!r.ok());
    }

    // REQ: OA-TRC-001
    #[test]
    fn duplicates_detected() {
        let t = Tmp::new();
        t.register("- **OA-AAA-001** x\n- **OA-AAA-001** y\n");
        let r = fixture_report(&t.0);
        assert_eq!(r.duplicates["OA-AAA-001"], vec![1, 2]);
        assert!(!r.ok());
    }

    // REQ: OA-TRC-001
    #[test]
    fn missing_register_and_non_utf8_do_not_panic() {
        let t = Tmp::new();
        t.write("x.rs", "");
        fs::write(t.0.join("bad.rs"), [0xff, 0xfe, 0x00]).unwrap();
        let r = fixture_report(&t.0);
        assert!(!r.ok());
        assert!(!r.io_errors.is_empty());
    }

    // REQ: OA-TRC-001
    #[test]
    fn output_is_deterministic_and_markdown_lists_all() {
        let t = Tmp::new();
        t.register(REG);
        t.write("b.rs", &tag("OA-AAA-001", "#[test]"));
        t.write("a.rs", &tag("OA-AAA-001", "#[test]"));
        let r1 = fixture_report(&t.0);
        let r2 = fixture_report(&t.0);
        assert_eq!(render_text(&r1), render_text(&r2));
        let md = render_markdown(&r1);
        assert!(md.contains("| OA-AAA-001 | test linked | `t_one` (a.rs:1)<br>`t_one` (b.rs:1) |"));
        assert!(md.contains("| OA-AAA-002 | **NO TEST** |"));
        assert!(md.contains("| OA-424-003 | withdrawn |"));
    }

    /// A fixture with two area files, a matching index and a retired list.
    fn two_files() -> Tmp {
        let t = Tmp::new();
        t.write("docs/requirements/a.md", "- **OA-AAA-001** one\n");
        t.write("docs/requirements/b.md", "- **OA-BBB-001** two\n");
        t.write("docs/requirements/RETIRED.txt", "# fixture\nOA-OLD-001\n");
        t.write(
            "REQUIREMENTS.md",
            "| Area | File |\n| --- | --- |\n| A | [a](docs/requirements/a.md) |\n| B | [b](docs/requirements/b.md) |\n",
        );
        t
    }

    // REQ: OA-TRC-001
    #[test]
    fn requirements_are_read_from_every_area_file() {
        let t = two_files();
        t.write("a.rs", &tag("OA-AAA-001, OA-BBB-001", "#[test]"));
        let r = fixture_report(&t.0);
        assert!(r.ok(), "{}", render_text(&r));
        assert_eq!(r.covered.len(), 2);
    }

    // REQ: OA-TRC-001
    #[test]
    fn a_requirement_line_in_the_index_is_refused() {
        let t = two_files();
        t.write(
            "REQUIREMENTS.md",
            "- **OA-CCC-001** stray\n| A | [a](docs/requirements/a.md) |\n| B | [b](docs/requirements/b.md) |\n",
        );
        let r = fixture_report(&t.0);
        assert!(!r.ok());
        assert!(r
            .register_errors
            .iter()
            .any(|e| e.contains("REQUIREMENTS.md:1") && e.contains("OA-CCC-001")));
    }

    // REQ: OA-TRC-001
    #[test]
    fn an_id_in_two_files_is_refused() {
        let t = two_files();
        t.write("docs/requirements/b.md", "- **OA-AAA-001** again\n");
        let r = fixture_report(&t.0);
        assert!(!r.ok());
        assert!(r.register_errors.iter().any(|e| e.contains("OA-AAA-001")
            && e.contains("docs/requirements/a.md:1")
            && e.contains("docs/requirements/b.md:1")));
        assert!(r.duplicates.is_empty());
    }

    // REQ: OA-TRC-001
    #[test]
    fn a_current_id_listed_as_retired_is_refused() {
        let t = two_files();
        t.write("docs/requirements/RETIRED.txt", "OA-BBB-001\n");
        let r = fixture_report(&t.0);
        assert!(!r.ok());
        assert!(r
            .register_errors
            .iter()
            .any(|e| e.contains("OA-BBB-001") && e.contains("RETIRED.txt")));
    }

    // REQ: OA-TRC-001
    #[test]
    fn a_tag_naming_a_retired_id_is_refused_as_retired() {
        let t = two_files();
        t.write(
            "a.rs",
            &tag("OA-AAA-001, OA-BBB-001, OA-OLD-001", "#[test]"),
        );
        let r = fixture_report(&t.0);
        assert!(!r.ok());
        assert!(r.retired_tested.contains_key("OA-OLD-001"));
        assert!(r.unknown.is_empty());
        assert!(render_text(&r).contains("OA-OLD-001 is retired"));
    }

    // REQ: OA-TRC-001
    #[test]
    fn a_malformed_retired_line_and_a_missing_retired_file_are_refused() {
        let t = two_files();
        t.write("docs/requirements/RETIRED.txt", "not an id\n");
        let r = fixture_report(&t.0);
        assert!(r
            .register_errors
            .iter()
            .any(|e| e.contains("RETIRED.txt:1")));
        fs::remove_file(t.0.join("docs/requirements/RETIRED.txt")).unwrap();
        let r = fixture_report(&t.0);
        assert!(!r.ok());
        assert!(r.register_errors.iter().any(|e| e.contains("RETIRED.txt")));
    }

    // REQ: OA-TRC-001
    #[test]
    fn an_area_file_missing_from_the_index_is_refused() {
        let t = two_files();
        t.write(
            "REQUIREMENTS.md",
            "| A | [a](docs/requirements/a.md) | 1 |\n",
        );
        let r = fixture_report(&t.0);
        assert!(!r.ok());
        assert!(r
            .register_errors
            .iter()
            .any(|e| e.contains("docs/requirements/b.md") && e.contains("not listed")));
    }

    // REQ: OA-TRC-001
    #[test]
    fn an_index_row_listed_twice_or_naming_no_area_file_is_refused() {
        let t = two_files();
        t.write(
            "REQUIREMENTS.md",
            "| A | [a](docs/requirements/a.md) |\n| B | [b](docs/requirements/b.md) |\n| C | [c](docs/requirements/c.md) |\n| A | [a](docs/requirements/a.md) |\n| Home | [top](README.md) |\n",
        );
        let r = fixture_report(&t.0);
        let e = r.register_errors.join("\n");
        assert!(e.contains("a.md is listed twice"), "{e}");
        assert!(e.contains("c.md, which is not an area file"), "{e}");
        assert!(!e.contains("README.md"), "{e}");
        assert!(!e.contains("b.md"), "{e}");
        assert_eq!(r.register_errors.len(), 2, "{e}");
    }

    // REQ: OA-TRC-001
    #[test]
    fn the_report_gives_each_area_files_count_and_the_index_states_none() {
        let t = two_files();
        t.write(
            "docs/requirements/b.md",
            "- **OA-BBB-001** two\n- **OA-BBB-002** three\n- **OA-BBB-003** four\n",
        );
        t.write(
            "a.rs",
            &tag("OA-AAA-001, OA-BBB-001, OA-BBB-002, OA-BBB-003", "#[test]"),
        );
        let r = fixture_report(&t.0);
        assert!(r.ok(), "{}", render_text(&r));
        assert_eq!(
            r.area_counts,
            vec![
                ("docs/requirements/a.md".to_string(), 1),
                ("docs/requirements/b.md".to_string(), 3)
            ]
        );
        let text = render_text(&r);
        assert!(text.starts_with("Requirements per area file (4):\n  docs/requirements/a.md: 1\n  docs/requirements/b.md: 3\n"), "{text}");
    }

    // REQ: OA-TRC-001
    #[test]
    fn a_register_without_area_files_is_an_error() {
        let t = Tmp::new();
        t.write("REQUIREMENTS.md", "intro only\n");
        let r = fixture_report(&t.0);
        assert!(!r.ok());
        assert!(!r.io_errors.is_empty());
    }

    // REQ: OA-TRC-100
    #[test]
    fn kani_proof_tags_are_proofs() {
        let t = Tmp::new();
        t.register(REG);
        t.write(
            "crates/oa-k/src/a.rs",
            &tag("OA-AAA-001", "#[kani::proof]").replace("t_one", "p_one"),
        );
        t.write(
            "crates/oa-k/src/b.rs",
            "// REQ: OA-AAA-001, OA-AAA-002\n#[kani::unwind(9)]\n#[kani::proof]\nfn p_two() {}\n",
        );
        t.write(
            "crates/oa-k/src/c.rs",
            "// REQ: OA-AAA-002\n#[kani::proof]\n#[kani::unwind(9)]\nfn p_three() {}\n",
        );
        // An unwind bound with no proof after it is not a harness.
        t.write(
            "crates/oa-k/src/d.rs",
            "// REQ: OA-AAA-001\n#[kani::unwind(9)]\nfn x() {}\n",
        );
        t.write(
            "crates/oa-k/src/e.rs",
            &tag("OA-AAA-001", "#[test]").replace("t_one", "t_two"),
        );
        let reg = registry(&[("m::p_one", true), ("m::p_two", true), ("m::p_three", true)]);
        let r = analyze_with_registry(&t.0, Ok(reg));
        assert_eq!(r.malformed.len(), 1);
        assert_eq!(r.malformed[0].file, "crates/oa-k/src/d.rs");
        let a = &r.covered["OA-AAA-001"];
        assert_eq!(a.iter().filter(|x| x.proof).count(), 2);
        assert_eq!(a.iter().filter(|x| !x.proof).count(), 1);
        assert!(r.covered["OA-AAA-002"].iter().all(|x| x.proof));
        let md = render_markdown(&r);
        assert!(md.contains("| OA-AAA-001 | test and proof harness linked |"));
        assert!(md.contains(
            "| OA-AAA-002 | proof harness linked | proof `p_two` (crates/oa-k/src/b.rs:1)<br>proof `p_three` (crates/oa-k/src/c.rs:1) |"
        ));
        assert!(render_text(&r).contains("p_two (proof)"));
    }

    const PROOF_SRC: &str = "// REQ: OA-AAA-001\n#[kani::proof]\nfn p_x() {}\n";

    fn proof_fixture() -> Tmp {
        let t = Tmp::new();
        t.register(REG);
        t.write("crates/oa-k/src/p.rs", PROOF_SRC);
        t
    }

    // REQ: OA-TRC-100
    #[test]
    fn an_enabled_registered_harness_counts_as_proof() {
        let t = proof_fixture();
        let r = analyze_with_registry(&t.0, Ok(registry(&[("m::p_x", true)])));
        assert!(r.covered.contains_key("OA-AAA-001"));
        assert!(r.never_run.is_empty() && r.io_errors.is_empty());
    }

    // REQ: OA-TRC-100
    #[test]
    fn a_disabled_harness_gives_no_coverage_and_is_listed_with_its_reason() {
        let t = proof_fixture();
        let r = analyze_with_registry(&t.0, Ok(registry(&[("m::p_x", false)])));
        assert!(!r.covered.contains_key("OA-AAA-001"));
        assert!(r.untested.contains(&"OA-AAA-001".to_string()));
        assert_eq!(r.never_run.len(), 1);
        assert_eq!(
            r.never_run[0].why,
            "Kani harness disabled in the registry: too slow"
        );
        assert!(render_text(&r).contains("(Kani harness disabled in the registry: too slow)"));
    }

    // REQ: OA-TRC-100
    #[test]
    fn an_unregistered_harness_is_listed_and_gives_no_coverage() {
        let t = proof_fixture();
        let r = analyze_with_registry(&t.0, Ok(registry(&[("m::other", true)])));
        assert!(!r.covered.contains_key("OA-AAA-001"));
        assert_eq!(r.never_run[0].why, "Kani harness not in the registry");
    }

    // REQ: OA-TRC-100
    #[test]
    fn an_ambiguous_harness_name_is_an_error_naming_both_entries() {
        let t = proof_fixture();
        let reg = registry(&[("m::p_x", true), ("n::p_x", true)]);
        let r = analyze_with_registry(&t.0, Ok(reg));
        assert!(!r.covered.contains_key("OA-AAA-001"));
        assert!(!r.ok());
        let e = r.io_errors.join("\n");
        assert!(e.contains("m::p_x") && e.contains("n::p_x"), "{e}");
    }

    // REQ: OA-TRC-100
    #[test]
    fn a_missing_registry_is_an_error_and_counts_no_proof() {
        let t = proof_fixture();
        let r = analyze(&t.0);
        assert!(!r.ok());
        assert!(
            r.io_errors.iter().any(|e| e.contains("proof registry")),
            "{:?}",
            r.io_errors
        );
        assert!(!r.covered.contains_key("OA-AAA-001"));
        t.write("tools/rust_proofs.json", "{ not json");
        assert!(analyze(&t.0)
            .io_errors
            .iter()
            .any(|e| e.contains("rust_proofs.json")));
        t.write(
            "tools/rust_proofs.json",
            r#"{"proofs":[{"package":"oa-k","harness":"m::p_x","enabled":true}]}"#,
        );
        assert!(analyze(&t.0).covered.contains_key("OA-AAA-001"));
    }

    // REQ: OA-TRC-104
    #[test]
    fn python_test_modules_link_direct_tags_as_tests() {
        let t = Tmp::new();
        t.register("- **OA-AAA-001** one\n");
        t.write(
            "test_routes.py",
            "# REQ: OA-AAA-001\ndef test_source_backed_route_evidence():\n    pass\n",
        );
        // Helpers are deliberately outside the collector's Python test-module pattern.
        t.write(
            "route_helpers.py",
            "# REQ: OA-AAA-001\ndef test_helper_must_not_link():\n    pass\n",
        );
        let report = fixture_report(&t.0);
        assert!(
            report.covered.contains_key("OA-AAA-001"),
            "Python test tag was not linked"
        );
        let linked = &report.covered["OA-AAA-001"];
        assert_eq!(linked.len(), 1);
        assert_eq!(linked[0].file, "test_routes.py");
        assert_eq!(linked[0].name, "test_source_backed_route_evidence");
        assert!(!linked[0].proof);
        assert!(report.malformed.is_empty());
    }

    // REQ: OA-TRC-104
    #[test]
    fn python_tags_reject_invalid_ids_non_tests_and_nonadjacent_defs() {
        let t = Tmp::new();
        t.register("- **OA-AAA-001** one\n- **OA-AAA-002** two\n");
        t.write(
            "test_bad_tags.py",
            "# REQ: OA-AAA-001\ndef helper():\n    pass\n\n# REQ: BAD-ID\ndef test_bad_id():\n    pass\n\n# REQ: OA-AAA-002\n\ndef test_not_adjacent():\n    pass\n",
        );
        let report = fixture_report(&t.0);
        assert_eq!(report.malformed.len(), 3, "{:?}", report.malformed);
        assert_eq!(report.untested, vec!["OA-AAA-001", "OA-AAA-002"]);
        assert!(report.covered.is_empty());
    }

    // REQ: OA-TRC-105
    #[test]
    fn ada_tags_link_packages_and_test_procedures() {
        let t = Tmp::new();
        t.register("- **OA-AAA-001** one\n- **OA-AAA-002** two\n");
        t.write(
            "unit/src/u.ads",
            "--  A unit.\n--\n--  REQ: OA-AAA-001\n\nwith Dis_Types; use Dis_Types;\n\npackage U\n  with SPARK_Mode\nis\nend U;\n",
        );
        t.write(
            "unit/tests/t.adb",
            "procedure T is\n   -- REQ: OA-AAA-002\n   procedure Test_One is\n   begin\n      null;\n   end Test_One;\nbegin\n   null;\nend T;\n",
        );
        let report = fixture_report(&t.0);
        assert!(report.malformed.is_empty(), "{:?}", report.malformed);
        assert_eq!(report.covered["OA-AAA-001"][0].name, "U");
        assert_eq!(report.covered["OA-AAA-001"][0].file, "unit/src/u.ads");
        assert_eq!(report.covered["OA-AAA-002"][0].name, "Test_One");
        assert!(report.untested.is_empty());
    }

    // REQ: OA-TRC-105
    #[test]
    fn ada_tags_reject_bad_ids_and_tags_on_nothing() {
        let t = Tmp::new();
        t.register("- **OA-AAA-001** one\n");
        t.write(
            "unit/src/bad.adb",
            "--  REQ: BAD-ID\npackage body B is\nend B;\n\n--  REQ: OA-AAA-001\nx : Integer := 0;\n",
        );
        let report = fixture_report(&t.0);
        assert_eq!(report.malformed.len(), 2, "{:?}", report.malformed);
        assert_eq!(report.untested, vec!["OA-AAA-001"]);
    }

    // REQ: OA-TRC-101
    #[test]
    fn false_harness_is_only_linked() {
        let t = Tmp::new();
        t.register(REG);
        t.write(
            "crates/oa-k/src/a.rs",
            "// REQ: OA-AAA-001\n#[kani::proof]\nfn p_false() { assert!(false); }\n",
        );
        let reg = registry(&[("m::p_false", true)]);
        let md = render_markdown(&analyze_with_registry(&t.0, Ok(reg)));
        assert!(md.contains("| OA-AAA-001 | proof harness linked |"), "{md}");
        assert!(!md.contains("proved"), "{md}");
    }

    // REQ: OA-TRC-102
    #[test]
    fn summary_line_says_what_pass_means() {
        let t = Tmp::new();
        t.register("- **OA-AAA-001** one\n");
        t.write("a.rs", &tag("OA-AAA-001", "#[test]"));
        let text = render_text(&fixture_report(&t.0));
        let last = text.lines().last().unwrap_or("");
        assert!(last.starts_with("Traceability"), "{last}");
        assert!(last.ends_with("PASS"), "{last}");
        let t = Tmp::new();
        t.register("- **OA-AAA-001** one\n");
        let text = render_text(&fixture_report(&t.0));
        let last = text.lines().last().unwrap_or("");
        assert!(last.ends_with("FAIL"), "{last}");
    }

    // REQ: OA-TRC-001
    #[test]
    fn tags_find_their_test_through_comments_and_other_attributes() {
        let t = Tmp::new();
        t.register(REG);
        t.write(
            "a.rs",
            "// REQ: OA-AAA-001\n// why this test exists\n#[test]\n#[should_panic]\npub fn t_a() {}\n",
        );
        let r = fixture_report(&t.0);
        assert!(r.malformed.is_empty(), "{:?}", r.malformed);
        assert_eq!(r.covered["OA-AAA-001"][0].name, "t_a");
        assert!(r.never_run.is_empty());
    }

    // REQ: OA-TRC-001
    #[test]
    fn tags_on_ignored_or_disabled_tests_give_no_coverage() {
        let t = Tmp::new();
        t.register(REG);
        t.write(
            "ignored.rs",
            "// REQ: OA-AAA-001\n#[test]\n#[ignore = \"needs data\"]\nfn t_ignored() {}\n",
        );
        t.write(
            "item.rs",
            "// REQ: OA-AAA-001\n#[cfg(any())]\n#[test]\nfn t_item() {}\n",
        );
        t.write(
            "module.rs",
            "#[cfg(any())]\nmod m {\n    // REQ: OA-AAA-002\n    #[test]\n    fn t_module() {}\n}\n",
        );
        t.write(
            "file.rs",
            "#![cfg(any())]\n// REQ: OA-AAA-002\n#[test]\nfn t_file() {}\n",
        );
        let r = fixture_report(&t.0);
        assert!(r.malformed.is_empty(), "{:?}", r.malformed);
        assert!(r.covered.is_empty(), "{:?}", r.covered);
        assert_eq!(r.untested, vec!["OA-AAA-001", "OA-AAA-002"]);
        let seen: Vec<(&str, &str, &str)> = r
            .never_run
            .iter()
            .map(|n| (n.id.as_str(), n.test.name.as_str(), n.why.as_str()))
            .collect();
        assert_eq!(
            seen,
            vec![
                ("OA-AAA-001", "t_ignored", "#[ignore]"),
                ("OA-AAA-001", "t_item", "disabled by cfg"),
                ("OA-AAA-002", "t_file", "disabled by cfg"),
                ("OA-AAA-002", "t_module", "disabled by cfg"),
            ]
        );
        let text = render_text(&r);
        assert!(text.contains("Tags on tests that never run (4):"), "{text}");
        assert!(text.contains("OA-AAA-001 ignored.rs:1 t_ignored (#[ignore])"));
    }

    // REQ: OA-TRC-001
    #[test]
    fn tag_on_a_commented_out_test_is_malformed() {
        let t = Tmp::new();
        t.register(REG);
        t.write("a.rs", "// REQ: OA-AAA-001\n// #[test]\nfn t_a() {}\n");
        let r = fixture_report(&t.0);
        assert_eq!(r.malformed.len(), 1);
        assert!(r.covered.is_empty());
    }

    // REQ: OA-TRC-001
    #[test]
    fn data_run_tags_are_a_class_of_their_own() {
        let t = Tmp::new();
        t.register(REG);
        t.write(
            "data.rs",
            "// REQ: OA-AAA-001\n#[test]\n#[ignore = \"needs OPENATCA_DATA real data\"]\nfn t_data() {}\n",
        );
        t.write(
            "both.rs",
            "// REQ: OA-AAA-002\n#[test]\n#[ignore = \"needs OPENATCA_DATA real data\"]\nfn t_data2() {}\n\n// REQ: OA-AAA-002\n#[test]\nfn t_ci() {}\n",
        );
        let r = fixture_report(&t.0);
        assert!(r.malformed.is_empty(), "{:?}", r.malformed);
        assert!(r.never_run.is_empty());
        assert!(r.untested.is_empty());
        assert_eq!(r.data_run_only, vec!["OA-AAA-001"]);
        // Covered holds only CI tests: the data-run-only requirement is absent from it.
        assert!(!r.covered.contains_key("OA-AAA-001"));
        assert_eq!(r.covered["OA-AAA-002"].len(), 1);
        assert_eq!(r.data_run["OA-AAA-001"][0].name, "t_data");
        assert!(r.ok());
        let text = render_text(&r);
        assert!(text.contains("Requirements with tests (1):"), "{text}");
        assert!(
            text.contains(
                "Verified only by a data run, not in CI (1):\n  OA-AAA-001\n    data.rs:1 t_data"
            ),
            "{text}"
        );
        assert!(
            text.contains("Requirements verified only by a data run: 1\n"),
            "{text}"
        );
        assert!(
            render_markdown(&r).contains("| OA-AAA-001 | verified by a data run only, not in CI |")
        );
    }

    // REQ: OA-TRC-001
    #[test]
    fn any_other_ignore_reason_gives_no_coverage() {
        let t = Tmp::new();
        t.register(REG);
        for (file, reason) in [
            ("a.rs", "needs OPENATCA_DATA real data and more"),
            ("b.rs", "slow"),
        ] {
            t.write(
                file,
                &format!("// REQ: OA-AAA-001\n#[test]\n#[ignore = \"{reason}\"]\nfn t_x() {{}}\n"),
            );
        }
        t.write(
            "c.rs",
            "// REQ: OA-AAA-001\n#[test]\n#[ignore]\nfn t_y() {}\n",
        );
        let r = fixture_report(&t.0);
        assert!(r.data_run.is_empty() && r.covered.is_empty());
        assert_eq!(r.never_run.len(), 3);
        assert_eq!(r.untested, vec!["OA-AAA-001", "OA-AAA-002"]);
        assert!(render_text(&r).contains("Requirements verified only by a data run: 0"));
    }
}
