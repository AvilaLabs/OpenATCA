# DS-09 GPS jamming over a region

**Status:** Not run.

## Scenario

Satellite navigation is jammed over a region. Every aircraft there loses its own position, so ADS-B
reports stop or carry no accuracy, all at once.

## Why it matters

Jamming and spoofing have risen sharply across Eastern Europe and the Middle East since 2022 and are
reported elsewhere (EASA, GNSS outages and alterations).

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- A regional loss is detected as one event and shown as an area on the scope, not as many unrelated
  lost aircraft.
- Aircraft that lose position are coasted and then marked lost, each visibly; none keeps a confident
  symbol.
- Where an independent source exists (radar, multilateration), it carries the aircraft and the scope
  says which source is in use.

## Test

Replay real traffic and remove or degrade every ADS-B position inside a moving circle; measure
detection time and every aircraft's displayed state.

## Existing coverage

Reports carry their stated accuracy and low-quality targets are tagged `LQ`. No test exercises a
regional loss of GPS.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
