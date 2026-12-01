import tempfile
import unittest
from pathlib import Path

import check_workflow_pins as pins

SHA = "11d5960a326750d5838078e36cf38b85af677262"


class WorkflowPins(unittest.TestCase):
    # REQ: OA-TRC-269
    def test_pinned_and_local_uses_pass(self):
        text = f"steps:\n  - uses: actions/checkout@{SHA} # v4.4.0\n    uses: ./local\n  - name: x\n    uses: a/b/c@{SHA}\n"
        self.assertEqual(pins.floating_uses(text, "w.yml"), [])

    # REQ: OA-TRC-269
    def test_floating_refs_fail_naming_the_line(self):
        for ref in ("v4", "main", "11d5960", SHA.upper(), SHA + "0"):
            problems = pins.floating_uses(f"a:\n  - uses: actions/checkout@{ref}\n", "w.yml")
            self.assertEqual(len(problems), 1, ref)
            self.assertIn("w.yml:2:", problems[0])
        self.assertEqual(len(pins.floating_uses("  - uses: actions/checkout\n", "w.yml")), 1)

    # REQ: OA-TRC-269
    def test_main_checks_every_workflow_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "a.yml").write_text(f"- uses: x/y@{SHA}\n", encoding="utf-8")
            self.assertEqual(pins.main(["c", tmp]), 0)
            (Path(tmp) / "b.yaml").write_text("- uses: x/y@v1\n", encoding="utf-8")
            self.assertEqual(pins.main(["c", tmp]), 1)

    # REQ: OA-TRC-269
    def test_the_repository_workflows_are_pinned(self):
        root = Path(__file__).resolve().parents[1] / "workflows"
        self.assertEqual(pins.main(["c", str(root)]), 0)


if __name__ == "__main__":
    unittest.main()
