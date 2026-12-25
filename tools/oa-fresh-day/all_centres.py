#!/usr/bin/env python3
"""One recorded window for each en route center, one session a center, and one table for the country.

Each center is run (`regional-scale-load --whole-nas --center`), compared with its own copy of the
feed (`shadow-compare --center`) and its record deleted; `report.txt` and `differences.tsv` stay
under --out, which holds FAA data and stays out of the repository. One center runs at a time.
With --no-traffic the sessions are given one report of each second of the ADS-B cut, which steps
them through the window; no figure of aircraft, time, memory or bytes of a center comes from that.
Needs OPENATCA_DATA.
"""
import argparse
import shutil
import struct
import subprocess
import sys
import zlib
from pathlib import Path

CENTERS = "ZAB ZAU ZBW ZDC ZDV ZFW ZHU ZID ZJX ZKC ZLA ZLC ZMA ZME ZMP ZNY ZOA ZOB ZSE ZTL".split()
# An OAF1 frame header: magic, kind, flags, reserved, seq, receive ns, JMS ms, payload length.
HEADER = struct.Struct("<4sBBHQqqI")
# The ADS-B payload header: magic, record length, reserved, count, reserved.
PAYLOAD = struct.Struct("<4sHHII")

# The figures of report.txt the table reads, by the start of the output's name.
FIGURES = {
    "held": "flight data: flights ERAM published for",
    "altitude": "flight data: assigned altitude",
    "unit": "flight data: controlling unit",
    "status": "flight data: plan status",
    "events": "handoffs: SFDPS events",
    "completed": "handoffs the center completed",
    "offers": "handoff offers the center published",
}
OFFER_NEVER = "completed handoffs whose published offer our record never showed"
ONWARD = "completed handoffs shown by the unit's own next offer"
COLD = "not shown in the first 15 minutes of the run"


def thin(clip, out, start_s):
    """Every frame of the clip at its own time, holding its first report only. The frames of the
    second before the window and of its first second stay whole: the run warms its tracks on what
    came before, and the run's window, which the comparison reads the feed by, begins at its first
    update, which not every single report makes."""
    with open(clip, "rb") as source, open(out, "wb") as sink:
        while head := source.read(HEADER.size):
            magic, kind, flags, reserved, seq, recv, jms, length = HEADER.unpack(head)
            if magic != b"OAF1":
                raise SystemExit(f"{clip}: not an OAF1 clip")
            body = source.read(length + 4)
            payload_magic, size, a, count, b = PAYLOAD.unpack_from(body)
            if not start_s - 1 <= recv // 1_000_000_000 <= start_s:
                count = min(count, 1)
            kept = PAYLOAD.pack(payload_magic, size, a, count, b)
            kept += body[PAYLOAD.size : PAYLOAD.size + size * count]
            frame = HEADER.pack(magic, kind, flags, reserved, seq, recv, jms, len(kept)) + kept
            sink.write(frame + struct.pack("<I", zlib.crc32(frame)))


def figures(report):
    """compared, agree, unexplained and the counts of each figure of one report."""
    found, name = {}, None
    for line in report.splitlines():
        if line.startswith("== "):
            output = line[3:].rsplit(" [", 1)[0]
            name = next((n for n, start in FIGURES.items() if output.startswith(start)), None)
        elif name and line.startswith("compared "):
            values = dict(part.rsplit(" ", 1) for part in line.split("\t"))
            found[name] = {
                "compared": int(values["compared"]),
                "agree": int(values["agree"]),
                "unexplained": int(values["unexplained"]),
            }
        elif name and line.startswith("count\t"):
            _, label, value = line.split("\t")
            found[name][label] = int(value)
    missing = set(FIGURES) - set(found)
    if missing:
        raise ValueError(f"the report lacks {sorted(missing)}")
    return found


def row(f):
    """The numbers of one center, in the columns of the two tables."""
    lost = f["completed"]["compared"] - f["completed"]["agree"]
    unshown = f["offers"]["compared"] - f["offers"]["agree"]
    handoffs = [
        f["held"]["compared"],
        f["held"]["agree"],
        f["completed"]["compared"],
        lost,
        f["completed"]["unexplained"],
        f["completed"].get(COLD, 0),
        f["completed"].get(OFFER_NEVER, 0),
        f["completed"].get(ONWARD, 0),
        f["offers"]["compared"],
        unshown,
        f["offers"]["unexplained"],
        f["events"]["compared"],
        f["events"]["unexplained"],
    ]
    data = [f[n][k] for n in ("altitude", "unit", "status") for k in ("compared", "agree", "unexplained")]
    return handoffs, data


