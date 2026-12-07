//! Source-reference checks for proposed accreditation records and the control evidence map.

use std::fs;
use std::io::Read;
use std::path::{Component, Path};

use super::hazard_trace::{parse_document, JsonValue};
use super::rust_items::scan_items;
use oa_sealed::Sealed;

const ACCREDITATION_TOOL_COUNT: usize = 2;
const RECORDS: [&str; ACCREDITATION_TOOL_COUNT] = [
    "docs/assurance/accreditation/oa-replay.md",
    "docs/assurance/accreditation/oa-sensorsim.md",
];
const RECORD_DIRECTORY: &str = "docs/assurance/accreditation";
const RECORD_INDEX: &str = "INDEX.md";
const MAX_RECORD_DIRECTORY_ENTRIES: usize = 64;
// 16 KiB leaves room for future citations while bounding each of the two fixed records.
const MAX_RECORD_BYTES: usize = 16 * 1024;
// The largest file currently cited by these records/control-map entries is 280,584 bytes.
// 1 MiB gives that source about 3.7x headroom without letting a citation trigger an unbounded
// repository-file read.
const MAX_CITED_SOURCE_BYTES: usize = 1024 * 1024;
const CONTROL_MAP: &str = "docs/security/control-map.json";
const MAX_CONTROL_MAP_BYTES: usize = 2 * 1024 * 1024;
const MAX_CONTROL_ROWS: usize = 1_000;
const MAX_EVIDENCE_REFS: usize = 32;

/// Checks that every cited Rust test function in the accreditation records exists as a test.
/// Citation syntax is `- Test: `relative/path.rs::function_name``.
pub fn check(root: &Path) -> Vec<String> {
    check_with(Sealed::production(), root)
}

/// [`check`] reading every file through `guard`; tests pass a guard over a scratch data root.
fn check_with(guard: &Sealed, root: &Path) -> Vec<String> {
    let mut errors = check_record_inventory(root, &RECORDS);
    for &record in &RECORDS {
        let mut record_citations = 0usize;
        let path = root.join(record);
        let text = match read_bounded_utf8(guard, &path, MAX_RECORD_BYTES) {
            Ok(text) => text,
            Err(error) => {
                errors.push(format!(
                    "{record}: cannot read bounded UTF-8 record: {error}"
                ));
                continue;
            }
        };
        for (line_index, line) in text.lines().enumerate() {
            let Some(rest) = line.trim().strip_prefix("- Test: `") else {
                continue;
            };
            let Some((reference, _)) = rest.split_once('`') else {
                errors.push(format!(
                    "{record}:{}: malformed test citation",
                    line_index + 1
                ));
                continue;
            };
            record_citations += 1;
            let Some((file, function)) = reference.rsplit_once("::") else {
                errors.push(format!(
                    "{record}:{}: expected path::test_name",
                    line_index + 1
                ));
                continue;
            };
            if !is_ascii_identifier(function)
                || !is_test_source_path(file)
                || !is_normal_relative_path(file)
            {
                errors.push(format!(
                    "{record}:{}: invalid test citation path/name",
                    line_index + 1
                ));
                continue;
            }
            let source_path = root.join(file);
            let canonical_root = match root.canonicalize() {
                Ok(path) => path,
                Err(error) => {
                    errors.push(format!("{record}: cannot resolve workspace root: {error}"));
                    continue;
                }
            };
            let canonical_source = match source_path.canonicalize() {
                Ok(path) if path.starts_with(&canonical_root) => path,
                Ok(_) => {
                    errors.push(format!(
                        "{record}:{}: source path escapes workspace",
                        line_index + 1
                    ));
                    continue;
                }
                Err(error) => {
                    errors.push(format!(
                        "{record}:{}: {file}: cannot resolve source: {error}",
                        line_index + 1
                    ));
                    continue;
                }
            };
            let source = match read_bounded_utf8(guard, &canonical_source, MAX_CITED_SOURCE_BYTES) {
                Ok(source) => source,
                Err(error) => {
                    errors.push(format!(
                        "{record}:{}: {file}: cannot read bounded UTF-8 source: {error}",
                        line_index + 1
                    ));
                    continue;
                }
            };
            if !contains_test(&source, function) {
                errors.push(format!(
                    "{record}:{}: {file}::{function} is not a #[test] function",
                    line_index + 1
                ));
            }
        }
        if record_citations == 0 {
            errors.push(format!("{record}: no `- Test:` citations"));
        }
    }
    errors.extend(check_control_map(guard, root));
    errors
}

