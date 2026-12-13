#!/usr/bin/env python3
import tempfile, unittest
from pathlib import Path
import field_monitoring as fm

LOG = {"hazards": [{"id": "HZ-A"}, {"id": "HZ-B"}],
       "open_items": [{"id": "H1", "revisit": True, "detail": "counter c_new"}, {"id": "H2", "detail": "c_new"}]}


def entry(**kw):
    ind = {"means": "m", "names": ["hits"], "kind": "field", "file": "a.rs", "target": "t",
           "basis": "ours", "why": "w", "next": "n"}
    ind.update(kw)
    return ind


class Check(unittest.TestCase):
    def run_case(self, entries, code="pub struct S { pub hits: u32 }"):
        with tempfile.TemporaryDirectory() as d:
            (Path(d) / "a.rs").write_text(code)
            return fm.problems({"hazard": entries}, LOG, Path(d))

    def test_clean(self):
        e, _ = self.run_case([{"id": "HZ-A", "indicator": [entry()]}, {"id": "HZ-B", "indicator": [entry()]}])
        self.assertEqual(e, [])

    def test_missing_hazard(self):
        e, _ = self.run_case([{"id": "HZ-A", "indicator": [entry()]}])
        self.assertTrue(any("HZ-B: no entry" in x for x in e))

    def test_missing_counter(self):
        e, _ = self.run_case([{"id": "HZ-A", "indicator": [entry(names=["gone"])]}, {"id": "HZ-B", "indicator": [entry()]}])
        self.assertTrue(any("gone" in x for x in e))

    def test_private_field_is_not_a_counter(self):
        e, _ = self.run_case([{"id": "HZ-A", "indicator": [entry()]}, {"id": "HZ-B", "indicator": [entry()]}], "struct S { hits: u32 }")
        self.assertEqual(len(e), 2)

    def test_ours_needs_why_and_next(self):
        e, _ = self.run_case([{"id": "HZ-A", "indicator": [entry(why="")]}, {"id": "HZ-B", "indicator": [entry()]}])
        self.assertTrue(any("needs why" in x for x in e))

    def test_gap_needs_hole_naming_counter(self):
        g = {"missing": "x", "counter": "c_new", "counts": "y", "hole": "H1"}
        e, _ = self.run_case([{"id": "HZ-A", "gap": [g]}, {"id": "HZ-B", "indicator": [entry()]}])
        self.assertEqual(e, [])
        g2 = dict(g, hole="H2")
        e, _ = self.run_case([{"id": "HZ-A", "gap": [g2]}, {"id": "HZ-B", "indicator": [entry()]}])
        self.assertTrue(any("revisit" in x for x in e))
        g3 = dict(g, counter="other")
        e, _ = self.run_case([{"id": "HZ-A", "gap": [g3]}, {"id": "HZ-B", "indicator": [entry()]}])
        self.assertTrue(any("does not name" in x for x in e))

    def test_code_basis_needs_source_and_prints_as_code_documentation(self):
        e, _ = self.run_case([{"id": "HZ-A", "indicator": [entry(basis="code")]}, {"id": "HZ-B", "indicator": [entry()]}])
        self.assertTrue(any("needs source" in x for x in e))
        ok = entry(basis="code", source="the doc comment")
        e, _ = self.run_case([{"id": "HZ-A", "indicator": [ok]}, {"id": "HZ-B", "indicator": [entry()]}])
        self.assertEqual(e, [])
        t = fm.table({"hazard": [{"id": "HZ-A", "indicator": [ok]}]})
        self.assertIn("code documentation: the doc comment", t)
        self.assertNotIn("requirement the doc comment", t)

    def test_lands_with_skips_search(self):
        e, n = self.run_case([{"id": "HZ-A", "indicator": [entry(names=["gone"], lands_with="x")]}, {"id": "HZ-B", "indicator": [entry()]}])
        self.assertEqual(e, [])
        self.assertEqual(len(n), 1)

    def test_gap_next_step_is_printed_and_absent_when_not_given(self):
        g = {"missing": "m", "counter": "c_new", "counts": "k", "hole": "H1"}
        t = fm.table({"hazard": [{"id": "HZ-A", "gap": [dict(g, next="built with row w9")]}]})
        self.assertIn("HOLE H1 (revisit: true). Next: built with row w9 |", t)
        t = fm.table({"hazard": [{"id": "HZ-A", "gap": [g]}]})
        self.assertIn("HOLE H1 (revisit: true). |", t)
        self.assertNotIn("Next:", t)


if __name__ == "__main__":
    unittest.main()
