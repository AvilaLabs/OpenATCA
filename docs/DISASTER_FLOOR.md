# Disaster floor (tracker row w5-12)

Measured numbers only. Date 2026-12-02. Commit 1b1fe91 (`train/stack-25`), release build,
Rust 1.89.0.

Machine: Intel(R) Core(TM) i3-N305, 8 logical cores, 3.8 GHz maximum (3.48 GHz at the time of
reading), 32 GB RAM. The laptop was shared with other work: the 1-minute load average at the
start of each run is in the last column of the full table (3.1 to 6.4, above 3 in every row).

## Method

- Script: `tools/measure/disaster_floor.sh` (reproduce with `OPENATCA_DATA=<data root>
  tools/measure/disaster_floor.sh -s 60 -n "500 1000 2000 4000 7000 10000 12000 16000 24000"`).
- Load: `regional-scale-load --variant conus --aircraft N --seconds 60 --msaw` (30 s warm-up
  before the 60 s measured; seed 20261201; no drawing; tracking, conflict alert and terrain
  warning on). One run at a time.
- One core: `taskset -c 0`.
- Memory: a systemd user scope with `MemoryMax=<limit>` and `MemorySwapMax=0` (a cgroup limit
  on resident memory and page cache, not an address-space limit). A run killed by it exits 137.
- Real time: frame compute p99 under 1000 ms (each frame is one simulated second). A run that
  sets a loss counter is not counted as a pass.
- Each memory limit steps N upward and stops at its first failure.

## Result

Largest N measured that finished in real time with no loss counter set:

| Memory limit | Aircraft sustained | Frame p99 there | Next step up |
|---|---|---|---|
| 64 MB | 10,000 | 112.6 ms | 12,000: killed for memory (exit 137) |
| 128 MB | 12,000 | 154.1 ms | 16,000: loss counters set, frame p99 199.5 ms |
| 256 MB | 12,000 | 174.3 ms | 16,000: loss counters set, frame p99 169.6 ms |

At 16,000 aircraft the track table holds 12,288 (the profile capacity); the surplus reports are
refused (tracker capacity_refused, CA input_short, tracks_not_shown, measurement rejections all
set).

## Full table (frame compute p99 in ms, peak RSS in MiB)

| Aircraft | 64 MB | 128 MB | 256 MB | Peak RSS |
|---|---|---|---|---|
| 500 | 4.4 | 5.1 | 5.1 | 11 |
| 1,000 | 9.2 | 10.3 | 10.0 | 14 |
| 2,000 | 19.9 | 19.6 | 21.8 | 20 |
| 4,000 | 41.4 | 44.7 | 43.6 | 32 |
| 7,000 | 75.7 | 83.2 | 83.3 | 49 |
| 10,000 | 115.6 / 112.6 | 111.9 / 121.2 | 127.9 / 117.7 | 66 |
| 12,000 | killed | 154.1 | 174.3 | 73 to 77 |
| 16,000 | not run | loss, 199.5 | loss, 169.6 | 77 |

10,000 aircraft was run in two sweeps (first / second value). The 1-minute load average at
launch was 6.4 down to 4.5 in the first sweep and 4.1 down to 3.1 in the second.

Not measured: the real 13 Nov whole-US clip. The clip runner is not on this base
(`oa-regional-session run` here needs a full adaptation package and the rendered profiles).

## Requirement and CI check

OA-MEAS-005 holds the figure of 10,000 aircraft on one core in 64 MB. The `memory-limit` job of `after-land.yml`
checks it on every push to main and nightly, with the same program and options as the sweep above, a cgroup v2
memory limit and no swap.

First CI run: run 47859019314 (7 Dec 2026), runner CPU Intel(R) Xeon(R) 6975P-C, frame compute p99 70.8 ms, peak RSS 65 MiB (the program's own reading), no loss counter set.
