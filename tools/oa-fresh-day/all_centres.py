#!/usr/bin/env python3
"""One recorded window for each en route center, one session a center, and one table for the country.

The SFDPS recordings are split in one reading into those of each center, which its session reads
(`regional-scale-load --whole-nas --center`) and then its comparison (`shadow-compare --center`);
the center's record and feed are deleted when the comparison is done. `report.txt` and
`differences.tsv` stay under --out, which holds FAA data and stays out of the repository. --at-once
sessions run at the same time, and at most two comparisons beside them. Started again after a fall
with the same folders, it runs no center that is done, and no session whose record is whole.
The three figures of the finish line are printed first, and after them what the machine did. The
whole run stops at --max-written-gb written, or --min-free-gb free on the disk of --records.
With --no-traffic the sessions are given one report of each second of the ADS-B cut, which steps
them through the window; no figure of aircraft, time, memory or bytes of a center comes from that.
Nothing is started under --min-free-gb-memory of MemAvailable. Under half of that for 30 s the
session started last is stopped, never the only process, and run again from its beginning. Run it
where its children get no swap:
    systemd-run --user --scope -p MemorySwapMax=0 -p OOMPolicy=continue python3 all_centres.py ...
Needs OPENATCA_DATA.
"""
import argparse
import concurrent.futures
import gzip
import json
import os
import re
import shutil
import signal
import struct
import subprocess
import sys
import threading
import time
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


def split(feed, out, centers, window, check=lambda: None):
    """One recording for each center of the frames of the window that name it or no center, in one
    reading of the feed. Under the name of the recording, in a folder of the center's own."""
    start, end = (int(t) * 1_000_000_000 for t in window.split(","))
    sinks = {}
    for center in centers:
        (out / center).mkdir(parents=True, exist_ok=True)
        sinks[center.encode()] = gzip.open(out / center / feed.name, "wb", compresslevel=1)
    try:
        with gzip.open(feed, "rb") as source:
            while head := source.read(HEADER.size):
                magic, _, _, _, _, recv, _, length = HEADER.unpack(head)
                if magic != b"OAF1":
                    raise SystemExit(f"{feed}: not an OAF1 recording")
                body = source.read(length + 4)
                check()
                if recv >= end:
                    break
                if recv < start:
                    continue
                named = set(CENTRE.findall(body))
                for center, sink in sinks.items():
                    if not named or center in named:
                        sink.write(head + body)
    finally:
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
        if done(results, center):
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
        # The comparator writes the report last: without it the other files may be cut short.
        if judged.is_file() and (results / center / "report.txt").is_file():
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


def finish_figures(results, center):
    """Plans on a wrong aircraft (matched without the address, which only checks), completed
    handoffs lost, differences with no cause named and no reason stated, those of which neither side
    can be judged, and those whose known cause is ours; None for one its files do not give."""
    report = (results / center / "report.txt").read_text()
    said = dict(WRONG.findall((results / center / "wrong.txt").read_text()))
    wrong = re.search(r"\bwrong (\d+)", said.get("code and position check", ""))
    completed = figures(report)["completed"]
    unexplained = [int(n) for n in re.findall(r"^compared .*\tunexplained (\d+)$", report, re.M)]
    lost = completed["compared"] - completed["agree"]
    unjudged = sum(int(n) for n in re.findall(r"^count\tunexplained, neither side can be judged, in all\t(\d+)$", report, re.M))
    ours = sum(int(n) for n in re.findall(r"^class\tours: [^\t]*\t(\d+)$", report, re.M))
    return [int(wrong[1]) if wrong else None, lost, sum(unexplained) - unjudged, unjudged, ours]


