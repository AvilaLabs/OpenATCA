#!/usr/bin/env python3
"""Check the list of audited actions against the code (OA-AUDIT-015).

docs/safety/audit-coverage.json has one row per action of a person or of maintenance that changes
what the system does or shows: where it is, whether an audit record is made before it takes effect,
who the record names, and what happens when the record cannot be written. An action with no record
is a row of class GAP. This check fails when

  * a console word, a display request kind, a logged session input, a start option or an audit
    action is in the code and in no row, or in a row and no longer in the code;
  * the file, the function or the test of a row is gone;
  * a row says less than its class needs;
  * the result of an audit write is dropped, or tested and then not used, and the place is not in
    `dropped_writes`, or a function that writes audit records is not known to this check;
  * a program turns off the refusal of entries with no chain (OA-AUDIT-017) and is not in
    `unaudited_callers`.

It reads source text: match arms, comparisons with a literal or with a constant of the same file, and
the call of a writer by its name. It does not see

  * an action taken by a signal, by a key with no word, by an environment variable or by a file that a
    program watches;
  * a word or an option that a helper of a parser reads (the helpers it knows are in GRAMMARS), a
    phrase that differs from a known one only in how many values follow its words, or an option whose
    text is put together or comes from a constant of another file;
  * a result that is bound to a name and then forgotten, that is the value of a block or of a match
    whose own result is dropped, or that a closure or another function drops, and a writer called
    through a pointer or under another name;
  * a new function that writes records and is named neither `append_*` nor `record_*`.

It cannot tell that what a row says about a record is true: that rests on the test the row names and
on review.
"""

from __future__ import annotations

import json
import re
import sys
from functools import lru_cache
from pathlib import Path

TABLE = "docs/safety/audit-coverage.json"
SESSION = "tools/oa-regional-session/src"
CLASSES = ("RECORDED", "RECORDED AFTER", "GAP", "NOT NEEDED")
WHEN = ("before", "after", "none")
FIELDS = ("name", "class", "what", "file", "function", "record", "when", "named", "on_failure")
SOURCE_ROOTS = ("crates", "tools")

# The console grammars: the name rows use, the file, and the functions that read the words. The
# call `parse_action_for` makes of each is checked, so a new grammar cannot be added unseen.
GRAMMARS = {
    "ca_console.rs": (f"{SESSION}/ca_console.rs", ("parse_control",)),
    "emergency_console.rs": (f"{SESSION}/emergency_console.rs", ("parse_emergency",)),
    "hold_console.rs": (f"{SESSION}/hold_console.rs", ("parse_hold", "parse_hold_fields")),
    "sector_console.rs": (f"{SESSION}/sector_console.rs", ("parse_sectors", "parse_rest")),
    "signin.rs": ("crates/oa-relief/src/core/signin.rs", ("parse_signin_for",)),
    "liveview.rs": (f"{SESSION}/liveview.rs", ("parse_view",)),
    "sua.rs": (f"{SESSION}/sua.rs", ("parse_sua",)),
    "track_control.rs": (
        f"{SESSION}/track_control.rs",
        ("parse_track", "parse_track_word", "parse_departure_word"),
    ),
    "neighbour_entry.rs": (f"{SESSION}/interfacility/neighbour_entry.rs", ("parse_neighbour",)),
    "training.rs": (f"{SESSION}/training.rs", ("read_pilot",)),
    "operator.rs": (f"{SESSION}/operator.rs", ("parse_action_for",)),
    "console.rs": ("crates/oa-display/src/core/console.rs", ("parse_console_within",)),
}
# The words a line has before those that these functions read.
HEADS = {
    "parse_hold_fields": "HOLD",
    "parse_rest": "SECTORS",
    "parse_track_word": "TRACK",
    "parse_departure_word": "DEPARTURE",
}
# What `parse_action_for` may call to read a line, besides itself.
READERS = {
    "parse_control",
    "parse_emergency",
    "parse_hold",
    "parse_sectors",
    "parse_signin_for",
    "parse_view",
    "parse_sua",
    "parse_track",
    "parse_neighbour",
    "read_pilot",
    "parse_console_within",
    "parse_action_for",
}
KINDS_FILE = "crates/oa-display-interface/src/entry.rs"
INPUTS_FILE = f"{SESSION}/input_log.rs"
# A variant of `LogInput` that holds the inputs of an enum of its own: the rows name those.
WRAPPED_INPUTS = {
    "Audit": (f"{SESSION}/input_log_audit.rs", "AuditInput"),
    "Neighbour": (f"{SESSION}/interfacility/logged.rs", "NeighbourInput"),
}
ACTIONS_FILE = "crates/oa-audit-core/src/lib.rs"
# The programs whose every option has a row.
PROGRAMS = {
    "console": f"{SESSION}/operator.rs",
    "run": f"{SESSION}/main.rs",
    "feed": "crates/oa-feed/src/shell/cli.rs",
}
# Options of `feed` that say where data is and how the program talks: they switch nothing.
PLAIN_FEED = {
    "--help", "--stdin", "--env", "--jar", "--java", "--feed", "--duration", "--summary-every",
    "--from", "--to", "--out",
}  # fmt: skip
# In any other program, an option named like this loosens something and needs a row (`other`).
LOOSENING = re.compile(r"--(?:allow|no|skip|force|insecure|unsafe|disable|ignore|without)\b[a-z-]*")

