#!/usr/bin/env python3
"""One recorded window for each en route center, one session a center, and one table for the country.

The SFDPS recording is split in one reading into one for each center, which its session reads
(`regional-scale-load --whole-nas --center`); the records are then compared together
(`shadow-compare --center ID,ID`), which reads each feed once, and deleted. `report.txt` and
`differences.tsv` stay under --out, which holds FAA data and stays out of the repository. One
process runs at a time unless --at-once says more sessions. Started again after a fall with the
same folders, it runs no center whose record or report is whole.
With --no-traffic the sessions are given one report of each second of the ADS-B cut, which steps
them through the window; no figure of aircraft, time, memory or bytes of a center comes from that.
Needs OPENATCA_DATA.
"""
import argparse
import concurrent.futures
import gzip
import re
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

# The center of a message of the feed.
CENTRE = re.compile(rb' centre="([A-Z]{3})"')

# A line of the session's run report that counts plans on a wrong aircraft, and its figures.
WRONG = re.compile(r"^wrong aircraft, (.+) \(plans\): (.+)$", re.M)

# The figures of report.txt the table reads, by the start of the output's name.
FIGURES = {
    "held": "flight data: flights ERAM published for",
    "altitude": "flight data: assigned altitude, SFDPS",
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


def split(feed, out, centers, window):
    """One recording for each center of the frames of the window that name it or no center, in one
    reading of the feed. Under the name of the recording, in a folder of the center's own."""
    start, end = (int(t) * 1_000_000_000 for t in window.split(","))
    sinks = {}
    for center in centers:
        (out / center).mkdir(parents=True, exist_ok=True)
        sinks[center.encode()] = gzip.open(out / center / feed.name, "wb", compresslevel=1)
    with gzip.open(feed, "rb") as source:
        while head := source.read(HEADER.size):
            magic, _, _, _, _, recv, _, length = HEADER.unpack(head)
            if magic != b"OAF1":
                raise SystemExit(f"{feed}: not an OAF1 recording")
            body = source.read(length + 4)
            if recv >= end:
                break
            if recv < start:
                continue
            named = set(CENTRE.findall(body))
            for center, sink in sinks.items():
                if not named or center in named:
                    sink.write(head + body)
    for sink in sinks.values():
        sink.close()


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


def wrong_table(results, centers):
    """The session's counts of plans on a wrong aircraft, from each center's `wrong.txt`: a table
    for each of the ways a plan reaches a track, a line a center and their sum."""
    found = {}
    for center in centers:
        counted = results / center / "wrong.txt"
        if counted.is_file():
            for way, figures_said in WRONG.findall(counted.read_text()):
                names = [re.sub(r" \d+$", "", cell) for cell in figures_said.split(", ")]
                values = [int(cell.rsplit(" ", 1)[1]) for cell in figures_said.split(", ")]
                found.setdefault(way, (names, {}))[1][center] = values
    out = []
    for way, (names, rows) in found.items():
        out += ["", f"wrong aircraft, {way}", "\t".join(["center", *names])]
        out += ["\t".join([c, *map(str, rows[c])]) for c in centers if c in rows]
        out.append("\t".join(["sum", *(str(sum(v)) for v in zip(*rows.values()))]))
    return "".join(f"{line}\n" for line in out)


def judged_table(results, centers):
    """The comparator's `judged.txt` of each center: the sum of each line, and each center's count
    of plans a judge called wrong."""
    sums, wrong = {}, {}
    for center in centers:
        judged = results / center / "judged.txt"
        if judged.is_file():
            for line in judged.read_text().splitlines():
                key, count = line.rsplit("\t", 1)
                sums[key] = sums.get(key, 0) + int(count)
                kind, *cells = key.split("\t")
                if kind == "judged" and "wrong" in cells[1] and ":" not in cells[1]:
                    of = wrong.setdefault(cells[0], {})
                    of[center] = of.get(center, 0) + int(count)
    out = [f"{key}\t{count}" for key, count in sorted(sums.items())]
    for group, of in sorted(wrong.items()):
        said = ", ".join(f"{center} {count}" for center, count in of.items())
        out.append(f"a judge says wrong\t{group}\t{said}")
    return "".join(f"\n{line}" for line in out) + "\n" if out else ""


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


def whole(a, center):
    """Whether the center's session ended well and left its record under --records."""
    return (a.records / center / "whole").is_file()


def run_sessions(a, centers, clip):
    """The sessions of `centers`, --at-once at a time, those whose record is whole not run again.
    Gives the centers with a whole record and those whose session failed, each in order."""

    def one(center):
        if not whole(a, center):
            run_session(a, center, clip, a.records / "feed" / center / a.sfdps_file.name)
            (a.records / center / "whole").write_text("")

    failed = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=a.at_once) as pool:
        running = {pool.submit(one, center): center for center in centers}
        for done in concurrent.futures.as_completed(running):
            center, error = running[done], done.exception()
            if error is None:
                print(f"{center} run", flush=True)
            elif isinstance(error, (subprocess.CalledProcessError, OSError)):
                failed.append(center)
                print(f"{center} failed: {type(error).__name__}, see its log", flush=True)
            else:
                raise error
    return [c for c in centers if c not in failed], [c for c in centers if c in failed]


