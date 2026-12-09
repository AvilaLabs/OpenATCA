import unittest

import check_product_dependencies as c

CLEAN = """oa-regional-session v0.0.1 (/w/tools/oa-regional-session)
oa-regional-input v0.0.1 (/w/tools/oa-regional-input)
oa-sha256 v0.0.1 (/w/crates/oa-sha256)
oa-flight v0.0.1 (/w/crates/oa-flight)
"""


class CheckProductDependencies(unittest.TestCase):
    # REQ: OA-REG-097
    def test_a_clean_tree_passes(self):
        self.assertEqual(c.violations(CLEAN), [])

    # REQ: OA-REG-097
    def test_the_measurement_crate_in_the_tree_fails(self):
        text = CLEAN + "oa-regional-measure v0.0.1 (/w/tools/oa-regional-measure)\n"
        self.assertEqual(c.violations(text), ["oa-regional-measure (/w/tools/oa-regional-measure)"])

    # REQ: OA-REG-097
    def test_a_crate_under_validation_or_fuzz_fails(self):
        text = CLEAN + "oa-whole-memory-check v0.0.0 (/w/validation/oa-whole-memory-check)\nfuzzer v0.0.0 (/w/fuzz)\n"
        self.assertEqual(len(c.violations(text)), 2)

    # REQ: OA-REG-097
    def test_a_demo_crate_fails(self):
        text = CLEAN + "oa-demo-engine v0.0.1 (/w/crates/oa-demo-engine)\n"
        self.assertEqual(c.violations(text), ["oa-demo-engine (/w/crates/oa-demo-engine)"])

    # REQ: OA-REG-097
    def test_a_name_that_only_contains_a_forbidden_word_passes(self):
        text = CLEAN + "oa-measure-helper v0.0.1 (/w/crates/oa-measure-helper)\nvalidation-rules v1.0.0\n"
        self.assertEqual(c.violations(text), [])


if __name__ == "__main__":
    unittest.main()