def table(results, centers, no_traffic):
    """The country's two tables: a line a center and their sum."""
    rows = {}
    for center in centers:
        report = results / center / "report.txt"
        if report.is_file():
            rows[center] = row(figures(report.read_text()))
    heads = (
        "published held completed lost lost-unexpl lost-15min offer-never onward offers not-shown "
        "not-shown-unexpl events events-unexpl".split(),
        [f"{n}-{k}" for n in ("alt", "unit", "status") for k in ("cmp", "agree", "unexpl")],
    )
    title = "Every en route center of the 48 states, one session a center"
    if no_traffic:
        title += ", NO TRAFFIC (the flight feed alone; nothing here is of aircraft or of cost)"
    out = [title, f"centers with a report: {len(rows)} of {len(centers)}"]
    for part, head in enumerate(heads):
        out.append("")
        out.append("\t".join(["center", *head]))
        for center in centers:
            cells = map(str, rows[center][part]) if center in rows else ["not run"]
            out.append("\t".join([center, *cells]))
        sums = [sum(values) for values in zip(*(r[part] for r in rows.values()))]
        out.append("\t".join(["sum", *map(str, sums)]))
    return "\n".join(out) + "\n"


def traced(differences):
    """The flights of the handoffs lost, and of the unexplained handoffs, offers and flight data."""
    gufis = []
    for line in differences.read_text().splitlines()[1:]:
        output, kind, _, key, _ = line.split("\t", 4)
        wanted = output.startswith(FIGURES["completed"]) or (
            kind == "unexplained"
            and output.startswith(("handoffs: ", "handoff offers ", "flight data: "))
        )
        if wanted and key.split()[0] not in gufis:
            gufis.append(key.split()[0])
    return gufis


def run_center(a, center, clip):
    """One session, its comparison, and the record deleted."""
    record, result = a.records / center, a.out / center
    record.mkdir(parents=True)
    snapshot = a.airspace / f"{center.lower()}-{a.release}.snap"
    load = [a.load, "--whole-nas", "--daily", "--clip", clip, "--snapshot", snapshot]
    load += ["--center", center, "--sfdps", a.sfdps_file, "--receive-window", a.window]
    load += ["--record", record, "--grade-files"]
    compare = [a.compare, "--run", record, "--adsb", clip, "--sfdps", a.sfdps_dir]
    compare += ["--center", center]
    try:
        with open(a.records / f"{center}.log", "w") as log:
            subprocess.run(load, check=True, stdout=log, stderr=log)
            subprocess.run([*compare, "--out", result], check=True, stdout=log, stderr=log)
            if a.trace:
                gufis = traced(result / "differences.tsv")
                if gufis:
                    with open(a.records / f"{center}.trace", "w") as out:
                        again = [*compare, "--out", a.records / "unused", "--trace", ",".join(gufis)]
                        subprocess.run(again, check=True, stdout=out, stderr=log)
    finally:
        shutil.rmtree(record)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--load", required=True, help="the regional-scale-load binary")
    p.add_argument("--compare", required=True, help="the shadow-compare binary")
    p.add_argument("--clip", required=True, type=Path, help="the ADS-B cut")
    p.add_argument("--sfdps-file", required=True, help="the SFDPS recording the sessions read")
    p.add_argument("--sfdps-dir", required=True, help="the folder of SFDPS the comparator reads")
    p.add_argument("--airspace", required=True, type=Path, help="the folder of map packages")
    p.add_argument("--release", default="2026-10-29.v3")
    p.add_argument("--window", required=True, help="receive window, START,END in UTC epoch seconds")
    p.add_argument("--out", required=True, type=Path, help="results, one folder a center")
    p.add_argument("--records", required=True, type=Path, help="scratch for the records and logs")
    p.add_argument("--centers", default=",".join(CENTERS))
    p.add_argument("--no-traffic", action="store_true")
    p.add_argument("--trace", action="store_true", help="keep the trace of what is lost or unexplained")
    a = p.parse_args()
    a.records.mkdir(parents=True, exist_ok=True)
    a.out.mkdir(parents=True, exist_ok=True)
    centers = a.centers.split(",")
    clip = a.clip
    if a.no_traffic:
        clip = a.records / "no-traffic.oaf"
        thin(a.clip, clip, int(a.window.split(",")[0]))
    failed = []
    for center in centers:
        if (a.out / center / "report.txt").is_file():
            continue
        try:
            run_center(a, center, clip)
            print(f"{center} done", flush=True)
        except (subprocess.CalledProcessError, OSError) as error:
            failed.append(center)
            print(f"{center} failed: {type(error).__name__}, see its log", flush=True)
    text = table(a.out, centers, a.no_traffic)
    (a.out / "country.txt").write_text(text)
    print(text, end="")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
