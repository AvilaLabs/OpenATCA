import unittest

import check_response_limit as c

HEADER = (
    "kind\tcount\tnot_seen\tmedian_ms\tp95_ms\tmax_ms\twait_median_ms\tcompute_median_ms\t"
    "copy_median_ms\tscreen_median_ms\tscreen_p95_ms\tscreen_p99_ms\tscreen_max_ms"
)


def report(limit="250.000", p95=None, not_seen=None, count=None):
    p95 = p95 or {}
    not_seen = not_seen or {}
    count = count or {}
    out = [
        f"flip_bound_ms\t16.666\trefresh_hz 60\tnative 1920x1080\tlimit_p95_ms\t{limit}",
        HEADER,
    ]
    for kind in c.KINDS:
        out.append(
            f"{kind}\t{count.get(kind, 60)}\t{not_seen.get(kind, 0)}\t1.0\t2.0\t3.0\t0.5\t0.5\t0.2\t"
            f"30.000\t{p95.get(kind, 40.0):.3f}\t80.000\t90.000"
        )
    return "\n".join(out)


class CheckResponseLimit(unittest.TestCase):
    # REQ: OA-REG-088
    def test_a_report_under_the_limit_passes(self):
        self.assertEqual(c.judge(report())[0], [])

    # REQ: OA-REG-088
    def test_the_limit_is_inclusive_and_one_microsecond_over_fails(self):
        self.assertEqual(c.judge(report(p95={"query": 250.0}))[0], [])
        failures = c.judge(report(p95={"audited": 250.001}))[0]
        self.assertEqual(len(failures), 1)
        self.assertIn("audited", failures[0])

    # REQ: OA-REG-088
    def test_the_limit_comes_from_the_report(self):
        self.assertEqual(len(c.judge(report(limit="39.999"))[0]), 4)
        self.assertEqual(c.judge(report(limit="40.000"))[0], [])

    # REQ: OA-REG-088
    def test_a_command_not_seen_or_a_kind_with_no_samples_fails(self):
        self.assertEqual(len(c.judge(report(not_seen={"refused": 1}))[0]), 1)
        self.assertEqual(len(c.judge(report(count={"query": 0}))[0]), 1)

    # REQ: OA-REG-088
    def test_a_report_without_the_figures_is_an_error(self):
        for text in ("", report().replace("limit_p95_ms", "other"), report().replace("screen_p95_ms", "x")):
            with self.assertRaises(c.ReportError):
                c.judge(text)
        with self.assertRaises(c.ReportError):
            c.judge(report().replace("query\t", "quer\t", 1))


if __name__ == "__main__":
    unittest.main()
