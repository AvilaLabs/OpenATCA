# DS-31 An operator error at scale

**Status:** Not run.

## Scenario

An operator suppresses alerts across a whole area, or assigns airspace wrongly, by mistake.

## Why it matters

Inhibits and suppressions remove protection by design; the risk is that they do so silently.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Every suppression and inhibit is audited, has an expiry and is visible on the scope with a count.
- Commands with wide effect need a second confirmation and show what they will change before they
  take effect.

## Test

Issue wide suppressions and wrong assignments in a replay; check what controllers see.

## Existing coverage

Suppression in the product is being built (row A3).

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
