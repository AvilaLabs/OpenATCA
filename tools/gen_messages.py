#!/usr/bin/env python3
"""The message table: docs/operations/MESSAGES.md from docs/operations/messages.toml (OA-REG-102).

Every failure or refusal text the scope, the console and the technician can see is a row of
docs/operations/messages.toml: id, text (as written in the source), condition, next action, source.
`SOURCES` below names the files and the kinds of string literal that are read as messages: refusal
reasons, `Err` strings, enum-arm texts, constants, banner pieces. The check reads those files, outside
their `#[cfg(test)]` part, and fails when a literal has no row, when a row's text is not in its source
any more, or when a failure row has no next action. A literal that is not a message (a label, a name)
is listed under `[[label]]` with why. A failure row either states its next action in its text
(`in_text`), was changed to (`changed`) or needs none (`no_action`, the refusal is the answer);
`technician` marks the changed ones whose next action is REPORT TO TECHNICIAN because the facility
procedure is not known to us (`why` in the row). Standard library only.

Usage:
  gen_messages.py            write docs/operations/MESSAGES.md
  gen_messages.py --check    validate messages.toml against the sources, and fail if MESSAGES.md is stale
  gen_messages.py --scan     list the literals the sources hold, as TOML stubs (to start a new row)
"""
import argparse
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TABLE = Path("docs/operations/messages.toml")
OUT = Path("docs/operations/MESSAGES.md")

LIT = r'"((?:[^"\\]|\\.)*)"'
# One literal per kind, the first string of the call.
KINDS = {
    "refusal": re.compile(r"(?:\brefuse|\.refusal|\bfail)\(\s*(?:ordinal,\s*)?&?(?:format!\()?\s*" + LIT, re.S),
    "err": re.compile(r"\bErr\(\s*(?:format!\(\s*)?" + LIT, re.S),
    "ok_or": re.compile(r"\.ok_or\(\s*" + LIT, re.S),
    "arm": re.compile(r"\b[A-Z]\w+::[A-Z]\w+(?:\([^)]*\)|\s*\{[^}]*\})?\s*=>\s*(?:\{\s*)?\(?\s*" + LIT, re.S),
    "const": re.compile(r"\bconst\s+\w+:\s*&(?:'static\s+)?str\s*=\s*" + LIT),
    "field": re.compile(r"^\s+[a-z_]+:\s*" + LIT + r",\s*$", re.M),
    "push": re.compile(r"text_push_str\(\s*&?\s*(?:mut\s+)?\w+,\s*" + LIT, re.S),
    "notice": re.compile(r"\bnotice_overlay\(\s*(?:\w+\.)?(?:\w+,\s*)?" + LIT, re.S),
    # A literal alone on its line: the arms of a function that gives a reason as text. Only prose of three
    # words or more, with no tab, newline or leading brace, counts.
    "bare": re.compile(r'^\s*(?:[(\w_,\s)]*=>\s*)?"([^"\\\t\n{][^"\\\t\n]*\s[^"\\\t\n]*\s[^"\\\t\n]*)"(?:\.[a-z_]+\(\))?[,;)]*\s*$', re.M),
    # A counted notice: the words before and after a number, one text with the number as `{count}`.
    "counted": re.compile(r'\bcounted_notice\(\s*"([^"]*)",\s*\w+,\s*"([^"]*)"\s*\)'),
    # The word that starts a row of the conflict list, and the state words of the terrain list.
    "grade_word": re.compile(r'\bGrade::\w+\s*=>\s*"(ADV|CAUT|WARN)"'),
    "msaw_word": re.compile(r'\bMarkerState::\w+\s*=>\s*"(CAUTION|WARNING)"'),
    # The two lines of the raw picture's notice besides its banner: how old the newest report is, and that none came.
    "raw_notice": re.compile(r'"((?:NEWEST REPORT|NO POSITION REPORT RECEIVED)[^"]*)"'),
    "limit": re.compile(r'"((?:ACTION LIMIT|PRESENTATION WINDOW FULL|JOURNAL FULL)[^"]*)"'),
}

