# DS-01 One flight plan exhausts memory

**Status:** Partly covered.

## Scenario

A single valid but unusual flight plan makes conflict processing consider far more airspace than any
normal plan, until memory runs out and the system restarts in a loop.

## Why it matters

Los Angeles Center, 30 April 2014 (LS-001): a U-2 plan with no filed altitude crossed the centre
several times; ERAM ran out of memory and the region stopped departures for hours.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Every input has a stated work bound; a plan over it is refused with its reason and counted, and
  every other flight is processed as normal.
- Memory use does not grow with input content: no allocation after start in the core.
- A refused plan is shown to the controller as a flight without automation support, never dropped.

## Test

Replay real traffic with injected plans at and past each bound (route length, centre crossings,
altitude band), including the 2014 shape: no altitude, many crossings.

## Existing coverage

Fixed capacities with counted overflow: `capacity_is_bounded_and_overflow_is_counted_not_silent`
(`crates/oa-track/tests/core.rs`); allocation checks in `validation/oa-alloc-check`. No test injects
the 2014 plan shape.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
