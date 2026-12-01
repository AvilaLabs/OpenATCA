#!/usr/bin/env python3
import unittest

import check_b9_ratchet as r


class Ratchet(unittest.TestCase):
    # REQ: OA-TRC-267
    def test_equal_or_shrinking_passes(self):
        self.assertEqual(r.growth({"a", "b"}, {"a"}, {"a": 5, "b": 2}, {"a": 4}), [])
        self.assertEqual(r.growth({"a"}, {"a"}, {"a": 5}, {"a": 5}), [])

    # REQ: OA-TRC-267
    def test_new_allowlist_crate_fails_naming_it(self):
        errors = r.growth({"a"}, {"a", "oa-new"}, {"a": 1}, {"a": 1})
        self.assertEqual(len(errors), 1)
        self.assertIn("oa-new", errors[0])

    # REQ: OA-TRC-267
    def test_raised_budget_fails_naming_it(self):
        errors = r.growth({"a"}, {"a"}, {"a": 5}, {"a": 6})
        self.assertEqual(len(errors), 1)
        self.assertIn("a: B9 float budget rose from 5 to 6", errors[0])

    # REQ: OA-TRC-267
    def test_new_budget_entry_fails(self):
        errors = r.growth({"a"}, {"a"}, {"a": 5}, {"a": 5, "oa-new": 1})
        self.assertIn("oa-new", errors[0])

    # REQ: OA-TRC-267
    def test_parsers_ignore_comments_and_reject_bad_budget(self):
        self.assertEqual(r.parse_allowlist("# x\noa-track # y\n\n"), {"oa-track"})
        self.assertEqual(r.parse_budget("# x\noa-track 88\n"), {"oa-track": 88})
        with self.assertRaises(ValueError):
            r.parse_budget("oa-track many\n")


if __name__ == "__main__":
    unittest.main()