D = "crates/oa-display/src/core/"
S = "tools/oa-regional-session/src/"
R = "crates/oa-relief/src/core/"
SOURCES = {
    "tools/oa-display-screen/src/entries.rs": ("const",),
    "tools/oa-display-screen/src/screen.rs": ("const",),
    D + "interaction.rs": ("field", "arm"),
    D + "workstation.rs": ("arm",),
    D + "console.rs": ("err",),
    D + "ctl_tools.rs": ("err",),
    D + "safety.rs": ("push", "arm", "const"),
    D + "status_strip.rs": ("arm", "counted"),
    D + "weather.rs": ("counted",),
    "crates/oa-wx/src/notice.rs": ("const",),
    "crates/oa-ca/src/grade.rs": ("grade_word",),
    D + "status_area.rs": ("arm",),
    D + "ownership.rs": ("push",),
    "crates/oa-ifc/src/notice.rs": ("const", "arm"),
    S + "interfacility/units.rs": ("const",),
    D + "traffic.rs": ("push", "const"),
    "crates/oa-net-state/src/net.rs": ("arm",),
    S + "surveillance.rs": ("msaw_word", "raw_notice"),
    S + "presentation.rs": ("const",),
    S + "presentation_neighbours.rs": ("const",),
    S + "switch_answers.rs": ("const",),
    S + "interfacility/strip.rs": ("const",),
    "crates/oa-reference-display/src/setup.rs": ("const",),
    "tools/oa-dis-adapter/src/status.rs": ("const",),
    "crates/oa-display-interface/src/silence.rs": ("const",),
    "crates/oa-display-interface/src/switch.rs": ("const",),
    "crates/oa-display-stream/src/choose.rs": ("const",),
    S + "operator.rs": ("refusal", "err", "ok_or", "notice", "limit", "bare", "const"),
    S + "operator_journal.rs": ("err", "ok_or"),
    S + "operator_begin.rs": ("err",),
    S + "operator_neighbour.rs": ("err", "const"),
    S + "operator_served.rs": ("err", "ok_or", "const"),
    S + "operator_session.rs": ("err", "const"),
    S + "session_change.rs": ("const",),
    S + "runtime/package_approval.rs": ("const",),
    S + "runtime/flight_refusals.rs": ("const",),
    S + "runtime/rules.rs": ("const",),
    S + "operator_terminal.rs": ("err", "ok_or", "notice"),
    S + "display_report.rs": ("const",),
    S + "frame_text.rs": ("const",),
    S + "entry_audit.rs": ("const",),
    S + "entry_chain_start.rs": ("const",),
    S + "entry_held.rs": ("const",),
    S + "entry_pending.rs": ("const",),
    S + "entry_pump.rs": ("const",),
    S + "host_faults.rs": ("const",),
    S + "frame_work.rs": ("const",),
    S + "training.rs": ("const",),
    S + "memory_guard.rs": ("const",),
    "crates/oa-audit-log/src/shell/mod.rs": ("const",),
    S + "commands.rs": ("err", "bare"),
    S + "commands/authority.rs": ("err", "bare", "const"),
    S + "holds.rs": ("refusal", "err", "arm", "const"),
    S + "sectors.rs": ("refusal", "err", "arm", "const", "bare"),
    S + "signin.rs": ("refusal", "err", "const", "bare"),
    # The sign-in and relief plans and texts moved to oa-relief, which the console and the web demo share.
    R + "signin.rs": ("refusal", "err", "const", "bare"),
    R + "text.rs": ("err",),
    "crates/oa-relief/src/shell/registry.rs": ("refusal", "err"),
    S + "sua.rs": ("refusal", "err", "bare", "const"),
    S + "track_control.rs": ("refusal", "err", "const"),
    S + "liveview.rs": ("refusal", "err", "bare"),
    S + "alert_control.rs": ("refusal", "err", "arm", "bare"),
    S + "ca_console.rs": ("err", "const"),
    S + "emergency_marks.rs": ("const",),
    S + "emergency_console.rs": ("err", "const"),
    S + "hold_console.rs": ("err",),
    S + "entry_request.rs": ("const",),
    S + "sector_console.rs": ("err",),
    S + "chain_rollbacks.rs": ("const",),
    S + "presentation_from_runtime.rs": ("const",),
    "crates/oa-reference-display/src/source_marks.rs": ("const",),
    S + "sectors/source.rs": ("err", "const", "bare"),
    S + "operator_sectors.rs": ("refusal", "err", "ok_or", "notice", "limit", "bare", "const"),
    S + "crda_session.rs": ("refusal", "err"),
    S + "mci_session.rs": ("refusal", "err"),
    S + "emergency_alerts.rs": ("arm",),
    S + "wake_session.rs": ("refusal", "err"),
}
# Spelled out in the table, not in a source: only these may have no literal in their source.
KEYS = ("id", "text", "condition", "next_action", "source")
FIELD_BOOLS = ("failure", "in_text", "changed", "no_action", "held", "technician")
# A text of the console row is cut at 128 characters with the row prefix before it; one printed to the
# technician's terminal at start (terminal = true) is not.
MAX_TEXT = 110
MAX_TERMINAL = 200


