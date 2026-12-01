# DS-12 A replayed or delayed feed

**Status:** Partly covered.

## Scenario

A feed delivers old reports as if new, or delivers reports late, by fault or attack.

## Why it matters

A replayed feed puts aircraft where they were, not where they are; ADS-B has no protection against
it.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Reports older than the session clock allows are refused and counted.
- A feed whose time disagrees with the others cannot move the session clock.
- Latency per feed is measured and shown.

## Test

Replay one feed of a multi-feed recording with a fixed delay and with a loop of old data.

## Existing coverage

`a_stale_batch_from_one_slow_sensor_does_not_step_the_clock_back` and
`a_clock_forged_ahead_by_two_sensors_steps_back_on_real_data_and_the_tracks_are_rebuilt`
(`crates/oa-track/tests/time_gate.rs`);
`a_report_stamped_far_ahead_of_the_clock_is_refused_and_cannot_block_the_real_ones`
(`crates/oa-replay/tests/robust.rs`, off the product path).

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