# Functions that write an audit record, or say whether one was written.
WRITERS = (
    "append",
    "land",
    "run",
    "run_with",
    "append_receipt",
    "append_receipt_resuming",
    "append_gap_marker",
    "append_record",
    "append_uncounted",
    "append_chain",
    "append_in_slot",
    "append_before_commit",
    "append_queued",
    "append_rows",
    "append_batch",
    "append_batch_in_slot",
    "append_batch_resuming",
    "append_built",
    "append_entry",
    "record_entry",
    "record_unwaited",
    "end_recorded",
    "regional_record_entry",
    "regional_queue_entry",
    "regional_append_unwaited",
    "record_session_change",
    "record_order_past",
    "record_terminal",
    "record_end",
    "start_run",
    "end_run",
    "record_expiry",
    "audit_ended",
    "surveillance_audit_ended",
    "regional_ca_control",
    "regional_alert_control",
    "admit_deferred",
    "regional_alert_with",
    "regional_ca_control_deferred",
    "regional_hold",
    "regional_hold_deferred",
    "regional_hold_with",
    "regional_sector",
    "regional_sector_deferred",
    "regional_sector_with",
    "regional_signin",
    "regional_signin_deferred",
    "regional_signin_with",
    "regional_sua",
    "regional_sua_deferred",
    "regional_sua_with",
    "regional_track_entry",
    "regional_track_deferred",
    "regional_track_with",
    "regional_view",
    "regional_view_deferred",
    "regional_view_with",
    "regional_acknowledge_quarantine_before_commit",
    "record_certification",
    "append_certification",
    "append_certification_with_receipt",
    "record_limit_refusal",
    "record_not_issued",
    "record_offline",
    "record_then",
)
WRITES = re.compile(r"(?<!\w)(" + "|".join(WRITERS) + r")\s*\(")
# `append` and `land` are common words: only these are the audit chain's.
APPEND = re.compile(
    r"(?:oa_audit_log::shell::append|\bsink\s*\.\s*(?:append|land)|\.\s*(?:append|land)\(\s*(?:&\s*(?:mut\s+)?)?(?:\w+\s*\.\s*)*audit\b.*)$",
    re.S,
)
# So are `run` and `run_with`: a family of commands has them in a file of its own, and they take the
# chain.
FAMILY_RUN = re.compile(r"\bfn run(?:_with)?\b[^{;]*\bAlertControlAudit\b")
# What a function that writes records has in its signature, if it calls no writer by name.
CHAIN_TYPES = re.compile(r"\b(?:AlertControlAudit|EntryAudit|oa_audit_core::(?:Checkpoint|Event))\b")
# Where the functions that write records live. One named append_* or record_* there and not above
# is a writer this check does not watch; elsewhere it is one if it calls a writer or takes a chain.
WRITER_FILES = (
    "crates/oa-audit-log/src/shell/mod.rs",
    "crates/oa-audit-log/src/offline.rs",
    f"{SESSION}/entry_audit.rs",
    f"{SESSION}/sua.rs",
    "tools/oa-certification/src/lib.rs",
)
# `append_later` is the measurement's own record file.
NOT_WRITERS = {"append_inline_for_test", "append_digest_evidence", "append_later", "record_after"}
UNAUDITED = "regional_allow_unaudited_entries_for_test"