class MessageError(Exception):
    pass


def literals(root):
    """{(source, text): kind} of every message literal the sources hold, outside their tests."""
    found = {}
    for source, kinds in SOURCES.items():
        path = root / source
        try:
            body = path.read_text()
        except OSError as error:
            raise MessageError(f"cannot read {source}: {error}") from error
        test_mod = re.search(r"#\[cfg\(test\)\]\s*(?:pub\s+)?mod\b", body)
        if test_mod:
            body = body[: test_mod.start()]
        for kind in kinds:
            for match in KINDS[kind].finditer(body):
                text = re.sub(r"\\\n\s*", "", match.group(1))
                if kind == "counted":
                    text = match.group(1) + "{count}" + match.group(2)
                found.setdefault((source, text), kind)
    return found


def load(root):
    try:
        data = tomllib.loads((root / TABLE).read_text())
    except (OSError, tomllib.TOMLDecodeError) as error:
        raise MessageError(f"cannot read {TABLE}: {error}") from error
    return data.get("message", []), data.get("label", [])


def template_problems(where, text, template):
    """A template is the words of the row's text with a `{name}` where the engine puts a variable part
    (`{name?}` when it may be empty): the words are the row's, none are added or changed."""
    if not isinstance(template, str) or not template.strip():
        return [f"{where}: template must be a text"]
    pieces = re.split(r"\{[^{}]*\}", template)
    if len(pieces) < 2:
        return [f"{where}: a template has a {{name}} placeholder"]
    if not any(text.strip() in piece for piece in pieces):
        return [f"{where}: the words of the row's text are not in its template"]
    return []


def check(root, rows, labels):
    """The problems of the table against the sources, as strings."""
    problems = []
    found = literals(root)
    seen_ids, seen_keys = set(), set()
    for row in rows:
        where = f"message {row.get('id', '?')}"
        for key in KEYS:
            if not isinstance(row.get(key), str) or not row[key].strip():
                problems.append(f"{where}: no {key}")
        for key in FIELD_BOOLS:
            if not isinstance(row.get(key), bool):
                problems.append(f"{where}: {key} must be true or false")
        if problems and problems[-1].startswith(where):
            continue
        if row["id"] in seen_ids:
            problems.append(f"{where}: id is repeated")
        seen_ids.add(row["id"])
        template = row.get("template")
        if template is not None:
            problems.extend(template_problems(where, row["text"], template))
        key = (row["source"], row["text"])
        if key in seen_keys:
            problems.append(f"{where}: text is repeated in {row['source']}")
        seen_keys.add(key)
        if key not in found:
            problems.append(f"{where}: text is not a message literal of {row['source']}; fix the row or SOURCES")
        limit = MAX_TERMINAL if row.get("terminal") else MAX_TEXT
        if len(row["text"]) > limit:
            problems.append(f"{where}: text is {len(row['text'])} characters, over {limit}")
        if row["failure"]:
            ways = [row["in_text"], row["changed"], row["no_action"], row["held"]]
            if ways.count(True) != 1:
                problems.append(f"{where}: a failure either says its next action in its text (in_text), was changed to say it (changed), needs none (no_action) or is held with why")
            if row["held"] and not str(row.get("why", "")).strip():
                problems.append(f"{where}: a held row says why its text is not changed yet (why)")
            if row["held"] and row["technician"]:
                problems.append(f"{where}: a held row has not been changed to REPORT TO TECHNICIAN yet")
            if row["technician"] and not row["changed"]:
                problems.append(f"{where}: a technician row was changed to say REPORT TO TECHNICIAN")
            if row["technician"] != ("REPORT TO TECHNICIAN" in row["text"]) and not row["held"]:
                problems.append(f"{where}: REPORT TO TECHNICIAN is in the text of exactly the technician rows")
            if row["technician"] and "REPORT TO TECHNICIAN" not in row["next_action"]:
                problems.append(f"{where}: a technician row's next action is REPORT TO TECHNICIAN")
            if row["technician"] and not str(row.get("why", "")).strip():
                problems.append(f"{where}: a technician row says why the procedure is not ours (why)")
            if row["changed"] and not row["technician"] and "REPORT TO TECHNICIAN" in row["next_action"]:
                problems.append(f"{where}: only a technician row sends the controller to the technician")
        elif row["changed"] or row["technician"] or row["no_action"] or row["in_text"] or row["held"]:
            problems.append(f"{where}: only a failure has a next action to name")
    for label in labels:
        key = (label.get("source"), label.get("text"))
        if not label.get("why"):
            problems.append(f"label {key[1]!r}: no why")
        if key not in found:
            problems.append(f"label {key[1]!r}: not a literal of {key[0]}")
        if key in seen_keys:
            problems.append(f"label {key[1]!r}: is also a message row")
        seen_keys.add(key)
    for source, text in sorted(found):
        if (source, text) not in seen_keys:
            problems.append(f"{source}: message text without a row in {TABLE}: {text!r}")
    return problems


