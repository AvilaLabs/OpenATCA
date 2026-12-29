#!/usr/bin/env python3
import unittest
import field_monitoring as fm

LOG = {"hazards": [{"id": "HZ-A"}, {"id": "HZ-B"}],
       "open_items": [{"id": "H1", "revisit": True, "detail": "counter c_new"}, {"id": "H2", "detail": "c_new"}]}


def entry(hazard, **kw):
    e = {"id": hazard, "service": ["a.hits"], "shows": "s", "reading": "r"}
    e.update(kw)
    return e


class Check(unittest.TestCase):
    def errors(self, *entries):
        return fm.problems({"hazard": list(entries)}, LOG)

    def test_clean(self):
        self.assertEqual(self.errors(entry("HZ-A"), entry("HZ-B")), [])

    def test_missing_hazard(self):
        self.assertTrue(any("HZ-B: no entry" in x for x in self.errors(entry("HZ-A"))))

    def test_one_to_three_counts_or_a_reason(self):
        for names in ([], ["a", "b", "c", "d"]):
            e = self.errors(entry("HZ-A", service=names), entry("HZ-B"))
            self.assertTrue(any("one to three" in x for x in e))
        none = {"id": "HZ-A", "no_service_counter": "no program"}
        self.assertEqual(self.errors(none, entry("HZ-B")), [])
        e = self.errors(entry("HZ-A", no_service_counter="x"), entry("HZ-B"))
        self.assertTrue(any("a reason for none" in x for x in e))

    def test_counts_need_what_they_show(self):
        e = self.errors(entry("HZ-A", shows=""), entry("HZ-B"))
        self.assertTrue(any("lacks shows" in x for x in e))

    def test_gap_needs_hole_naming_counter(self):
        g = {"missing": "x", "counter": "c_new", "counts": "y", "hole": "H1"}
        self.assertEqual(self.errors(entry("HZ-A", gap=[g]), entry("HZ-B")), [])
        e = self.errors(entry("HZ-A", gap=[dict(g, hole="H2")]), entry("HZ-B"))
        self.assertTrue(any("revisit" in x for x in e))
        e = self.errors(entry("HZ-A", gap=[dict(g, counter="other")]), entry("HZ-B"))
        self.assertTrue(any("does not name" in x for x in e))

    def test_gap_next_step_is_printed_and_absent_when_not_given(self):
        g = {"missing": "m", "counter": "c_new", "counts": "k", "hole": "H1"}
        t = fm.table({"hazard": [entry("HZ-A", gap=[dict(g, next="built with row w9")])]})
        self.assertIn("HOLE H1 (revisit: true). Next: built with row w9 |", t)
        t = fm.table({"hazard": [entry("HZ-A", gap=[g])]})
        self.assertIn("HOLE H1 (revisit: true). |", t)
        self.assertNotIn("Next:", t)


if __name__ == "__main__":
    unittest.main()
