# Disaster scenarios

Each file is one disaster OpenATCA must survive: what happens, why it matters, what OpenATCA must
do, how it is tested, and the record of every run. The real incidents come from
[LEGACY_SHORTCOMINGS.md](../LEGACY_SHORTCOMINGS.md). Passing these scenarios is the exit test of
the resilience milestone ([ROADMAP.md](../ROADMAP.md), M6).

A scenario passes only if all five hold:

- **R1.** Nothing unknown is shown as safe. An aircraft, alert or altitude the system can no
  longer vouch for is marked, never drawn as normal.
- **R2.** Every function lost is shown to controllers on the next frame, naming what was lost.
- **R3.** Functions the fault does not touch keep running at their normal rate.
- **R4.** Recovery reaches a state checked equal to an unbroken run on the same inputs, or the
  system says it cannot.
- **R5.** Every report, alert and command lost or refused is counted in the run record.

Status is **Not run**, **Partly covered** (existing tests cover parts; the scenario has not been
run whole), **Passed** or **Failed** (with the finding). A run is recorded in the scenario's own
table with its date and commit.

| ID | Scenario | Group | Status |
|---|---|---|---|
| DS-01 | [One flight plan exhausts memory](ds-01-one-flight-plan-exhausts-memory.md) | Real outages | Partly covered |
| DS-02 | [Deleted data fills storage](ds-02-deleted-data-fills-storage.md) | Real outages | Partly covered |
| DS-03 | [A failed update takes the backup down too](ds-03-failed-update-takes-down-backup.md) | Real outages | Not run |
| DS-04 | [The line carrying remote surveillance fails](ds-04-remote-surveillance-line-fails.md) | Real outages | Partly covered |
| DS-05 | [One message crashes the main system and the backup alike](ds-05-one-message-crashes-every-copy.md) | Real outages | Partly covered |
| DS-06 | [Network equipment overloaded across several centres](ds-06-network-equipment-overloaded.md) | Real outages | Not run |
| DS-07 | [A facility is destroyed](ds-07-facility-destroyed.md) | Real outages | Not run |
| DS-08 | [Database files deleted while synchronising the backup](ds-08-database-deleted-during-sync.md) | Real outages | Partly covered |
| DS-09 | [GPS jamming over a region](ds-09-gnss-jamming.md) | Surveillance | Not run |
| DS-10 | [Coordinated GPS spoofing](ds-10-gnss-spoofing.md) | Surveillance | Not run |
| DS-11 | [Ghost aircraft injected](ds-11-ghost-aircraft-injected.md) | Surveillance | Partly covered |
| DS-12 | [A replayed or delayed feed](ds-12-replayed-or-delayed-feed.md) | Surveillance | Partly covered |
| DS-13 | [A feed stays connected but stops changing](ds-13-feed-connected-but-frozen.md) | Surveillance | Not run |
| DS-14 | [All surveillance lost](ds-14-all-surveillance-lost.md) | Surveillance | Partly covered |
| DS-15 | [External data sources lost](ds-15-external-data-lost.md) | Surveillance | Partly covered |
| DS-16 | [The system clock jumps](ds-16-clock-jumps.md) | Time | Partly covered |
| DS-17 | [A leap second](ds-17-leap-second.md) | Time | Partly covered |
| DS-18 | [The time source gives the wrong time](ds-18-wrong-time-source.md) | Time | Not run |
| DS-19 | [Traffic surges to 10 and 100 times normal](ds-19-traffic-surge.md) | Load and resources | Partly covered |
| DS-20 | [A storm of malformed input](ds-20-malformed-input-storm.md) | Load and resources | Partly covered |
| DS-21 | [The disk fills](ds-21-disk-full.md) | Load and resources | Not run |
| DS-22 | [Another process exhausts memory](ds-22-host-memory-exhausted.md) | Load and resources | Partly covered |
| DS-23 | [Power is cut in the middle of a write](ds-23-power-cut-mid-write.md) | Hardware | Partly covered |
| DS-24 | [Stored data is corrupted](ds-24-stored-data-corrupted.md) | Hardware | Partly covered |
| DS-25 | [A processor computes wrong](ds-25-silent-computation-error.md) | Hardware | Not run |
| DS-26 | [Two machines disagree on the same input](ds-26-machines-disagree.md) | Hardware | Not run |
| DS-27 | [A process crashes or a machine is lost](ds-27-process-crash-and-machine-loss.md) | Hardware | Partly covered |
| DS-28 | [The network splits between facilities](ds-28-network-partition.md) | Network and sites | Not run |
| DS-29 | [A data centre is lost](ds-29-data-centre-lost.md) | Network and sites | Not run |
| DS-30 | [A bad adaptation is issued to every site](ds-30-bad-adaptation-everywhere.md) | People and attack | Partly covered |
| DS-31 | [An operator error at scale](ds-31-operator-error-at-scale.md) | People and attack | Not run |
| DS-32 | [An insider or a compromised node](ds-32-insider-or-compromised-node.md) | People and attack | Not run |
| DS-33 | [Severe space weather](ds-33-severe-space-weather.md) | Compound | Not run |

## Sources for the real incidents

- LS-001 to LS-008: docs/LEGACY_SHORTCOMINGS.md, with their source quality marks.
- Chicago Center fire: DOT Office of Inspector General, AV-2015-112, 29 September 2015.
- NOTAM system outage: FAA statements of 11 and 19 January 2023.
- GPS interference: EASA, Global Navigation Satellite System outages and alterations; IATA, Safety
  Risk Assessment, GNSS Interference.
