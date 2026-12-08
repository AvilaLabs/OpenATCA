#!/usr/bin/env python3
"""The aircraft types of the web demo's cut (OA-DEMO-012), read from the adsb.lol day archive the hour was clipped from.

Each trace_full_<icao>.json of the archive (readsb) names the aircraft: `t` is its ICAO type designator. This reads
those files for the aircraft of the cut and writes a small table, address and type, that `demo_sector.py` takes beside
the Virtual Radar Server standing data. Standard library only. The archive is ODbL 1.0 data, so the table follows the
cut's licence.

    demo_types.py extract CUT OUT PART...   reads the archive parts in order (the split tar), writes OUT
    demo_types.py check CUT OUT PART...     rebuilds in memory and compares with OUT
"""
import gzip
import io
import json
from pathlib import Path
import re
import sys
import tarfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import demo_sector  # noqa: E402

TYPE = re.compile(r"^[A-Z0-9]{2,4}$")
HEADER = "address,type\n"


class Chain(io.RawIOBase):
    """The parts of a split tar, read as one stream."""

    def __init__(self, parts):
        self.parts = [open(p, "rb") for p in parts]

    def readable(self):
        return True

    def readinto(self, buffer):
        while self.parts:
            n = self.parts[0].readinto(buffer)
            if n:
                return n
            self.parts.pop(0).close()
        return 0


def types_in(stream, want):
    """{address: type} for the aircraft of `want` ({lower-case hex: address}) whose trace in the tar `stream` names a type."""
    found = {}
    with tarfile.open(fileobj=stream, mode="r|") as tar:
        for member in tar:
            name = member.name.rsplit("/", 1)[-1]
            if not (member.isfile() and name.startswith("trace_full_") and name.endswith(".json")):
                continue
            icao = name[len("trace_full_") : -len(".json")]
            if icao not in want:
                continue
            data = tar.extractfile(member).read()
            try:
                data = gzip.decompress(data)
            except OSError:
                pass
            kind = str(json.loads(data).get("t", "")).strip().upper()
            if TYPE.match(kind):
                found[want[icao]] = kind
    return found


def table_of(found) -> str:
    return HEADER + "".join("%06x,%s\n" % (a, found[a]) for a in sorted(found))


def extract(cut_path: Path, parts) -> str:
    per, _names = demo_sector.read_cut(cut_path.read_bytes())
    want = {"%06x" % a: a for a in per}
    return table_of(types_in(io.BufferedReader(Chain(parts), 1 << 20), want))


def main(argv):
    if len(argv) >= 5 and argv[1] in ("extract", "check"):
        table = extract(Path(argv[2]), argv[4:])
        if argv[1] == "extract":
            Path(argv[3]).write_text(table, encoding="ascii")
            print(f"demo types: {table.count(chr(10)) - 1} types written to {argv[3]}")
        elif Path(argv[3]).read_text(encoding="ascii") != table:
            raise SystemExit(f"demo types: {argv[3]} is not what the archive gives")
        else:
            print(f"demo types: {argv[3]} matches")
        return 0
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
