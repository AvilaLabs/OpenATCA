import unittest

import check_portability as c

STATE = "a" * 64
PIXELS = "b" * 64
RECEIPT = (
    "export receipt\nmanifest_sha256\t" + "c" * 64 + f"\nrecords\t70\nstate_sha256\t{STATE}\n"
    f"pixels_sha256\t{PIXELS}\nbuild_id\tcommit 1234"
)


def replay(records=70, state=STATE, pixels=PIXELS):
    return f"replay matches the bundle: {records} records\nstate_sha256\t{state}\npixels_sha256\t{pixels}"


class CheckPortability(unittest.TestCase):
    # REQ: OA-REG-095
    def test_replays_with_the_receipts_values_pass(self):
        self.assertEqual(c.judge(RECEIPT, {"arm": replay(), "x86-2": replay()}), [])

    # REQ: OA-REG-095
    def test_one_digit_of_either_digest_fails_naming_the_runner_and_field(self):
        state = STATE[:-1] + "b"
        self.assertEqual(
            c.judge(RECEIPT, {"arm": replay(state=state), "x86-2": replay()}),
            [f"arm: state_sha256 {state} differs from the export receipt's {STATE}"],
        )
        pixels = "c" + PIXELS[1:]
        self.assertEqual(
            c.judge(RECEIPT, {"arm": replay(), "x86-2": replay(pixels=pixels)}),
            [f"x86-2: pixels_sha256 {pixels} differs from the export receipt's {PIXELS}"],
        )

    # REQ: OA-REG-095
    def test_the_record_count_is_compared_exactly(self):
        self.assertEqual(
            c.judge(RECEIPT, {"arm": replay(records=69)}),
            ["arm: records 69 differs from the export receipt's 70"],
        )
        self.assertEqual(
            c.judge(RECEIPT, {"arm": replay(records=71)}),
            ["arm: records 71 differs from the export receipt's 70"],
        )

    # REQ: OA-REG-095
    def test_a_runner_that_printed_nothing_or_did_not_match_fails(self):
        for output in ("", "refused: input.oalog: sha256 differs\n", "state_sha256\t" + STATE):
            self.assertEqual(
                c.judge(RECEIPT, {"arm": output}),
                ["arm: the replay printed no match with its bundle"],
            )

    # REQ: OA-REG-095
    def test_a_receipt_without_its_values_is_an_error(self):
        with self.assertRaises(c.ReportError):
            c.judge("export receipt\nrecords\t70", {"arm": replay()})
        with self.assertRaises(c.ReportError):
            c.judge(RECEIPT.replace(STATE, "A" * 64), {"arm": replay()})
        with self.assertRaises(c.ReportError):
            c.judge(RECEIPT.replace("records\t70", "records\tx"), {"arm": replay()})


if __name__ == "__main__":
    unittest.main()
