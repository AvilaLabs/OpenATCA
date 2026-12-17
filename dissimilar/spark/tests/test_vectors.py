#!/usr/bin/env python3
"""Runs a thread binary over the frozen conflict vectors and checks each against its expected
result (dissimilar/vectors/README.md): a positive vector opens its pair by `open_by` seconds, with
`only_pair` no other pair opens, with `clear_until` no alert is listed before that second; a clear
vector lists no alert at all. The thread's inputs are written by `dis-vectors write`.

usage: test_vectors.py THREAD_BIN VECTORS_FILE INPUT_DIR WORK_DIR [THREAD_ARG...]

Exit 0 when every vector passes. Written for the SPARK thread; it reads any thread that writes the
DIS2 stream, so the Rust thread can be checked the same way (that is how the checker itself is
checked).
"""
import os
import subprocess
import sys


def parse(path):
    vectors, epoch = [], 0
    for line in open(path, encoding="utf-8"):
        line = line.rstrip("\n")
        if line.startswith("epoch "):
            epoch = int(line.split()[1])
        elif line.startswith("vector "):
            head, _, _ = line.partition(" text=")
            f = head.split()
            v = {"id": f[1], "epoch": epoch}
            for kv in f[2:]:
                k, _, val = kv.partition("=")
                v[k] = val
            vectors.append(v)
    return vectors


def pairs_of(stream):
    """The P lines of a stream as (cycle_ms, addr_a, addr_b, first_ms)."""
    out, cycle = [], None
    for line in stream.splitlines():
        f = line.split(" ")
        if f[0] == "B":
            cycle = int(f[1])
        elif f[0] == "P":
            out.append((cycle, int(f[1], 16), int(f[2], 16), int(f[3])))
    return out


def check(v, pairs):
    """None when the vector passes, else the reason."""
    epoch_ms = v["epoch"] * 1000
    if v["kind"] == "clear":
        return None if not pairs else "an alert is listed in a clear vector"
    by = epoch_ms + int(v["open_by"]) * 1000
    want = None
    if "pair" in v:
        a, b = (0xA00000 + int(x) for x in v["pair"].split(","))
        want = (a, b)
    opened = [p for p in pairs if (want is None or (p[1], p[2]) == want) and p[3] <= by]
    if not opened:
        return "the alert did not open by " + v["open_by"] + " s"
    if v.get("only_pair") == "1" and any((p[1], p[2]) != want for p in pairs):
        return "another pair opened"
    if "clear_until" in v:
        until = epoch_ms + int(v["clear_until"]) * 1000
        if any(p[0] < until for p in pairs):
            return "an alert is listed before " + v["clear_until"] + " s"
    return None


def main():
    if len(sys.argv) < 5:
        print(__doc__)
        return 2
    thread, vfile, indir, work = sys.argv[1:5]
    extra = sys.argv[5:]
    os.makedirs(work, exist_ok=True)
    failed = 0
    vectors = parse(vfile)
    for v in vectors:
        src = os.path.join(indir, v["id"] + ".oaf")
        dst = os.path.join(work, v["id"] + ".dis")
        run = subprocess.run([thread, *extra, "--input", src, "--out", dst], check=False,
                             capture_output=True)
        stream = open(dst, encoding="ascii").read() if run.returncode == 0 else ""
        why = "the thread exited " + str(run.returncode) if run.returncode else check(
            v, pairs_of(stream))
        if why is None and not stream.rstrip("\n").endswith("end_of_input"):
            why = "the stream did not end on purpose"
        print(("PASS " if why is None else "FAIL ") + v["id"] + ("" if why is None else ": " + why))
        failed += why is not None
    print(f"{len(vectors) - failed} of {len(vectors)} vectors pass")
    return 1 if failed else 0


# REQ: OA-DIS-029
def test_a_clear_vector_with_an_alert_fails_and_a_positive_one_needs_its_pair():
    stream = "B 1000\nP a00001 a00002 1000\nE 1000 2 1\nB 2000\nP a00001 a00002 1000\n"
    pairs = pairs_of(stream)
    assert pairs == [(1000, 0xA00001, 0xA00002, 1000), (2000, 0xA00001, 0xA00002, 1000)]
    assert check({"kind": "clear", "epoch": 0}, pairs) is not None
    assert check({"kind": "clear", "epoch": 0}, []) is None
    positive = {"kind": "positive", "epoch": 0, "open_by": "1", "pair": "1,2", "only_pair": "1"}
    assert check(positive, pairs) is None
    assert check({**positive, "pair": "1,3"}, pairs) is not None
    assert check({**positive, "open_by": "0"}, pairs) is not None
    assert check({**positive, "clear_until": "2"}, pairs) is not None


if __name__ == "__main__":
    sys.exit(main())
