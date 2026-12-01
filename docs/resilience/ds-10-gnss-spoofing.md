# DS-10 Coordinated GPS spoofing

**Status:** Not run.

## Scenario

Aircraft over a region receive false satellite signals. Every ADS-B position shifts together and
plausibly, with good stated accuracy.

## Why it matters

Spoofing produces confident but wrong navigation and is harder to detect than jamming (EASA; IATA
GNSS interference risk assessment).

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Positions that disagree with an independent source beyond its error bound are marked, and the
  aircraft is not shown as trusted.
- Without an independent source, consistency checks across aircraft (common shift, jumps, impossible
  speeds) raise a regional doubt mark.
- Safety nets never treat a doubted position as safe.

## Test

Replay real traffic with a consistent offset applied inside a region, ramped and sudden, with and
without simulated radar.

## Existing coverage

The tracker rejects single large jumps and counts unconfirmed moves (finding TRK-F1). A shift common
to every aircraft is not detected.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
