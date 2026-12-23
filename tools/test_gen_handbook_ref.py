#!/usr/bin/env python3
import tempfile
import unittest
from pathlib import Path

import gen_handbook_ref as g

REAL = Path(__file__).resolve().parents[1]

NET_RS = """\
pub const NET_COUNT: usize = 2;
pub enum NetId {
    ConflictAlert = 0,
    Msaw = 1,
}
pub fn net_name(n: NetId) -> &'static str {
    match n {
        NetId::ConflictAlert => "CONFLICT ALERT",
        NetId::Msaw => "MSAW",
    }
}
pub enum Reason {
    /// The budget ran out. More words.
    BudgetExceeded = 1,
}
pub const REASONS: [Reason; 1] = [Reason::BudgetExceeded];
pub fn reason_text(r: Reason) -> &'static str {
    match r {
        Reason::BudgetExceeded => "BUDGET EXCEEDED",
    }
}
"""
LIMITS = """\
[[limit]]
key = "oa_x::MAX_A"
file = "crates/x/lib.rs"
group = "G"
unit = "bytes"
why = "because"
"""
SRC = "pub const MAX_A: usize = 64 * 1024;\n"
REQS = "- **OA-AAA-001** First one. More.\n  continued\n- **OA-AAA-002** WITHDRAWN\n"


KEYS_RS = """\
use crate::lim::BIG;
use oa_safety::keys::{Bound, KeyDoc};

pub const {P}_A: KeyDoc = KeyDoc {
    name: "a",
    ty: "usize",
    unit: "ns",
    min: Bound::Incl(1.0),
    max: Bound::Incl(BIG as f64),
    purpose: "The a.",
    also: "Also this.",
};
pub const {P}_B: KeyDoc = KeyDoc {
    name: "b",
    ty: "f64",
    unit: "s",
    min: Bound::Field("a"),
    max: Bound::Excl(-2.5),
    purpose: "The b.",
    also: "",
};
pub const {P}_KEYS: [KeyDoc; 2] = [{P}_A, {P}_B];
pub const {P}_PRESET_KEYS: [KeyDoc; 1] = [{P}_A];
"""
CONSOLE_RS = """\
pub const WORD_A: WordDoc = WordDoc {
    word: "A",
    args: "n",
    example: "A 1",
    does: "Does a | b.",
    taken_by: "console and demo",
    refusals: &["a refusal", "another"],
    req: "OA-AAA-001",
};
pub const WORD_ANY: WordDoc = WordDoc {
    word: "(any other line)",
    args: "",
    example: "",
    does: "Else.",
    taken_by: "demo only",
    refusals: &[],
    req: "OA-AAA-001",
};
pub const CONSOLE_WORDS: [WordDoc; 2] = [WORD_A, WORD_ANY];
"""
EMERGENCY_RS = """\
pub const WORD_E: WordDoc = WordDoc {
    word: "E",
    args: "",
    example: "E",
    does: "Marks.",
    taken_by: "session console",
    refusals: &[],
    req: "OA-AAA-001",
};
pub const EMERGENCY_WORDS: [WordDoc; 1] = [WORD_E];
"""
TRAFFIC_RS = """\
pub const TAG_A: TagDoc = TagDoc {
    tag: "A?",
    kind: "state",
    bit: T_A,
    means: "Says a | b.",
    req: "OA-AAA-001",
};
pub const TAG_DOCS: [TagDoc; 1] = [TAG_A];
"""
SAFETY_RS = """\
pub const FEED_A: FeedNoticeDoc = FeedNoticeDoc {
    state: "Slow",
    shown: "FEED <name> SLOW",
    means: "Late.",
    req: "OA-AAA-001",
};
pub const FEED_NOTICES: [FeedNoticeDoc; 1] = [FEED_A];
"""
LIM_RS = "pub const BIG: usize = 60 * SMALL;\nconst SMALL: usize = 1_000;\n"
STATE_RS = "use crate::keys::{P}_A;\n\nfn check() {\n    {P}_A.require(1.0);\n}\n"


