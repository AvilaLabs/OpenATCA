//! One reader for Rust test items, shared by the accreditation checker and the traceability tags.
//!
//! [`scan_items`] blanks comments and string literals, then lists every `fn` with the attributes
//! that make it a test or a Kani proof harness and whether it can ever run: an item, module or file
//! `cfg` gate other than `cfg(test)` is unverified, and `#[ignore]` is recorded apart. Both
//! [`crate::accreditation`] (cited tests exist) and [`crate::parse_tags`] (tags land on tests)
//! call it, so the two cannot disagree about what a test is.

/// A `fn` item and what its attributes make it.
#[derive(Debug, Clone, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct FnItem {
    pub name: String,
    /// 1-based line of the item's first attribute, or of the `fn` when it has none.
    pub first_line: usize,
    /// Carries `#[test]`.
    pub test: bool,
    /// Carries `#[kani::proof]`.
    pub proof: bool,
    /// Carries `#[ignore]`, with or without a reason.
    pub ignored: bool,
    /// 1-based line where the `#[ignore]` attribute starts (the reason text is in the raw source).
    pub ignore_line: Option<usize>,
    /// 1-based line of the `fn` itself.
    pub fn_line: usize,
    /// Every `cfg` gate other than `cfg(test)` on the item, an enclosing module or the file.
    pub gates: Vec<String>,
}

impl FnItem {
    /// True when the item is a test or proof harness that a plain run can reach.
    pub fn runs(&self) -> bool {
        (self.test || self.proof) && !self.dead() && !self.ignored
    }

    /// True when any gate is unverified: the accreditation rule, which trusts nothing but `cfg(test)`.
    pub fn gated(&self) -> bool {
        !self.gates.is_empty()
    }

    /// True when a gate can never be true (`cfg(any())`, `cfg(not(all()))`), so the item is
    /// compiled out of every build. Gates such as `cfg(kani)` or a target gate may be true
    /// somewhere, so they do not make an item dead.
    pub fn dead(&self) -> bool {
        self.gates.iter().any(|gate| cfg_is_never_true(gate))
    }
}

fn fn_name_after_qualifiers(declaration: &str) -> Option<&str> {
    let mut rest = declaration;
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("pub") {
            let after = after.trim_start();
            rest = match after.strip_prefix('(') {
                Some(inner) => inner.split_once(')').map_or("", |(_, tail)| tail),
                None => after,
            };
            continue;
        }
        let stripped = ["async ", "unsafe ", "const "]
            .iter()
            .find_map(|word| rest.strip_prefix(word));
        match stripped {
            Some(tail) => rest = tail,
            None => break,
        }
    }
    let name = rest
        .strip_prefix("fn ")?
        .trim_start()
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .next()
        .unwrap_or("");
    (!name.is_empty()).then_some(name)
}

fn is_ignore_attribute(attribute: &str) -> bool {
    let compact: String = attribute
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    compact == "#[ignore]" || compact.starts_with("#[ignore=")
}

/// Every `fn` in `source` (comments and string literals ignored), in order.
pub fn scan_items(source: &str) -> Vec<FnItem> {
    let sanitized = strip_comments_and_literals(source);
    let mut items = Vec::new();
    let mut attributes = Vec::<String>::new();
    let mut attribute_lines = Vec::<usize>::new();
    let mut attribute_line = 0usize;
    let mut run_start: Option<usize> = None;
    let mut pending_attribute: Option<String> = None;
    let mut depth = 0usize;
    let mut module_gates = Vec::<(usize, Vec<String>)>::new();
    let mut file_gates = Vec::<String>::new();
    for (index, line) in sanitized.lines().enumerate() {
        let line_number = index + 1;
        let mut declaration = line.trim_start();
        loop {
            let (attribute, previous_length) = match pending_attribute.take() {
                Some(mut pending) => {
                    let previous_length = pending.len();
                    pending.push_str(declaration);
                    (pending, previous_length)
                }
                None if declaration.starts_with("#[") || declaration.starts_with("#![") => {
                    attribute_line = line_number;
                    if !declaration.starts_with("#![") {
                        run_start.get_or_insert(line_number);
                    }
                    (declaration.to_owned(), 0)
                }
                None => break,
            };
            let Some(close) = attribute.find(']') else {
                pending_attribute = Some(attribute);
                declaration = "";
                break;
            };
            let inner = attribute.starts_with("#![");
            let attr_text = attribute.get(..=close).unwrap_or("").to_owned();
            if inner {
                if cfg_is_unverified_gate(&attr_text) {
                    file_gates.push(attr_text);
                }
            } else {
                attributes.push(attr_text);
                attribute_lines.push(attribute_line);
            }
            let consumed_current = close.saturating_add(1).saturating_sub(previous_length);
            declaration = declaration
                .get(consumed_current..)
                .unwrap_or("")
                .trim_start();
            if !declaration.starts_with("#[") && !declaration.starts_with("#![") {
                break;
            }
        }
        if declaration.is_empty() {
            continue;
        }
        let own_gates: Vec<String> = attributes
            .iter()
            .filter(|attribute| cfg_is_unverified_gate(attribute))
            .cloned()
            .collect();
        let mut gates = file_gates.clone();
        for (base, inherited) in &module_gates {
            if depth > *base {
                gates.extend(inherited.iter().cloned());
            }
        }
        gates.extend(own_gates.iter().cloned());
        if let Some(name) = fn_name_after_qualifiers(declaration) {
            items.push(FnItem {
                name: name.to_string(),
                first_line: run_start.unwrap_or(line_number),
                test: attributes.iter().any(|attribute| attribute == "#[test]"),
                proof: attributes
                    .iter()
                    .any(|attribute| attribute == "#[kani::proof]"),
                ignored: attributes
                    .iter()
                    .any(|attribute| is_ignore_attribute(attribute)),
                ignore_line: attributes
                    .iter()
                    .position(|attribute| is_ignore_attribute(attribute))
                    .and_then(|at| attribute_lines.get(at).copied()),
                fn_line: line_number,
                gates,
            });
        }
        let module_has_unverified_gate = module_opens_scope(declaration) && !own_gates.is_empty();
        attributes.clear();
        attribute_lines.clear();
        run_start = None;
        let open = line.bytes().filter(|byte| *byte == b'{').count();
        let close = line.bytes().filter(|byte| *byte == b'}').count();
        if module_has_unverified_gate && open > close {
            module_gates.push((depth, own_gates));
        }
        depth = depth.saturating_add(open).saturating_sub(close);
        module_gates.retain(|(base, _)| depth > *base);
    }
    items
}

