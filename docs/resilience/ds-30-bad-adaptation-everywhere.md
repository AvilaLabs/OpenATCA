# DS-30 A bad adaptation is issued to every site

**Status:** Partly covered.

## Scenario

A wrong but well-formed adaptation (sector boundary, altitude, alert volume) is issued and loaded
everywhere.

## Why it matters

A configuration change reaching every copy at once defeats replication, as a bad update does
(DS-03).

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Adaptation is staged on one site first, like software.
- A change is checked against the previous version and against independent data before issue;
  differences are listed for the approver.
- Every site can return to the previous version at once.

## Test

Issue adaptations with plausible errors (shifted boundary, wrong floor) and measure what catches
each.

## Existing coverage

Packages are versioned and checksummed, and a package without a CA preset refuses start
(`issued_package_without_a_ca_preset_refuses_startup_and_writes_no_complete_run`). Staged issue is
not built.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
