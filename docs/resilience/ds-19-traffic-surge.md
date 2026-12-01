# DS-19 Traffic surges to 10 and 100 times normal

**Status:** Partly covered.

## Scenario

Far more aircraft than normal appear at once: a real surge, a merged sector or an attack.

## Why it matters

ERAM's 2014 failure (DS-01) was a work limit reached unexpectedly.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Work per cycle is bounded; the cycle never overruns its deadline.
- Past capacity, what is shed is written down in order and shown; safety nets are shed last.
- Every aircraft not processed is counted.

## Test

Scale a replay of the busiest real hour by 10 and 100, by duplicating traffic with offsets.

## Existing coverage

The tracking and CA budget was measured on the busiest hour of 19 November 2026; capacities are
fixed and overflow is counted. Not run at 10× or 100×.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
