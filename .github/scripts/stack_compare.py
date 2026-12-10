#!/usr/bin/env python3
"""Stacks the candidate rules for the conflict alert flood on one hour (row w2-72): one latched alert
per pair (B, post hoc: the alerts of a pair are one alert while each starts within HOLD_S of the
previous one's end), the aged-rate margin A' (a run of regional-nuisance with --aged-rate), the
eligibility rules D1 and D2 and the formation rule E (post hoc, from the columns of the alert list,
only counted, never applied to the loss class), and the tracking-error category read from the flags
at the cycle the alert opened. Prints loss, near, nuisance, unverifiable and alerts per hour for each
step, and every loss alert of the reference (B on the unchanged rules) that a step has no loss alert
overlapping. Standard library only.

usage: stack_compare.py REFERENCE.tsv A1.tsv:LABEL [A2.tsv:LABEL ...]
"""
import sys

HOLD_S = 120
AFTER_S = 60
DOUBT = 2 | 4 | 16
FORMATION_MIN_S = 30
CLASSES = ("loss", "near", "nuisance", "unverifiable")


def read(path):
    rows = []
    with open(path) as f:
        header = f.readline().rstrip("\n").split("\t")
        for line in f:
            cells = line.rstrip("\n").split("\t")
            rows.append(dict(zip(header, cells)))
    return rows


def merge(rows):
    """B: alerts of one pair that start within HOLD_S of the end of the previous one are one alert."""
    by_pair = {}
    for r in rows:
        by_pair.setdefault((r["addr_a"], r["addr_b"]), []).append(r)
    out = []
    for pair, alerts in by_pair.items():
        alerts.sort(key=lambda r: int(r["start_s"]))
        cur = None
        for r in alerts:
            s, e = int(r["start_s"]), int(r["end_s"])
            if cur is not None and s - cur["end"] <= HOLD_S:
                cur["end"] = max(cur["end"], e)
                cur["members"].append(r)
            else:
                cur = {"pair": pair, "start": s, "end": e, "members": [r]}
                out.append(cur)
    for a in out:
        classes = {m["class"] for m in a["members"]}
        a["class"] = next((c for c in CLASSES if c in classes), "nuisance")
        a["vfr_both"] = all(m.get("vfr_both") == "1" for m in a["members"])
        a["low_far"] = a["members"][0].get("low_far") == "1"
        a["form"] = max(int(m.get("form_max_s", "0") or 0) for m in a["members"])
        a["first_flags"] = int(a["members"][0].get("flags_first", "0") or 0)
    return out


def span_hours(rows):
    lo = min(int(r["start_s"]) for r in rows)
    hi = max(int(r["end_s"]) for r in rows)
    return max(hi - lo + 1, 1) / 3600.0


def counts(alerts):
    c = {k: 0 for k in CLASSES}
    for a in alerts:
        c[a["class"]] += 1
    return c


def lost(reference, alerts):
    """Loss alerts of the reference with no loss alert of the step on the pair overlapping them."""
    have = {}
    for a in alerts:
        if a["class"] == "loss":
            have.setdefault(a["pair"], []).append((a["start"], a["end"] + AFTER_S))
    out = []
    for r in reference:
        if r["class"] != "loss":
            continue
        if not any(s <= r["end"] + AFTER_S and r["start"] <= e for s, e in have.get(r["pair"], [])):
            out.append(r)
    return out


def line(label, alerts, hours, dropped):
    c = counts(alerts)
    return "\t".join(
        [label, str(c["loss"]), str(c["near"]), str(c["nuisance"]), str(c["unverifiable"]),
         str(len(alerts)), f"{len(alerts) / hours:.0f}", str(len(dropped))]
    )


def main(argv):
    if len(argv) < 2:
        print(__doc__)
        return 2
    base_rows = read(argv[1])
    hours = span_hours(base_rows)
    raw = [
        {"pair": (r["addr_a"], r["addr_b"]), "start": int(r["start_s"]), "end": int(r["end_s"]),
         "class": r["class"]}
        for r in base_rows
    ]
    ref = merge(base_rows)
    print(f"hours of the run {hours:.3f}")
    print("step\tloss\tnear\tnuisance\tunverifiable\talerts\talerts per hour\treference loss alerts with none")
    print(line("as is (no latch)", raw, hours, lost(ref, raw)))
    print(line("B latched pair", ref, hours, []))
    for spec in argv[2:]:
        path, _, label = spec.partition(":")
        step = merge(read(path))
        print(line(f"B + A' {label}", step, hours, lost(ref, step)))
        for d in lost(ref, step)[:20]:
            print(f"  dropped loss {d['pair'][0]} {d['pair'][1]} {d['start']} {d['end']}")
    last = merge(read(argv[-1].partition(":")[0])) if len(argv) > 2 else ref
    base = last
    rules = [
        ("D1 both 1200", lambda a: a["vfr_both"]),
        ("D2 both below 3,000 ft and over 5 NM from the 30 airports", lambda a: a["low_far"]),
        ("E under 0.1 NM, same velocity, 30 s or more", lambda a: a["form"] >= FORMATION_MIN_S),
    ]
    for name, test in rules:
        hit = [a for a in base if test(a)]
        kept = [a for a in base if not test(a)]
        c = counts(hit)
        print(
            f"rule {name} (on the last step, counted only): matches {len(hit)} of {len(base)}, "
            f"loss {c['loss']} near {c['near']} nuisance {c['nuisance']} unverifiable {c['unverifiable']}; "
            f"if applied {len(kept) / hours:.0f} per hour"
        )
    nuis = [a for a in base if a["class"] == "nuisance"]
    doubt = [a for a in nuis if a["first_flags"] & DOUBT]
    print(f"tracking error read at the opening cycle (last step): {len(doubt)} of {len(nuis)} nuisance alerts")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
