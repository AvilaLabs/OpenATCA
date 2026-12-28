"""Tests of the audited action list's check, on a small tree of made-up sources."""

from __future__ import annotations

import contextlib
import copy
import io
import json
import tempfile
import unittest
from pathlib import Path

import check_audit_coverage as audit

SESSION = audit.SESSION
COMMANDS = f"{SESSION}/commands.rs"
# One console word for each grammar, and two for the display's own.
WORDS = {
    "ca_console.rs": ["CA_REMOVE"],
    "emergency_console.rs": ["EMERGENCY_END"],
    "hold_console.rs": ["HOLD", "HOLD CANCEL"],
    "sector_console.rs": ["SECTORS", "SECTORS UNDO"],
    "signin.rs": ["SIGNIN"],
    "liveview.rs": ["RANGE"],
    "sua.rs": ["SUA ACTIVE"],
    "track_control.rs": ["TRACK DROP", "DEPARTURE HOLD"],
    "neighbour_entry.rs": ["NBR HANDOFF"],
    "training.rs": ["HEADING"],
    "operator.rs": ["PREVIEW"],
    "console.rs": ["NEXT", "ASSIGNED"],
}
GRAMMAR = {
    "parse_control": 'match verb { "CA_REMOVE" => 1 }',
    "parse_emergency": 'matches!(*verb, "EMERGENCY_END")',
    "parse_hold": 'match verb { "HOLD" => 1 }',
    "parse_hold_fields": 'match rest { ["CANCEL"] => 1 }',
    "parse_sectors": '(*verb == "SECTORS").then(|| parse_rest(rest))',
    "parse_rest": 'match rest { ["UNDO"] => 1 }',
    "parse_signin_for": 'match fields { ["SIGNIN", u, name] => 1 }',
    "parse_view": 'match fields { ["RANGE", nm] => 1 }',
    "parse_sua": 'match fields { ["SUA", id, "ACTIVE"] => 1 }',
    "parse_track": 'match fields { ["TRACK", rest @ ..] => 1, ["DEPARTURE", rest @ ..] => 2 }',
    "parse_track_word": 'match rest { ["DROP"] => 1 }',
    "parse_departure_word": 'match rest { ["HOLD"] => 1 }',
    "parse_neighbour": 'match fields { ["NBR", unit, "HANDOFF"] => 1 }',
    "read_pilot": 'match fields { ["HEADING", d] => 1 }',
    "parse_action_for": 'if let ["PREVIEW", ..] = fields { return parse_action_for(rest); } parse_control(&f); parse_console_within(&f)',
    "parse_console_within": 'match fields { ["NEXT"] => 1, ["ASSIGNED", feet] => 2 }',
}


def row(name: str, **more: object) -> dict:
    base = {
        "name": name,
        "class": "GAP",
        "what": "an action",
        "file": COMMANDS,
        "function": "apply",
        "record": "none",
        "when": "none",
        "named": "nobody",
        "on_failure": "does not apply",
        "reason": "made up",
    }
    return base | more


class AuditCoverageTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="oa-audit-coverage-")
        self.root = Path(self.temp.name)
        for name, functions in audit.GRAMMARS.values():
            self.write(name, "".join(f"pub fn {f}(fields: &[&str]) {{ {GRAMMAR[f]} }}\n" for f in functions))
        self.write(
            f"{SESSION}/operator.rs",
            self.read(f"{SESSION}/operator.rs")
            + 'fn parse_args() { match key {\n    "--out" if out.is_none() => 1,\n    "--training" => 2,\n} }\n',
        )
        self.write(f"{SESSION}/main.rs", 'fn arguments() { match key {\n    Some("--entry-audit") if a => 1,\n} }\n')
        self.write("crates/oa-feed/src/shell/cli.rs", 'fn f() { match a {\n    "--record" | "--record-raw" => 1,\n    "--env" => 2,\n} }\n')
        self.write(audit.KINDS_FILE, "pub mod kind {\n    pub const NEXT: u16 = 1;\n}\n")
        self.write(audit.INPUTS_FILE, "pub enum LogInput {\n    /// A step.\n    Step {\n        batch: Batch,\n    },\n    Training,\n}\n")
        self.write(audit.ACTIONS_FILE, "pub enum Action {\n    ControllerEntry = 11,\n}\n")
        self.write(
            COMMANDS,
            "fn apply() { append_entry(audit, record)?; }\n"
            "#[cfg(test)]\nmod tests {\n    fn t() { let _ = append_entry(audit, record); }\n}\n",
        )
        self.write("crates/oa-x/tests/x.rs", "#[test]\nfn the_record_is_first() {}\n")
        self.table = {
            "rows": [
                row(
                    "entry",
                    **{"class": "RECORDED"},
                    when="before",
                    record="the chain",
                    test="crates/oa-x/tests/x.rs::the_record_is_first",
                    words=copy.deepcopy(WORDS),
                    kinds=["NEXT"],
                    inputs=["Step", "Training"],
                    actions=["ControllerEntry"],
                    options={"console": ["--out", "--training"], "run": ["--entry-audit"], "feed": ["--record", "--record-raw"]},
                )
            ],
            "dropped_writes": [],
            "unaudited_callers": [],
        }

    def tearDown(self) -> None:
        self.temp.cleanup()

    def write(self, name: str, text: str) -> None:
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def read(self, name: str) -> str:
        return (self.root / name).read_text(encoding="utf-8")

    def swap(self, name: str, old: str, new: str) -> None:
        text = self.read(name)
        self.assertEqual(text.count(old), 1, old)
        self.write(name, text.replace(old, new))

    def refused(self, *words: str) -> None:
        errors = audit.check(self.root, self.table)
        self.assertEqual(len(errors), 1, errors)
        for word in words:
            self.assertIn(word, errors[0])

    # REQ: OA-AUDIT-015
    def test_a_true_list_passes(self) -> None:
        self.assertEqual(audit.check(self.root, self.table), [])

    # REQ: OA-AUDIT-015
    def test_an_action_of_any_kind_that_no_row_names_is_refused(self) -> None:
        console = "crates/oa-display/src/core/console.rs"
        for name, old, new, word in (
            (console, '["NEXT"] => 1', '["NEXT"] => 1, ["HIDE", a] => 3', "console word (console.rs) HIDE"),
            (f"{SESSION}/track_control.rs", '["DROP"] => 1', '["DROP"] => 1, ["SWAP"] => 2', "console word (track_control.rs) SWAP"),
            (audit.KINDS_FILE, "u16 = 1;", "u16 = 1;\n    pub const HIDE: u16 = 9;", "display request kind HIDE"),
            (audit.INPUTS_FILE, "    Training,", "    Training,\n    Hide(HideCommand),", "session input Hide"),
            (audit.ACTIONS_FILE, " = 11,", " = 11,\n    Hide = 12,", "audit action Hide"),
            (f"{SESSION}/operator.rs", '    "--training" => 2,', '    "--training" => 2,\n    "--no-alerts" => 3,', "option of console --no-alerts"),
            (f"{SESSION}/main.rs", "if a => 1,", 'if a => 1,\n    Some("--quiet") => 2,', "option of run --quiet"),
        ):
            with self.subTest(word):
                before = self.read(name)
                self.swap(name, old, new)
                self.refused(word, "in no row")
                self.write(name, before)

    # Derivation: each new phrase is made of words that rows already name in the same grammar, so the
    # comparison word by word finds nothing.
    # REQ: OA-AUDIT-015
    def test_a_new_phrase_of_known_words_is_refused(self) -> None:
        track = f"{SESSION}/track_control.rs"
        for name, old, new, phrase in (
            (track, '["DROP"] => 1', '["DROP"] => 1, ["HOLD", n] => 2', "TRACK HOLD"),
            (track, '["DROP"] => 1', '["DROP"] => 1, ["DROP", "HOLD"] => 2', "TRACK DROP HOLD"),
            (track, '["DROP"] => 1', '["DROP" | "HOLD"] => 1', "TRACK HOLD"),
            (track, '["TRACK", rest @ ..] => 1', '["TRACK"] => 3, ["TRACK", rest @ ..] => 1', "TRACK"),
            ("crates/oa-display/src/core/console.rs", '["NEXT"] => 1', '["NEXT", kind] => match *kind { "ASSIGNED" => 1 }', "NEXT ASSIGNED"),
        ):
            with self.subTest(new):
                before = self.read(name)
                self.swap(name, old, new)
                self.refused("console phrase", f" {phrase} is in the code and in no row")
                self.write(name, before)
        self.table["rows"][0]["words"]["track_control.rs"].append("TRACK HOLD")
        self.refused("console phrase", "TRACK HOLD is in a row and not in the code")

    # REQ: OA-AUDIT-015
    def test_a_loosening_option_of_any_program_needs_a_row(self) -> None:
        self.write("tools/oa-y/src/main.rs", 'fn f() { match a {\n    "--allow-old-map" => 1,\n    "--name" => 2,\n} }\n')
        self.refused("loosening option --allow-old-map")
        self.table["rows"][0]["options"]["other"] = ["--allow-old-map"]
        self.assertEqual(audit.check(self.root, self.table), [])

    # REQ: OA-AUDIT-015
    def test_an_option_read_by_a_comparison_is_seen(self) -> None:
        kept = self.read(f"{SESSION}/main.rs")
        for reads in (
            'if a == "--no-alerts" { quiet(); }',
            'if "--no-alerts" == a { quiet(); }',
            'let quiet = args.iter().any(|a| a == "--no-alerts");',
            'if args.get(1).map(String::as_str) == Some("--no-alerts") { quiet(); }',
            'if args.contains(&"--no-alerts") { quiet(); }',
            'if a != "--no-alerts" { loud(); }',
            'if a.starts_with("--no-alerts") { quiet(); }',
            'if let Some(which) = a.strip_prefix("--no-alerts=") { quiet(which); }',
            'if matches!(a.as_str(), "-q" | "--no-alerts") { quiet(); }',
            'const QUIET: &str = "--no-alerts"; if a == QUIET { quiet(); }',
        ):
            with self.subTest(reads):
                self.write(f"{SESSION}/main.rs", kept + f"fn also() {{ {reads} }}\n")
                self.refused("option of run --no-alerts", "in no row")
                self.write(f"{SESSION}/main.rs", kept)
                self.write("tools/oa-y/src/main.rs", f"fn f() {{ {reads} }}\n")
                self.refused("loosening option --no-alerts")
                self.write("tools/oa-y/src/main.rs", "")

    # REQ: OA-AUDIT-015
    def test_the_inputs_of_an_enum_a_log_input_wraps_are_named_one_by_one(self) -> None:
        self.swap(audit.INPUTS_FILE, "    Training,", "    Training,\n    Audit(AuditInput),")
        name, enum = audit.WRAPPED_INPUTS["Audit"]
        self.write(name, f"pub enum {enum} {{\n    EntryRule,\n}}\n")
        self.refused("session input EntryRule", "in no row")
        self.table["rows"][0]["inputs"].append("EntryRule")
        self.assertEqual(audit.check(self.root, self.table), [])

    # REQ: OA-AUDIT-015
    def test_a_new_grammar_the_console_reads_is_refused(self) -> None:
        self.swap(f"{SESSION}/operator.rs", "parse_control(&f);", "parse_control(&f); parse_weather(&f);")
        self.refused("parse_weather")

    # REQ: OA-AUDIT-015
    def test_a_row_whose_word_file_function_or_test_is_gone_is_refused(self) -> None:
        entry = self.table["rows"][0]
        for field, value, word in (
            ("kinds", ["NEXT", "OLD"], "display request kind OLD is in a row"),
            ("file", f"{SESSION}/old.rs", "old.rs is gone"),
            ("function", "old", "fn old is no longer in"),
            ("function", "t", "fn t is no longer in"),
            ("test", "crates/oa-x/tests/x.rs::old", "::old is gone"),
        ):
            with self.subTest(word):
                kept = entry[field]
                entry[field] = value
                self.refused(word)
                entry[field] = kept
        entry["words"]["console.rs"].append("OLD WORD")
        errors = audit.check(self.root, self.table)
        self.assertEqual(len(errors), 2, errors)

    # REQ: OA-AUDIT-015
    def test_a_test_that_lost_its_attribute_is_gone(self) -> None:
        self.write("crates/oa-x/tests/x.rs", "fn the_record_is_first() {}\n")
        self.refused("the_record_is_first is gone")

    # REQ: OA-AUDIT-015
    def test_a_row_says_what_its_class_needs(self) -> None:
        self.table["rows"][0]["when"] = "after"
        self.refused("entry: a RECORDED action has its record before")
        self.table["rows"][0]["when"] = "before"
        for extra, word in (
            (row("a", reason=""), "a: a GAP row says why"),
            (row("b", **{"class": "COVERED"}), "b: class 'COVERED'"),
            (row("c", **{"class": "RECORDED AFTER"}, when="after"), "c: a RECORDED AFTER row names the test"),
            (row("d", named=""), "d: no named"),
            (row("entry"), "entry: two rows have this name"),
        ):
            with self.subTest(word):
                self.table["rows"].append(extra)
                self.refused(word)
                self.table["rows"].pop()

    # REQ: OA-AUDIT-015
    def test_a_dropped_audit_write_is_refused_in_each_form_and_a_kept_one_is_not(self) -> None:
        kept = self.read(COMMANDS)
        family = "pub(crate) fn run(\n    session: &mut S,\n    audit: &mut AlertControlAudit,\n) -> Result<R, E> {}\n"
        self.write(f"{SESSION}/holds.rs", family)
        for text in (
            "let _ = append_entry(audit, record(a, b));",
            "let _ =\n        crate::entry_audit::append_receipt(path, expected, event);",
            "append_entry(audit, record).ok();",
            "append_entry(audit, record(a)).map_err(|e| say(e)).ok();",
            "let n = record_entry(audit, r).unwrap_or(0);",
            "if let Ok(n) = append_entry(audit, r) { go(n); }",
            "let _ = sink.append(audit, event, kind);",
            "drop(append_entry(audit, r));",
            "append_entry(audit, r).is_ok();",
            "append_entry(audit, r).map_err(|e| say(e)).is_err();",
            "if append_entry(audit, r).is_err() {}",
            "if append_entry(audit, r).is_err() {\n        // Nothing to do.\n    }",
            "if ready && append_entry(audit, r).is_err() {} else { go(); }",
            "if !append_entry(audit, r).is_ok() {} else { go(); }",
            "if append_entry(audit, r).is_ok() {}",
            "if let Err(e) = append_entry(audit, r) {}",
            "match append_entry(audit, r) { Ok(n) => go(n), Err(_) => {} }",
            "match append_entry(audit, r) { Ok(n) => { go(n); } Err(e) => (), }",
            "match append_entry(audit, r) { Ok(n) if n > 1 => go(n), _ => {} }",
            "match append_entry(audit, r) { Ok(_) | Err(_) => {} }",
            "let _kept = append_entry(audit, r);",
            "let _kept: Result<u64, String> = append_entry(audit, r);",
            "let _ = sink.land(audit, event, |reason| say(reason));",
            "let _ = sink.append(&mut self.audit, event, kind);",
            "self.sink.append(&mut self.audit, event, kind).ok();",
            "let _ = out.append(&mut runtime.audit, event, kind);",
            "append_entry(audit, r).map_err(|e| { say(e); }).ok();",
            "append_entry(audit, r).inspect_err(|e| { say(e); }).map(|n| n + 1).ok();",
            "if append_entry(audit, r).map_err(|e| { say(e); }).is_err() {}",
            "let _ = crate::holds::run(session, audit, cmd);",
            "holds::run_with(session, audit, cmd, &mut sink).ok();",
            "let _ = regional_hold_deferred(&mut runtime, &cmd);",
        ):
            with self.subTest(text):
                self.write(COMMANDS, f"fn late() {{\n    {text}\n}}\n" + kept)
                self.refused("the result of an audit write is dropped", f"{COMMANDS}:")
        for text in (
            "append_entry(audit, r).map_err(refuse)?;",
            "if append_entry(audit, r).is_err() { count(); }",
            "let _ = rows.append(&mut more);",
            "let _ = crate::scale_run::run(&config, sink);",
            "let _ = pool.run(job);",
            "let ran = crate::holds::run(session, audit, cmd); show(ran);",
            "append_entry(audit, r).map_err(|e| { say(e); })?;",
            "// let _ = append_entry(audit, r);",
            "let ok = append_entry(audit, r).is_ok(); show(ok);",
            "return append_entry(audit, r).is_ok();",
            "if append_entry(audit, r).is_ok() {} else { count(); }",
            "if let Err(e) = append_entry(audit, r) { count(e); }",
            "match append_entry(audit, r) { Ok(_) => {} Err(e) => count(e), }",
            "match append_entry(audit, r) { Ok(n) => { go(n); } Err(e) => { count(e); } }",
            "match sink.append(audit, event, kind) { Append::Recorded { .. } | Append::Queued => {} Append::Failed(e) => count(e), }",
        ):
            with self.subTest(text):
                self.write(COMMANDS, f"fn late() {{\n    {text}\n}}\n" + kept)
                self.assertEqual(audit.check(self.root, self.table), [])

    # REQ: OA-AUDIT-015
    def test_an_explained_drop_passes_once_and_an_explanation_of_nothing_is_refused(self) -> None:
        drop = "let _ = append_entry(audit, r);"
        self.table["dropped_writes"] = [{"file": COMMANDS, "contains": "let _ = append_entry(", "reason": "counted"}]
        self.refused("matches nothing now")
        self.write(COMMANDS, self.read(COMMANDS) + f"fn late() {{ {drop} }}\n")
        self.assertEqual(audit.check(self.root, self.table), [])
        self.write(COMMANDS, self.read(COMMANDS) + f"fn later() {{ {drop} }}\n")
        self.refused("the result of an audit write is dropped")

    # REQ: OA-AUDIT-015
    def test_a_new_function_that_writes_records_must_be_watched(self) -> None:
        self.write(f"{SESSION}/entry_audit.rs", "pub fn append_quietly() {}\npub fn append_entry() {}\n")
        self.refused("append_quietly", "does not watch")
        self.write(f"{SESSION}/entry_audit.rs", "")
        for text in (
            "pub fn append_quietly(audit: &mut A) -> Result<u64, E> { append_entry(audit, r) }\n",
            "pub fn record_change(audit: &mut AlertControlAudit) -> Result<u64, E> { put(audit) }\n",
        ):
            with self.subTest(text):
                self.write("tools/oa-y/src/note.rs", text)
                self.refused("tools/oa-y/src/note.rs", "does not watch")
        self.write("tools/oa-y/src/note.rs", "pub fn append_marks(rows: &mut Vec<Row>) { rows.push(row()); }\n")
        self.assertEqual(audit.check(self.root, self.table), [])

    # REQ: OA-AUDIT-015, OA-AUDIT-017
    def test_a_program_that_takes_entries_with_no_chain_is_refused(self) -> None:
        name = "tools/oa-y/src/main.rs"
        self.write(name, f"fn main() {{ runtime::{audit.UNAUDITED}(&mut runtime); }}\n")
        self.write("tools/oa-y/tests/y.rs", f"fn t() {{ {audit.UNAUDITED}(&mut runtime); }}\n")
        self.refused(name, "no audit chain")
        self.table["unaudited_callers"] = [{"file": name, "reason": "no controller"}]
        self.assertEqual(audit.check(self.root, self.table), [])
        self.write(name, "fn main() {}\n")
        self.refused("no longer calls")

    # REQ: OA-AUDIT-015
    def test_the_program_exits_with_a_failure_on_a_problem_and_on_no_list(self) -> None:
        def exits() -> int:
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                return audit.main(["check", str(self.root)])

        self.assertEqual(exits(), 1, "no list")
        self.write(audit.TABLE, json.dumps(self.table))
        self.assertEqual(exits(), 0)
        self.table["rows"][0]["kinds"] = []
        self.write(audit.TABLE, json.dumps(self.table))
        self.assertEqual(exits(), 1, "a kind in no row")

    # REQ: OA-AUDIT-015
    def test_the_list_of_this_repository_is_true(self) -> None:
        root = Path(audit.__file__).resolve().parents[1]
        table = json.loads((root / audit.TABLE).read_text(encoding="utf-8"))
        self.assertEqual(audit.check(root, table), [])


if __name__ == "__main__":
    unittest.main()
