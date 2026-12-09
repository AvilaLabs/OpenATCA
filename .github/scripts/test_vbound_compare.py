import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import vbound_compare as v  # noqa: E402

REPORT = (
    "conflict alerts raised 1000 (still open at the end 3), 1.0 per hour per 100 aircraft\n"
    "class\talerts\tshare\tper_hour\tunder_3s\treraised\n"
    "loss\t10\t1%\t0\t0\t0\n"
    "nuisance\t600\t60%\t0\t0\t0\n"
    "by recorded altitude difference at the first second\talerts\tloss\tnear\tnuisance\tunverifiable\tnuisance share\n"
    "unknown\t1\t0\t0\t0\t1\t0\n"
    "under 1,000\t100\t5\t5\t80\t10\t80%\n"
    "6,000 to under 12,000\t70\t0\t0\t70\t0\t100%\n"
    "12,000 and over\t30\t0\t0\t30\t0\t100%\n"
    "same, alerts carrying vertical rate unknown only\talerts\tloss\tnear\tnuisance\tunverifiable\tnuisance share\n"
)
HEAD = "addr_a\taddr_b\tonset_s\tlast_s\tseconds\tedge\tmin_ratio\tdz_ft\th_m\twarn_first_s\twarn_last_s\topen_seconds\topen_at_onset\tlead_s\n"


def event(a, b, onset, open_at, lead):
    return f"{a}\t{b}\t{onset}\t{onset}\t3\t0\t0.5\t100\t100\t\t\t3\t{open_at}\t{lead}\n"


class Compare(unittest.TestCase):
    def test_the_report_is_read(self):
        self.assertEqual(
            v.parse_report(REPORT),
            {"coasting": "n/a", "alerts": 1000, "nuisance": 600, "far_apart": 100},
        )
        self.assertEqual(
            v.parse_report("track-frames 10: coasting 5 (28.94%), without altitude 1\n" + REPORT)["coasting"],
            "28.94",
        )

    def test_a_lost_onset_alert_and_the_lead_are_found(self):
        ref = {"events": v.parse_events(HEAD + event("a1", "a2", 10, 1, 11) + event("b1", "b2", 20, 1, 5) + event("c1", "c2", 30, 0, ""))}
        run = {
            "report": v.parse_report(REPORT),
            "events": v.parse_events(HEAD + event("a1", "a2", 10, 1, 6) + event("b1", "b2", 20, 0, "")),
        }
        rows = v.compare(ref, [("10000", run)], ("a1", "a2"))
        bound, _, wanted, lost, keys, lead = rows[0]
        self.assertEqual((bound, wanted, lost, lead), ("10000", 2, 1, ["6"]))
        self.assertEqual(keys, [("b1", "b2", "20")])

    def test_the_table_prints_from_files(self):
        import contextlib
        import io
        import tempfile

        with tempfile.TemporaryDirectory() as d:
            for name in ("59000", "10000"):
                Path(d, f"sweep-{name}-report.txt").write_text(REPORT)
                Path(d, f"sweep-{name}-events.tsv").write_text(HEAD + event("a1", "a2", 10, 1, 6))
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                code = v.main(["x", d, "59000", "a1", "a2", "10000"])
        self.assertEqual(code, 0)
        self.assertIn("10000\t1000\t600\t100\tn/a\t1\t0\t6", out.getvalue())
        self.assertIn("59000\t1000\t600\t100\tn/a\t1\t0\t6", out.getvalue())


if __name__ == "__main__":
    unittest.main()
