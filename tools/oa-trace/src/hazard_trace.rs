//! Bounded H3 hazard-to-requirement-to-verification trace checker.
//!
//! This checker validates only the declared safety scope in the hazard log, which is kept as one
//! file per entry under `docs/safety/hazard-log/` (layout and rules in `tools/hazard_log.py`, which
//! reads it the same way). It does not assert that the scope is a complete system hazard assessment
//! or that tests or proofs passed.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;

const HAZARD_LOG_PATH: &str = "docs/safety/hazard-log";
const LOG_FILE: &str = "log.json";
// The total is the 2 MiB the single file had; the per-file cap leaves a hazard room for its 256
// verification refs (the largest file was 33,700 bytes on 7 Dec 2026, 1,841 files in all).
const MAX_TOTAL_BYTES: usize = 2 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 128 * 1024;
const MAX_FILES: usize = 4_096;
// (folder, key in the assembled log). safety_requirement_ids comes from requirements/safety.
const LISTS: [(&str, &str); 6] = [
    ("hazards", "hazards"),
    ("open-items", "open_items"),
    ("requirements/safety", "safety_requirement_assessments"),
    (
        "requirements/non-safety",
        "non_safety_requirement_assessments",
    ),
    (
        "requirements/withdrawn",
        "withdrawn_requirement_assessments",
    ),
    (
        "requirements/unresolved",
        "unresolved_requirement_assessments",
    ),
];
const DERIVED_KEY: &str = "safety_requirement_ids";
// The per-ID engineering disposition rows add bounded schema nodes; this remains a hard cap
// well below what a 2 MiB document could encode as tiny scalar values.
const MAX_NODES: usize = 50_000;
const MAX_DEPTH: usize = 32;
const MAX_HAZARDS: usize = 256;
const MAX_REQUIREMENTS: usize = 10_000;
// Verification refs are bounded for each requirement of a hazard, so that a runaway list is refused
// without a limit on how many requirements a hazard may have; the file, total and node limits bound
// the whole. The most one requirement had on 29 Dec 2026 was 41 (OA-IFC-032).
const MAX_VERIFICATION_REFS_PER_REQUIREMENT: usize = 64;
const MAX_REFS_PER_HAZARD: usize = 128;

#[derive(Debug)]
pub(crate) enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    offset: usize,
    nodes: usize,
}

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            offset: 0,
            nodes: 0,
        }
    }

    fn parse(mut self) -> Result<JsonValue, String> {
        let value = self.value(0)?;
        self.space();
        if self.offset != self.bytes.len() {
            return Err("trailing bytes after JSON value".to_string());
        }
        Ok(value)
    }

    fn value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > MAX_DEPTH {
            return Err("JSON depth cap exceeded".to_string());
        }
        self.nodes = self
            .nodes
            .checked_add(1)
            .ok_or_else(|| "JSON node counter overflow".to_string())?;
        if self.nodes > MAX_NODES {
            return Err("JSON node cap exceeded".to_string());
        }
        self.space();
        match self.peek() {
            Some(b'{') => self.object(depth + 1),
            Some(b'[') => self.array(depth + 1),
            Some(b'"') => self.string().map(JsonValue::String),
            Some(b't') => {
                self.literal(b"true")?;
                Ok(JsonValue::Bool(true))
            }
            Some(b'f') => {
                self.literal(b"false")?;
                Ok(JsonValue::Bool(false))
            }
            Some(b'n') => {
                self.literal(b"null")?;
                Ok(JsonValue::Null)
            }
            Some(b'-' | b'0'..=b'9') => self.number().map(JsonValue::Number),
            _ => Err("expected JSON value".to_string()),
        }
    }

    fn object(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.expect(b'{')?;
        let mut values = BTreeMap::new();
        self.space();
        if self.peek() == Some(b'}') {
            self.offset += 1;
            return Ok(JsonValue::Object(values));
        }
        loop {
            self.space();
            let key = self.string()?;
            self.space();
            self.expect(b':')?;
            let value = self.value(depth)?;
            if values.insert(key.clone(), value).is_some() {
                return Err(format!("duplicate JSON object key {key:?}"));
            }
            self.space();
            match self.peek() {
                Some(b',') => self.offset += 1,
                Some(b'}') => {
                    self.offset += 1;
                    break;
                }
                _ => return Err("expected comma or object close".to_string()),
            }
        }
        Ok(JsonValue::Object(values))
    }

    fn array(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.expect(b'[')?;
        let mut values = Vec::new();
        self.space();
        if self.peek() == Some(b']') {
            self.offset += 1;
            return Ok(JsonValue::Array(values));
        }
        loop {
            values.push(self.value(depth)?);
            self.space();
            match self.peek() {
                Some(b',') => self.offset += 1,
                Some(b']') => {
                    self.offset += 1;
                    break;
                }
                _ => return Err("expected comma or array close".to_string()),
            }
        }
        Ok(JsonValue::Array(values))
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let byte = self
                .peek()
                .ok_or_else(|| "unterminated JSON string".to_string())?;
            self.offset += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escaped = self
                        .peek()
                        .ok_or_else(|| "unterminated JSON escape".to_string())?;
                    self.offset += 1;
                    match escaped {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => out.push(self.unicode_escape()?),
                        _ => return Err("invalid JSON escape".to_string()),
                    }
                }
                0..=0x1f => return Err("control byte in JSON string".to_string()),
                0x20..=0x7f => out.push(char::from(byte)),
                _ => return Err("hazard log JSON must contain ASCII strings".to_string()),
            }
        }
    }

    fn unicode_escape(&mut self) -> Result<char, String> {
        let mut value = 0u32;
        for _ in 0..4 {
            let digit = self
                .peek()
                .and_then(|byte| char::from(byte).to_digit(16))
                .ok_or_else(|| "invalid unicode escape".to_string())?;
            value = value
                .checked_mul(16)
                .and_then(|part| part.checked_add(digit))
                .ok_or_else(|| "unicode escape overflow".to_string())?;
            self.offset += 1;
        }
        char::from_u32(value).ok_or_else(|| "unsupported unicode escape".to_string())
    }

    fn number(&mut self) -> Result<String, String> {
        let start = self.offset;
        if self.peek() == Some(b'-') {
            self.offset += 1;
        }
        match self.peek() {
            Some(b'0') => self.offset += 1,
            Some(b'1'..=b'9') => {
                self.offset += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.offset += 1;
                }
            }
            _ => return Err("invalid JSON number".to_string()),
        }
        if self.peek() == Some(b'.') {
            self.offset += 1;
            let fraction_start = self.offset;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.offset += 1;
            }
            if self.offset == fraction_start {
                return Err("invalid JSON fraction".to_string());
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.offset += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.offset += 1;
            }
            let exponent_start = self.offset;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.offset += 1;
            }
            if self.offset == exponent_start {
                return Err("invalid JSON exponent".to_string());
            }
        }
        if self.offset == start {
            return Err("invalid JSON number".to_string());
        }
        let token = self
            .bytes
            .get(start..self.offset)
            .ok_or_else(|| "invalid JSON number bounds".to_string())?;
        std::str::from_utf8(token)
            .map(str::to_string)
            .map_err(|_| "JSON number is not ASCII".to_string())
    }

    fn literal(&mut self, literal: &[u8]) -> Result<(), String> {
        for expected in literal {
            if self.peek() != Some(*expected) {
                return Err("invalid JSON literal".to_string());
            }
            self.offset += 1;
        }
        Ok(())
    }

    fn expect(&mut self, expected: u8) -> Result<(), String> {
        if self.peek() != Some(expected) {
            return Err(format!("expected JSON byte {:?}", char::from(expected)));
        }
        self.offset += 1;
        Ok(())
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.offset).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.offset += 1;
        }
    }
}

pub(crate) fn parse_document(bytes: &[u8]) -> Result<JsonValue, String> {
    JsonParser::new(bytes).parse()
}

fn object(value: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(value) => Some(value),
        _ => None,
    }
}

fn array(value: &JsonValue) -> Option<&[JsonValue]> {
    match value {
        JsonValue::Array(value) => Some(value),
        _ => None,
    }
}

