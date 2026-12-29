#!/usr/bin/env python3
import unittest
from pathlib import Path
import check_facility_code as fc


def errors(source, allow=0, more=()):
    files = {Path("src/lib.rs"): source}
    files.update({Path(p): text for p, text in more})
    return fc.check(files, allow)


class Check(unittest.TestCase):
    # Derivation: a centre in a string or a byte string, a TRACON and an airport in a string, a
    # centre in the name of an item and in a command word are each named with their line.
    # REQ: OA-MIG-501
    def test_a_facility_named_in_product_code_is_found(self):
        for source, name in [('const C: [u8; 4] = *b"ZMP1";', "ZMP1"), ('let v = "view of N90";', "N90"),
                             ('if ident == "KORD" {}', "KORD"), ("struct ZauView;", "Zau"),
                             ("fn zdc_box() {}", "zdc"), ('match v { "zau-detailed" => {} }', "zau"),
                             ('let s = r#"facility=ZBW"#;', "ZBW")]:
            found = errors("\n" + source)
            self.assertEqual(len(found), 1, source)
            self.assertIn(f"src/lib.rs:2: names {name};", found[0])

    # Derivation: words that only look like one are not: ordering, the scattered cloud, an aircraft
    # type, the word KIND, and a name in a comment.
    # REQ: OA-MIG-501
    def test_other_words_pass(self):
        source = 'use std::cmp::Ord; // the ZAU box\n/* KORD */ let a = ["SCT", "D21", "KIND", "zone", "Order"];'
        self.assertEqual(errors(source), [])

    # Derivation: a test module in the file, a test function, a module of tests in its own file and a
    # file of tests by its name hold what they like.
    # REQ: OA-MIG-501
    def test_tests_are_left_out(self):
        source = ('#[cfg(test)]\nmod tests {\n    fn a() { let _ = "{ KORD"; }\n}\n'
                  '#[test]\nfn b() { let _ = "ZAU"; }\n'
                  '#[cfg(test)]\n#[path = "made_up.rs"]\nmod made_up;\n'
                  '#[cfg(test)]\nmod rig;\n')
        more = [("src/made_up.rs", '"ZAU"'), ("src/rig.rs", '"ZAU"'), ("src/x_tests.rs", '"ZAU"'),
                ("tests/y.rs", '"ZAU"')]
        self.assertEqual(errors(source, more=more), [])
        after = errors(source + 'const LATE: &str = "ZNY";', more=more)
        self.assertEqual(len(after), 1)
        self.assertIn("names ZNY", after[0])

    # Derivation: an allow comment covers its line or the next, is counted against the fixed number,
    # and one that covers nothing is an error.
    # REQ: OA-MIG-501
    def test_an_allowed_line_is_counted(self):
        source = '// facility-allow: replays old logs\nconst C: &str = "ZAU";'
        self.assertEqual(errors(source, allow=1), [])
        self.assertIn("ALLOW_COUNT is 0", errors(source)[0])
        stale = errors("// facility-allow: nothing here\nlet a = 1;")
        self.assertIn("covers no name", stale[0])


if __name__ == "__main__":
    unittest.main()
