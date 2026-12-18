import base64
import hashlib
import unittest
from pathlib import Path

import check_node_checkpoints as c

GOLDEN = Path(__file__).resolve().parents[2] / "tools/oa-node-check/tests/golden"
TEXT = (GOLDEN / "excerpt.checkpoints").read_text(encoding="utf-8")
FIRST = 358938000


def flipped(text, lane, window, column, bit):
    """`text` with one bit of one value flipped: bit `bit` of the number, or of the decoded hash, in
    column `column` (0 window number, 1 size, 2 root, 3 input hash, 4 state hash) of the first line of
    `lane` for `window`."""
    out, done = [], False
    for line in text.split("\n"):
        cells = line.split(" ")
        if not done and len(cells) == 6 and cells[0] == lane and cells[1] == str(window):
            done = True
            if column < 2:
                cells[column + 1] = str(int(cells[column + 1]) ^ (1 << bit))
            else:
                raw = bytearray(base64.b64decode(cells[column + 1]))
                raw[bit // 8] ^= 1 << (bit % 8)
                cells[column + 1] = base64.b64encode(bytes(raw)).decode()
            line = " ".join(cells)
        out.append(line)
    assert done, (lane, window)
    return "\n".join(out)


class CheckNodeCheckpoints(unittest.TestCase):
    # REQ: OA-NOD-015
    def test_the_committed_file_parses_and_its_digest_is_the_committed_one(self):
        rows = c.parse(TEXT)
        self.assertEqual({lane: len(found) for lane, found in rows.items()}, {"live": 60, "comparison": 59})
        pin = (GOLDEN / "excerpt.checkpoints.sha256").read_text(encoding="utf-8").split()
        self.assertEqual(pin, [hashlib.sha256(TEXT.encode()).hexdigest(), "excerpt.checkpoints"])
        failures, summary = c.judge({"x86-64": TEXT, "arm64": TEXT}, pin[0], TEXT)
        self.assertEqual(failures, [])
        self.assertIn("identical, SHA-256 " + pin[0], summary)

    # REQ: OA-NOD-015
    def test_one_flipped_bit_in_one_value_names_the_lane_window_and_value(self):
        # Derivation: for each of the five values, in a live line and in a comparison line, one bit
        # of the committed file's value is flipped in the second runner's file; the check must fail
        # and say that lane, that window and that one value, and which of the inputs or the engine.
        for lane, window in (("live", FIRST + 23), ("comparison", FIRST + 41)):
            for column, name, inputs in (
                (0, "window number", True),
                (1, "record size", True),
                (2, "root", True),
                (3, "input hash", True),
                (4, "state hash", False),
            ):
                bad = flipped(TEXT, lane, window, column, 3 + column)
                failures, _ = c.judge({"x86-64": TEXT, "arm64": bad})
                cause = "the inputs differ" if inputs else "the inputs are the same and the engine's state differs"
                named = f"x86-64 against arm64: {lane} lane, window {window}: {name} differs ({cause})"
                self.assertIn(named, failures)
                if column >= 2:
                    self.assertEqual(failures, [named])
                else:
                    # A window number or a size out of order also makes the file itself malformed.
                    self.assertTrue(all(f == named or f.startswith("arm64: ") for f in failures), failures)

    # REQ: OA-NOD-015
    def test_the_first_window_of_a_lane_that_differs_is_the_one_named(self):
        bad = flipped(flipped(TEXT, "live", FIRST + 50, 4, 1), "live", FIRST + 9, 3, 1)
        bad = flipped(bad, "comparison", FIRST + 30, 4, 0)
        failures, _ = c.judge({"a": TEXT, "b": bad})
        self.assertEqual(
            failures,
            [
                f"a against b: live lane, window {FIRST + 9}: input hash differs (the inputs differ)",
                f"a against b: comparison lane, window {FIRST + 30}: state hash differs "
                "(the inputs are the same and the engine's state differs)",
            ],
        )

    # REQ: OA-NOD-015
    def test_more_than_one_value_of_a_line_and_a_missing_line_are_named(self):
        both = flipped(flipped(TEXT, "live", FIRST + 5, 3, 7), "live", FIRST + 5, 4, 7)
        failures, _ = c.judge({"a": TEXT, "b": both})
        self.assertEqual(
            failures,
            [f"a against b: live lane, window {FIRST + 5}: input hash, state hash differ (the inputs differ)"],
        )
        short = "\n".join(l for l in TEXT.split("\n") if not l.startswith(f"comparison {FIRST + 20} "))
        failures, _ = c.judge({"a": TEXT, "b": short})
        self.assertTrue(
            any(f"comparison lane, window {FIRST + 20}: line differs" in f for f in failures), failures
        )

    # REQ: OA-NOD-015
    def test_a_file_that_is_malformed_fails_even_when_both_are_the_same(self):
        for broken in (
            TEXT.replace("oa-node-checkpoints 1", "oa-node-checkpoints 2", 1),
            TEXT[:-1],
            TEXT.replace("end live 60 comparison 59\n", "end live 60 comparison 58\n"),
            "\n".join(l for l in TEXT.split("\n") if not l.startswith(f"live {FIRST + 59} ")),
            flipped(TEXT, "live", FIRST + 3, 4, 0).replace("=", "", 1),
            TEXT.replace(f"live {FIRST + 1} ", f"live {FIRST + 7} ", 1),
        ):
            failures, _ = c.judge({"a": broken, "b": broken})
            self.assertEqual(len(failures), 2, failures)
            self.assertTrue(all(f[:2] in ("a:", "b:") for f in failures), failures)

    # REQ: OA-NOD-015
    def test_files_that_agree_but_are_not_the_committed_digest_fail_naming_where(self):
        # The two machines agree with each other and the engine has moved: the committed digest is
        # what shows it, with the first window and value that differ from the committed file.
        moved = flipped(TEXT, "live", FIRST + 12, 4, 6)
        pin = hashlib.sha256(TEXT.encode()).hexdigest()
        failures, _ = c.judge({"x86-64": moved, "arm64": moved}, pin, TEXT)
        self.assertEqual(len(failures), 4, failures)
        digest = hashlib.sha256(moved.encode()).hexdigest()
        self.assertEqual(failures[0], f"x86-64: the file's SHA-256 {digest} is not the committed digest {pin}")
        self.assertEqual(
            failures[1],
            f"x86-64 against the committed file: live lane, window {FIRST + 12}: state hash differs "
            "(the inputs are the same and the engine's state differs)",
        )

    # REQ: OA-NOD-015
    def test_a_check_that_found_a_difference_breaks_if_the_comparison_cannot_see_it(self):
        # The check is not comparing nothing: it needs at least two files to mean anything, and the
        # reference is the first. Identical texts give no failure and a difference of one byte does.
        self.assertEqual(c.judge({"a": TEXT, "b": TEXT})[0], [])
        self.assertNotEqual(c.judge({"a": TEXT, "b": TEXT.replace("live", "liva", 1)})[0], [])


if __name__ == "__main__":
    unittest.main()