fn text<'a>(value: &'a JsonValue, field: &str) -> Result<&'a str, String> {
    match value {
        JsonValue::String(value) if !value.is_empty() => Ok(value),
        _ => Err(format!("{field}: expected nonempty string")),
    }
}

fn string_array(value: &JsonValue, where_: &str, cap: usize) -> Result<Vec<String>, String> {
    let values = array(value).ok_or_else(|| format!("{where_}: expected array"))?;
    if values.len() > cap {
        return Err(format!("{where_}: item cap exceeded"));
    }
    values
        .iter()
        .map(|value| text(value, where_).map(str::to_string))
        .collect()
}

fn reject_unknown_keys(
    object: &BTreeMap<String, JsonValue>,
    allowed: &[&str],
    where_: &str,
    errors: &mut Vec<String>,
) {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            errors.push(format!("{where_}: unknown field {key}"));
        }
    }
}

/// Checks hazard coverage against the requirement register and current test/proof links.
pub fn check(root: &Path) -> Vec<String> {
    check_with_notes(root).0
}

/// [`check`] plus one note per verification ref that rests on a data-run test (not CI evidence):
/// `data-run evidence: <hazard>, <requirement>, <file>::<test>`.
pub fn check_with_notes(root: &Path) -> (Vec<String>, Vec<String>) {
    let mut notes = Vec::new();
    let errors = check_inner(root, &mut notes);
    (errors, notes)
}

/// Bytes and files still allowed across the whole log.
struct Budget {
    bytes: usize,
    files: usize,
}

fn is_entry_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Kind of a path without following symlinks; `None` when it does not exist.
fn kind(path: &Path) -> Result<Option<fs::FileType>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta.file_type())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn read_json(path: &Path, budget: &mut Budget) -> Result<JsonValue, String> {
    if !kind(path)?.is_some_and(|kind| kind.is_file()) {
        return Err(format!("{}: must be a regular file", path.display()));
    }
    let file = fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut raw = Vec::new();
    file.take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if raw.len() > MAX_FILE_BYTES {
        return Err(format!(
            "{}: exceeds the {MAX_FILE_BYTES}-byte file limit",
            path.display()
        ));
    }
    budget.bytes = budget.bytes.checked_sub(raw.len()).ok_or_else(|| {
        format!(
            "{}: hazard log exceeds the {MAX_TOTAL_BYTES}-byte total limit",
            path.display()
        )
    })?;
    budget.files = budget.files.checked_sub(1).ok_or_else(|| {
        format!(
            "{}: hazard log exceeds the {MAX_FILES}-file limit",
            path.display()
        )
    })?;
    parse_document(&raw).map_err(|error| format!("{}: {error}", path.display()))
}

/// Names in a folder in name order, each as `(file name, path)`.
fn sorted_names(folder: &Path) -> Result<Vec<(String, std::path::PathBuf)>, String> {
    let mut names = Vec::new();
    for item in fs::read_dir(folder).map_err(|error| format!("{}: {error}", folder.display()))? {
        let item = item.map_err(|error| format!("{}: {error}", folder.display()))?;
        let path = item.path();
        let name = item
            .file_name()
            .into_string()
            .map_err(|_| format!("{}: not part of the hazard log layout", path.display()))?;
        names.push((name, path));
    }
    names.sort();
    Ok(names)
}

