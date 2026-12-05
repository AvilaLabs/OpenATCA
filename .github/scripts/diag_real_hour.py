#!/usr/bin/env python3
"""DIAG (row w2-43 investigation, not for main): summarise the DIAG_ lines of a real-hour run's stderr."""
import collections
import re
import sys

KV = re.compile(r"(\w+) (\S+)")
frames, r95, meas, wide = [], [], [], {}
for line in open(sys.argv[1], errors="replace"):
    if line.startswith("DIAG_FRAME"):
        frames.append(dict(KV.findall(line)))
    elif line.startswith("DIAG_R95"):
        r95.append(dict(KV.findall(line)))
    elif line.startswith("DIAG_WIDE"):
        d = dict(KV.findall(line))
        wide.setdefault(d["addr"], []).append(d["sigma_mm"])
    elif line.startswith("DIAG_MEAS"):
        d = dict(KV.findall(line.split(" reasons ")[0]))
        tail = line.split(" reasons ")[1]
        d["reasons"] = tail.split(" refused ")[0].strip()
        d["refused"] = tail.split(" refused ")[1].strip()
        meas.append(d)

print("## input_short by reason counter (sum over frames)")
for k in ("input_short", "rows_bad", "duplicate", "high_lat", "r95_clamped", "lost_upstream"):
    print(f"- {k}: {sum(int(f[k]) for f in frames)} over {sum(1 for f in frames if int(f[k]) > 0)} frames")
ns = [f for f in frames if int(f["not_shown"]) > 0]
print(f"\n## tracks_not_shown: {len(ns)} frames, max {max([int(f['not_shown']) for f in ns] or [0])}, bases {collections.Counter(f['basis'] for f in ns)}, live_without_row sum {sum(int(f['live_without_row']) for f in frames)}")

print("\n## r95 clamped rows")
addrs = collections.Counter(r["addr"] for r in r95)
print(f"rows {len(r95)}, distinct aircraft {len(addrs)}, finite {sum(r['finite']=='true' for r in r95)}")
vals = sorted(float(r["r95_m"]) for r in r95 if r["finite"] == "true")
if vals:
    print("r95 m min/p50/p90/max:", vals[0], vals[len(vals) // 2], vals[int(len(vals) * .9)], vals[-1])
print("coasting:", collections.Counter(r["coast"] for r in r95), "uncertain flag:", collections.Counter(r["uncertain"] for r in r95))
ages = sorted(float(r["age_s"]) for r in r95)
if ages:
    print("seconds since the aircraft's newest report min/p50/p90/max:", ages[0], ages[len(ages) // 2], ages[int(len(ages) * .9)], ages[-1])
print("top aircraft (rows):", addrs.most_common(12))
per = collections.Counter(addrs.values())
print("aircraft by number of clamped frames (count:aircraft):", sorted(per.items())[:15], "...")
print("sample with wide-sigma reports (addr: first sigma_mm values):")
for a, _ in addrs.most_common(10) + list(addrs.items())[:5]:
    print("  ", a, "clamped frames", addrs[a], "wide sigma_mm seen", wide.get(a, "none"))
print("clamped aircraft with a wide-sigma report:", sum(1 for a in addrs if a in wide), "of", len(addrs))

print("\n## rejected / restarted measurements")
by = collections.Counter()
for m in meas:
    by[m["reasons"] + " | refused " + m["refused"]] += 1
for k, v in by.most_common(15):
    print(f"- {v}  {k}")
print("distinct aircraft:", len({m['addr'] for m in meas}))
for reason in sorted({m["reasons"] for m in meas}):
    ms = [m for m in meas if m["reasons"] == reason]
    ac = collections.Counter(m["addr"] for m in ms)
    kt = sorted(float(m["implied_kt"]) for m in ms if m["implied_kt"] not in ("NaN", "inf"))
    dt = sorted(float(m["prev_dt_s"]) for m in ms if m["prev_dt_s"] != "NaN")
    print(f"\n### {reason}: {len(ms)} events, {len(ac)} aircraft, top {ac.most_common(6)}")
    if kt:
        print("implied speed from previous report kt min/p50/p90/max:", kt[0], kt[len(kt) // 2], kt[int(len(kt) * .9)], kt[-1])
    if dt:
        print("seconds since previous report min/p50/p90/max:", dt[0], dt[len(dt) // 2], dt[int(len(dt) * .9)], dt[-1])
    print("sigma_mm p50:", sorted(int(m["sigma_mm"]) for m in ms)[len(ms) // 2])
    for m in ms[:5]:
        print("  sample", {k: m[k] for k in ("addr", "src_ns", "lat_e7", "lon_e7", "sigma_mm", "prev_dt_s", "implied_kt")})