/// The first line after `line` (1-based) that holds code once comments are blanked, if any.
pub fn next_code_line(source: &str, line: usize) -> Option<usize> {
    let sanitized = strip_comments_and_literals(source);
    sanitized
        .lines()
        .enumerate()
        .skip(line)
        .find(|(_, text)| !text.trim().is_empty())
        .map(|(index, _)| index + 1)
}

fn cfg_is_never_true(attribute: &str) -> bool {
    let compact: String = attribute
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    [
        "#[cfg(any())]",
        "#![cfg(any())]",
        "#[cfg(not(all()))]",
        "#![cfg(not(all()))]",
    ]
    .contains(&compact.as_str())
}

pub fn cfg_is_unverified_gate(attribute: &str) -> bool {
    let compact: String = attribute
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    (compact.starts_with("#[cfg(")
        || compact.starts_with("#![cfg(")
        || compact.starts_with("#[cfg_attr(")
        || compact.starts_with("#![cfg_attr("))
        && compact != "#[cfg(test)]"
        && compact != "#![cfg(test)]"
}

fn module_opens_scope(line: &str) -> bool {
    let Some((head, _)) = line.split_once('{') else {
        return false;
    };
    let head = head.trim();
    head.starts_with("mod ")
        || head.starts_with("pub mod ")
        || head.starts_with("pub(crate) mod ")
        || head.starts_with("pub(super) mod ")
}

/// Blanks Rust comments and string literals while preserving line boundaries for item matching.
fn strip_comments_and_literals(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut output = bytes.to_vec();
    let mut index = 0usize;
    let mut block_depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let next = bytes.get(index + 1).copied();
        if block_depth > 0 {
            if bytes.get(index) == Some(&b'/') && next == Some(b'*') {
                block_depth += 1;
                blank(&mut output, index);
                blank(&mut output, index + 1);
                index += 2;
            } else if bytes.get(index) == Some(&b'*') && next == Some(b'/') {
                block_depth -= 1;
                blank(&mut output, index);
                blank(&mut output, index + 1);
                index += 2;
            } else {
                blank(&mut output, index);
                index += 1;
            }
            continue;
        }
        if in_string {
            let byte = bytes.get(index).copied().unwrap_or_default();
            blank(&mut output, index);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if let Some((quote_index, hash_count)) = raw_string_open(bytes, index) {
            if let Some(end) = raw_string_end(bytes, quote_index, hash_count) {
                blank_range(&mut output, index, end);
                index = end;
            } else {
                blank_range(&mut output, index, bytes.len());
                break;
            }
            continue;
        }
        if bytes.get(index) == Some(&b'/') && next == Some(b'/') {
            while index < bytes.len() && bytes.get(index) != Some(&b'\n') {
                blank(&mut output, index);
                index += 1;
            }
            continue;
        }
        if bytes.get(index) == Some(&b'/') && next == Some(b'*') {
            block_depth = 1;
            blank(&mut output, index);
            blank(&mut output, index + 1);
            index += 2;
            continue;
        }
        if bytes.get(index) == Some(&b'\'') {
            if let Some(end) = char_literal_end(bytes, index) {
                blank_range(&mut output, index, end);
                index = end;
                continue;
            }
        }
        if bytes.get(index) == Some(&b'"') {
            in_string = true;
            blank(&mut output, index);
        }
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

/// End (exclusive) of the char or byte literal opening at `start`, or `None` for a lifetime.
/// Without this a `'"'` would open a string and blank the rest of the file.
fn char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    let first = start.checked_add(1)?;
    if bytes.get(first) == Some(&b'\\') {
        // An escape (`'\n'`, `'\''`, `'\x41'`, `'\u{1F600}'`) closes within a dozen bytes.
        let from = first.checked_add(2)?;
        let window = bytes.get(from..from.saturating_add(10).min(bytes.len()))?;
        let close = window.iter().position(|byte| *byte == b'\'')?;
        return from.checked_add(close)?.checked_add(1);
    }
    let width = match bytes.get(first)? {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    };
    let close = first.checked_add(width)?;
    (bytes.get(close) == Some(&b'\'')).then(|| close + 1)
}

fn raw_string_open(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let previous = start
        .checked_sub(1)
        .and_then(|index| bytes.get(index))
        .copied();
    if previous.is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
        return None;
    }
    let pair_end = start.checked_add(2)?;
    let prefix_len =
        if bytes.get(start..pair_end) == Some(b"br") || bytes.get(start..pair_end) == Some(b"cr") {
            2
        } else if bytes.get(start) == Some(&b'r') {
            1
        } else {
            return None;
        };
    let mut quote_index = start.checked_add(prefix_len)?;
    let mut hash_count = 0usize;
    while bytes.get(quote_index) == Some(&b'#') {
        hash_count = hash_count.checked_add(1)?;
        quote_index = quote_index.checked_add(1)?;
    }
    (bytes.get(quote_index) == Some(&b'"')).then_some((quote_index, hash_count))
}