/// Require the compiled two-record inventory to exactly match the checked-in Markdown tool
/// records. The directory scan is independent of `RECORDS`, so a duplicated or omitted const
/// entry cannot make a missing tool record pass.
fn check_record_inventory(root: &Path, records: &[&str]) -> Vec<String> {
    let mut errors = Vec::new();
    let directory = root.join(RECORD_DIRECTORY);
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) => {
            errors.push(format!(
                "{RECORD_DIRECTORY}: cannot enumerate records: {error}"
            ));
            return errors;
        }
    };
    let mut discovered = Vec::with_capacity(ACCREDITATION_TOOL_COUNT);
    let mut inspected = 0usize;
    for entry in entries {
        inspected = inspected.saturating_add(1);
        if inspected > MAX_RECORD_DIRECTORY_ENTRIES {
            errors.push(format!(
                "{RECORD_DIRECTORY}: exceeds {MAX_RECORD_DIRECTORY_ENTRIES} entry limit"
            ));
            return errors;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                errors.push(format!("{RECORD_DIRECTORY}: cannot inspect entry: {error}"));
                continue;
            }
        };
        let name = match entry.file_name().to_str() {
            Some(name) => name.to_string(),
            None => {
                errors.push(format!("{RECORD_DIRECTORY}: non-UTF-8 entry name"));
                continue;
            }
        };
        if !name.ends_with(".md") || name == RECORD_INDEX {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_file() => discovered.push(format!("{RECORD_DIRECTORY}/{name}")),
            Ok(_) => errors.push(format!(
                "{RECORD_DIRECTORY}/{name}: record must be a regular file"
            )),
            Err(error) => errors.push(format!(
                "{RECORD_DIRECTORY}/{name}: cannot inspect: {error}"
            )),
        }
    }
    if records.len() > ACCREDITATION_TOOL_COUNT {
        errors.push("accreditation record inventory exceeds the fixed tool limit".into());
        return errors;
    }
    let mut listed = Vec::with_capacity(ACCREDITATION_TOOL_COUNT);
    listed.extend_from_slice(records);
    listed.sort_unstable();
    discovered.sort_unstable();
    if listed.windows(2).any(|pair| {
        pair.first()
            .zip(pair.get(1))
            .is_some_and(|(first, second)| first == second)
    }) {
        errors.push("accreditation record inventory contains a duplicate path".into());
    }
    for path in &listed {
        if !discovered.iter().any(|found| found == path) {
            errors.push(format!("{path}: listed accreditation record is missing"));
        }
    }
    for path in &discovered {
        if !listed.iter().any(|listed_path| listed_path == path) {
            errors.push(format!("{path}: unexpected accreditation tool record"));
        }
    }
    if listed.len() != ACCREDITATION_TOOL_COUNT {
        errors.push(format!(
            "accreditation record inventory has {} entries; exactly {ACCREDITATION_TOOL_COUNT} tools are required",
            listed.len()
        ));
    }
    errors
}