def read(root: Path, name: str) -> str | None:
    path = root / name
    return path.read_text(encoding="utf-8", errors="replace") if path.is_file() else None


def blank(match: re.Match[str]) -> str:
    return re.sub(r"[^\n]", " ", match.group(0))


def code(text: str) -> str:
    """The text without its `//` comments, its lines and columns kept."""
    return re.sub(r'(?m)//[^\n"]*$|^[ \t]*//[^\n]*$', blank, text)


TOKENS = {
    pair: re.compile(r'"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])\'|[' + re.escape(pair) + "]") for pair in ("{}", "()")
}


def block_end(text: str, start: int, pair: str = "{}") -> int:
    """The index after the bracket that closes the first one at or after `start`. Brackets in
    string and character literals do not count."""
    depth = 0
    for match in TOKENS[pair].finditer(text, start):
        if match.group(0) == pair[0]:
            depth += 1
        elif match.group(0) == pair[1]:
            depth -= 1
            if depth == 0:
                return match.end()
    return len(text)


@lru_cache(maxsize=64)
def live(text: str) -> str:
    """The code with its test modules blanked too."""
    text = code(text)
    for match in list(re.finditer(r"#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([a-z]+\))? )?mod \w+ \{", text)):
        end = block_end(text, match.end() - 1)
        text = text[: match.start()] + re.sub(r"[^\n]", " ", text[match.start() : end]) + text[end:]
    return text


def function_body(text: str, name: str) -> str | None:
    match = re.search(r"\bfn " + re.escape(name) + r"\b", text)
    if not match:
        return None
    return text[match.start() : block_end(text, match.start())]


def is_test_file(name: str) -> bool:
    return "/tests/" in name or name.endswith("_tests.rs") or "_tests/" in name


def rust_files(root: Path):
    for top in SOURCE_ROOTS:
        for path in sorted((root / top).rglob("*.rs")):
            name = path.relative_to(root).as_posix()
            if "/target/" not in name:
                yield name


def words_of(body: str) -> set[str]:
    return set(re.findall(r'"([A-Z][A-Z0-9_]+)"', body))


WORD = r'"[A-Z][A-Z0-9_]+"'
# The pattern of a line: `["TRACK", rest @ ..]`, in an arm, an `if let` or a `matches!`.
SLICE = re.compile(r"(?<![&\w])\[([^\[\]]*)\]\s*(?=if\b|=>|\||=(?!=)|\))")
# The pattern of one field: `"RBL" | "HALO" =>`.
BARE = re.compile(rf'(?<![\w"&\[,@(])\s((?:Some\(\s*)?&?{WORD}\)?(?:\s*\|\s*(?:Some\(\s*)?&?{WORD}\)?)*)\s*(?:if\b[^=]*)?=>')


def phrases_of(body: str, head: str) -> list[tuple[str, bool]]:
    """(phrase, whether more may follow) of each pattern of a grammar's function: the words of a line
    in their order, after `head` and after the words of the arm the pattern is in."""
    found: list[tuple[str, bool]] = []
    spans: list[tuple[int, int, str]] = []
    for match in SLICE.finditer(body):
        lines = [head]
        for field in re.split(r",", match.group(1)):
            choices = [word.strip('"') for word in re.findall(WORD, field)]
            if choices:
                lines = [f"{line} {word}".strip() for line in lines for word in choices]
        whole = [line for line in lines if line]
        found += [(line, ".." in match.group(1)) for line in whole]
        arrow = re.match(r"(?:if\b[^{};]*?)?=>\s*", body[match.end() :])
        if arrow and len(whole) == 1:
            start = match.end() + arrow.end()
            spans.append((start, arm_end(body, start), whole[0]))
    for match in BARE.finditer(body):
        around = [phrase for start, end, phrase in spans if start <= match.start(1) < end]
        before = around[-1] if around else head
        found += [(f"{before} {word}".strip(), False) for word in re.findall(r"[A-Z][A-Z0-9_]+", match.group(1))]
    return found


