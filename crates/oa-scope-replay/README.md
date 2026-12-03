# oa-scope-replay

Runs the tracker over an ADS-B clip and draws its output on the scope, one picture per step. The
display (`oa-display`) never sees the tracker. This crate converts tracker output into display
targets, so the tracker is linked here and not into the display.

```text
oa-scope-replay --snapshot <file> --adsb <clip.oaf> --centre <lat,lon> --range-nm <n> --size <WxH>
                --start <unix-seconds|YYYY-MM-DDTHH:MM:SSZ> --duration-s <n> --step-s <n> --out-dir <dir>
                [--vector-min <0|1|2|4|8>] [--leader-dir <N|NE|E|SE|S|SW|W|NW|C>]
                [--leader-len <0-3>] [--trail-n <n>] [--trail-step-s <n>] [--reacq-s <n>]
                [--max-targets <n>] [--warmup-s <n>] [--hashes-only] [--overwrite] [--allow-loss]
                [--diagnostics]
                [--raw-only --raw-receipt recorded|archive-reconstructed]
                [--raw-witness-out <file>|--verify-raw-witness <file>] [--resume-raw-publication]
                [--position-profile <file>]
```

## Output

- Frame `i` shows the tracker state at `start + i × step`. The tracker starts `--warmup-s` before
  `start`, so tracks are confirmed by the first frame.
- Each frame is written as `frame-NNNN.ppm`. `hashes.txt` has one line per frame: index, time and
  the SHA-256 of the visible pixels.
- The output directory must be empty or new. `--overwrite` deletes only the files this tool writes.
- For each address, the newest row at or before the frame time is drawn. A target stays visible
  for its stale time, and returns when a newer row arrives.

## What the run reports

The run ends with a report of everything it excluded or lost, by reason, with denominators.

- **Admission:** every ADS-B report with a valid position is tracked at its own accuracy, as in
  the regional session. The report counts low-quality reports and reports of unknown accuracy.
- **Excluded by design:** input refused as invalid, jump-rejected measurements, frames outside
  the window, ended tracks, targets off the map, and values shown as clamped or unknown.
- **Lost:** damaged or undecodable frames, refused messages, tracker output overflow, valid
  measurements the tracker refused for capacity or a numerical failure, targets the display
  refused, and any part of a target that could not be drawn.

| Exit code | Meaning |
|---|---|
| 0 | Success |
| 1 | Failure (a file, the clip, the tracker) |
| 2 | Usage error, including a duration that is not a whole number of steps |
| 3 | Work was lost. The output is written; `--allow-loss` returns 0 instead |

## Raw-only mode

`--raw-only` draws ADS-B observations without a tracker. The frame is labelled RAW SURVEILLANCE
ONLY, and `--raw-receipt` must state whether receipt times are recorded or reconstructed from the
archive.

- Every frame also has the coast list (tracks whose newest row is coasting, with the age of their
  newest measurement; at the left edge) and the status area (time of the frame, range, surveillance
  state, unowned count; at the top right). See the `oa-display` README.
- Only the newest observation at or before the frame time is drawn. There is no coasting and no
  extrapolation.
- A row with the ADS-B stale flag follows a gap of 20 s without a position. Its position is
  current, so it is drawn, and its address is counted as following a gap.
- An observation older than the cutoff is dropped.
- `--raw-witness-out` writes a provenance witness. `--verify-raw-witness` checks a run against
  one.
- `--resume-raw-publication` continues an interrupted publication from an exact verified prefix
  of frames. It recomputes from the start and stores no tracker state.

## Bounds and memory

| Bound | Value |
|---|---|
| Stored tracker rows | 2^24 (40 bytes each, 640 MiB) |
| Addresses | 2^17 |
| Rows per address | 2^18 |
| Callsign reports | 2^25 (about 17 bytes each, about 544 MiB) |
| Raw observations | 65,536 |

At every bound, a run uses about 1.2 GiB. A typical hour uses a few hundred MiB.
