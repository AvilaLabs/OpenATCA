#!/usr/bin/env python3
"""Check crates/oa-terminal-aids/src/wake_types.rs against FAA Order JO 7360.1K without gen_wake_types.py's parser.

Usage: check_wake_types.py ORDER.pdf

Reads Appendix A with `pdftotext -layout`, takes each designator line as whitespace-separated words
(designator, class, engine, FAA weight class, then the first single letter A to I that a roman numeral
follows, the CWT category), and compares every designator with the Rust table in both directions: each table entry has
the category the order states, and each designator the order gives a category is in the table. A
designator whose line states none must not be in the table. Prints the counts; exits 1 on any mismatch.
"""
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TABLE = ROOT / "crates/oa-terminal-aids/src/wake_types.rs"
CLASSES = {"Fixed-wing", "Gyroplane", "Helicopter", "Powered-lift", "@Fixed-wing"}
ROMAN = {"I", "II", "III", "IV", "V", "VI"}


def order_categories(pdf: str) -> tuple[dict[str, str], set[str]]:
    text = subprocess.run(["pdftotext", "-layout", pdf, "-"], check=True, capture_output=True, text=True).stdout
    lines = text.split("\n")
    start = next(i for i, l in enumerate(lines) if "Appendix A. Decode" in l and "A-1" not in l)
    end = next(i for i, l in enumerate(lines) if i > start and "Appendix B. Encode" in l and "B-1" not in l)
    stated: dict[str, str] = {}
    blank: set[str] = set()
    for line in lines[start:end]:
        words = line.split()
        if len(words) < 4 or words[1] not in CLASSES or "MANUFACTURER" in line:
            continue
        designator = words[0].rstrip("*")
        # The first single letter A to I followed by a roman numeral is the CWT column; the weight
        # class before it may be blank, a word or two words joined by a slash.
        cat = next(
            (w for w, after in zip(words[2:], words[3:]) if re.fullmatch(r"[A-I]", w) and after in ROMAN),
            None,
        )
        if cat is None:
            blank.add(designator)
        elif stated.get(designator, cat) != cat:
            sys.exit(f"{designator}: two categories in the order")
        else:
            stated[designator] = cat
    return stated, blank - set(stated)


def table_categories() -> dict[str, str]:
    out: dict[str, str] = {}
    for m in re.finditer(r'\(\*b"([^"]*)", ([A-I])\)', TABLE.read_text()):
        designator = m.group(1).replace("\\x00", "")
        out[designator] = m.group(2)
    return out


def main() -> int:
    stated, blank = order_categories(sys.argv[1])
    table = table_categories()
    bad = []
    for d, c in sorted(table.items()):
        if stated.get(d) != c:
            bad.append(f"table {d} {c}, order {stated.get(d, 'none')}")
    for d, c in sorted(stated.items()):
        if d not in table:
            bad.append(f"order {d} {c}, not in table")
    for d in sorted(blank & set(table)):
        bad.append(f"{d} states no category in the order and is in the table")
    print(f"order states {len(stated)} categories, {len(blank)} designators without one; table has {len(table)}")
    print(f"checked {len(table)} table entries and {len(stated)} order entries; {len(bad)} mismatches")
    for b in bad[:40]:
        print(b)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