def compare_phrases(errors: list[str], grammar: str, code_has: list[tuple[str, bool]], rows_have: set[str]) -> None:
    """A phrase of known words is held to the rows whole. One with a word that only one side has is
    told by the comparison of the words."""
    in_rows = {word for phrase in rows_have for word in phrase.split()}
    in_code = {phrase for phrase, _ in code_has}
    known = {word for phrase in in_code for word in phrase.split()}
    for phrase, more in sorted(set(code_has)):
        start_of_one = more and any(row.startswith(phrase + " ") for row in rows_have)
        if phrase not in rows_have and not start_of_one and set(phrase.split()) <= in_rows:
            errors.append(f"console phrase ({grammar}) {phrase} is in the code and in no row; add it to the row of the action it takes, or a new row (class GAP if it leaves no record)")
    for phrase in sorted(rows_have - in_code):
        if " " in phrase and set(phrase.split()) <= known:
            errors.append(f"console phrase ({grammar}) {phrase} is in a row and not in the code; take it out of the row")


def console_words(root: Path, errors: list[str], phrases: dict[str, list[tuple[str, bool]]]) -> dict[str, set[str]]:
    found: dict[str, set[str]] = {}
    for grammar, (name, functions) in GRAMMARS.items():
        text = read(root, name)
        for function in functions:
            body = function_body(code(text), function) if text is not None else None
            if body is None:
                errors.append(f"{name}: fn {function} is gone; update GRAMMARS in this check")
                continue
            words = words_of(body)
            if not words:
                errors.append(f"{name}: fn {function} reads no words now; update GRAMMARS to the function that does")
            found.setdefault(grammar, set()).update(words)
            phrases.setdefault(grammar, []).extend(phrases_of(body, HEADS.get(function, "")))
            if function == "parse_action_for":
                for reader in re.findall(r"\b((?:parse|read)_[a-z_]+)\s*\(", body):
                    if reader not in READERS:
                        errors.append(
                            f"{name}: parse_action_for reads a line with {reader}, which this check does not know; "
                            "add it to READERS and GRAMMARS and give its words rows"
                        )
    return found


def request_kinds(text: str) -> set[str]:
    start = text.find("pub mod kind")
    body = text[start : block_end(text, start)] if start >= 0 else ""
    return set(re.findall(r"pub const ([A-Z_0-9]+): u16", body))


def variants(text: str, enum: str) -> set[str]:
    start = text.find(f"pub enum {enum} ")
    body = text[start : block_end(text, start)] if start >= 0 else ""
    return set(re.findall(r"(?m)^    ([A-Z][A-Za-z0-9]*)(?=[ ,({]|$)", code(body)))


def options_of(text: str) -> set[str]:
    """The options a program reads: the literals of its match arms, those it compares with or looks
    for at the start of an argument, and its constants that hold one."""
    text = live(text)
    reads = re.findall(r'(?m)^\s*(?:Some\()?((?:"--?[a-z0-9-]+"\s*\|?\s*)+)\)?\s*(?:if\b|=>)', text)
    reads += re.findall(r'[=!]=\s*(?:Some\()?&?("--[a-z0-9-]+")', text)
    reads += re.findall(r'("--[a-z0-9-]+")\s*[=!]=', text)
    reads += re.findall(r'\.(?:contains|eq|eq_ignore_ascii_case|starts_with|strip_prefix)\(\s*&*("--[a-z0-9-]+=?")', text)
    reads += re.findall(r'\bmatches!\([^;{}]*?,\s*((?:(?:Some\()?"--?[a-z0-9-]+"\)?\s*\|?\s*)+)', text)
    reads += re.findall(r'\b(?:const|static) \w+: &(?:\'static )?str\s*=\s*("--[a-z0-9-]+=?")\s*;', text)
    return {option for read in reads for option in re.findall(r'"(--[a-z0-9-]+)=?"', read)}


def loosening_options(root: Path) -> set[str]:
    found = set()
    for name in rust_files(root):
        if name in PROGRAMS.values() or is_test_file(name):
            continue
        text = read(root, name) or ""
        if LOOSENING.search(text):
            found.update(option for option in options_of(text) if LOOSENING.fullmatch(option))
    return found


MAPS = re.compile(r"\s*\.\s*(?:map|map_err|inspect|inspect_err|as_ref)\s*(?=\()")


def unmapped(after: str) -> str:
    """What is done with the result of a write: the text after its call, past any `.map_err(..)`."""
    while match := MAPS.match(after):
        after = after[block_end(after, match.end(), "()") :]
    return after.lstrip()


