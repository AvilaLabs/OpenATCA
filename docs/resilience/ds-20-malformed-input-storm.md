# DS-20 A storm of malformed input

**Status:** Partly covered.

## Scenario

A feed delivers a sustained stream of damaged, truncated or hostile messages.

## Why it matters

Every decoder is an attack surface; a slow path for bad input can starve good input.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Bad input is refused at the cost of good input never being delayed past its deadline.
- Every refusal is counted by reason; none crashes a process.

## Test

Mix fuzzer output into a real feed at 1 %, 50 % and 99 % of frames.

## Existing coverage

23 parser fuzz targets (`fuzz/`); `a_truncated_last_frame_is_counted`
(`crates/openatca-core/tests/replay.rs`, off the product path). Not run as a storm on the session.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
