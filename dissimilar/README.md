# dissimilar

A second tracker and conflict alert, separately written and deliberately simple, run as its own
process beside the session (row w5-01; design in `docs/design/DISSIMILAR_THREAD.md`). It reads the
same ADS-B stream (OAF1 frames carrying ADS1/2/3 payloads), tracks by Mode S address and publishes
tracks, open conflict pairs and health as the `DIS2` stream (`FORMAT.md`). The requirement text is in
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

## Changes made for the pair agreement (17 Dec 2026)

The first real-hour run (above) found pair agreement of 3.07 % and 392 pairs open at the takeover
against the session's 19. These changes were made after seeing those figures, so the rule that no
parameter is changed after seeing an agreement figure does not cover them; they are rules the main alert
states in `docs/requirements`, written in this thread's own words (`SPEC.md` DIS-12b, DIS-34, DIS-37,
DIS-38) without reading the source of the main alert. Same hour, same recorded session as the main
side, measured with `dis-compare`:

| thread | pair agreement | open at the takeover cycle (session: 19) |
|---|---|---|
| stage 1, 5 NM and 1,000 ft | 3.07 % | 392 |
| now, 5 NM and 1,000 ft | 6.48 % | 116 |
| stage 1 behaviour, the session's 1,300 m and 300 ft | 8.29 % | 72 |
| now, the session's 1,300 m and 300 ft | 15.86 % | 6 |

The live takeover drill was run once on the same hour with the thread given the session's minima
(`dis-drill --scenario kill --inject-update 600 --thread-arg --min-h-m --thread-arg 1300 --thread-arg
--min-v-ft --thread-arg 300`, the session built from this branch): detection 3,016 ms, no input gap, 9 pairs
open at the mark against the session's 19 (7 at the first cycle after it; 14 just before the fault).
The estimate from the offline count at a fixed input second was 6; the drill's cycle is a few seconds
later in input time.

- **What the breakdown showed.** Of the 1.52 million pair-seconds only the thread raised at 5 NM, 63 %
  were alerts held for 120 s after their pair left conflict (the session shows an alert for 3 s after
  it); about 9 % (both held and shown) were pairs of two aircraft on code 1200; and the rest were pairs the 5 NM rule
  alerts that the session did not, because the session in that run used development volumes of
  1,300 m and 300 ft (`docs/design/FRESH_DAY.md`), not 5 NM and 1,000 ft.
- **Shown and held.** An alert is listed while its pair is in conflict and for 3 s after (DIS-34); it
  is held for 120 s so that a pair that returns is one alert.
- **Code 1200.** A pair of two aircraft on code 1200 raises no alert (DIS-37). The thread has no flight
  plan, so it cannot make the exception for a flight with a plan that the session makes.
- **The minima of a run.** `--min-h-m` and `--min-v-ft` give the run the minima of the alert it is
  compared with (DIS-38); the defaults are unchanged and the frozen vectors do not move. With the defaults
  (5 NM, 1,000 ft) level aircraft held 1,000 ft apart alert, since the uncertainty of an altitude is inside
  the test: up to 500 ft over the minimum with a vertical rate reported, 2,100 ft without (SPEC.md DIS-30c).
- **The vertical interval was not narrowed.** At the session's minima, narrowing the rate intervals
  (known 100 to 50 ft/min, absent 500 to 100 ft/min) moved agreement from 15.86 % to 16.33 % and the
  takeover from 6 to 5, and lost 6 % of the pair-seconds both alerts agree on; widening the absent-rate
  interval to 2,000 ft/min gave 14.04 %. The intervals are not what separates the two alerts, and a
  narrower one hides conflicts the session raises, so DIS-13 stands.
- **What is left.** At the session's minima the session raises 78,000 pair-seconds the thread does
  not: 36,600 of them with the pair more than 1,000 ft apart (the session bounds an unknown vertical
  rate widely, OA-CA-064), 28,100 with an aircraft the thread holds no track for, and 13,200 other, not explained by a requirement.

## The SPARK backup

`spark/` holds a third implementation in Ada/SPARK, written from the spec and not from this thread's source,
that writes the same `DIS2` stream. It has its own README, its own spec notes and its own CI job, and nothing
in this Cargo workspace depends on it. Real-hour agreement and the kill drill are in
`docs/design/DISSIMILAR_THREAD.md`.

## Build and test

```
cargo test --manifest-path dissimilar/Cargo.toml
cargo run --manifest-path dissimilar/dis-thread/Cargo.toml --bin dis-vectors -- check dissimilar/vectors/VECTORS.txt
```
