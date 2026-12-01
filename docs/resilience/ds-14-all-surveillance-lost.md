# DS-14 All surveillance lost

**Status:** Partly covered.

## Scenario

Every surveillance input stops at once.

## Why it matters

The Newark loss of 2025 (LS-004) blanked the picture for about 90 seconds.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- The scope says at once that surveillance is lost and shows the last positions only as coasting,
  then lost.
- Flight data, sector boundaries and maps stay up, so controllers can work procedurally.
- When feeds return, tracks are rebuilt and the gap is recorded.

## Test

Cut every feed in a replay of real traffic for 10 s, 90 s and 10 min.

## Existing coverage

`a_stale_picture_feed_and_net_are_all_announced_then_clear_on_recovery`; flight-data-only automation
mode in the regional session (row A12). Not run as one scenario.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