fn raw_string_end(bytes: &[u8], quote_index: usize, hash_count: usize) -> Option<usize> {
    let mut index = quote_index.checked_add(1)?;
    while index < bytes.len() {
        if bytes.get(index) == Some(&b'"') {
            let end = index.checked_add(1)?.checked_add(hash_count)?;
            let hashes_start = index.checked_add(1)?;
            let hashes = bytes.get(hashes_start..end)?;
            if hashes.iter().all(|byte| *byte == b'#') && bytes.get(end) != Some(&b'#') {
                return Some(end);
            }
        }
        index = index.checked_add(1)?;
    }
    None
}

fn blank_range(bytes: &mut [u8], start: usize, end: usize) {
    for index in start..end {
        blank(bytes, index);
    }
}

fn blank(bytes: &mut [u8], index: usize) {
    if let Some(byte) = bytes.get_mut(index) {
        if *byte != b'\n' && *byte != b'\r' {
            *byte = b' ';
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::{next_code_line, scan_items, strip_comments_and_literals};

    // REQ: OA-TRC-001
    #[test]
    fn a_char_literal_quote_does_not_blank_the_rest_of_the_file() {
        let source = "const Q: char = '\"';\nconst B: u8 = b'\"';\nconst E: char = '\\'';\n#[test]\nfn after() {}\n";
        let items = scan_items(source);
        assert_eq!(items.len(), 1);
        assert!(items[0].test && items[0].runs());
        // A lifetime is not a char literal.
        let lifetime = strip_comments_and_literals("fn f<'a>(x: &'a str) {}\n");
        assert!(lifetime.contains("'a str"), "{lifetime}");
    }

    // REQ: OA-TRC-001
    #[test]
    fn item_records_attributes_lines_and_qualifiers() {
        let source = "\n// note\n#[test]\n#[ignore = \"needs data\"]\npub(crate) fn one() {}\n#[kani::proof]\n#[kani::unwind(3)]\nasync fn two() {}\nfn three() {}\n";
        let items = scan_items(source);
        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["one", "two", "three"]);
        assert!(items[0].test && items[0].ignored && !items[0].runs());
        assert_eq!((items[0].first_line, items[0].fn_line), (3, 5));
        assert!(items[1].proof && items[1].runs());
        assert!(!items[2].test && !items[2].proof);
        assert_eq!(next_code_line(source, 2), Some(3));
    }

    // REQ: OA-TRC-001
    #[test]
    fn dead_gates_are_told_from_gates_that_may_hold() {
        let source = "#[cfg(kani)]\nmod proofs {\n    #[kani::proof]\n    fn live() {}\n}\n#[cfg(any())]\nmod off {\n    #[test]\n    fn dead() {}\n}\n#[cfg(target_os = \"linux\")]\n#[test]\nfn platform() {}\n";
        let items = scan_items(source);
        let find = |n: &str| items.iter().find(|i| i.name == n).unwrap();
        assert!(find("live").gated() && !find("live").dead() && find("live").runs());
        assert!(find("dead").gated() && find("dead").dead() && !find("dead").runs());
        assert!(find("platform").gated() && !find("platform").dead());
    }
}
