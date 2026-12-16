import unittest

import check_two_builds as c

H = {name: format(i + 1, "x") * 64 for i, name in enumerate(["frame", "pixels", "state", "alerts", "entry"])}


def frame(i, **over):
    d = {**H, **over}
    return f"frame\t{i}\t{d['frame']}\t{d['pixels']}\t{d['state']}\t{d['alerts']}\t{d['entry']}"


def live(n=3):
    return lines([frame(i) for i in range(n)])


def lines(rows):
    return "".join(f"{i}\t{row}\n" for i, row in enumerate(rows))


def build(n=3, rows=None, **fields):
    rows = rows if rows is not None else [frame(i) for i in range(n)]
    values = {
        "records": n, "records_verified": n, "evidence_sha256": "e" * 64, "last_frame_record": n - 1,
        "frame_sha256": H["frame"], "pixels_sha256": H["pixels"], "state_sha256": H["state"],
        "safety_alerts_sha256": H["alerts"], "entry_chain_sha256": H["entry"],
    }
    values.update(fields)
    text = "spare-rebuild\tmode finished\n" + "".join(f"{k}\t{v}\n" for k, v in values.items())
    return text + "result\tmatch: every record's evidence equals the live session's", lines(rows)


class CheckTwoBuilds(unittest.TestCase):
    # REQ: OA-REG-104
    def test_two_builds_that_agree_with_each_other_and_the_live_run_pass(self):
        self.assertEqual(c.judge(3, live(), {"a": build(), "b": build()}), [])

    # REQ: OA-REG-104
    def test_a_digest_that_differs_in_one_build_names_the_record_and_the_cell(self):
        rows = [frame(0), frame(1, state="9" * 64), frame(2)]
        failures = c.judge(3, live(), {"a": build(), "b": build(rows=rows)})
        self.assertIn(
            f"a and b disagree: record 1: the state digest differs: a ['{H['state']}'], b ['{'9' * 64}']", failures
        )
        self.assertTrue(any(f.startswith("b: against the live evidence, record 1: the state digest") for f in failures))

    # REQ: OA-REG-104
    def test_a_build_that_did_not_match_or_has_the_wrong_count_fails(self):
        bad = ("spare-rebuild\nresult\tmismatch", "")
        self.assertEqual(
            c.judge(3, live(), {"a": build(), "b": bad}),
            ["b: the rebuild did not end in a match with the live evidence"],
        )
        short = build(n=2)
        failures = c.judge(3, live(), {"a": build(), "b": short})
        self.assertIn("b: 2 records, 2 verified and 2 lines, not 3", failures)
        self.assertTrue(any("record 2: b has no line for it" in f for f in failures))

    # REQ: OA-REG-104
    def test_a_summary_digest_that_differs_or_is_zero_fails(self):
        failures = c.judge(3, live(), {"a": build(), "b": build(evidence_sha256="d" * 64)})
        self.assertEqual(failures, [f"a and b: evidence_sha256 {'e' * 64} differs from {'d' * 64}"])
        zero = {"a": build(pixels_sha256="0" * 64), "b": build(pixels_sha256="0" * 64)}
        self.assertIn("a: the pixel digest is zero: the run drew no scope", c.judge(3, live(), zero))

    # REQ: OA-REG-104
    def test_record_lines_must_be_numbered_in_order(self):
        text, _ = build()
        failures = c.judge(3, live(), {"a": build(), "b": (text, "1\tx\n")})
        self.assertEqual(failures, ["b: line 0 of the record lines is numbered '1'"])


if __name__ == "__main__":
    unittest.main()