def arm_end(body: str, start: int) -> int:
    """Where what an arm does ends, given where it starts."""
    end = start
    while end < len(body) and body[end] not in ",}":
        opened = body[end] if body[end] in "{([" else ""
        pair = {"{": "{}", "(": "()", "[": "[]"}.get(opened)
        end = block_end(body, end, pair) if pair else end + 1
        if opened == "{" and body[start] == "{":
            break
    return end


def arms(body: str) -> list[tuple[str, str]]:
    """(pattern, what it does) of each arm of a match, given from its `{`."""
    found, at = [], 1
    while (arrow := body.find("=>", at)) >= 0:
        start = arrow + 2
        while start < len(body) and body[start].isspace():
            start += 1
        end = arm_end(body, start)
        found.append((body[at:arrow].strip(" ,\n"), body[start:end].strip()))
        at = end
    return found


def empty_arm(body: str) -> bool:
    """Whether a match on the result of a write has an arm that a failure can reach and that does
    nothing."""
    good = re.compile(r"(?:Ok|(?:\w+::)*(?:Recorded|Queued))\b")
    return any(
        re.fullmatch(r"\{\s*\}|\(\s*\)", does)
        and not all(good.match(part.strip()) for part in pattern.split("|") if part.strip())
        for pattern, does in arms(body)
    )


def tested_and_unused(before: str, after: str) -> bool:
    """Whether the result of a write is only looked at: `x.is_ok();`, or a test of it whose failure
    branch is empty."""
    if re.match(r"\.is_(?:ok|err)\(\)\s*;", after) and not re.search(r"=|\breturn\b|\bbreak\b", before):
        return True
    if re.search(r"\bif\b", before):
        # The condition ends at the first `{` after the call; the branch is empty if `}` follows.
        branch = re.match(r"[^{};]*\{\s*\}(\s*else\b)?", after)
        good = re.match(r"\.is_ok\(\)", after) and "!" not in before
        if branch and not (good and branch.group(1)):
            return True
    if re.search(r"\bmatch\b", before):
        if after.startswith("{"):
            return empty_arm(after[: block_end(after, 0)])
    return False


def families(root: Path) -> set[str]:
    """The families of commands that write records of their own: the files with a `run` that takes the
    chain."""
    found = set()
    for path in sorted((root / SESSION).glob("*.rs")):
        text = path.read_text(encoding="utf-8", errors="replace")
        if not is_test_file(path.name) and FAMILY_RUN.search(text) and FAMILY_RUN.search(live(text)):
            found.add(path.stem)
    return found


def writes_audit(clean: str, match: re.Match[str], stem: str, runs: set[str]) -> bool:
    """Whether what `WRITES` found is a write of the chain: its common names need more than the name."""
    name, at = match.group(1), match.start()
    if clean[:at].rstrip().endswith("fn"):
        return False
    if name in ("append", "land"):
        end = block_end(clean, match.end() - 1, "()")
        return bool(APPEND.search(clean[max(0, at - 40) : match.end() - 1]) or APPEND.search(clean[at - 1 : end]))
    if name in ("run", "run_with"):
        owner = re.search(r"(\w+)\s*::\s*$", clean[:at])
        return owner.group(1) in runs if owner else stem in runs and clean[at - 1] != "."
    return True


def unwatched_writers(name: str, text: str, runs: set[str]) -> list[str]:
    """The functions of a file that look like they write audit records and that `WRITERS` lacks."""
    named = re.compile(r"\bfn ((?:append|record)_[a-z0-9_]+)")
    if not named.search(text) or not (WRITES.search(text) or CHAIN_TYPES.search(text)):
        return []
    clean, found = live(text), []
    for match in named.finditer(clean):
        function = match.group(1)
        if function in WRITERS or function in NOT_WRITERS:
            continue
        body = clean[match.start() : block_end(clean, match.start())]
        writes = any(writes_audit(body, call, Path(name).stem, runs) for call in WRITES.finditer(body))
        if name in WRITER_FILES or writes or CHAIN_TYPES.search(body.split("{")[0]):
            found.append(function)
    return found


