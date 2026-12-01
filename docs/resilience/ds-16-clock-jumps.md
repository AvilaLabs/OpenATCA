# DS-16 The system clock jumps

**Status:** Partly covered.

## Scenario

The machine's clock steps forward or back by seconds or hours.

## Why it matters

Clock steps follow misconfigured time servers, virtual machine migration and manual changes.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- The session clock is driven by the feeds and a vote, not by the machine clock alone.
- A step is detected, counted and shown; tracks are kept or rebuilt, never aged wrongly.

## Test

Step the machine clock during a replay, forward and back, by 1 s, 1 h and 1 day.

## Existing coverage

`a_wall_clock_step_of_three_hours_in_one_second_is_translated`,
`clock_step_needs_three_candidates_and_the_vote`,
`a_recorder_clock_step_back_of_an_hour_on_every_feed_is_one_step_with_ages_shifted`
(`crates/oa-replay`, off the product path);
`a_stale_batch_from_one_slow_sensor_does_not_step_the_clock_back`
(`crates/oa-track/tests/time_gate.rs`).

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
