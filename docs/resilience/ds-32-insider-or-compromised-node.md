# DS-32 An insider or a compromised node

**Status:** Not run.

## Scenario

Someone with access, or a machine they control, sends wrong state or commands.

## Why it matters

Every centre-based system trusts its own staff and machines; the threat is documented for critical
infrastructure.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Commands carry an authenticated principal and are audited before they take effect.
- A node whose checkpoints differ from its peers is isolated (DS-25).
- No single person or node can change what every site runs.

## Test

Red-team exercise against a multi-node simulation with one node and one operator account
compromised.

## Existing coverage

Audited operator commands (`oa-audit-log`) exist; principal authentication and node isolation are
not built.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
