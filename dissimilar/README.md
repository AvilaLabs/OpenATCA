# dissimilar

A second tracker and conflict alert, separately written and deliberately simple, run as its own
process beside the session (row w5-01; design in `docs/design/DISSIMILAR_THREAD.md`). It reads the
same ADS-B stream (OAF1 frames carrying ADS1/2/3 payloads), tracks by Mode S address and publishes
tracks, open conflict pairs and health as the `DIS1` stream (`FORMAT.md`). The requirement text is in
`SPEC.md`.

It is a second opinion by a different method, written by the same team. It is not a certified or
independently developed system, and agreement with the main thread is descriptive, not truth.

## Rules this directory is written under

- **Isolation.** std only. This is its own Cargo workspace, not a member of the main one, with no
  dependency of any kind. `.github/scripts/check_dissimilar_isolation.py` (CI) and
  `tools/oa-dis-compare/tests/isolation.rs` fail if anything here names a crate of the main workspace
  or an outside crate.
- **Source rule.** The code was written without reading the source of `oa-track` or `oa-ca`. The only
  main-side text read was the requirement text of the main conflict alert in `docs/requirements`
  (look-ahead 120 s, hold 120 s, 5 NM and 1,000 ft, JO 7110.65BB 5-5-4). Contributors to this
  directory keep to the same rule.
- **Algorithm family.** Fixed-point constant-velocity extrapolation with bounded position and
  velocity intervals; interval intersection for association; two-observation confirmation; a
  deterministic bounded greedy association; conflict alert by reachable-occupancy boxes over the
  120 s horizon. No floating point in the thread (the vector generator, `dis-vectors`, is the one
  place that uses `f64`, to make inputs).
- **Scope.** ADS-B only, Mode S address association, no anonymous radar, no flight plans, no MSAW.

## Tuning disclosure

The vectors in `vectors/` were frozen (SHA-256 in `vectors/VECTORS.sha256`) before any run. The gate
was tuned once on the standalone thread against the first ten minutes of the evaluation hour (10 Dec
2026, 15:00 to 16:00 UTC, ZJX), before any comparison with the main session: the manoeuvre allowance
was raised from 1.5 to 6 m/s2 and a 0.5 s time allowance was added, because report times from the
readsb-derived data are about 0.15 s off (about 40 m at 250 m/s) and good reports were being refused
(13,413 gate refusals before, 45 of 78,830 after, in the ten minutes). The drop time went from the
designed 30 s to 60 s because the hour's reports arrive 11 s apart at the median and 34 s at the 95th
percentile. No parameter was changed after seeing any agreement figure.

## Changes made after the real-hour runs

Two faults of the thread were found by the poisoned-input drill (three frames whose clock was a day
ahead) and fixed afterwards; neither touches the association gate, the conflict alert or any tuned value.

- The clock moved a day ahead after 50 reports in a row and every good report after it was behind the
  clock, so the thread wrote no cycle for the rest of the input. The same 50-in-a-row rule now applies
  behind the clock (`refused_clock_behind`).
- With frames arriving and no cycle written the thread wrote no heartbeat either (the heartbeat was sent
  only when the input was idle). It is now sent when no line has been written for a second.

The thread was run again on the clean hour's input alone (not a session run): its output is the same
as in the drill run apart from the wall-clock fields and the new counter, which is 0.

## Build and test

```
cargo test --manifest-path dissimilar/Cargo.toml
cargo run --manifest-path dissimilar/dis-thread/Cargo.toml --bin dis-vectors -- check dissimilar/vectors/VECTORS.txt
```
