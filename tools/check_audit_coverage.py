#!/usr/bin/env python3
"""Privileged-action audit coverage (tracker row w5-09).

docs/safety/audit-coverage.json has one row per person-driven action that changes what controllers
see, what alerts, what is recorded, what adaptation or software is in force, or who may do what.
This check keeps the table honest against the source. It fails when:

  * a row's file or function no longer exists;
  * a COVERED row names no existing test;
  * an `Action` value of oa_audit_core is used by no row;
  * a console verb of the operator grammar (operator.rs parse_action) has no row, or a row names
    a verb the grammar no longer has;
  * a `let _ =` or `.ok()` swallows the result of an audit append/record call and the line is not
    in the table's known_silent_audit_writes list.

It reads source text only. It cannot tell that a row's class is true, only that the row still
points at something real; the class is a reviewer's claim.
"""
import json
import os
import re
import sys

TABLE = "docs/safety/audit-coverage.json"
ACTION_FILE = "crates/oa-audit-core/src/lib.rs"
OPERATOR_FILE = "tools/oa-regional-session/src/operator.rs"
CLASSES = ("COVERED", "PARTIAL", "NOT COVERED", "NOT PRIVILEGED", "UNSETTLED")
NEEDS_REASON = ("PARTIAL", "NOT COVERED", "NOT PRIVILEGED", "UNSETTLED")
SOURCE_ROOTS = ("crates", "tools")
# Functions that put a record on the audit chain, or that do so on the caller's behalf.
AUDIT_CALLS = (
    "append_entry",
    "append_receipt",
    "append_before_commit",
    "record_certification",
    "append_certification",
    "regional_record_entry",
    "audit_ended",
    "regional_ca_control",
    "regional_alert_control",
    "surveillance_alert_control",
    "regional_acknowledge_quarantine_before_commit",
)
CALL_RE = re.compile(r"\b(" + "|".join(AUDIT_CALLS) + r")\s*\(")


def strip_comments(text):
    """Blank `//` comments, keeping every newline so line numbers stay."""
    return re.sub(r"//[^\n]*", lambda m: " " * len(m.group(0)), text)


def rust_files(root):
    for top in SOURCE_ROOTS:
        for base, dirs, files in os.walk(os.path.join(root, top)):
            dirs[:] = [d for d in dirs if d not in ("target", ".git")]
            for name in sorted(files):
                if name.endswith(".rs"):
                    yield os.path.join(base, name)


def read(path):
    with open(path, encoding="utf-8", errors="replace") as handle:
        return handle.read()


def action_values(text):
    match = re.search(r"pub enum Action\s*\{(.*?)\n\}", text, re.S)
    if not match:
        return None
    body = strip_comments(match.group(1))
    return re.findall(r"^\s*([A-Z][A-Za-z0-9]*)\s*(?:=\s*\d+)?\s*,", body, re.M)


def console_verbs(text):
    """Verbs of the grammar: the leading string of each slice pattern inside parse_action, and the
    strings of a list tested with `.contains(&verb)`."""
    start = re.search(r"pub fn parse_action\(", text)
    if not start:
        return None
    rest = text[start.end():]
    end = re.search(r"\n\}\n", rest)
    body = strip_comments(rest[: end.start() if end else len(rest)])
    verbs = set(re.findall(r'^\s*\[\s*"([A-Z][A-Z0-9_]*)"', body, re.M))
    # Verbs taken as a group, `["A", "B"].contains(&verb)`, are in the grammar too.
    # `action_limit` names the control verbs that parse_action hands to the control parser.
    for group in re.findall(r'\[((?:\s*"[A-Z][A-Z0-9_]*"\s*,?)+)\]\s*\.contains\(&verb\)', strip_comments(text)):
        verbs.update(re.findall(r'"([A-Z][A-Z0-9_]*)"', group))
    return sorted(verbs)


def silent_audit_writes(text):
    """(line number, trimmed line) of each audit call whose result `let _ =` or `.ok()` drops."""
    clean = strip_comments(text)
    found = []
    offset = 0
    for statement in clean.split(";"):
        for call in CALL_RE.finditer(statement):
            before = statement[: call.start()]
            after = statement[call.end():]
            dropped = re.search(r"\blet\s+_\s*=", before) or re.search(r"\.ok\(\)", after)
            if dropped:
                at = offset + call.start()
                number = clean.count("\n", 0, at) + 1
                found.append((number, text.splitlines()[number - 1].strip()))
        offset += len(statement) + 1
    return found


