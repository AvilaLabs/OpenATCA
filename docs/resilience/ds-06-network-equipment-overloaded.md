# DS-06 Network equipment overloaded across several centres

**Status:** Not run.

## Scenario

New equipment pushes more data than old routers can carry, and communications fail across several
centres at once.

## Why it matters

Nationwide ground stop, 13 November 2026 (LS-008): officials' account, root cause not published.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Inputs are shed in a written order when a link is saturated: safety-net inputs last.
- Saturation is measured and shown, not inferred from silence.
- No facility depends on another facility's link to keep its own picture.

## Test

Throttle the links of a multi-facility simulation to a fraction of normal and flood them; record
what each facility keeps and what it shows.

## Existing coverage

Load shedding in a written order is an M6 deliverable; not built.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