def cell(text):
    return text.replace("|", "\\|").replace("\n", " ")


def render(rows):
    failures = [r for r in rows if r["failure"]]
    lines = [
        "# Messages the scope, the console and the technician can show",
        "",
        "Generated by `tools/gen_messages.py` from `docs/operations/messages.toml` (OA-REG-102); do not edit.",
        "Each row is a text the product can show, the condition that shows it, the next action the text",
        "names, and the source that holds it. `{...}` marks a part filled in when the text is shown.",
        "Where the right action is a facility procedure we do not know, the text says REPORT TO TECHNICIAN.",
        "",
        f"{len(rows)} texts, {len(failures)} of them failures or refusals: "
        f"{sum(r['in_text'] for r in failures)} already named a next action, "
        f"{sum(r['changed'] for r in failures)} changed to name one "
        f"({sum(r['technician'] for r in failures)} of them say REPORT TO TECHNICIAN), "
        f"{sum(r['no_action'] for r in failures)} need none, "
        f"{sum(r['held'] for r in failures)} are held (their text is not changed yet, see the why of each row).",
        "",
        "| Id | Text | Condition | Next action | Source |",
        "|---|---|---|---|---|",
    ]
    for r in rows:
        lines.append(
            f"| {r['id']} | `{cell(r.get('template', r['text']))}` | {cell(r['condition'])} | {cell(r['next_action'])}{' (held: ' + cell(r['why']) + ')' if r['held'] else ''} | `{r['source']}` |"
        )
    return "\n".join(lines) + "\n"


def run(root, check_only):
    rows, labels = load(root)
    problems = check(root, rows, labels)
    if problems:
        raise MessageError("\n".join(problems))
    text = render(rows)
    out = root / OUT
    if check_only:
        if not out.exists() or out.read_text() != text:
            raise MessageError(f"{OUT} is stale; run tools/gen_messages.py")
        return f"{len(rows)} messages, {len(labels)} labels: ok"
    out.write_text(text)
    return f"wrote {OUT}: {len(rows)} messages"


def scan(root):
    rows, labels = load(root) if (root / TABLE).exists() else ([], [])
    known = {(r["source"], r["text"]) for r in rows} | {(l["source"], l["text"]) for l in labels}
    out = []
    for (source, text), kind in sorted(literals(root).items()):
        if (source, text) not in known:
            out.append(f"{source}\t{kind}\t{text}")
    return "\n".join(out)


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--scan", action="store_true")
    args = parser.parse_args(argv)
    try:
        print(scan(ROOT) if args.scan else run(ROOT, args.check))
    except MessageError as error:
        print(f"gen_messages: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