fn check_control_map(guard: &Sealed, root: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    let path = root.join(CONTROL_MAP);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_file() => metadata,
        Ok(_) => {
            errors.push(format!("{CONTROL_MAP}: must be a regular file"));
            return errors;
        }
        Err(error) => {
            errors.push(format!("{CONTROL_MAP}: cannot inspect map: {error}"));
            return errors;
        }
    };
    if metadata.len() > MAX_CONTROL_MAP_BYTES as u64 {
        errors.push(format!(
            "{CONTROL_MAP}: exceeds {MAX_CONTROL_MAP_BYTES} byte limit"
        ));
        return errors;
    }
    let file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(error) => {
            errors.push(format!("{CONTROL_MAP}: cannot read map: {error}"));
            return errors;
        }
    };
    let mut bytes = Vec::new();
    if let Err(error) = file
        .take(MAX_CONTROL_MAP_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
    {
        errors.push(format!("{CONTROL_MAP}: cannot read map: {error}"));
        return errors;
    }
    if bytes.len() > MAX_CONTROL_MAP_BYTES {
        errors.push(format!(
            "{CONTROL_MAP}: exceeds {MAX_CONTROL_MAP_BYTES} byte limit"
        ));
        return errors;
    }
    let document = match parse_document(&bytes) {
        Ok(document) => document,
        Err(error) => {
            errors.push(format!("{CONTROL_MAP}: invalid JSON: {error}"));
            return errors;
        }
    };
    let Some(map) = as_object(&document) else {
        errors.push(format!("{CONTROL_MAP}: top-level value must be an object"));
        return errors;
    };
    if as_string(map.get("schema")) != Some("openatca.oscal-control-map")
        || as_number(map.get("version")) != Some("1")
    {
        errors.push(format!("{CONTROL_MAP}: unsupported schema or version"));
        return errors;
    }
    let Some(rows) = map.get("controls").and_then(as_array) else {
        errors.push(format!("{CONTROL_MAP}: controls must be an array"));
        return errors;
    };
    if rows.len() > MAX_CONTROL_ROWS {
        errors.push(format!(
            "{CONTROL_MAP}: more than {MAX_CONTROL_ROWS} control rows"
        ));
        return errors;
    }
    let canonical_root = match root.canonicalize() {
        Ok(path) => path,
        Err(error) => {
            errors.push(format!(
                "{CONTROL_MAP}: cannot resolve workspace root: {error}"
            ));
            return errors;
        }
    };
    let mut seen = std::collections::BTreeSet::new();
    for (row_index, row_value) in rows.iter().enumerate() {
        let Some(row) = as_object(row_value) else {
            errors.push(format!(
                "{CONTROL_MAP}: controls[{row_index}] must be an object"
            ));
            continue;
        };
        let control_id = as_string(row.get("oscal_id")).unwrap_or("");
        if control_id.is_empty() || !seen.insert(control_id.to_string()) {
            errors.push(format!(
                "{CONTROL_MAP}: controls[{row_index}] has empty or duplicate oscal_id"
            ));
            continue;
        }
        let status = as_string(row.get("status")).unwrap_or("");
        if !matches!(status, "implemented" | "partial" | "planned" | "inherited") {
            errors.push(format!(
                "{CONTROL_MAP}: {control_id} has unknown status {status:?}"
            ));
            continue;
        }
        let Some(evidence_refs) = row.get("evidence_refs").and_then(as_array) else {
            errors.push(format!(
                "{CONTROL_MAP}: {control_id} evidence_refs must be an array"
            ));
            continue;
        };
        let Some(implemented_refs) = row.get("implemented_refs").and_then(as_array) else {
            errors.push(format!(
                "{CONTROL_MAP}: {control_id} implemented_refs must be an array"
            ));
            continue;
        };
        if evidence_refs.len() + implemented_refs.len() > MAX_EVIDENCE_REFS {
            errors.push(format!(
                "{CONTROL_MAP}: {control_id} exceeds evidence reference cap"
            ));
            continue;
        }
        if status == "implemented" && implemented_refs.is_empty() {
            errors.push(format!("{CONTROL_MAP}: {control_id} implemented status needs an exact test or CI reference"));
        }
        if status != "implemented" && !implemented_refs.is_empty() {
            errors.push(format!("{CONTROL_MAP}: {control_id} may have implemented_refs only with implemented status"));
        }
        for (field, refs) in [
            ("evidence_refs", evidence_refs),
            ("implemented_refs", implemented_refs),
        ] {
            for (ref_index, reference) in refs.iter().enumerate() {
                if let Err(error) = check_evidence_ref(guard, root, &canonical_root, reference) {
                    errors.push(format!(
                        "{CONTROL_MAP}: {control_id} {field}[{ref_index}]: {error}"
                    ));
                }
            }
        }
    }
    errors
}

