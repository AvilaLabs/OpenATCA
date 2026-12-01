# DS-15 External data sources lost

**Status:** Partly covered.

## Scenario

Flight plans, weather and notices stop arriving, because SWIM or a provider is down.

## Why it matters

The 2023 NOTAM outage (DS-08) is one case; every external provider is a single point of loss.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Each source's age is shown; data past its limit is marked, not used silently.
- Functions that need the missing data say so; others continue.

## Test

Stop each external source in turn, and all together, during a replay.

## Existing coverage

Stale marks on flight data and metering rows exist
(`a_tbfm_row_clears_the_stale_mark_only_when_it_carries_metering_state`, off the product path). Not
run as one scenario.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
