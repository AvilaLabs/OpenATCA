# DS-18 The time source gives the wrong time

**Status:** Not run.

## Scenario

The time server is wrong or hostile, or a receiver mishandles a GPS week rollover.

## Why it matters

GPS week-number rollovers in 2019 caused failures in receivers that did not handle them.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Time from any single source is checked against the feeds and at least one other source.
- A disagreement beyond tolerance is shown and the source is set aside.

## Test

Serve a time offset by seconds, hours and 1024 weeks to a running session.

## Existing coverage

Authenticated time (RFC 8915) is in the node network design, not built.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