def test_names(root):
    names = set()
    for path in rust_files(root):
        names.update(re.findall(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)", read(path)))
    return names


def check(root, table):
    errors = []
    rows = table.get("rows", [])
    seen = set()
    for row in rows:
        name = row.get("name", "?")
        if name in seen:
            errors.append(f"{name}: two rows share this name; names must be unique")
        seen.add(name)
        cls = row.get("class")
        if cls not in CLASSES:
            errors.append(f"{name}: class {cls!r} is not one of {', '.join(CLASSES)}")
        if cls in NEEDS_REASON and not row.get("reason"):
            errors.append(f"{name}: a {cls} row needs a `reason` saying why")
        path = os.path.join(root, row.get("file", ""))
        if not os.path.isfile(path):
            errors.append(
                f"{name}: file {row.get('file')!r} no longer exists; point the row at the file that now holds this action in {TABLE}"
            )
        elif not re.search(r"\bfn\s+" + re.escape(row.get("function", "")) + r"\b", read(path)):
            errors.append(
                f"{name}: function {row.get('function')!r} is no longer in {row['file']}; update `function` in {TABLE} to where the action is now handled"
            )
        if cls == "COVERED" and not row.get("test"):
            errors.append(
                f"{name}: a COVERED row must name the test that pins it (`test`); add one that fails if the audit record or the role check is removed"
            )

    names = test_names(root)
    for row in rows:
        test = row.get("test")
        if test and test not in names:
            errors.append(
                f"{row.get('name')}: test {test!r} is not a fn in crates/ or tools/; fix `test` in {TABLE} or restore the test"
            )

    action_path = os.path.join(root, ACTION_FILE)
    values = action_values(read(action_path)) if os.path.isfile(action_path) else None
    if values is None:
        errors.append(f"{ACTION_FILE}: cannot find `pub enum Action`; the check must be updated with it")
    else:
        used = {row.get("action") for row in rows}
        for value in values:
            if value not in used:
                errors.append(
                    f"Action::{value} is used by no row; add a row to {TABLE} with \"action\": \"{value}\" naming where a person takes it (or, if nothing does, a NOT COVERED row)"
                )
        for row in rows:
            if row.get("action") and row["action"] not in values:
                errors.append(f"{row.get('name')}: action {row['action']!r} is not an Action value any more")

    operator_path = os.path.join(root, OPERATOR_FILE)
    verbs = console_verbs(read(operator_path)) if os.path.isfile(operator_path) else None
    if verbs is None:
        errors.append(f"{OPERATOR_FILE}: cannot find `pub fn parse_action`; the check must be updated with it")
    else:
        covered = {verb for row in rows for verb in row.get("verbs", [])}
        for verb in verbs:
            if verb not in covered:
                errors.append(
                    f"console verb {verb} has no row; add one to {TABLE} listing it in \"verbs\", classed COVERED (with its test) if it changes flights, alerts, adaptation or records, else NOT PRIVILEGED with a reason"
                )
        for verb in sorted(covered - set(verbs)):
            errors.append(f"console verb {verb} is in {TABLE} but not in parse_action; remove it from its row")

    known = table.get("known_silent_audit_writes", [])
    matched = set()
    for path in rust_files(root):
        rel = os.path.relpath(path, root)
        for number, line in silent_audit_writes(read(path)):
            hit = [i for i, k in enumerate(known) if k["file"] == rel and k["contains"] in line]
            if hit:
                matched.update(hit)
            else:
                errors.append(
                    f"{rel}:{number}: the result of an audit write is dropped (`let _ =` or `.ok()`): {line}\n"
                    f"    Handle the error (refuse, or say so loudly), or, if the loss is deliberate, add it to known_silent_audit_writes in {TABLE} with the row that explains it"
                )
    for index, entry in enumerate(known):
        if index not in matched:
            errors.append(
                f"known_silent_audit_writes entry for {entry.get('file')} ({entry.get('contains')!r}) matches no line now; remove it from {TABLE}"
            )
    return errors


def main(argv):
    root = argv[1] if len(argv) > 1 else os.getcwd()
    table_path = os.path.join(root, TABLE)
    try:
        table = json.loads(read(table_path))
    except (OSError, ValueError) as error:
        print(f"{TABLE}: cannot read the coverage table: {error}", file=sys.stderr)
        return 1
    errors = check(root, table)
    for error in errors:
        print(error, file=sys.stderr)
    if errors:
        print(f"audit coverage: {len(errors)} problem(s)", file=sys.stderr)
        return 1
    counts = {}
    for row in table["rows"]:
        counts[row["class"]] = counts.get(row["class"], 0) + 1
    print("audit coverage table is current: " + ", ".join(f"{n} {c}" for c, n in sorted(counts.items())))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