def finish_line(results, centers, ended):
    """The figures of the finish line, a line a center and the country's sum of those that have them."""
    head = "center\twrong aircraft\thandoffs lost\tdifferences with no cause\tneither side can be judged\tours, cause known"
    out = ["finish line", head]
    sums, have = [0] * 5, [0] * 5
    for center in centers:
        here = center not in ended and done(results, center)
        figures_of = finish_figures(results, center) if here else None
        if figures_of is None:
            out.append(f"{center}\t{ended.get(center, 'not run')}")
            continue
        out.append("\t".join([center, *("not known" if f is None else str(f) for f in figures_of)]))
        for at, figure in enumerate(figures_of):
            if figure is not None:
                sums[at], have[at] = sums[at] + figure, have[at] + 1
    cells = [
        "not known" if not n else str(total) if n == len(centers) else f"{total} in {n} of {len(centers)}"
        for total, n in zip(sums, have)
    ]
    out.append("\t".join(["country", *cells]))
    return "".join(f"{line}\n" for line in out)


def done(results, center):
    """Whether the center's comparison ended and everything of it is under --out."""
    return (results / center / "machine.json").is_file()


def whole(a, center):
    """Whether the center's session ended well and left its record under --records."""
    return (a.records / center / "whole").is_file()


MEMINFO = Path("/proc/meminfo")
# How often the run looks at its disk and memory, and how long memory is short before it acts.
WATCH_S = 2.0
EVICT_AFTER_S = 30.0


class Stopped(Exception):
    """The run reached what it may write, or what must stay free."""


class Evicted(Exception):
    """A session the run itself stopped to free memory: it is run again."""


class Killed(Exception):
    """A process something else killed, as the kernel does for memory."""


def available_bytes():
    """The machine's MemAvailable."""
    return int(re.search(r"^MemAvailable:\s+(\d+) kB$", MEMINFO.read_text(), re.M)[1]) * 1024


def written_by(pid):
    """The bytes a running process has caused to be written to disk; 0 once it is gone."""
    try:
        said = Path(f"/proc/{pid}/io").read_text()
    except OSError:
        return 0
    return int(re.search(r"^write_bytes: (\d+)$", said, re.M)[1])


def free_bytes(folder):
    return shutil.disk_usage(folder).free


