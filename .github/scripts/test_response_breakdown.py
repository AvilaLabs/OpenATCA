import unittest

import response_breakdown as b

REPORT = "\n".join(
    [
        "sample\tquery\t0\t0\t1.000\t2.000\t0.100\t20.000",
        # Four display-only commands: wait, compute, copy, screen in ms.
        "sample\tdisplay-only\t2\t0\t10.000\t60.000\t6.000\t93.000",
        "sample\tdisplay-only\t6\t1\t0.000\t60.000\t6.000\t83.000",
        "sample\tdisplay-only\t10\t2\t100.000\t70.000\t6.000\t193.000",
        "sample\tdisplay-only\t14\t3\t200.000\t60.000\t6.000\t283.000",
        # Two inputs each: total, rows, declutter, raster, brightness, digest.
        "input\tdisplay-only\t2\t0\t30.000\t0.200\t3.000\t8.000\t0.000\t18.000",
        "input\tdisplay-only\t2\t1\t28.000\t0.200\t3.000\t2.000\t0.000\t22.000",
        "input\tdisplay-only\t6\t0\t30.000\t0.200\t3.000\t8.000\t0.000\t18.000",
        "input\tdisplay-only\t6\t1\t28.000\t0.200\t3.000\t2.000\t0.000\t22.000",
        "input\tdisplay-only\t10\t0\t30.000\t0.200\t3.000\t8.000\t0.000\t18.000",
        "input\tdisplay-only\t10\t1\t38.000\t0.200\t3.000\t2.000\t0.000\t32.000",
        "input\tdisplay-only\t14\t0\t30.000\t0.200\t3.000\t8.000\t0.000\t18.000",
        "input\tdisplay-only\t14\t1\t28.000\t0.200\t3.000\t2.000\t0.000\t22.000",
        "step\tp50_ms\t200.000\tp95_ms\t230.000\tmax_ms\t240.000",
        "step_stage\tdeclutter\tp50_ms\t40.000\tp95_ms\t45.000",
    ]
)


class ResponseBreakdown(unittest.TestCase):
    def test_percentiles_are_nearest_rank(self):
        values = [4.0, 1.0, 3.0, 2.0]
        self.assertEqual(b.percentile(values, 50), 2.0)
        self.assertEqual(b.percentile(values, 95), 4.0)
        self.assertEqual(b.percentile([7.0], 95), 7.0)

    def test_only_display_only_lines_are_read(self):
        samples, inputs = b.parse(REPORT)
        self.assertEqual(sorted(samples), [2, 6, 10, 14])
        self.assertEqual(samples[10], [100.0, 70.0, 6.0, 193.0])
        self.assertEqual(inputs[10][1][5], 32.0)

    def test_the_report_gives_each_part_and_the_screen_without_the_digests(self):
        text = "\n".join(b.report(REPORT))
        self.assertIn("4 display-only commands", text)
        rows = {line.split(" p50")[0].strip(): line for line in text.splitlines() if " p50" in line}
        # Screen p95 is rank 4 of 4: 283. With the digests (40, 40, 50, 40 ms) taken off the four screens are 53, 43, 143 and 243, so the median is rank 2.
        self.assertIn("p95  283.000", rows["screen"])
        self.assertIn("p50   53.000  p95  243.000", rows["screen, digests after the flip"])
        # Compute outside the inputs: 60 - 58 = 2, 2, 70 - 68 = 2, 2.
        self.assertIn("compute outside the inputs", text)
        self.assertIn("input 1 digest", text)

    def test_the_step_lines_are_passed_through(self):
        lines = b.steps(REPORT)
        self.assertEqual(len(lines), 2)
        self.assertTrue(lines[0].startswith("step p50_ms 200.000"))

    def test_a_report_with_no_display_only_samples_says_so(self):
        self.assertEqual(b.report("sample\tquery\t0\t0\t1\t2\t3\t4"), ["no display-only samples"])


if __name__ == "__main__":
    unittest.main()