def dropped_writes(text: str, stem: str, runs: set[str]) -> list[tuple[int, str]]:
    """(line, statement) of each audit write whose result is dropped: bound to `_` or `_name`, turned
    into something that no longer says it failed, or tested with nothing done about it."""
    if not WRITES.search(text):
        return []
    clean = live(text)
    found = []
    for match in WRITES.finditer(clean):
        at = match.start()
        if not writes_audit(clean, match, stem, runs):
            continue
        # The statement before the call, back to the last `;`, `{` or `}`.
        before = re.split(r"[;{}]", clean[:at])[-1]
        after = unmapped(clean[block_end(clean, match.end() - 1, "()") :])
        dropped = (
            re.search(r"\blet\s+_\w*\s*(?::[^=]*)?=", before)
            or re.search(r"\bif\s+let\s+Ok\b", before)
            or re.search(r"\bdrop\s*\(", before)
            or re.match(r"\.(?:ok|unwrap_or|unwrap_or_default|unwrap_or_else)\s*\(", after)
            or tested_and_unused(before, after)
        )
        if dropped:
            line = clean.count("\n", 0, at) + 1
            found.append((line, " ".join((before + clean[at : match.end()]).split())))
    return found


def logged_inputs(root: Path, text: str) -> set[str]:
    """The inputs a session logs: the variants of `LogInput`, and in place of one that wraps an enum
    of its own, that enum's."""
    found = variants(text, "LogInput")
    for wrapper, (name, enum) in WRAPPED_INPUTS.items():
        if wrapper in found:
            found = (found - {wrapper}) | variants(read(root, name) or "", enum)
    return found


def compare(errors: list[str], what: str, code_has: set[str], rows_have: set[str]) -> None:
    for name in sorted(code_has - rows_have):
        errors.append(f"{what} {name} is in the code and in no row; add it to the row of the action it takes, or a new row (class GAP if it leaves no record)")
    for name in sorted(rows_have - code_has):
        errors.append(f"{what} {name} is in a row and not in the code; take it out of the row")


def check_row(root: Path, row: dict, errors: list[str]) -> None:
    name = row.get("name", "?")
    missing = [field for field in FIELDS if not row.get(field)]
    if missing:
        errors.append(f"{name}: no {', '.join(missing)}")
        return
    cls, when = row["class"], row["when"]
    if cls not in CLASSES:
        errors.append(f"{name}: class {cls!r} is not one of {', '.join(CLASSES)}")
    if when not in WHEN:
        errors.append(f"{name}: when {when!r} is not one of {', '.join(WHEN)}")
    if cls == "RECORDED" and when != "before":
        errors.append(f"{name}: a RECORDED action has its record before it takes effect; this one says {when}")
    if cls == "RECORDED AFTER" and when != "after":
        errors.append(f"{name}: a RECORDED AFTER action has its record after it takes effect; this one says {when}")
    if cls.startswith("RECORDED") and not row.get("test"):
        errors.append(f"{name}: a {cls} row names the test that shows it (`test`)")
    if not cls.startswith("RECORDED") and not row.get("reason"):
        errors.append(f"{name}: a {cls} row says why (`reason`)")
    text = read(root, row["file"])
    if text is None:
        errors.append(f"{name}: {row['file']} is gone; point the row at the code that takes the action now")
    elif not re.search(r"\bfn " + re.escape(row["function"]) + r"\b", live(text)):
        errors.append(f"{name}: fn {row['function']} is no longer in {row['file']}; point the row at the code that takes the action now")
    if row.get("test"):
        where, _, test = row["test"].partition("::")
        text = read(root, where)
        if text is None or not re.search(r"#\[test\]\s*(?:#\[[^\]]*\]\s*)*fn " + re.escape(test) + r"\b", code(text)):
            errors.append(f"{name}: the test {row['test']} is gone; name the test that shows the row now")