fn check_evidence_ref(
    guard: &Sealed,
    root: &Path,
    canonical_root: &Path,
    value: &JsonValue,
) -> Result<(), String> {
    let reference = as_object(value).ok_or_else(|| "reference must be an object".to_string())?;
    let kind = as_string(reference.get("kind")).unwrap_or("");
    let file = as_string(reference.get("path")).unwrap_or("");
    if !is_normal_relative_path(file) {
        return Err("path must be a nonempty relative path without traversal".to_string());
    }
    let source_path = root.join(file);
    let canonical_source = match source_path.canonicalize() {
        Ok(path) if path.starts_with(canonical_root) => path,
        Ok(_) => return Err("source path escapes workspace".to_string()),
        Err(error) => return Err(format!("cannot resolve {file}: {error}")),
    };
    let source = read_bounded_utf8(guard, &canonical_source, MAX_CITED_SOURCE_BYTES)
        .map_err(|error| format!("cannot read bounded UTF-8 source {file}: {error}"))?;
    match kind {
        "rust_test" => {
            let function = as_string(reference.get("test_name")).unwrap_or("");
            if function.is_empty()
                || !function
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                return Err("test_name is missing or invalid".to_string());
            }
            if contains_test(&source, function) {
                Ok(())
            } else {
                Err(format!("{file}::{function} is not a #[test] function"))
            }
        }
        "ci_job" => {
            let job = as_string(reference.get("job")).unwrap_or("");
            let step = as_string(reference.get("step")).unwrap_or("");
            if job.is_empty() || step.is_empty() {
                return Err("CI job and step must be nonempty".to_string());
            }
            if contains_ci_step(&source, job, step) {
                Ok(())
            } else {
                Err(format!(
                    "{file} has no exact workflow job {job:?} / step {step:?}"
                ))
            }
        }
        _ => Err(format!("unsupported evidence kind {kind:?}")),
    }
}