fn check_layout(root: &Path) -> Result<(), String> {
    for (name, path) in sorted_names(root)? {
        if !matches!(
            name.as_str(),
            LOG_FILE | "hazards" | "open-items" | "requirements"
        ) {
            return Err(format!(
                "{}: not part of the hazard log layout",
                path.display()
            ));
        }
    }
    let requirements = root.join("requirements");
    if let Some(requirements_kind) = kind(&requirements)? {
        if !requirements_kind.is_dir() {
            return Err(format!("{}: must be a folder", requirements.display()));
        }
        for (name, path) in sorted_names(&requirements)? {
            if !LISTS
                .iter()
                .any(|(folder, _)| *folder == format!("requirements/{name}"))
            {
                return Err(format!(
                    "{}: not part of the hazard log layout",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

fn entries(folder: &Path, budget: &mut Budget) -> Result<Vec<JsonValue>, String> {
    match kind(folder)? {
        None => return Ok(Vec::new()),
        Some(folder_kind) if folder_kind.is_dir() => {}
        Some(_) => return Err(format!("{}: must be a folder", folder.display())),
    }
    let mut found = Vec::new();
    for (name, path) in sorted_names(folder)? {
        let id = name
            .strip_suffix(".json")
            .filter(|id| is_entry_id(id))
            .ok_or_else(|| format!("{}: only <id>.json files belong here", path.display()))?;
        let entry = read_json(&path, budget)?;
        let Some(fields) = object(&entry) else {
            return Err(format!("{}: must be a JSON object", path.display()));
        };
        if text_field(fields, "id") != Some(id) {
            return Err(format!(
                "{}: its id must match the file name",
                path.display()
            ));
        }
        found.push((id.to_string(), entry));
    }
    found.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(found.into_iter().map(|(_, entry)| entry).collect())
}

/// Reads the hazard log folder into the single object the checks read, by the rules of
/// `tools/hazard_log.py`. Every list is in id order; `safety_requirement_ids` is derived from
/// `requirements/safety`. Errors name the offending path.
fn load_log(root: &Path) -> Result<JsonValue, Vec<String>> {
    load_log_inner(&root.join(HAZARD_LOG_PATH)).map_err(|error| vec![error])
}

fn load_log_inner(dir: &Path) -> Result<JsonValue, String> {
    if !kind(dir)?.is_some_and(|kind| kind.is_dir()) {
        return Err(format!("{}: hazard log folder not found", dir.display()));
    }
    check_layout(dir)?;
    let mut budget = Budget {
        bytes: MAX_TOTAL_BYTES,
        files: MAX_FILES,
    };
    let log_path = dir.join(LOG_FILE);
    let JsonValue::Object(mut log) = read_json(&log_path, &mut budget)? else {
        return Err(format!("{}: must be a JSON object", log_path.display()));
    };
    for (_, key) in LISTS {
        if log.contains_key(key) {
            return Err(format!(
                "{}: {key} belongs in its own files, not log.json",
                log_path.display()
            ));
        }
    }
    if log.contains_key(DERIVED_KEY) {
        return Err(format!(
            "{}: {DERIVED_KEY} comes from requirements/safety, not log.json",
            log_path.display()
        ));
    }
    let mut seen: BTreeMap<String, &str> = BTreeMap::new();
    let mut safety_ids = Vec::new();
    for (folder, key) in LISTS {
        let list = entries(&dir.join(folder), &mut budget)?;
        if folder.starts_with("requirements/") {
            for entry in &list {
                let id = object(entry)
                    .and_then(|fields| text_field(fields, "id"))
                    .unwrap_or_default();
                if let Some(other) = seen.insert(id.to_string(), folder) {
                    return Err(format!(
                        "{}: {id} is also in {other}",
                        dir.join(folder).join(format!("{id}.json")).display()
                    ));
                }
                if folder == "requirements/safety" {
                    safety_ids.push(JsonValue::String(id.to_string()));
                }
            }
        }
        log.insert(key.to_string(), JsonValue::Array(list));
    }
    log.insert(DERIVED_KEY.to_string(), JsonValue::Array(safety_ids));
    Ok(JsonValue::Object(log))
}

fn check_inner(root: &Path, notes: &mut Vec<String>) -> Vec<String> {
    let mut errors = Vec::new();
    let parsed = match load_log(root) {
        Ok(value) => value,
        Err(errors) => return errors,
    };
    let Some(log) = object(&parsed) else {
        return vec![format!("{HAZARD_LOG_PATH}: root must be an object")];
    };

    reject_unknown_keys(
        log,
        &[
            "schema",
            "version",
            "assessment_status",
            "coverage_status",
            "classification_basis",
            "safety_requirement_ids",
            "safety_requirement_assessments",
            "non_safety_requirement_assessments",
            "unresolved_requirement_assessments",
            "withdrawn_requirement_assessments",
            "unclassified_requirement_policy",
            "source_documents",
            "open_items",
            "hazards",
        ],
        "hazard log",
        &mut errors,
    );
    if text_field(log, "schema") != Some("openatca.hazard-log") {
        errors.push("hazard log schema must be openatca.hazard-log".to_string());
    }
    if !matches!(log.get("version"), Some(JsonValue::Number(version)) if version == "1") {
        errors.push("hazard log version must be exactly 1".to_string());
    }
    if text_field(log, "assessment_status") != Some("DRAFT_NOT_ASSESSED") {
        errors.push("hazard log must disclose DRAFT_NOT_ASSESSED".to_string());
    }
    if text_field(log, "coverage_status") != Some("DECLARED_FUNCTION_SCOPE_ONLY") {
        errors.push("hazard log must disclose declared-scope-only coverage".to_string());
    }
    let requirement_values = match log.get("safety_requirement_ids") {
        Some(value) => string_array(value, "safety_requirement_ids", MAX_REQUIREMENTS),
        None => Err("missing safety_requirement_ids".to_string()),
    };
    let requirements = match requirement_values {
        Ok(values) => values,
        Err(error) => {
            errors.push(error);
            Vec::new()
        }
    };
    let requirement_set: BTreeSet<String> = requirements.iter().cloned().collect();
    if requirement_set.len() != requirements.len() {
        errors.push("safety_requirement_ids contains duplicates".to_string());
    }
    let safety_assessments = disposition_rows(
        log,
        "safety_requirement_assessments",
        &["id", "function", "hazard_id", "rationale"],
        MAX_REQUIREMENTS,
        &mut errors,
    );
    let mut safety_assessment_ids = BTreeSet::new();
    let mut safety_hazard_by_id = BTreeMap::new();
    for assessment in safety_assessments {
        let id = text_field(assessment, "id").unwrap_or("");
        if id.is_empty() || !safety_assessment_ids.insert(id.to_string()) {
            errors.push(format!("safety assessment {id:?} is empty or duplicated"));
        }
        if text_field(assessment, "function").is_none_or(str::is_empty)
            || text_field(assessment, "rationale").is_none_or(str::is_empty)
        {
            errors.push(format!(
                "safety assessment {id:?} needs function and rationale"
            ));
        }
        let hazard_id = text_field(assessment, "hazard_id").unwrap_or("");
        if hazard_id.is_empty() {
            errors.push(format!("safety assessment {id:?} needs hazard_id"));
        } else if safety_hazard_by_id
            .insert(id.to_string(), hazard_id.to_string())
            .is_some()
        {
            errors.push(format!("safety assessment {id:?} is duplicated"));
        }
    }
    if safety_assessment_ids != requirement_set {
        errors.push(
            "safety_requirement_assessments must exactly cover safety_requirement_ids".to_string(),
        );
    }
    let register = super::read_register(root, &mut Vec::new());
    let definitions: Vec<&super::Requirement> = register
        .iter()
        .flat_map(|file| file.requirements.iter())
        .collect();
    let definition_files: BTreeMap<&str, &str> = register
        .iter()
        .flat_map(|file| {
            file.requirements
                .iter()
                .map(|requirement| (requirement.id.as_str(), file.path.as_str()))
        })
        .collect();
    let active_definitions: BTreeSet<String> = definitions
        .iter()
        .filter(|requirement| !requirement.withdrawn && !requirement.historical)
        .map(|requirement| requirement.id.clone())
        .collect();
    let recognized_definitions: BTreeSet<_> = definitions
        .iter()
        .filter(|requirement| !requirement.withdrawn)
        .map(|requirement| requirement.id.clone())
        .collect();
    for id in &safety_assessment_ids {
        if !active_definitions.contains(id) {
            errors.push(format!(
                "safety assessment {id} is not an active requirement"
            ));
        }
    }
    let non_safety_values = match log.get("non_safety_requirement_assessments") {
        Some(value) => match array(value) {
            Some(rows) if rows.len() <= MAX_REQUIREMENTS => rows,
            Some(_) => {
                errors.push("non_safety_requirement_assessments cap exceeded".to_string());
                &[]
            }
            None => {
                errors.push("non_safety_requirement_assessments must be an array".to_string());
                &[]
            }
        },
        None => {
            errors.push("missing non_safety_requirement_assessments".to_string());
            &[]
        }
    };
    let mut non_safety_ids = BTreeSet::new();
    for (index, value) in non_safety_values.iter().enumerate() {
        let Some(disposition) = object(value) else {
            errors.push(format!(
                "non_safety_requirement_assessments[{index}] must be an object"
            ));
            continue;
        };
        reject_unknown_keys(
            disposition,
            &["id", "function", "rationale", "register_clause"],
            "non-safety disposition",
            &mut errors,
        );
        let id = text_field(disposition, "id").unwrap_or("");
        if id.is_empty()
            || !recognized_definitions.contains(id)
            || !non_safety_ids.insert(id.to_string())
        {
            errors.push(format!(
                "non-safety disposition {id:?} is invalid, inactive, or duplicated"
            ));
        }
        if text_field(disposition, "function").is_none_or(str::is_empty)
            || text_field(disposition, "rationale").is_none_or(str::is_empty)
            || text_field(disposition, "register_clause").is_none_or(str::is_empty)
        {
            errors.push(format!(
                "non-safety disposition {id:?} needs function and rationale"
            ));
        }
    }
    let unresolved_assessments = disposition_rows(
        log,
        "unresolved_requirement_assessments",
        &["id", "function", "rationale"],
        MAX_REQUIREMENTS,
        &mut errors,
    );
    let mut unresolved_assessment_ids = BTreeSet::new();
    for assessment in unresolved_assessments {
        let id = text_field(assessment, "id").unwrap_or("");
        if id.is_empty()
            || !active_definitions.contains(id)
            || !unresolved_assessment_ids.insert(id.to_string())
        {
            errors.push(format!(
                "unresolved assessment {id:?} is invalid, inactive, or duplicated"
            ));
        }
        if text_field(assessment, "function").is_none_or(str::is_empty)
            || text_field(assessment, "rationale").is_none_or(str::is_empty)
        {
            errors.push(format!(
                "unresolved assessment {id:?} needs function and rationale"
            ));
        }
    }
    let withdrawn_values = match log.get("withdrawn_requirement_assessments") {
        Some(value) => match array(value) {
            Some(rows) if rows.len() <= MAX_REQUIREMENTS => rows,
            Some(_) => {
                errors.push("withdrawn_requirement_assessments cap exceeded".to_string());
                &[]
            }
            None => {
                errors.push("withdrawn_requirement_assessments must be an array".to_string());
                &[]
            }
        },
        None => {
            errors.push("missing withdrawn_requirement_assessments".to_string());
            &[]
        }
    };
    let withdrawn_definitions: BTreeSet<String> = definitions
        .iter()
        .filter(|requirement| requirement.withdrawn)
        .map(|requirement| requirement.id.clone())
        .collect();
    let mut withdrawn_ids = BTreeSet::new();
    for (index, value) in withdrawn_values.iter().enumerate() {
        let Some(disposition) = object(value) else {
            errors.push(format!(
                "withdrawn_requirement_assessments[{index}] must be an object"
            ));
            continue;
        };
        reject_unknown_keys(
            disposition,
            &[
                "id",
                "source_document",
                "source_clause",
                "superseded_by",
                "rationale",
            ],
            "withdrawn disposition",
            &mut errors,
        );
        let id = text_field(disposition, "id").unwrap_or("");
        if id.is_empty()
            || !withdrawn_definitions.contains(id)
            || !withdrawn_ids.insert(id.to_string())
        {
            errors.push(format!(
                "withdrawn disposition {id:?} is invalid, active, or duplicated"
            ));
        }
        if text_field(disposition, "source_document") != definition_files.get(id).copied()
            || text_field(disposition, "source_clause")
                .is_none_or(|clause| !clause.starts_with("WITHDRAWN:"))
            || text_field(disposition, "rationale").is_none_or(str::is_empty)
        {
            errors.push(format!(
                "withdrawn disposition {id:?} must identify the area file holding the withdrawn clause, the clause, and rationale"
            ));
        }
        match disposition.get("superseded_by") {
            Some(value) => {
                match string_array(value, "withdrawn.superseded_by", MAX_REQUIREMENTS) {
                    Ok(ids) => {
                        if ids.is_empty() {
                            errors.push(format!("withdrawn disposition {id:?} must name its replacement requirement(s)"));
                        }
                        for replacement in ids {
                            if !recognized_definitions.contains(&replacement) {
                                errors.push(format!(
                                "withdrawn disposition {id:?} replacement {replacement} is not active"
                            ));
                            }
                        }
                    }
                    Err(error) => errors.push(error),
                }
            }
            None => errors.push(format!("withdrawn disposition {id:?} needs superseded_by")),
        }
    }
    if withdrawn_ids != withdrawn_definitions {
        let missing = withdrawn_definitions
            .difference(&withdrawn_ids)
            .cloned()
            .collect::<Vec<_>>();
        errors.push(format!(
            "withdrawn register IDs need explicit dispositions: {}",
            missing.join(",")
        ));
    }
    let empty_policy = BTreeMap::new();
    let policy = match log.get("unclassified_requirement_policy").and_then(object) {
        Some(policy) => policy,
        None => {
            errors.push("missing unclassified_requirement_policy".to_string());
            &empty_policy
        }
    };
    reject_unknown_keys(
        policy,
        &["classification", "function", "rationale"],
        "unclassified policy",
        &mut errors,
    );
    if text_field(policy, "classification") != Some("unresolved")
        || text_field(policy, "function") != Some("unassigned")
        || text_field(policy, "rationale").is_none_or(str::is_empty)
    {
        errors.push("unclassified policy must disclose unresolved status, unassigned function, and rationale".to_string());
    }
    if requirement_set.iter().any(|id| non_safety_ids.contains(id)) {
        errors.push("a requirement cannot be both safety and non-safety".to_string());
    }
    if withdrawn_ids
        .iter()
        .any(|id| requirement_set.contains(id) || non_safety_ids.contains(id))
    {
        errors.push("a withdrawn requirement cannot be safety or non-safety".to_string());
    }
    let unresolved: Vec<&String> = active_definitions
        .iter()
        .filter(|id| !requirement_set.contains(*id) && !non_safety_ids.contains(*id))
        .collect();
    if !unresolved.is_empty() {
        let unresolved_ids = unresolved
            .iter()
            .map(|id| id.as_str())
            .collect::<Vec<_>>()
            .join(",");
        errors.push(format!(
            "UNRESOLVED_REQUIREMENT_CLASSIFICATION: {} active register ID(s) use the declared unresolved policy (function=unassigned); IDs={unresolved_ids}",
            unresolved.len(),
        ));
    }
    let unresolved_ids: BTreeSet<String> = unresolved.iter().map(|id| (*id).clone()).collect();
    if unresolved_assessment_ids != unresolved_ids {
        errors.push(
            "unresolved_requirement_assessments must exactly cover the unresolved active IDs"
                .to_string(),
        );
    }
    let report = super::analyze(root);
    for requirement in &requirements {
        if !super::is_valid_id(requirement) || !active_definitions.contains(requirement) {
            errors.push(format!(
                "safety requirement {requirement} is not an active register ID"
            ));
        }
        if report
            .covered
            .get(requirement)
            .or_else(|| report.data_run.get(requirement))
            .is_none_or(|refs| refs.is_empty())
        {
            errors.push(format!(
                "safety requirement {requirement} has no linked test or proof"
            ));
        }
    }

    let hazards = match log.get("hazards").and_then(array) {
        Some(hazards) if !hazards.is_empty() && hazards.len() <= MAX_HAZARDS => hazards,
        Some(_) => {
            errors.push("hazards must be a nonempty array within its cap".to_string());
            &[]
        }
        None => {
            errors.push("hazards must be an array".to_string());
            &[]
        }
    };
    let allowed_classes = [
        "Catastrophic",
        "Hazardous",
        "Major",
        "Minor",
        "NoEffect",
        "Unassessed",
    ];
    let mut hazard_ids = BTreeSet::new();
    let mut linked_requirements = BTreeSet::new();
    for (index, value) in hazards.iter().enumerate() {
        let Some(hazard) = object(value) else {
            errors.push(format!("hazards[{index}] must be an object"));
            continue;
        };
        reject_unknown_keys(
            hazard,
            &[
                "id",
                "function",
                "cause",
                "effect",
                "severity_class",
                "severity_status",
                "severity_rationale",
                "mitigation_requirement_ids",
                "source_refs",
                "verification_refs",
                "proof_refs",
            ],
            "hazard record",
            &mut errors,
        );
        let hazard_id = text_field(hazard, "id").unwrap_or("");
        if hazard_id.is_empty() || !hazard_ids.insert(hazard_id.to_string()) {
            errors.push(format!("hazards[{index}] has an empty or duplicate id"));
        }
        for name in [
            "function",
            "cause",
            "effect",
            "severity_status",
            "severity_rationale",
        ] {
            if text_field(hazard, name).is_none() {
                errors.push(format!("hazard {hazard_id}: missing nonempty {name}"));
            }
        }
        let class = text_field(hazard, "severity_class").unwrap_or("");
        if !allowed_classes.contains(&class) {
            errors.push(format!(
                "hazard {hazard_id}: severity_class is not an allowed class"
            ));
        }
        let severity_status = text_field(hazard, "severity_status").unwrap_or("");
        if !["engineering_candidate", "unassessed"].contains(&severity_status) {
            errors.push(format!(
                "hazard {hazard_id}: severity_status must be candidate or unassessed"
            ));
        }
        if (class == "Unassessed") != (severity_status == "unassessed") {
            errors.push(format!(
                "hazard {hazard_id}: severity class and status disagree"
            ));
        }
        let mitigation_ids = match hazard.get("mitigation_requirement_ids") {
            Some(value) => string_array(value, "mitigation_requirement_ids", MAX_REQUIREMENTS),
            None => Err("missing mitigation_requirement_ids".to_string()),
        };
        let mitigation_ids = match mitigation_ids {
            Ok(values) if !values.is_empty() => values,
            Ok(_) => {
                errors.push(format!(
                    "hazard {hazard_id}: at least one requirement is required"
                ));
                Vec::new()
            }
            Err(error) => {
                errors.push(format!("hazard {hazard_id}: {error}"));
                Vec::new()
            }
        };
        let mut mitigation_set = BTreeSet::new();
        for requirement in &mitigation_ids {
            if !mitigation_set.insert(requirement.clone()) {
                errors.push(format!(
                    "hazard {hazard_id}: duplicate mitigation requirement {requirement}"
                ));
            }
            if !requirement_set.contains(requirement) {
                errors.push(format!(
                    "hazard {hazard_id}: requirement {requirement} is not in declared safety scope"
                ));
            }
            linked_requirements.insert(requirement.clone());
            if safety_hazard_by_id
                .get(requirement)
                .is_some_and(|assessment_hazard| assessment_hazard != hazard_id)
            {
                errors.push(format!(
                    "hazard {hazard_id}: assessment for {requirement} names a different hazard"
                ));
            }
        }
        let verification_refs = match hazard.get("verification_refs").and_then(array) {
            Some(refs) if !refs.is_empty() => refs,
            _ => {
                errors.push(format!(
                    "hazard {hazard_id}: at least one bounded verification_ref is required"
                ));
                &[]
            }
        };
        let mut refs_of = BTreeMap::<&str, usize>::new();
        for (ref_index, ref_value) in verification_refs.iter().enumerate() {
            let Some(reference) = object(ref_value) else {
                errors.push(format!(
                    "hazard {hazard_id}: verification_refs[{ref_index}] must be an object"
                ));
                continue;
            };
            reject_unknown_keys(
                reference,
                &["requirement_id", "file", "test_name"],
                "verification ref",
                &mut errors,
            );
            let requirement = match reference.get("requirement_id") {
                Some(value) => text(value, "verification_ref.requirement_id").unwrap_or(""),
                None => "",
            };
            let file = match reference.get("file") {
                Some(value) => text(value, "verification_ref.file").unwrap_or(""),
                None => "",
            };
            let test_name = match reference.get("test_name") {
                Some(value) => text(value, "verification_ref.test_name").unwrap_or(""),
                None => "",
            };
            if requirement.is_empty() || file.is_empty() || test_name.is_empty() {
                errors.push(format!(
                    "hazard {hazard_id}: verification ref is incomplete"
                ));
                continue;
            }
            if !mitigation_ids.iter().any(|id| id == requirement) {
                errors.push(format!(
                    "hazard {hazard_id}: verification ref requirement is not a mitigation"
                ));
            }
            let held = refs_of.entry(requirement).or_default();
            *held += 1;
            if *held == MAX_VERIFICATION_REFS_PER_REQUIREMENT + 1 {
                errors.push(format!(
                    "hazard {hazard_id}: verification_refs cap exceeded for {requirement} (maximum {MAX_VERIFICATION_REFS_PER_REQUIREMENT})"
                ));
            }
            let exists = report.covered.get(requirement).is_some_and(|tests| {
                tests
                    .iter()
                    .any(|item| !item.proof && item.file == file && item.name == test_name)
            });
            let data_run = !exists
                && report.data_run.get(requirement).is_some_and(|tests| {
                    tests
                        .iter()
                        .any(|item| item.file == file && item.name == test_name)
                });
            if data_run {
                notes.push(format!(
                    "data-run evidence: {hazard_id}, {requirement}, {file}::{test_name}"
                ));
            } else if !exists {
                errors.push(format!("hazard {hazard_id}: {file}::{test_name} is not a linked test for {requirement}"));
            }
        }
        let proof_refs = match hazard.get("proof_refs").and_then(array) {
            Some(refs) if refs.len() <= MAX_REFS_PER_HAZARD => refs,
            Some(_) => {
                errors.push(format!("hazard {hazard_id}: proof_refs cap exceeded"));
                &[]
            }
            None => {
                errors.push(format!("hazard {hazard_id}: proof_refs must be an array"));
                &[]
            }
        };
        for (ref_index, ref_value) in proof_refs.iter().enumerate() {
            let Some(reference) = object(ref_value) else {
                errors.push(format!(
                    "hazard {hazard_id}: proof_refs[{ref_index}] must be an object"
                ));
                continue;
            };
            reject_unknown_keys(
                reference,
                &["requirement_id", "file", "proof_name"],
                "proof ref",
                &mut errors,
            );
            let requirement = text_field(reference, "requirement_id").unwrap_or("");
            let file = text_field(reference, "file").unwrap_or("");
            let proof_name = text_field(reference, "proof_name").unwrap_or("");
            if requirement.is_empty() || file.is_empty() || proof_name.is_empty() {
                errors.push(format!("hazard {hazard_id}: proof ref is incomplete"));
                continue;
            }
            if !mitigation_ids.iter().any(|id| id == requirement) {
                errors.push(format!(
                    "hazard {hazard_id}: proof ref requirement is not a mitigation"
                ));
            }
            let exists = report.covered.get(requirement).is_some_and(|refs| {
                refs.iter()
                    .any(|item| item.proof && item.file == file && item.name == proof_name)
            });
            if !exists {
                errors.push(format!("hazard {hazard_id}: {file}::{proof_name} is not a linked proof for {requirement}"));
            }
        }
    }
    for requirement in &requirements {
        if !linked_requirements.contains(requirement) {
            errors.push(format!(
                "safety requirement {requirement} has no hazard link"
            ));
        }
    }
    let mut source_errors = check_source_refs(log);
    errors.append(&mut source_errors);
    errors.sort();
    errors
}

fn disposition_rows<'a>(
    log: &'a BTreeMap<String, JsonValue>,
    key: &str,
    allowed_keys: &[&str],
    cap: usize,
    errors: &mut Vec<String>,
) -> Vec<&'a BTreeMap<String, JsonValue>> {
    let Some(values) = log.get(key).and_then(array) else {
        errors.push(format!("{key} must be an array"));
        return Vec::new();
    };
    if values.len() > cap {
        errors.push(format!("{key} cap exceeded"));
        return Vec::new();
    }
    let mut rows = Vec::with_capacity(values.len());
    for (index, value) in values.iter().enumerate() {
        let Some(row) = object(value) else {
            errors.push(format!("{key}[{index}] must be an object"));
            continue;
        };
        reject_unknown_keys(row, allowed_keys, key, errors);
        rows.push(row);
    }
    rows
}

fn text_field<'a>(object: &'a BTreeMap<String, JsonValue>, name: &str) -> Option<&'a str> {
    object.get(name).and_then(|value| match value {
        JsonValue::String(value) => Some(value.as_str()),
        _ => None,
    })
}

fn check_source_refs(log: &BTreeMap<String, JsonValue>) -> Vec<String> {
    let mut errors = Vec::new();
    let Some(hazards) = log.get("hazards").and_then(array) else {
        return errors;
    };
    for (index, value) in hazards.iter().enumerate() {
        let Some(hazard) = object(value) else {
            continue;
        };
        let hazard_id = text_field(hazard, "id").unwrap_or("");
        match hazard.get("source_refs").and_then(array) {
            Some(refs) if !refs.is_empty() && refs.len() <= MAX_REFS_PER_HAZARD => {
                for (ref_index, source) in refs.iter().enumerate() {
                    let Some(source) = object(source) else {
                        errors.push(format!(
                            "hazard {hazard_id}: source_refs[{ref_index}] must be an object"
                        ));
                        continue;
                    };
                    reject_unknown_keys(
                        source,
                        &["document", "locator"],
                        "source ref",
                        &mut errors,
                    );
                    if text_field(source, "document").is_none_or(str::is_empty)
                        || text_field(source, "locator").is_none_or(str::is_empty)
                    {
                        errors.push(format!(
                            "hazard {hazard_id}: source ref needs document and locator"
                        ));
                    }
                }
            }
            _ => errors.push(format!(
                "hazards[{index}] {hazard_id}: source_refs must be nonempty and bounded"
            )),
        }
    }
    errors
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

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct TempRoot(std::path::PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let suffix = NEXT.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir()
                .join(format!("oa-hazard-trace-{}-{suffix}", std::process::id()));
            fs::create_dir_all(path.join("docs/safety")).unwrap();
            fs::create_dir_all(path.join("tests")).unwrap();
            fs::create_dir_all(path.join("docs/requirements")).unwrap();
            fs::write(
                path.join("docs/requirements/area.md"),
                "- **OA-AAA-001** synthetic safety requirement\n",
            )
            .unwrap();
            fs::write(
                path.join("tests/safety.rs"),
                "// REQ: OA-AAA-001\n#[test]\nfn safety_fixture() {}\n",
            )
            .unwrap();
            Self(path)
        }

        fn log_dir(&self) -> std::path::PathBuf {
            self.0.join(HAZARD_LOG_PATH)
        }

        fn put(&self, relative: &str, content: &[u8]) {
            let path = self.log_dir().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        /// Writes a single-document fixture in the folder layout: each entry of the moved lists to
        /// its own file, the rest to log.json. `safety_requirement_ids` is derived on load.
        fn write_log(&self, content: &str) {
            let _ = fs::remove_dir_all(self.log_dir());
            let JsonValue::Object(mut log) = parse_document(content.as_bytes()).unwrap() else {
                panic!("fixture must be an object");
            };
            log.remove(DERIVED_KEY);
            for (folder, key) in LISTS {
                let Some(JsonValue::Array(items)) = log.remove(key) else {
                    continue;
                };
                for item in items {
                    let id = text_field(object(&item).unwrap(), "id")
                        .unwrap()
                        .to_string();
                    self.put(&format!("{folder}/{id}.json"), dump(&item).as_bytes());
                }
            }
            self.put(LOG_FILE, dump(&JsonValue::Object(log)).as_bytes());
        }

        fn load(&self) -> Result<JsonValue, Vec<String>> {
            load_log(&self.0)
        }

        fn error(&self) -> String {
            self.load().unwrap_err().join("\n")
        }

        /// Bytes in every file of the log folder, and the number of files.
        fn size(&self) -> (usize, usize) {
            fn walk(path: &Path, total: &mut (usize, usize)) {
                for item in fs::read_dir(path).unwrap() {
                    let item = item.unwrap().path();
                    if item.is_dir() {
                        walk(&item, total);
                    } else {
                        total.0 += fs::metadata(&item).unwrap().len() as usize;
                        total.1 += 1;
                    }
                }
            }
            let mut total = (0, 0);
            walk(&self.log_dir(), &mut total);
            total
        }

        /// Adds open-item files of `{"id":"pad-N"}` plus spaces until the log is `bytes` in all.
        fn pad_total_to(&self, bytes: usize) {
            let extra = bytes - self.size().0;
            let files = extra.div_ceil(MAX_FILE_BYTES);
            for index in 0..files {
                let size = extra / files + usize::from(index < extra % files);
                let mut content = format!("{{\"id\":\"pad-{index}\"}}").into_bytes();
                content.resize(size, b' ');
                self.put(&format!("open-items/pad-{index}.json"), &content);
            }
            assert_eq!(self.size().0, bytes);
        }
    }

    fn dump(value: &JsonValue) -> String {
        match value {
            JsonValue::Null => "null".to_string(),
            JsonValue::Bool(value) => value.to_string(),
            JsonValue::Number(value) => value.clone(),
            JsonValue::String(value) => {
                format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
            }
            JsonValue::Array(values) => {
                let items: Vec<String> = values.iter().map(dump).collect();
                format!("[{}]", items.join(","))
            }
            JsonValue::Object(values) => {
                let items: Vec<String> = values
                    .iter()
                    .map(|(key, value)| {
                        format!("{}:{}", dump(&JsonValue::String(key.clone())), dump(value))
                    })
                    .collect();
                format!("{{{}}}", items.join(","))
            }
        }
    }

    fn ids(log: &JsonValue, key: &str) -> Vec<String> {
        let Some(JsonValue::Array(items)) = object(log).unwrap().get(key) else {
            panic!("{key} missing");
        };
        items
            .iter()
            .map(|item| text_field(object(item).unwrap(), "id").unwrap().to_string())
            .collect()
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> String {
        r#"{
          "schema":"openatca.hazard-log",
          "version":1,
          "assessment_status":"DRAFT_NOT_ASSESSED",
          "coverage_status":"DECLARED_FUNCTION_SCOPE_ONLY",
          "safety_requirement_ids":["OA-AAA-001"],
          "safety_requirement_assessments":[{"id":"OA-AAA-001","function":"synthetic","hazard_id":"HZ-SYN-1","rationale":"Synthetic requirement-to-hazard assessment."}],
          "non_safety_requirement_assessments":[],
          "unresolved_requirement_assessments":[],
          "withdrawn_requirement_assessments":[],
          "unclassified_requirement_policy":{"classification":"unresolved","function":"unassigned","rationale":"synthetic fixture"},
          "hazards":[{
            "id":"HZ-SYN-1",
            "function":"synthetic",
            "cause":"synthetic input fault",
            "effect":"synthetic test effect",
            "severity_class":"Major",
            "severity_status":"engineering_candidate",
            "severity_rationale":"synthetic fixture only",
            "mitigation_requirement_ids":["OA-AAA-001"],
            "source_refs":[{"document":"synthetic","locator":"fixture"}],
            "verification_refs":[{"requirement_id":"OA-AAA-001","file":"tests/safety.rs","test_name":"safety_fixture"}]
            ,"proof_refs":[]
          }]
        }"#
        .to_string()
    }

    fn fixture_with_verification_count(count: usize) -> String {
        let reference = r#"{"requirement_id":"OA-AAA-001","file":"tests/safety.rs","test_name":"safety_fixture"}"#;
        let refs = std::iter::repeat_n(reference, count)
            .collect::<Vec<_>>()
            .join(",");
        fixture().replace(
            &format!("\"verification_refs\":[{reference}]"),
            &format!("\"verification_refs\":[{refs}]"),
        )
    }

    /// [`fixture`] with the hazard mitigated by each of `ids`, verified by `refs`.
    fn fixture_with_requirements(ids: &[String], refs: &str) -> String {
        let quoted: Vec<String> = ids.iter().map(|id| format!("\"{id}\"")).collect();
        let assessments: Vec<String> = ids
            .iter()
            .map(|id| format!(r#"{{"id":"{id}","function":"synthetic","hazard_id":"HZ-SYN-1","rationale":"synthetic"}}"#))
            .collect();
        let quoted = quoted.join(",");
        let assessed = format!(
            "\"safety_requirement_assessments\":[{}],",
            assessments.join(",")
        );
        let log = fixture_with_verification_count(1)
            .replace(
                "\"safety_requirement_ids\":[\"OA-AAA-001\"]",
                &format!("\"safety_requirement_ids\":[{quoted}]"),
            )
            .replace(
                "\"mitigation_requirement_ids\":[\"OA-AAA-001\"]",
                &format!("\"mitigation_requirement_ids\":[{quoted}]"),
            );
        let from = log.find("\"safety_requirement_assessments\"").unwrap();
        let to = log.find("\"non_safety_requirement_assessments\"").unwrap();
        let log = format!("{}{assessed}{}", &log[..from], &log[to..]);
        let from = log.find("\"verification_refs\"").unwrap();
        let to = log
            .find(",\"proof_refs\"")
            .unwrap_or_else(|| log.find("\"proof_refs\"").unwrap());
        format!(
            "{}\"verification_refs\":[{refs}]\n            {}",
            &log[..from],
            &log[to..]
        )
    }

    // REQ: OA-MIG-602
    #[test]
    fn declared_hazard_requirement_and_test_links_resolve() {
        let root = TempRoot::new();
        root.write_log(&fixture());
        assert!(check(&root.0).is_empty());
    }

    // REQ: OA-MIG-602
    #[test]
    fn a_data_run_verification_ref_is_accepted_and_noted_on_its_own_line() {
        let root = TempRoot::new();
        fs::write(
            root.0.join("tests/safety.rs"),
            "// REQ: OA-AAA-001\n#[test]\n#[ignore = \"needs OPENATCA_DATA real data\"]\nfn safety_fixture() {}\n",
        )
        .unwrap();
        root.write_log(&fixture());
        let (errors, notes) = check_with_notes(&root.0);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            notes,
            ["data-run evidence: HZ-SYN-1, OA-AAA-001, tests/safety.rs::safety_fixture"]
        );
        // A different ignore reason is not evidence at all.
        fs::write(
            root.0.join("tests/safety.rs"),
            "// REQ: OA-AAA-001\n#[test]\n#[ignore = \"slow\"]\nfn safety_fixture() {}\n",
        )
        .unwrap();
        let (errors, notes) = check_with_notes(&root.0);
        assert!(!errors.is_empty() && notes.is_empty());
    }

    // REQ: OA-MIG-602
    #[test]
    fn historical_non_safety_is_accepted_without_current_safety_credit() {
        let root = TempRoot::new();
        fs::write(
            root.0.join("docs/requirements/area.md"),
            "- **OA-AAA-001** HISTORICAL SOURCE ONLY: old offline clause\n- **OA-BBB-001** active safety clause\n",
        )
        .unwrap();
        let source = "// REQ: OA-AAA-001, OA-BBB-001\n#[test]\nfn safety_fixture() {}\n";
        fs::write(root.0.join("tests/safety.rs"), source).unwrap();
        let log = fixture()
            .replace("OA-AAA-001", "OA-BBB-001")
            .replace(
                "\"non_safety_requirement_assessments\":[]",
                "\"non_safety_requirement_assessments\":[{\"id\":\"OA-AAA-001\",\"function\":\"historical\",\"rationale\":\"offline source only\",\"register_clause\":\"historical\"}]",
            );
        root.write_log(&log);
        assert!(check(&root.0).is_empty());

        // Crediting the historical ID as safety means moving its row to the safety folder.
        let current_credit = log
            .replace(
                "\"non_safety_requirement_assessments\":[{\"id\":\"OA-AAA-001\",\"function\":\"historical\",\"rationale\":\"offline source only\",\"register_clause\":\"historical\"}]",
                "\"non_safety_requirement_assessments\":[]",
            )
            .replace(
                "\"safety_requirement_assessments\":[{",
                "\"safety_requirement_assessments\":[{\"id\":\"OA-AAA-001\",\"function\":\"historical\",\"hazard_id\":\"HZ-SYN-1\",\"rationale\":\"credited\"},{",
            );
        root.write_log(&current_credit);
        assert!(check(&root.0).iter().any(|error| {
            error == "safety requirement OA-AAA-001 is not an active register ID"
        }));
    }

    // REQ: OA-MIG-602
    #[test]
    fn verification_reference_cap_accepts_64_of_a_requirement_and_refuses_65() {
        let root = TempRoot::new();
        root.write_log(&fixture_with_verification_count(
            MAX_VERIFICATION_REFS_PER_REQUIREMENT,
        ));
        assert!(check(&root.0).is_empty());

        root.write_log(&fixture_with_verification_count(
            MAX_VERIFICATION_REFS_PER_REQUIREMENT + 1,
        ));
        assert!(check(&root.0)
            .iter()
            .any(|error| error
                .contains("verification_refs cap exceeded for OA-AAA-001 (maximum 64)")));
    }

    // Derivation: the cap is of each requirement. Five requirements with 64 refs each, 320 on the
    // hazard, are all accepted.
    // REQ: OA-MIG-602
    #[test]
    fn a_hazard_holds_more_refs_than_the_cap_of_one_requirement() {
        let root = TempRoot::new();
        let ids: Vec<String> = (1..=5).map(|n| format!("OA-AAA-00{n}")).collect();
        let register: String = ids
            .iter()
            .map(|id| format!("- **{id}** synthetic safety requirement\n"))
            .collect();
        fs::write(root.0.join("docs/requirements/area.md"), register).unwrap();
        let tags = format!(
            "// REQ: {}\n#[test]\nfn safety_fixture() {{}}\n",
            ids.join(", ")
        );
        fs::write(root.0.join("tests/safety.rs"), tags).unwrap();
        let refs: Vec<String> = ids
            .iter()
            .flat_map(|id| {
                let one = format!(
                    r#"{{"requirement_id":"{id}","file":"tests/safety.rs","test_name":"safety_fixture"}}"#
                );
                std::iter::repeat_n(one, MAX_VERIFICATION_REFS_PER_REQUIREMENT)
            })
            .collect();
        root.write_log(&fixture_with_requirements(&ids, &refs.join(",")));
        let errors = check(&root.0);
        assert!(errors.is_empty(), "{errors:?}");
    }

    // REQ: OA-MIG-602
    #[test]
    fn proof_only_requirement_uses_a_proof_ref_and_hazard_keeps_a_direct_test() {
        let root = TempRoot::new();
        fs::write(
            root.0.join("docs/requirements/area.md"),
            "- **OA-AAA-001** synthetic safety requirement\n- **OA-BBB-001** proof-backed safety requirement\n",
        )
        .unwrap();
        fs::write(
            root.0.join("tests/safety.rs"),
            "// REQ: OA-AAA-001\n#[test]\nfn safety_fixture() {}\n",
        )
        .unwrap();
        fs::create_dir_all(root.0.join("crates/oa-fix/src")).unwrap();
        fs::write(
            root.0.join("crates/oa-fix/src/proofs.rs"),
            "// REQ: OA-BBB-001\n#[kani::proof]\nfn proof_fixture() {}\n",
        )
        .unwrap();
        fs::create_dir_all(root.0.join("tools")).unwrap();
        fs::write(
            root.0.join("tools/rust_proofs.json"),
            r#"{"proofs":[{"package":"oa-fix","harness":"p::proof_fixture","enabled":true}]}"#,
        )
        .unwrap();
        let mut log = fixture();
        log = log
            .replace("\"OA-AAA-001\"],", "\"OA-AAA-001\",\"OA-BBB-001\"],")
            .replace(
                "\"safety_requirement_assessments\":[{\"id\":\"OA-AAA-001\",\"function\":\"synthetic\",\"hazard_id\":\"HZ-SYN-1\",\"rationale\":\"Synthetic requirement-to-hazard assessment.\"}]",
                "\"safety_requirement_assessments\":[{\"id\":\"OA-AAA-001\",\"function\":\"synthetic\",\"hazard_id\":\"HZ-SYN-1\",\"rationale\":\"Synthetic requirement-to-hazard assessment.\"},{\"id\":\"OA-BBB-001\",\"function\":\"synthetic\",\"hazard_id\":\"HZ-SYN-1\",\"rationale\":\"Synthetic proof-backed requirement-to-hazard assessment.\"}]",
            )
            .replace(
                "\"proof_refs\":[]",
                "\"proof_refs\":[{\"requirement_id\":\"OA-BBB-001\",\"file\":\"crates/oa-fix/src/proofs.rs\",\"proof_name\":\"proof_fixture\"}]",
            );
        root.write_log(&log);
        assert!(check(&root.0).is_empty());
    }

    // REQ: OA-MIG-602
    #[test]
    fn withdrawn_register_clause_requires_a_separate_source_bound_disposition() {
        let root = TempRoot::new();
        fs::write(
            root.0.join("docs/requirements/area.md"),
            "- **OA-AAA-001** WITHDRAWN: replaced by OA-CCC-001\n- **OA-BBB-001** active requirement\n- **OA-CCC-001** HISTORICAL SOURCE ONLY: archived replacement\n",
        )
        .unwrap();
        fs::write(
            root.0.join("tests/safety.rs"),
            "// REQ: OA-BBB-001\n#[test]\nfn safety_fixture() {}\n",
        )
        .unwrap();
        let log = fixture()
            .replace("OA-AAA-001", "OA-BBB-001")
            .replace(
                "\"withdrawn_requirement_assessments\":[]",
                "\"withdrawn_requirement_assessments\":[{\"id\":\"OA-AAA-001\",\"source_document\":\"docs/requirements/area.md\",\"source_clause\":\"WITHDRAWN: replaced by OA-CCC-001\",\"superseded_by\":[\"OA-CCC-001\"],\"rationale\":\"Register marks the clause withdrawn and names the replacement.\"}]",
            );
        root.write_log(&log);
        assert!(check(&root.0).is_empty());
        root.write_log(&log.replace(
            "OA-CCC-001\"],\"rationale",
            "OA-NOT-ACTIVE-001\"],\"rationale",
        ));
        assert!(check(&root.0)
            .iter()
            .any(|error| error.contains("replacement OA-NOT-ACTIVE-001 is not active")));
    }

    // REQ: OA-MIG-602
    #[test]
    fn missing_hazard_link_and_wrong_test_refuse() {
        let root = TempRoot::new();
        let invalid = fixture().replace("safety_fixture", "not_a_test").replace(
            "\"mitigation_requirement_ids\":[\"OA-AAA-001\"]",
            "\"mitigation_requirement_ids\":[]",
        );
        root.write_log(&invalid);
        let errors = check(&root.0);
        assert!(errors
            .iter()
            .any(|error| error.contains("at least one requirement")));
        assert!(errors.iter().any(|error| error.contains("no hazard link")));
        assert!(errors
            .iter()
            .any(|error| error.contains("is not a linked test")));

        // Keep every other field valid so removing the assessment-to-hazard consistency guard
        // makes this same test fail.
        let mismatched_hazard =
            fixture().replace("\"hazard_id\":\"HZ-SYN-1\"", "\"hazard_id\":\"HZ-OTHER-1\"");
        root.write_log(&mismatched_hazard);
        let errors = check(&root.0);
        assert!(errors
            .iter()
            .any(|error| { error.contains("assessment for OA-AAA-001 names a different hazard") }));

        // Keep the log and hazard links internally coherent, but make its safety requirement
        // absent from the active register so removing the active-requirement guard is detected.
        fs::write(
            root.0.join("docs/requirements/area.md"),
            "- **OA-BBB-001** unrelated active requirement\n",
        )
        .unwrap();
        root.write_log(&fixture());
        let errors = check(&root.0);
        assert!(errors.iter().any(|error| {
            error.contains("safety assessment OA-AAA-001 is not an active requirement")
        }));

        // The declared safety IDs are the files of requirements/safety, so the declared-ID check
        // fires with the assessment check when that ID is not in the register.
        fs::write(
            root.0.join("docs/requirements/area.md"),
            "- **OA-BBB-001** unrelated active requirement\n",
        )
        .unwrap();
        let declared_id_inactive = fixture();
        root.write_log(&declared_id_inactive);
        let errors = check(&root.0);
        assert!(errors
            .iter()
            .any(|error| error == "safety requirement OA-AAA-001 is not an active register ID"));
    }

    // REQ: OA-MIG-602
    #[test]
    fn parser_rejects_duplicate_fields() {
        let duplicate = JsonParser::new(br#"{"a":1,"a":2}"#).parse();
        assert!(duplicate.is_err());
    }

    // REQ: OA-MIG-602
    #[test]
    fn a_file_of_exactly_the_per_file_cap_is_accepted_and_one_byte_more_refused() {
        let root = TempRoot::new();
        root.write_log(&fixture());
        let mut hazard = fs::read(root.log_dir().join("hazards/HZ-SYN-1.json")).unwrap();
        hazard.resize(MAX_FILE_BYTES, b' ');
        root.put("hazards/HZ-SYN-1.json", &hazard);
        assert!(root.load().is_ok());
        assert!(check(&root.0).is_empty());
        hazard.push(b' ');
        root.put("hazards/HZ-SYN-1.json", &hazard);
        let error = root.error();
        assert!(error.contains("HZ-SYN-1.json") && error.contains("file limit"));
    }

    // REQ: OA-MIG-602
    #[test]
    fn a_log_of_exactly_the_total_cap_is_accepted_and_one_byte_more_refused() {
        let root = TempRoot::new();
        root.write_log(&fixture());
        root.pad_total_to(MAX_TOTAL_BYTES);
        assert!(root.load().is_ok());
        let root = TempRoot::new();
        root.write_log(&fixture());
        root.pad_total_to(MAX_TOTAL_BYTES + 1);
        assert!(root.error().contains("total limit"));
    }

    // REQ: OA-MIG-602
    #[test]
    fn exactly_the_file_count_cap_is_accepted_and_one_file_more_refused() {
        let root = TempRoot::new();
        root.write_log(&fixture());
        for index in 0..MAX_FILES - root.size().1 {
            root.put(
                &format!("open-items/n{index}.json"),
                format!("{{\"id\":\"n{index}\"}}").as_bytes(),
            );
        }
        assert_eq!(root.size().1, MAX_FILES);
        assert!(root.load().is_ok());
        root.put("open-items/one-more.json", br#"{"id":"one-more"}"#);
        assert!(root.error().contains("file limit"));
    }

    // REQ: OA-MIG-602
    #[test]
    fn only_id_json_files_and_the_fixed_folders_belong_in_the_log() {
        let root = TempRoot::new();
        root.write_log(&fixture());
        for name in [
            "hazards/notes.txt",
            "hazards/.json",
            "hazards/bad id.json",
            "hazards/-x.json",
        ] {
            root.put(name, b"{}");
            let error = root.error();
            assert!(
                error.contains(name) && error.contains("only <id>.json files belong here"),
                "{name}: {error}"
            );
            fs::remove_file(root.log_dir().join(name)).unwrap();
        }
        assert!(root.load().is_ok());
        for name in ["extras/x.json", "requirements/other/x.json", "stray.json"] {
            root.put(name, b"{}");
            let error = root.error();
            assert!(
                error.contains("not part of the hazard log layout"),
                "{name}: {error}"
            );
            let path = root.log_dir().join(name);
            if name == "stray.json" {
                fs::remove_file(path).unwrap();
            } else {
                fs::remove_dir_all(path.parent().unwrap()).unwrap();
            }
        }
        assert!(root.load().is_ok());
    }

    // REQ: OA-MIG-602
    #[test]
    fn an_id_that_does_not_match_its_file_name_is_refused() {
        let root = TempRoot::new();
        root.write_log(&fixture());
        root.put("hazards/HZ-OTHER.json", br#"{"id":"HZ-SYN-2"}"#);
        let error = root.error();
        assert!(error.contains("HZ-OTHER.json") && error.contains("id must match the file name"));
        root.put("hazards/HZ-OTHER.json", br#"{"function":"no id"}"#);
        assert!(root.error().contains("id must match the file name"));
        root.put("hazards/HZ-OTHER.json", b"[]");
        assert!(root.error().contains("must be a JSON object"));
    }

    // REQ: OA-MIG-602
    #[test]
    fn the_same_id_under_two_requirement_classes_is_refused() {
        let root = TempRoot::new();
        root.write_log(&fixture());
        root.put(
            "requirements/non-safety/OA-AAA-001.json",
            br#"{"id":"OA-AAA-001"}"#,
        );
        let error = root.error();
        assert!(error.contains("non-safety/OA-AAA-001.json"));
        assert!(error.contains("OA-AAA-001 is also in requirements/safety"));
    }

    // REQ: OA-MIG-602
    #[test]
    fn list_keys_and_the_derived_id_list_are_refused_inside_log_json() {
        let root = TempRoot::new();
        root.write_log(&fixture());
        for (_, key) in LISTS {
            root.put(LOG_FILE, format!("{{\"{key}\":[]}}").as_bytes());
            let error = root.error();
            assert!(
                error.contains("log.json")
                    && error.contains(&format!("{key} belongs in its own files")),
                "{key}: {error}"
            );
        }
        root.put(LOG_FILE, br#"{"safety_requirement_ids":["OA-AAA-001"]}"#);
        let error = root.error();
        assert!(error.contains("log.json") && error.contains("safety_requirement_ids comes from"));
    }

    // REQ: OA-MIG-602
    #[test]
    fn entries_come_back_in_id_order_not_file_name_order() {
        let root = TempRoot::new();
        root.write_log(&fixture());
        // By file name "a-b.json" sorts before "a.json" ('-' is below '.'); by id "a" comes first.
        for id in ["b", "a-b", "a"] {
            root.put(
                &format!("open-items/{id}.json"),
                format!("{{\"id\":\"{id}\"}}").as_bytes(),
            );
        }
        let log = root.load().unwrap();
        assert_eq!(ids(&log, "open_items"), ["a", "a-b", "b"]);
    }

    // REQ: OA-MIG-602
    #[test]
    fn a_missing_unresolved_folder_gives_an_empty_list_and_safety_ids_are_derived() {
        let root = TempRoot::new();
        root.write_log(&fixture());
        assert!(!root.log_dir().join("requirements/unresolved").exists());
        let log = root.load().unwrap();
        assert!(ids(&log, "unresolved_requirement_assessments").is_empty());
        assert_eq!(
            object(&log)
                .unwrap()
                .get("safety_requirement_ids")
                .and_then(array)
                .map(<[_]>::len),
            Some(1)
        );
        root.put(
            "requirements/safety/OA-ZZZ-001.json",
            br#"{"id":"OA-ZZZ-001"}"#,
        );
        root.put(
            "requirements/safety/OA-AAA-000.json",
            br#"{"id":"OA-AAA-000"}"#,
        );
        let log = root.load().unwrap();
        assert_eq!(
            ids(&log, "safety_requirement_assessments"),
            ["OA-AAA-000", "OA-AAA-001", "OA-ZZZ-001"]
        );
        let Some(JsonValue::Array(derived)) = object(&log).unwrap().get("safety_requirement_ids")
        else {
            panic!("derived ids missing");
        };
        let derived: Vec<&str> = derived
            .iter()
            .map(|id| match id {
                JsonValue::String(id) => id.as_str(),
                _ => "",
            })
            .collect();
        assert_eq!(derived, ["OA-AAA-000", "OA-AAA-001", "OA-ZZZ-001"]);
    }

    // REQ: OA-MIG-602
    #[cfg(unix)]
    #[test]
    fn a_symlinked_file_or_folder_is_refused() {
        let root = TempRoot::new();
        root.write_log(&fixture());
        let elsewhere = root.0.join("elsewhere.json");
        fs::copy(root.log_dir().join("hazards/HZ-SYN-1.json"), &elsewhere).unwrap();
        let link = root.log_dir().join("hazards/HZ-SYN-1.json");
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        let error = root.error();
        assert!(error.contains("HZ-SYN-1.json") && error.contains("must be a regular file"));
        fs::remove_file(&link).unwrap();
        fs::copy(&elsewhere, &link).unwrap();
        assert!(root.load().is_ok());
        let folder = root.log_dir().join("open-items");
        fs::create_dir_all(root.0.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink(root.0.join("elsewhere"), &folder).unwrap();
        assert!(root.error().contains("must be a folder"));
    }

    // REQ: OA-MIG-602
    #[test]
    fn unsupported_schema_version_is_refused() {
        let root = TempRoot::new();
        root.write_log(&fixture().replace("\"version\":1", "\"version\":2"));
        assert!(check(&root.0)
            .iter()
            .any(|error| error.contains("version must be exactly 1")));
    }
}