def run_session(a, center, clip, feed):
    """The session of one center, its record under --records, in place of one a fall left."""
    record = a.records / center
    if record.exists():
        shutil.rmtree(record)
    record.mkdir(parents=True)
    snapshot = a.airspace / f"{center.lower()}-{a.release}.snap"
    load = [a.load, "--whole-nas", "--daily", "--clip", clip, "--snapshot", snapshot]
    load += ["--center", center, "--sfdps", feed, "--receive-window", a.window]
    load += ["--record", record, "--grade-files"]
    if not a.no_traffic:
        load.append("--cut-to-center")
    with open(a.records / f"{center}.log", "w") as log:
        subprocess.run(load, check=True, stdout=log, stderr=log)


def compare(a, centers, clip):
    """The records of `centers` compared together, each result under --out, and the traces asked."""
    command = [a.compare, "--adsb", clip, "--sfdps", a.sfdps_dir]
    if not a.no_traffic:
        command.append("--cut-to-center")
    if a.stdds_dir:
        command += ["--stdds-capture", a.stdds_dir]
    # One center's record and result are named; several are folders under the two.
    one = len(centers) == 1
    run, out = (a.records / centers[0], a.out / centers[0]) if one else (a.records, a.records / "results")
    with open(a.records / "compare.log", "w") as log:
        together = [*command, "--center", ",".join(centers), "--run", run, "--out", out]
        subprocess.run(together, check=True, stdout=log, stderr=log)
        if not one:
            for center in centers:
                shutil.move(out / center, a.out / center)
            out.rmdir()
        for center in centers if a.trace else []:
            gufis = traced(a.out / center / "differences.tsv")
            if gufis:
                with open(a.records / f"{center}.trace", "w") as trace:
                    again = [*command, "--center", center, "--run", a.records / center]
                    again += ["--out", a.records / "unused", "--trace", ",".join(gufis)]
                    subprocess.run(again, check=True, stdout=trace, stderr=log)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--load", required=True, help="the regional-scale-load binary")
    p.add_argument("--compare", required=True, help="the shadow-compare binary")
    p.add_argument("--clip", required=True, type=Path, help="the ADS-B clip, of the centers or wider")
    p.add_argument("--sfdps-file", required=True, type=Path, help="the SFDPS recording of the window")
    p.add_argument("--sfdps-dir", required=True, help="the folder of SFDPS the comparator reads")
    p.add_argument("--stdds-dir", help="the folder of STDDS, when STARS is compared too")
    p.add_argument("--airspace", required=True, type=Path, help="the folder of map packages")
    p.add_argument("--release", default="2026-10-29.v3")
    p.add_argument("--window", required=True, help="receive window, START,END in UTC epoch seconds")
    p.add_argument("--out", required=True, type=Path, help="results, one folder a center")
    p.add_argument("--records", required=True, type=Path, help="scratch for the records and logs")
    p.add_argument("--centers", default=",".join(CENTERS))
    p.add_argument("--no-traffic", action="store_true")
    p.add_argument("--trace", action="store_true", help="keep the trace of what is lost or unexplained")
    p.add_argument("--at-once", type=int, default=1, help="sessions run at the same time")
    a = p.parse_args()
    a.records.mkdir(parents=True, exist_ok=True)
    a.out.mkdir(parents=True, exist_ok=True)
    centers = a.centers.split(",")
    wanted = [c for c in centers if not (a.out / c / "report.txt").is_file()]
    clip = a.clip
    if a.no_traffic:
        clip = a.records / "no-traffic.oaf"
        thin(a.clip, clip, int(a.window.split(",")[0]))
    split(a.sfdps_file, a.records / "feed", [c for c in wanted if not whole(a, c)], a.window)
    ran, failed = run_sessions(a, wanted, clip)
    if ran:
        try:
            compare(a, ran, clip)
            for center in ran:
                said = (a.records / f"{center}.log").read_text().splitlines()
                kept = [line for line in said if line.startswith("wrong aircraft,") or "wrong join:" in line]
                (a.out / center / "wrong.txt").write_text("".join(f"{line}\n" for line in kept))
        except (subprocess.CalledProcessError, OSError) as error:
            failed += ran
            print(f"comparison failed: {type(error).__name__}, see compare.log", flush=True)
    for center in ran:
        if center not in failed:
            shutil.rmtree(a.records / center)
    shutil.rmtree(a.records / "feed", ignore_errors=True)
    text = table(a.out, centers, a.no_traffic) + wrong_table(a.out, centers)
    text += judged_table(a.out, centers)
    (a.out / "country.txt").write_text(text)
    print(text, end="")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