class Fixture:
    def __init__(self, limits=LIMITS, src=SRC):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.write("crates/x/lib.rs", src)
        self.write("docs/guide/reference/limits.toml", limits)
        self.write("crates/oa-net-state/src/net.rs", NET_RS)
        self.write("docs/requirements/safety-nets.md", REQS)
        self.write("docs/requirements/RETIRED.txt", "# c\nOA-OLD-001\n")
        self.write("crates/oa-display/src/core/console.rs", CONSOLE_RS)
        self.write("tools/oa-regional-session/src/emergency_console.rs", EMERGENCY_RS)
        self.write("crates/oa-display/src/core/traffic.rs", TRAFFIC_RS)
        self.write("crates/oa-display/src/core/safety.rs", SAFETY_RS)
        for crate, p in (("oa-ca", "CA"), ("oa-msaw", "MSAW")):
            self.write(f"crates/{crate}/src/keys.rs", KEYS_RS.replace("{P}", p))
            self.write(f"crates/{crate}/src/lim.rs", LIM_RS)
            self.write(f"crates/{crate}/src/state.rs", STATE_RS.replace("{P}", p))

    def write(self, rel, text):
        p = self.root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")

    def run(self, check=False):
        return g.run(self.root, check)


class Tests(unittest.TestCase):
    def fx(self, **kw):
        f = Fixture(**kw)
        self.addCleanup(f.tmp.cleanup)
        return f

    def test_clean_fixture_writes_then_checks(self):
        f = self.fx()
        f.write("docs/guide/ch.md", "Limit <!-- val:oa_x::MAX_A=65536 --> and OA-AAA-001.\n")
        self.assertEqual(f.run(), [])
        self.assertEqual(f.run(check=True), [])
        text = (f.root / "docs/guide/reference/limits.md").read_text()
        self.assertIn("| `oa_x::MAX_A` | 65,536 | bytes | because | `crates/x/lib.rs:1` |", text)

    def test_a_note_of_a_group_stands_once_over_its_table(self):
        f = self.fx(limits=LIMITS.replace('why = "because"', 'why = "because"\nnote = "Read this."', 1))
        self.assertEqual(f.run(), [])
        text = (f.root / "docs/guide/reference/limits.md").read_text()
        self.assertEqual(text.count("Read this."), 1)
        self.assertIn("\n\nRead this.\n\n| Name |", text)

    def test_value_differs(self):
        f = self.fx()
        f.write("docs/guide/ch.md", "ok\n<!-- val:oa_x::MAX_A=65535 -->\n")
        self.assertEqual(f.run(), ["docs/guide/ch.md:2: val:oa_x::MAX_A says 65535 but the code has 65,536"])

    def test_value_with_underscores_and_float_form_matches(self):
        f = self.fx()
        f.write("docs/guide/ch.md", "<!-- val:oa_x::MAX_A=65_536.0 -->\n")
        self.assertEqual(f.run(), [])

    def test_const_missing(self):
        f = self.fx(src="pub const OTHER: usize = 1;\n")
        self.assertEqual(f.run(), ["docs/guide/reference/limits.toml: oa_x::MAX_A: const MAX_A not found in crates/x/lib.rs at crates/x/lib.rs"])

    def test_tag_names_unlisted_const(self):
        f = self.fx()
        f.write("docs/guide/ch.md", "<!-- val:oa_x::MAX_B=1 -->\n")
        self.assertEqual(f.run(), ["docs/guide/ch.md:1: val:oa_x::MAX_B is not in docs/guide/reference/limits.toml"])

    def test_unevaluable_expression(self):
        f = self.fx(src="pub const MAX_A: usize = foo(3);\n")
        self.assertEqual(f.run(), ["docs/guide/reference/limits.toml: oa_x::MAX_A: cannot evaluate 'foo(3)' at crates/x/lib.rs"])

    def test_name_from_other_file_is_not_guessed(self):
        f = self.fx(src="pub const MAX_A: usize = 2 * OTHER;\n")
        self.assertEqual(f.run(), ["docs/guide/reference/limits.toml: oa_x::MAX_A: cannot evaluate '2 * OTHER': OTHER is not a const of this file or one it imports at crates/x/lib.rs"])

    def test_same_file_name_and_shift_and_float(self):
        for src, want in [
            ("const N: i64 = 1_000;\npub const MAX_A: i64 = 60 * N;\n", 60000),
            ("pub const MAX_A: usize = 1 << 20;\n", 1048576),
            ("pub const MAX_A: f64 = 1.0e3;\n", 1000),
        ]:
            f = self.fx(src=src)
            rows, errors = g.load_limits(f.root)
            self.assertEqual(errors, [])
            self.assertEqual(rows[0]["value"], want)

    def test_duplicate_const_is_refused(self):
        f = self.fx(src="pub const MAX_A: usize = 1;\nconst MAX_A: usize = 2;\n")
        self.assertEqual(f.run(), ["docs/guide/reference/limits.toml: oa_x::MAX_A: const MAX_A is defined 2 times at crates/x/lib.rs"])

    def test_unknown_id(self):
        f = self.fx()
        f.write("docs/guide/ch.md", "See OA-AAA-009.\n")
        self.assertEqual(f.run(), ["docs/guide/ch.md:1: requirement OA-AAA-009 does not exist"])

    def test_retired_id(self):
        f = self.fx()
        f.write("docs/guide/ch.md", "See OA-OLD-001.\n")
        self.assertEqual(f.run(), ["docs/guide/ch.md:1: requirement OA-OLD-001 is retired"])

    def test_withdrawn_id(self):
        f = self.fx()
        f.write("docs/guide/ch.md", "See OA-AAA-002.\n")
        self.assertEqual(f.run(), ["docs/guide/ch.md:1: requirement OA-AAA-002 is withdrawn"])

    def test_malformed_tags(self):
        f = self.fx()
        f.write("docs/guide/ch.md", "<!-- val:oa_x::MAX_A -->\n<!-- val:oa_x::MAX_A=abc -->\n<!--val:oa_x::MAX_A=1 -->\n<!-- val:oa_x::MAX_A=1\n")
        self.assertEqual(f.run(), [
            "docs/guide/ch.md:1: malformed tag '<!-- val:oa_x::MAX_A -->'",
            "docs/guide/ch.md:2: malformed tag '<!-- val:oa_x::MAX_A=abc -->'",
            "docs/guide/ch.md:3: malformed tag '<!--val:oa_x::MAX_A=1 -->'",
            "docs/guide/ch.md:4: malformed tag '<!-- val:oa_x::MAX_A=1'",
        ])

    def test_reference_files_are_not_scanned_as_prose(self):
        f = self.fx()
        f.run()
        f.write("docs/guide/reference/extra-note.md", "OA-ZZZ-999\n")
        self.assertEqual(f.run(check=True), ["docs/guide/reference/extra-note.md: not generated by python3 tools/gen_handbook_ref.py, remove it"])

    def test_stale_and_missing_generated_files(self):
        f = self.fx()
        f.run()
        f.write("docs/guide/reference/nets.md", "old\n")
        (f.root / "docs/guide/reference/limits.md").unlink()
        self.assertEqual(f.run(check=True), [
            "docs/guide/reference/limits.md: out of date, run python3 tools/gen_handbook_ref.py",
            "docs/guide/reference/nets.md: out of date, run python3 tools/gen_handbook_ref.py",
        ])

    def test_missing_limits_field_and_bad_key_and_duplicate(self):
        bad = 'key = "oa_x::MAX_A"\nfile = "crates/x/lib.rs"\ngroup = "G"\nunit = "u"\nwhy = "w"\n'
        f = self.fx(limits="[[limit]]\n" + bad + "[[limit]]\n" + bad + '[[limit]]\nkey = "nope"\nfile = "a"\ngroup = "G"\nunit = "u"\nwhy = "w"\n[[limit]]\nkey = "oa_x::B"\nfile = "a"\ngroup = "G"\nunit = "u"\n')
        self.assertEqual(f.run(), [
            "docs/guide/reference/limits.toml: oa_x::MAX_A: listed twice",
            "docs/guide/reference/limits.toml: nope: key must look like crate_name::CONST_NAME",
            "docs/guide/reference/limits.toml: oa_x::B: missing field why",
        ])

    def test_net_table_consistency(self):
        for old, new, msg in [
            ("NET_COUNT: usize = 2", "NET_COUNT: usize = 3", "crates/oa-net-state/src/net.rs: NET_COUNT does not equal the NetId variants"),
            ("[Reason; 1]", "[Reason; 2]", "crates/oa-net-state/src/net.rs: REASONS does not list every Reason variant"),
            ('        NetId::Msaw => "MSAW",\n', "", "crates/oa-net-state/src/net.rs: net_name has no text for NetId::Msaw"),
            ('        Reason::BudgetExceeded => "BUDGET EXCEEDED",\n', "", "crates/oa-net-state/src/net.rs: reason_text has no text for Reason::BudgetExceeded"),
        ]:
            f = self.fx()
            f.write("crates/oa-net-state/src/net.rs", NET_RS.replace(old, new))
            self.assertEqual(f.run(), [msg])

    def test_requirement_table_rows(self):
        text = g.render_requirements(REQS)
        self.assertIn("| OA-AAA-001 | First one. |", text)
        self.assertIn("| OA-AAA-002 | WITHDRAWN. WITHDRAWN |", text)

    def test_adaptation_table_rows(self):
        f = self.fx()
        f.run()
        text = (f.root / "docs/guide/reference/adaptation.md").read_text()
        self.assertIn(
            "| `a` | usize | ns | >= 1 (0.000000001 s) | <= 60,000 (0.00006 s) | The a. | Also this. |"
            " `crates/oa-ca/src/keys.rs:4` | `crates/oa-ca/src/state.rs:4` |",
            text,
        )
        self.assertIn(
            "| `b` | f64 | s | >= a | < -2.5 | The b. |  | `crates/oa-ca/src/keys.rs:13` | `-` |",
            text,
        )
        self.assertIn("## Minimum safe altitude warning (`oa_msaw::MsawConfig`)", text)

    def test_preset_key_table_is_generated_and_a_changed_row_fails_the_check(self):
        f = self.fx()
        f.run()
        text = (f.root / "docs/guide/reference/adaptation.md").read_text()
        self.assertIn("## Conflict alert preset (`oa_ca::CaPreset`)", text)
        self.assertEqual(f.run(check=True), [])
        keys = "crates/oa-ca/src/keys.rs"
        # The preset table is a second list in the same file; a row of it changed in the code and
        # not in the handbook is refused, and a table missing from the file is refused by name.
        f.write(keys, KEYS_RS.replace("{P}", "CA").replace('purpose: "The a."', 'purpose: "The a, changed."'))
        self.assertEqual(
            f.run(check=True),
            ["docs/guide/reference/adaptation.md: out of date, run python3 tools/gen_handbook_ref.py"],
        )
        f.write(keys, KEYS_RS.replace("{P}", "CA").replace("pub const CA_PRESET_KEYS", "pub const CA_OTHER_KEYS"))
        self.assertEqual(f.run(), [f"{keys}: table CA_PRESET_KEYS not found"])

    def test_console_table_rows_and_drift(self):
        f = self.fx()
        f.run()
        text = (f.root / "docs/guide/reference/console.md").read_text()
        self.assertIn(
            "| `A` | n | `A 1` | Does a \\| b. | console and demo | a refusal / another | OA-AAA-001 |"
            " `crates/oa-display/src/core/console.rs:1` |",
            text,
        )
        self.assertIn("| `(any other line)` |  |  | Else. | demo only |  | OA-AAA-001 |", text)
        marked = text.split("## Marked emergencies", 1)[1]
        self.assertIn("| `E` |  | `E` | Marks. | session console |  | OA-AAA-001 |", marked)
        self.assertEqual(f.run(check=True), [])
        path = "crates/oa-display/src/core/console.rs"
        f.write(path, CONSOLE_RS.replace('"another"', '"a third"'))
        self.assertEqual(
            f.run(check=True),
            ["docs/guide/reference/console.md: out of date, run python3 tools/gen_handbook_ref.py"],
        )

    def test_console_table_refusals(self):
        path = "crates/oa-display/src/core/console.rs"
        for old, new, msg in [
            ("[WordDoc; 2]", "[WordDoc; 3]", f"{path}: CONSOLE_WORDS says 3 rows and lists 2"),
            ("[WORD_A, WORD_ANY]", "[WORD_A, WORD_A]", f"{path}: CONSOLE_WORDS lists a row twice"),
            ("[WORD_A, WORD_ANY]", "[WORD_A, WORD_B]", f"{path}: row WORD_B is listed in CONSOLE_WORDS but not defined"),
            ("pub const CONSOLE_WORDS", "pub const OTHER", f"{path}: table CONSOLE_WORDS not found"),
            ('    example: "A 1",\n', "", f"{path}: WORD_A: no example"),
            ('    refusals: &["a refusal", "another"],\n', "", f"{path}: WORD_A: no refusals"),
            ('req: "OA-AAA-001",\n};\npub const WORD_ANY', 'req: "OA-NOPE-001",\n};\npub const WORD_ANY', f"{path}: WORD_A: requirement OA-NOPE-001 does not exist"),
            ('req: "OA-AAA-001",\n};\npub const WORD_ANY', 'req: "OA-AAA-002",\n};\npub const WORD_ANY', f"{path}: WORD_A: requirement OA-AAA-002 is withdrawn"),
            ('req: "OA-AAA-001",\n};\npub const WORD_ANY', 'req: "OA-OLD-001",\n};\npub const WORD_ANY', f"{path}: WORD_A: requirement OA-OLD-001 is retired"),
        ]:
            f = self.fx()
            f.write(path, CONSOLE_RS.replace(old, new))
            self.assertEqual(f.run(), [msg], (old, new))

    def test_tag_and_feed_tables_rows_and_drift(self):
        f = self.fx()
        f.run()
        ref = f.root / "docs/guide/reference"
        self.assertIn(
            "| `A?` | state | Says a \\| b. | OA-AAA-001 | `crates/oa-display/src/core/traffic.rs:1` |",
            (ref / "tags.md").read_text(),
        )
        self.assertIn(
            "| `Slow` | `FEED <name> SLOW` | Late. | OA-AAA-001 | `crates/oa-display/src/core/safety.rs:1` |",
            (ref / "feeds.md").read_text(),
        )
        self.assertEqual(f.run(check=True), [])
        f.write("crates/oa-display/src/core/traffic.rs", TRAFFIC_RS.replace('"A?"', '"B?"'))
        f.write("crates/oa-display/src/core/safety.rs", SAFETY_RS.replace("Late.", "Later."))
        self.assertEqual(
            f.run(check=True),
            [
                "docs/guide/reference/tags.md: out of date, run python3 tools/gen_handbook_ref.py",
                "docs/guide/reference/feeds.md: out of date, run python3 tools/gen_handbook_ref.py",
            ],
        )
        f.write("crates/oa-display/src/core/traffic.rs", TRAFFIC_RS.replace('req: "OA-AAA-001"', 'req: "OA-AAA-002"'))
        f.write("crates/oa-display/src/core/safety.rs", SAFETY_RS.replace("FEED_NOTICES", "OTHER"))
        self.assertEqual(
            f.run(),
            ["crates/oa-display/src/core/traffic.rs: TAG_A: requirement OA-AAA-002 is withdrawn"],
        )
        f.write("crates/oa-display/src/core/traffic.rs", TRAFFIC_RS)
        self.assertEqual(f.run(), ["crates/oa-display/src/core/safety.rs: table FEED_NOTICES not found"])

    def test_key_table_refusals(self):
        keys = "crates/oa-ca/src/keys.rs"
        for old, new, msg in [
            ("[KeyDoc; 2]", "[KeyDoc; 3]", f"{keys}: CA_KEYS says 3 rows and lists 2"),
            ("[CA_A, CA_B]", "[CA_A, CA_A]", f"{keys}: CA_KEYS lists a row twice"),
            ("[CA_A, CA_B]", "[CA_A, CA_C]", f"{keys}: row CA_C is listed in CA_KEYS but not defined"),
            ("pub const CA_KEYS", "pub const CA_OTHER", f"{keys}: table CA_KEYS not found"),
            ('    unit: "s",\n', "", f"{keys}: CA_B: no unit"),
            ("Bound::Incl(BIG as f64)", "Bound::Incl(BIG + 1)", f"{keys}: CA_A: max: cannot evaluate 'BIG + 1'"),
            ("Bound::Incl(BIG as f64)", "Bound::Incl(NOPE)", f"{keys}: CA_A: max: cannot evaluate 'NOPE': NOPE is not a const of this file or one it imports"),
            ("Bound::Incl(1.0)", "Bound::Incl(1.0 / 0.0)", f"{keys}: CA_A: min: cannot evaluate '1.0 / 0.0': division by zero"),
        ]:
            f = self.fx()
            f.write(keys, KEYS_RS.replace("{P}", "CA").replace(old, new))
            self.assertEqual(f.run(), [msg], (old, new))

    def test_negative_literals_and_division_are_evaluated(self):
        f = self.fx()
        f.write("crates/x/lib.rs", "pub const MAX_A: f64 = BASE / 10.0;\nconst BASE: f64 = 1.0e6;\n")
        rows, errors = g.load_limits(f.root)
        self.assertEqual((errors, rows[0]["value"]), ([], 100000.0))
        self.assertEqual(g.evaluate(f.root, Path("crates/x/lib.rs"), "-900_000_000.0"), -900000000.0)

    def test_timers_are_shown_in_seconds_beside_the_value(self):
        self.assertEqual(g.with_seconds(60_000_000_000, "ns"), "60,000,000,000 (60 s)")
        self.assertEqual(g.with_seconds(60_000, "ms"), "60,000 (60 s)")
        self.assertEqual(g.with_seconds(5_000_000, "microseconds"), "5,000,000 (5 s)")
        self.assertEqual(g.with_seconds(0, "ns"), "0")
        self.assertEqual(g.with_seconds(300, "s"), "300")

    def test_real_repository_is_current(self):
        self.assertEqual(g.run(REAL, check=True), [])


if __name__ == "__main__":
    unittest.main()
