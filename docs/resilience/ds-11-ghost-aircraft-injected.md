# DS-11 Ghost aircraft injected

**Status:** Partly covered.

## Scenario

A transmitter on the ground broadcasts ADS-B for hundreds or thousands of aircraft that do not
exist.

## Why it matters

ADS-B is unauthenticated; injection with low-cost radios is documented in the security literature.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Track capacity holds under the flood: ghosts never displace real aircraft already tracked.
- Targets seen by one receiver only, with no independent confirmation, are marked.
- The flood is counted and shown as an event.

## Test

Inject thousands of synthetic aircraft into a replay of real traffic from one simulated receiver
location.

## Existing coverage

Bounded track tables with counted overflow
(`capacity_is_bounded_and_overflow_is_counted_not_silent`); radar flood isolation in
`crates/oa-track/src/shell/fusion.rs`, off the product path. No ghost-flood test.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