/// Read a regular file into a UTF-8 string without allocating beyond the declared byte cap.
/// Metadata rejects known oversize files early; the bounded read also handles file growth after
/// that check. UTF-8 validation occurs only after the cap has been enforced.
fn read_bounded_utf8(guard: &Sealed, path: &Path, max_bytes: usize) -> Result<String, String> {
    let (mut file, file_bytes) = guard
        .open_regular(path)
        .map_err(|error| error.to_string())?;
    if file_bytes > max_bytes as u64 {
        return Err(format!("exceeds {max_bytes} byte limit"));
    }
    let read_limit = max_bytes
        .checked_add(1)
        .ok_or_else(|| "byte limit cannot be incremented".to_string())?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(read_limit)
        .map_err(|error| format!("cannot reserve bounded read buffer: {error}"))?;
    file.by_ref()
        .take(read_limit as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > max_bytes {
        return Err(format!("exceeds {max_bytes} byte limit"));
    }
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

/// A step counts as evidence only when it always runs and its failure fails the job: no
/// step-level `if:` and no `continue-on-error` other than `false`. `rest` starts on the line after
/// the step's `- name:` line; the step ends at the next line indented 6 or less.
fn step_is_unconditional(rest: &[&str]) -> bool {
    for line in rest {
        if line.trim().is_empty() {
            continue;
        }
        let indent = line.bytes().take_while(|byte| *byte == b' ').count();
        if indent <= 6 {
            break;
        }
        if indent != 8 {
            continue;
        }
        let key = line.trim();
        if key.starts_with("if:") {
            return false;
        }
        if let Some(value) = key.strip_prefix("continue-on-error:") {
            let value = value.split('#').next().unwrap_or("").trim();
            if value != "false" {
                return false;
            }
        }
    }
    true
}

fn contains_ci_step(source: &str, job: &str, step: &str) -> bool {
    let mut in_job = false;
    let mut in_steps = false;
    let mut block_scalar_indent = None;
    let lines: Vec<&str> = source.lines().collect();
    for (at, line) in lines.iter().copied().enumerate() {
        let indent = line.bytes().take_while(|byte| *byte == b' ').count();
        if let Some(block_indent) = block_scalar_indent {
            if line.trim().is_empty() || indent > block_indent {
                continue;
            }
            block_scalar_indent = None;
        }
        if line.starts_with("  ") && !line.starts_with("    ") && line.ends_with(':') {
            in_job = line == format!("  {job}:");
            in_steps = false;
            continue;
        }
        if in_job && indent == 4 && line.trim() == "steps:" {
            in_steps = true;
            continue;
        }
        if in_job && indent == 4 && line.trim_end().ends_with(':') && line.trim() != "steps:" {
            in_steps = false;
        }
        if in_job
            && in_steps
            && line == format!("      - name: {step}")
            && step_is_unconditional(lines.get(at + 1..).unwrap_or_default())
        {
            return true;
        }
        if let Some(value) = yaml_mapping_value(line) {
            if is_block_scalar_indicator(value) {
                block_scalar_indent = Some(indent);
            }
        }
    }
    false
}

fn yaml_mapping_value(line: &str) -> Option<&str> {
    let mut single_quoted = false;
    let mut double_quoted = false;
    let bytes = line.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = *bytes.get(index)?;
        match byte {
            b'\'' if !double_quoted => {
                if single_quoted && bytes.get(index + 1) == Some(&b'\'') {
                    index += 2;
                    continue;
                }
                single_quoted = !single_quoted;
            }
            b'"' if !single_quoted => {
                let escaped = index > 0 && bytes.get(index - 1) == Some(&b'\\');
                if !escaped {
                    double_quoted = !double_quoted;
                }
            }
            b'#' if !single_quoted && !double_quoted => {
                return line
                    .get(..index)?
                    .split_once(':')
                    .map(|(_, value)| value.trim());
            }
            b':' if !single_quoted && !double_quoted => {
                return line.get(index + 1..).map(str::trim);
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn is_block_scalar_indicator(value: &str) -> bool {
    let token = value.split('#').next().unwrap_or("").trim();
    let Some(style) = token.as_bytes().first().copied() else {
        return false;
    };
    if style != b'|' && style != b'>' {
        return false;
    }
    token[1..]
        .bytes()
        .all(|byte| matches!(byte, b'+' | b'-' | b'1'..=b'9'))
}

fn as_object(value: &JsonValue) -> Option<&std::collections::BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(object) => Some(object),
        _ => None,
    }
}

fn as_array(value: &JsonValue) -> Option<&[JsonValue]> {
    match value {
        JsonValue::Array(array) => Some(array),
        _ => None,
    }
}

fn as_string(value: Option<&JsonValue>) -> Option<&str> {
    match value {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

fn as_number(value: Option<&JsonValue>) -> Option<&str> {
    match value {
        Some(JsonValue::Number(value)) => Some(value),
        _ => None,
    }
}

fn contains_test(source: &str, function: &str) -> bool {
    scan_items(source)
        .iter()
        .find(|item| item.name == function)
        .is_some_and(|item| item.test && !item.gated())
}

fn is_normal_relative_path(file: &str) -> bool {
    !file.is_empty()
        && Path::new(file)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn is_ascii_identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn is_test_source_path(file: &str) -> bool {
    Path::new(file).extension().is_some_and(|extension| extension == "rs")
        && Path::new(file).components().any(|component| {
            matches!(component, Component::Normal(value) if value == "tests" || value == "src" || value == "examples")
        })
}

/// Validates one named Rust test citation using the same comment/literal-aware parser as the
/// accreditation citation checker. The path is relative to `root` and must remain inside it.
pub fn verify_test_reference(root: &Path, reference: &str) -> Result<(), String> {
    verify_test_reference_with(Sealed::production(), root, reference)
}

fn verify_test_reference_with(guard: &Sealed, root: &Path, reference: &str) -> Result<(), String> {
    let Some((file, function)) = reference.rsplit_once("::") else {
        return Err("expected relative/path.rs::test_function".into());
    };
    if !is_normal_relative_path(file)
        || !is_ascii_identifier(function)
        || !is_test_source_path(file)
    {
        return Err("test reference path or name is invalid".into());
    }
    let canonical_root = root
        .canonicalize()
        .map_err(|_| "workspace root cannot be resolved".to_string())?;
    let path = root.join(file);
    let canonical_path = path
        .canonicalize()
        .map_err(|_| "test source cannot be resolved".to_string())?;
    if !canonical_path.starts_with(&canonical_root) {
        return Err("test source escapes workspace".into());
    }
    let source = read_bounded_utf8(guard, &canonical_path, MAX_CITED_SOURCE_BYTES)
        .map_err(|_| "test source is not a bounded UTF-8 file".to_string())?;
    if !contains_test(&source, function) {
        return Err("citation is not a real #[test] function".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::{
        check_record_inventory, check_with, contains_ci_step, contains_test, read_bounded_utf8,
        verify_test_reference_with, CONTROL_MAP, MAX_CITED_SOURCE_BYTES, MAX_RECORD_BYTES, RECORDS,
    };
    use oa_sealed::Sealed;
    use std::fs;

    fn scratch() -> std::path::PathBuf {
        // Tests run in parallel in one process: a counter keeps two that read the same clock
        // value from sharing (and one deleting) the other's folder.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "oa-trace-accreditation-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(path.join("docs/assurance/accreditation")).unwrap();
        fs::create_dir_all(path.join("docs/security")).unwrap();
        // The guard's data root lives under the scratch root, so no test needs OPENATCA_DATA.
        fs::create_dir_all(path.join("data")).unwrap();
        fs::write(
            path.join("data/.openatca-data-root"),
            b"openatca-data-root-v1\n",
        )
        .unwrap();
        fs::write(
            path.join(CONTROL_MAP),
            r#"{"schema":"openatca.oscal-control-map","version":1,"controls":[]}"#,
        )
        .unwrap();
        path
    }

    /// The seal guard over the scratch data root: explicit, so the host's data root is not read.
    fn guard(root: &std::path::Path) -> Sealed {
        Sealed::with_root(&root.join("data"))
    }

    fn check(root: &std::path::Path) -> Vec<String> {
        check_with(&guard(root), root)
    }

    fn verify(root: &std::path::Path, reference: &str) -> Result<(), String> {
        verify_test_reference_with(&guard(root), root, reference)
    }

    fn map_with_reference(reference: &str) -> String {
        format!(
            r#"{{"schema":"openatca.oscal-control-map","version":1,"controls":[{{"oscal_id":"ac-1","status":"implemented","evidence_refs":[],"implemented_refs":[{reference}]}}]}}"#
        )
    }

    fn records(root: &std::path::Path, reference: &str) {
        for name in ["oa-replay", "oa-sensorsim"] {
            fs::write(
                root.join(format!("docs/assurance/accreditation/{name}.md")),
                format!("- Test: `{reference}`\n"),
            )
            .unwrap();
        }
    }

    #[test]
    fn oversized_accreditation_record_is_refused_before_unbounded_read() {
        let root = scratch();
        records(&root, "tests/example.rs::works");
        fs::write(root.join(RECORDS[0]), vec![b'x'; MAX_RECORD_BYTES + 1]).unwrap();
        let errors = check(&root);
        assert!(errors.iter().any(|error| {
            error.contains(&format!("{}: cannot read bounded UTF-8 record", RECORDS[0]))
                && error.contains("exceeds 16384 byte limit")
        }));
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn fifo_cited_source_is_refused_without_waiting_for_a_writer() {
        let root = scratch();
        let path = root.join("source.rs");
        let guard = guard(&root);
        assert!(std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success());
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let reader = std::thread::spawn(move || {
            let _ = sender.send(read_bounded_utf8(&guard, &path, MAX_CITED_SOURCE_BYTES));
        });
        let result = receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("a source FIFO must refuse before waiting for a writer");
        assert!(result.unwrap_err().contains("not a regular file"));
        reader.join().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn oversized_cited_source_is_refused_before_unbounded_read() {
        let root = scratch();
        records(&root, "tests/example.rs::works");
        fs::create_dir_all(root.join("tests")).unwrap();
        fs::write(
            root.join("tests/example.rs"),
            vec![b'x'; MAX_CITED_SOURCE_BYTES + 1],
        )
        .unwrap();
        let errors = check(&root);
        assert!(errors.iter().any(|error| {
            error.contains("tests/example.rs: cannot read bounded UTF-8 source")
                && error.contains("exceeds 1048576 byte limit")
        }));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn bounded_utf8_reader_accepts_exact_cap_and_refuses_invalid_utf8() {
        let root = scratch();
        let exact = root.join("exact.txt");
        fs::write(&exact, vec![b'a'; 8]).unwrap();
        assert_eq!(
            read_bounded_utf8(&guard(&root), &exact, 8).as_deref(),
            Ok("aaaaaaaa")
        );

        let invalid = root.join("invalid.txt");
        fs::write(&invalid, [b'a', 0xff]).unwrap();
        assert!(read_bounded_utf8(&guard(&root), &invalid, 8)
            .unwrap_err()
            .contains("invalid utf-8"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn citations_require_an_existing_test_function() {
        let root = scratch();
        records(&root, "tests/example.rs::works");
        fs::create_dir_all(root.join("tests")).unwrap();
        fs::write(root.join("tests/example.rs"), "#[test]\nfn works() {}\n").unwrap();
        assert!(check(&root).is_empty());
        fs::write(root.join("tests/example.rs"), "#[test]\nfn other() {}\n").unwrap();
        assert_eq!(check(&root).len(), 2);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn test_reference_api_refuses_comment_raw_string_and_non_test_helpers() {
        let root = scratch();
        fs::create_dir_all(root.join("tests")).unwrap();
        let path = root.join("tests/example.rs");
        fs::write(
            &path,
            "// #[test]\n// fn comment_fake() {}\nconst TEXT: &str = r###\"#[test]\\nfn raw_fake() {}\"###;\nfn helper() {}\n#[test]\nfn real_test() {}\n",
        )
        .unwrap();
        assert!(verify(&root, "tests/example.rs::real_test").is_ok());
        fs::write(
            &path,
            "#[cfg(any())]\nmod disabled {\n    #[test]\n    fn disabled_test() {}\n}\n#[test]\nfn real_test() {}\n",
        )
        .unwrap();
        assert!(verify(&root, "tests/example.rs::disabled_test").is_err());
        assert!(verify(&root, "tests/example.rs::comment_fake").is_err());
        assert!(verify(&root, "tests/example.rs::raw_fake").is_err());
        assert!(verify(&root, "tests/example.rs::helper").is_err());
        assert!(verify(&root, "../outside.rs::escape").is_err());
        let non_rust = root.join("tests/reference.txt");
        fs::write(&non_rust, "#[test]\nfn text_fake() {}\n").unwrap();
        assert!(verify(&root, "tests/reference.txt::text_fake").is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn malformed_and_escaping_paths_are_refused() {
        assert!(!contains_test("fn no_test() {}", "no_test"));
        let root = scratch();
        records(&root, "../outside.rs::escape");
        assert_eq!(check(&root).len(), 2);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn test_attribute_must_belong_to_the_cited_function() {
        assert!(contains_test("#[test]\nfn actual() {}", "actual"));
        assert!(!contains_test(
            "#[test]\nfn actual() {}\nfn ordinary() {}",
            "ordinary"
        ));
        assert!(!contains_test(
            "/*\n#[test]\nfn fake() {}\n*/\nfn actual() {}",
            "fake"
        ));
        assert!(!contains_test(
            "#[cfg(any())]\n#[test]\nfn disabled() {}",
            "disabled"
        ));
        assert!(!contains_test(
            "#[cfg(any())] #[test] fn same_line_disabled() {}",
            "same_line_disabled"
        ));
        assert!(!contains_test(
            "#![cfg(any())]\n#[test]\nfn file_disabled() {}",
            "file_disabled"
        ));
        assert!(!contains_test(
            "#[cfg(feature = \"never_enabled\")]\n#[test]\nfn unknown_feature() {}",
            "unknown_feature"
        ));
        assert!(!contains_test(
            "#![cfg(feature = \"never_enabled\")]\n#[test]\nfn file_feature() {}",
            "file_feature"
        ));
        assert!(!contains_test(
            "#[cfg(any())] mod same_line_module {\n#[test]\nfn nested_same_line() {}\n}\n",
            "nested_same_line"
        ));
        assert!(!contains_test(
            "#[cfg(feature = \"never_enabled\")]\nmod unknown {\n#[test]\nfn nested_feature() {}\n}\n",
            "nested_feature"
        ));
        assert!(contains_test(
            "#[cfg(test)]\nmod test_module {\n#[test]\nfn enabled_in_test_module() {}\n}\n",
            "enabled_in_test_module"
        ));
        assert!(!contains_test(
            "#[cfg(any())]\nmod disabled {\n#[test]\nfn nested() {}\n}\n",
            "nested"
        ));
        assert!(contains_test(
            "mod enabled {\n#[test]\nfn nested() {}\n}\n",
            "nested"
        ));
    }

    #[test]
    fn raw_string_contents_cannot_supply_test_references() {
        for (prefix, too_few_hashes, close) in [
            ("r##", "\"#", "\"##"),
            ("br#", "\"", "\"#"),
            ("cr###", "\"##", "\"###"),
        ] {
            let source = format!(
                "const TEXT: &str = {prefix}\"\n{too_few_hashes}\n#[test]\nfn fake() {{}}\n{close};"
            );
            assert!(!contains_test(&source, "fake"), "{source}");
        }
        let source = "const TEXT: &str = r##\"#[test]\nfn fake() {}\"##;\n#[test]\nfn real() {}";
        assert!(!contains_test(source, "fake"));
        assert!(contains_test(source, "real"));
    }

    #[test]
    fn every_record_needs_at_least_one_citation() {
        let root = scratch();
        records(&root, "tests/example.rs::works");
        fs::write(root.join(RECORDS[0]), "No citation.\n").unwrap();
        fs::create_dir_all(root.join("tests")).unwrap();
        fs::write(root.join("tests/example.rs"), "#[test]\nfn works() {}\n").unwrap();
        assert_eq!(check(&root).len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn checked_in_accreditation_references_resolve() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        // The checked-in files are read through a guard over a scratch data root.
        let scratch_root = scratch();
        let seal = guard(&scratch_root);
        let errors = check_with(&seal, &root);
        assert!(errors.is_empty(), "{errors:?}");
        let _ = fs::remove_dir_all(scratch_root);

        let mut duplicate_tool_mutant = RECORDS;
        duplicate_tool_mutant[1] = RECORDS[0];
        let errors = check_record_inventory(&root, &duplicate_tool_mutant);
        assert!(errors.iter().any(|error| error.contains("duplicate path")));
        assert!(errors
            .iter()
            .any(|error| error.contains("oa-sensorsim.md: unexpected accreditation tool record")));
    }

    // REQ: OA-E1-002
    #[test]
    fn implemented_control_test_references_must_resolve() {
        let root = scratch();
        records(&root, "tests/example.rs::works");
        fs::create_dir_all(root.join("tests")).unwrap();
        fs::write(root.join("tests/example.rs"), "#[test]\nfn works() {}\n").unwrap();
        let reference = r#"{"kind":"rust_test","path":"tests/example.rs","test_name":"works"}"#;
        fs::write(root.join(CONTROL_MAP), map_with_reference(reference)).unwrap();
        assert!(check(&root).is_empty(), "{:?}", check(&root));
        fs::write(root.join("tests/example.rs"), "#[test]\nfn other() {}\n").unwrap();
        assert!(check(&root)
            .iter()
            .any(|error| error.contains("control-map.json: ac-1 implemented_refs[0]")));
        let _ = fs::remove_dir_all(root);
    }

    // REQ: OA-E1-002
    #[test]
    fn implemented_control_requires_an_exact_reference() {
        let root = scratch();
        records(&root, "tests/example.rs::works");
        fs::write(
            root.join(CONTROL_MAP),
            r#"{"schema":"openatca.oscal-control-map","version":1,"controls":[{"oscal_id":"ac-1","status":"implemented","evidence_refs":[],"implemented_refs":[]}]}"#,
        )
        .unwrap();
        assert!(check(&root)
            .iter()
            .any(|error| error
                .contains("ac-1 implemented status needs an exact test or CI reference")));
        let _ = fs::remove_dir_all(root);
    }

    // REQ: OA-E1-002
    #[test]
    fn ci_evidence_requires_the_named_job_and_step() {
        assert!(contains_ci_step(
            "jobs:\n  check:\n    steps:\n      - name: Test\n  fuzz:\n    steps:\n      - name: Test\n",
            "check",
            "Test"
        ));
        assert!(!contains_ci_step(
            "jobs:\n  check:\n    steps:\n      - name: Test\n  fuzz:\n    steps:\n      - name: Other\n",
            "missing",
            "Test"
        ));
        let literal_block = "jobs:\n  check:\n    steps:\n      - run: |\n          - name: Fake\n      - name: Test\n";
        assert!(contains_ci_step(literal_block, "check", "Test"));
        assert!(!contains_ci_step(literal_block, "check", "Fake"));
        let wrap = |step: &str| {
            format!("jobs:\n  check:\n    if: ${{{{ !startsWith(github.ref, 'refs/heads/wip/') }}}}\n    steps:\n      - name: Test\n{step}      - name: Next\n")
        };
        assert!(contains_ci_step(
            &wrap("        run: cargo test\n"),
            "check",
            "Test"
        ));
        assert!(contains_ci_step(
            &wrap("        continue-on-error: false\n"),
            "check",
            "Test"
        ));
        assert!(!contains_ci_step(
            &wrap("        if: always()\n        run: x\n"),
            "check",
            "Test"
        ));
        assert!(!contains_ci_step(
            &wrap("        continue-on-error: true\n"),
            "check",
            "Test"
        ));
        assert!(!contains_ci_step(
            &wrap("        run: x\n        continue-on-error: ${{ matrix.x }}\n"),
            "check",
            "Test"
        ));
        // a condition on the next step does not leak back
        let next = "jobs:\n  check:\n    steps:\n      - name: Test\n        run: x\n      - name: Next\n        if: always()\n";
        assert!(contains_ci_step(next, "check", "Test"));
    }
}