def check(root: Path, table: dict) -> list[str]:
    errors: list[str] = []
    rows = table.get("rows", [])
    names = [row.get("name") for row in rows]
    for name in sorted({str(name) for name in names if names.count(name) > 1}):
        errors.append(f"{name}: two rows have this name")
    for row in rows:
        check_row(root, row, errors)

    def in_rows(field: str) -> set[str]:
        return {value for row in rows for value in row.get(field, [])}

    # A phrase of a row is a whole entry, `TRACK START AT`; the code is asked for its words.
    phrases: dict[str, list[tuple[str, bool]]] = {}
    in_code = console_words(root, errors, phrases)
    in_table: dict[str, set[str]] = {}
    listed_phrases: dict[str, set[str]] = {}
    for row in rows:
        for grammar, listed_here in row.get("words", {}).items():
            in_table.setdefault(grammar, set()).update(word for phrase in listed_here for word in phrase.split())
            listed_phrases.setdefault(grammar, set()).update(listed_here)
    for grammar in sorted(set(in_code) | set(in_table)):
        compare(errors, f"console word ({grammar})", in_code.get(grammar, set()), in_table.get(grammar, set()))
        compare_phrases(errors, grammar, phrases.get(grammar, []), listed_phrases.get(grammar, set()))

    for what, name, found, field in (
        ("display request kind", KINDS_FILE, request_kinds, "kinds"),
        ("session input", INPUTS_FILE, lambda text: logged_inputs(root, text), "inputs"),
        ("audit action", ACTIONS_FILE, lambda text: variants(text, "Action"), "actions"),
    ):
        values = found(read(root, name) or "")
        if not values:
            errors.append(f"{name}: no {what} found; update this check to where they are now")
        compare(errors, what, values, in_rows(field))

    listed: dict[str, set[str]] = {}
    for row in rows:
        for program, options in row.get("options", {}).items():
            listed.setdefault(program, set()).update(options)
    for program, name in PROGRAMS.items():
        options = options_of(read(root, name) or "")
        if not options:
            errors.append(f"{name}: no option found; update PROGRAMS in this check")
        if program == "feed":
            options -= PLAIN_FEED
        compare(errors, f"option of {program}", options, listed.pop(program, set()))
    compare(errors, "loosening option", loosening_options(root), listed.pop("other", set()))
    for program in sorted(listed):
        errors.append(f"options of {program!r}: no such program in PROGRAMS")

    known = table.get("dropped_writes", [])
    allowed = {entry.get("file") for entry in table.get("unaudited_callers", [])}
    used: set[int] = set()
    callers: set[str] = set()
    runs = families(root)
    for name in rust_files(root):
        if is_test_file(name):
            continue
        text = read(root, name) or ""
        for function in unwatched_writers(name, text, runs):
            errors.append(f"{name}: fn {function} looks like it writes an audit record and this check does not watch it; add it to WRITERS, or to NOT_WRITERS")
        for line, statement in dropped_writes(text, Path(name).stem, runs):
            hits = [i for i, entry in enumerate(known) if entry.get("file") == name and entry.get("contains", "\0") in statement and i not in used]
            if hits:
                used.add(hits[0])
            else:
                errors.append(f"{name}:{line}: the result of an audit write is dropped: {statement}...) ; refuse, count it and show it, or list it in dropped_writes with the reason the loss is told elsewhere")
        if UNAUDITED in text and re.search(r"(?<!\bfn )" + UNAUDITED + r"\(", live(text)):
            callers.add(name)
    for index, entry in enumerate(known):
        if not entry.get("reason"):
            errors.append(f"dropped_writes: {entry.get('file')} has no reason")
        if index not in used:
            errors.append(f"dropped_writes: {entry.get('file')} ({entry.get('contains')}) matches nothing now; take it out")
    for name in sorted(callers - allowed):
        errors.append(f"{name}: takes controller entries with no audit chain ({UNAUDITED}); start a chain, or list it in unaudited_callers with the reason it has no real controller")
    for name in sorted(str(name) for name in allowed - callers):
        errors.append(f"unaudited_callers: {name} no longer calls {UNAUDITED}; take it out")
    return errors


def main(argv: list[str]) -> int:
    root = Path(argv[1]) if len(argv) > 1 else Path(__file__).resolve().parents[1]
    try:
        table = json.loads((root / TABLE).read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        print(f"{TABLE}: cannot read the list: {error}", file=sys.stderr)
        return 1
    errors = check(root, table)
    if errors:
        for error in errors:
            print(error, file=sys.stderr)
        print(f"audit coverage: {len(errors)} problem(s); the list is {TABLE}", file=sys.stderr)
        return 1
    counts = {cls: sum(row["class"] == cls for row in table["rows"]) for cls in CLASSES}
    print("audit coverage: " + ", ".join(f"{cls} {n}" for cls, n in counts.items()) + ": ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