class Machine:
    """The processes of the run, what each one used, and the stop. What earlier starts wrote is
    in `--records/written` and counts."""

    def __init__(self, records, max_written, min_free, min_memory=0):
        self.records, self.max_written, self.min_free = records, max_written, min_free
        self.min_memory, self.short_since, self.waiting = min_memory, None, False
        # What runs, in the order it was started; what of it is being stopped for memory; how many
        # have ended; and the most memory each session and comparison held, MB.
        self.live, self.evicted, self.over, self.peaks = {}, set(), 0, {}
        self.tally = records / "written"
        self.before = int(self.tally.read_text()) if self.tally.is_file() else 0
        self.own = written_by("self")
        self.ended, self.why = 0, None
        self.lock, self.finished = threading.Lock(), threading.Event()
        self.watcher = threading.Thread(target=self._watch, daemon=True)

    def __enter__(self):
        self._look()
        self.watcher.start()
        return self

    def __exit__(self, *_):
        self.finished.set()
        self.watcher.join()
        self._look()

    def written(self):
        with self.lock:
            live = sum(written_by(pid) for pid in self.live)
            return self.before + self.ended + live + written_by("self") - self.own

    def _look(self):
        total = self.written()
        self.tally.write_text(str(total))
        free = free_bytes(self.records)
        if total > self.max_written:
            self.why = f"stopped: {total / 1e9:.1f} GB written"
        elif free < self.min_free:
            self.why = f"stopped: {free / 1e9:.1f} GB free"
        with self.lock:
            for pid in self.live if self.why else ():
                os.kill(pid, signal.SIGKILL)

    def _look_at_memory(self):
        """Stops the session started last once memory has been under half of what a start asks
        for [`EVICT_AFTER_S`], unless nothing else runs."""
        have = available_bytes() if self.min_memory else 0
        if have >= self.min_memory / 2:
            self.short_since = None
            return
        now = time.monotonic()
        if self.short_since is None:
            self.short_since = now
        if now - self.short_since < EVICT_AFTER_S:
            return
        with self.lock:
            running = [pid for pid in self.live if pid not in self.evicted]
            sessions = [pid for pid in running if self.live[pid][0] == "session"]
            if len(running) > 1 and sessions:
                self.evicted.add(sessions[-1])
                os.kill(sessions[-1], signal.SIGKILL)
                self.short_since = None
                said = f"{have / 1e9:.1f} GB of memory available; it is run again later"
                print(f"{self.live[sessions[-1]][1]} session stopped: {said}", flush=True)

    def _watch(self):
        while not self.finished.wait(WATCH_S):
            self._look()
            self._look_at_memory()

    def _wait_for_memory(self):
        """Holds a start while less memory is available than it asks, and says so once."""
        while self.min_memory and (have := available_bytes()) < self.min_memory:
            self.check()
            with self.lock:
                first, self.waiting = not self.waiting, True
            if first:
                asked = f"{self.min_memory / 1e9:.1f} GB"
                print(f"waiting for memory: {have / 1e9:.1f} GB available, {asked} asked", flush=True)
            time.sleep(WATCH_S)
        self.waiting = False

    def wait_for_an_end(self):
        """Waits until another process has ended, or none runs."""
        over = self.over
        while self.over == over and self.live:
            self.check()
            time.sleep(WATCH_S)

    def check(self):
        if self.why:
            raise Stopped(self.why)

    def run(self, command, stdout, stderr, what):
        """Runs one process to its end and gives its CPU and wall seconds, peak resident MB and
        MB written. `what` is the kind, session or comparison, and the center."""
        self._wait_for_memory()
        began = time.monotonic()
        with self.lock:
            self.check()
            process = subprocess.Popen(command, stdout=stdout, stderr=stderr)
            self.live[process.pid] = what
        # Not reaped until it is out of the set, so that no other process has its number there.
        os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOWAIT)
        with self.lock:
            del self.live[process.pid]
            evicted = process.pid in self.evicted
            self.evicted.discard(process.pid)
            _, status, used = os.wait4(process.pid, 0)
            self.ended += used.ru_oublock * 512
            self.over += 1
            self.peaks[what] = max(self.peaks.get(what, 0), used.ru_maxrss // 1024)
        process.returncode = os.waitstatus_to_exitcode(status)
        self.check()
        if process.returncode == -signal.SIGKILL:
            raise Evicted() if evicted else Killed()
        if process.returncode:
            raise subprocess.CalledProcessError(process.returncode, command)
        return {
            "cpu_s": round(used.ru_utime + used.ru_stime, 1),
            "wall_s": round(time.monotonic() - began, 1),
            "peak_mb": used.ru_maxrss // 1024,
            "written_mb": used.ru_oublock * 512 // 1_000_000,
        }


def run_centres(a, machine, centers, clips):
    """The session of each center, --at-once at a time and none whose record is whole, and after it
    its comparison, at most two at a time. Gives what did not end, by center."""
    ended = {}

    def session(center):
        while not whole(a, center):
            try:
                used = run_session(a, machine, center, clips)
            except Evicted:
                machine.wait_for_an_end()
                continue
            (a.records / center / "whole").write_text(json.dumps(used))
        print(f"{center} run", flush=True)
        return comparisons.submit(compare, a, machine, center, clips)

    def said(center, what, error):
        if isinstance(error, Stopped):
            ended[center] = f"{what} did not end ({error})"
        elif isinstance(error, Killed):
            ended[center] = f"{what} was stopped (killed, as for memory; see its log)"
        elif isinstance(error, (subprocess.CalledProcessError, OSError, ValueError)):
            ended[center] = f"{what} did not end ({type(error).__name__}, see its log)"
        else:
            raise error
        print(f"{center} {ended[center]}", flush=True)

    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as comparisons:
        with concurrent.futures.ThreadPoolExecutor(max_workers=a.at_once) as sessions:
            running = {sessions.submit(session, center): center for center in centers}
            compared = {}
            for one in concurrent.futures.as_completed(running):
                if one.exception() is None:
                    compared[one.result()] = running[one]
                else:
                    said(running[one], "session", one.exception())
        for one in concurrent.futures.as_completed(compared):
            if one.exception() is None:
                print(f"{compared[one]} compared", flush=True)
            else:
                said(compared[one], "comparison", one.exception())
    return ended


def run_session(a, machine, center, clips):
    """The session of one center, its record under --records, in place of one a fall left."""
    record = a.records / center
    if record.exists():
        shutil.rmtree(record)
    record.mkdir(parents=True)
    snapshot = a.airspace / f"{center.lower()}-{a.release}.snap"
    load = [a.load, "--whole-nas", "--daily", "--clip", clips[0]]
    load += [word for clip in clips[1:] for word in ("--then", clip)]
    load += ["--snapshot", snapshot, "--center", center]
    feeds = [a.records / "feed" / center / feed.name for feed in a.sfdps_file]
    load += [word for feed in feeds for word in ("--sfdps", feed)]
    load += ["--receive-window", a.window, "--record", record, "--grade-files"]
    if not a.no_traffic:
        load.append("--cut-to-center")
    with open(a.records / f"{center}.log", "w") as log:
        return machine.run(load, log, log, ("session", center))


def compare(a, machine, center, clips):
    """The record of one center compared, the result under --out, with the traces asked; then its
    record and its feed are deleted."""
    command = [a.compare, "--sfdps", a.records / "feed" / center, "--center", center]
    command += [word for clip in clips for word in ("--adsb", clip)]
    command += ["--run", a.records / center]
    if not a.no_traffic:
        command.append("--cut-to-center")
    if a.stdds_dir:
        command += ["--stdds-capture", a.stdds_dir]
    out = a.out / center
    if out.exists():
        # A comparison that fell left it, and the comparator writes into no folder that is there.
        shutil.rmtree(out)
    log_path = a.records / f"{center}.compare.log"
    with open(log_path, "w") as log:
        used = machine.run([*command, "--out", out], log, log, ("comparison", center))
        gufis = traced(out / "differences.tsv") if a.trace else []
        if gufis:
            with open(a.records / f"{center}.trace", "w") as trace:
                again = [*command, "--out", a.records / "unused", "--trace", ",".join(gufis)]
                machine.run(again, trace, log, ("comparison", center))
    used["peaks_mb"] = [int(n) for n in re.findall(r"^piece .*: peak (\d+) MB", log_path.read_text(), re.M)]
    session = json.loads((a.records / center / "whole").read_text())
    for key, folder in (("record_mb", a.records / center), ("feed_mb", a.records / "feed" / center)):
        session[key] = sum(f.stat().st_size for f in folder.iterdir()) // 1_000_000
    said = (a.records / f"{center}.log").read_text().splitlines()
    kept = [line for line in said if line.startswith("wrong aircraft,") or "wrong join:" in line]
    (out / "wrong.txt").write_text("".join(f"{line}\n" for line in kept))
    # Written last: a center that has it is done.
    (out / "machine.json").write_text(json.dumps({"session": session, "comparison": used}))
    shutil.rmtree(a.records / center)
    shutil.rmtree(a.records / "feed" / center, ignore_errors=True)


def machine_table(results, centers, written):
    """What the sessions and the comparisons of the centers that are done used."""
    keys = ("cpu_s", "wall_s", "peak_mb", "written_mb")
    head = [f"{who}-{key}" for who in ("session", "comparison") for key in keys]
    out = ["what the machine did", "\t".join(["center", *head, "record_mb", "feed_mb", "peak MB after each piece"])]
    for center in centers:
        if done(results, center):
            used = json.loads((results / center / "machine.json").read_text())
            cells = [used[who][key] for who in ("session", "comparison") for key in keys]
            cells += [used["session"]["record_mb"], used["session"]["feed_mb"]]
            peaks = " ".join(map(str, used["comparison"]["peaks_mb"]))
            out.append("\t".join([center, *map(str, cells), peaks]))
    out.append(f"written in all, every start: {written / 1e9:.2f} GB")
    return "".join(f"{line}\n" for line in out)


def peak_table(results, centers, peaks):
    """The most memory each center's session and comparison held: those that are done, from what
    was kept of them, and those of this start that are not, from `peaks`."""
    out = ["", "peak memory, MB", "center\tsession\tcomparison"]
    for center in centers:
        kept = results / center / "machine.json"
        used = json.loads(kept.read_text()) if kept.is_file() else {}
        cells = [
            used[who]["peak_mb"] if used else peaks.get((who, center), "not run")
            for who in ("session", "comparison")
        ]
        out.append("\t".join([center, *map(str, cells)]))
    return "".join(f"{line}\n" for line in out)


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--load", required=True, help="the regional-scale-load binary")
    p.add_argument("--compare", required=True, help="the shadow-compare binary")
    p.add_argument("--clip", required=True, type=Path, action="append", help="each ADS-B clip, in time order")
    p.add_argument("--sfdps-file", required=True, type=Path, action="append", help="each SFDPS recording of the window")
    p.add_argument("--stdds-dir", help="the folder of STDDS, when STARS is compared too")
    p.add_argument("--airspace", required=True, type=Path, help="the folder of map packages")
    p.add_argument("--release", default="2026-10-29.v3")
    p.add_argument("--window", required=True, help="receive window, START,END in UTC epoch seconds")
    p.add_argument("--out", required=True, type=Path, help="results, one folder a center")
    p.add_argument("--records", required=True, type=Path, help="scratch for the feeds, records and logs")
    p.add_argument("--centers", default=",".join(CENTERS))
    p.add_argument("--no-traffic", action="store_true")
    p.add_argument("--trace", action="store_true", help="keep the trace of what is lost or unexplained")
    p.add_argument("--at-once", type=int, default=1, help="sessions run at the same time")
    p.add_argument("--max-written-gb", type=float, default=60)
    p.add_argument("--min-free-gb", type=float, default=60)
    p.add_argument("--min-free-gb-memory", type=float, default=8)
    a = p.parse_args(argv)
    a.records.mkdir(parents=True, exist_ok=True)
    a.out.mkdir(parents=True, exist_ok=True)
    centers = a.centers.split(",")
    wanted = [c for c in centers if not done(a.out, c)]
    limits = a.max_written_gb * 1e9, a.min_free_gb * 1e9, a.min_free_gb_memory * 1e9
    with Machine(a.records, *limits) as machine:
        try:
            clips = a.clip
            if a.no_traffic:
                clips = []
                for at, clip in enumerate(a.clip):
                    clips.append(a.records / f"no-traffic-{at}.oaf")
                    thin(clip, clips[-1], int(a.window.split(",")[0]))
                    if Path(f"{clip}.source").is_file():
                        shutil.copy(f"{clip}.source", f"{clips[-1]}.source")
            new = [c for c in wanted if not whole(a, c)]
            for feed in a.sfdps_file if new else []:
                split(feed, a.records / "feed", new, a.window, machine.check)
            ended = run_centres(a, machine, wanted, clips)
        except Stopped as stop:
            ended = {c: f"not run ({stop})" for c in wanted}
    text = finish_line(a.out, centers, ended) + "\n"
    text += machine_table(a.out, centers, machine.written()) + "\n"
    text += table(a.out, centers, a.no_traffic) + wrong_table(a.out, centers)
    text += judged_table(a.out, centers) + peak_table(a.out, centers, machine.peaks)
    (a.out / "country.txt").write_text(text)
    print(text, end="")
    return 1 if ended else 0


if __name__ == "__main__":
    sys.exit(main())
