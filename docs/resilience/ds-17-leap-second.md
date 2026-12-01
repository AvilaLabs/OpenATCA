# DS-17 A leap second

**Status:** Partly covered.

## Scenario

A leap second is inserted, or a feed handles it differently from the session.

## Why it matters

Leap seconds have caused outages in widely used software; the leap-second table in
`crates/oa-techops` ends on 1 January 2027 and must be extended from the next IERS bulletin.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Time across the leap second is continuous and correct; no report is refused or reordered because
  of it.
- A feed that smears or ignores the leap second is detected by its offset, not trusted silently.

## Test

Replay across a synthetic leap second, with feeds that insert, smear and ignore it.

## Existing coverage

`iers_2016_leap_second_is_distinct_and_round_trips` (`crates/oa-techops/src/clock.rs`, off the
product path). Not run through the regional session.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
