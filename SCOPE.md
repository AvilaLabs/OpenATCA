# Scope

OpenATCA (Open Air Traffic Control Automation) is an open-source air traffic control automation
platform for en route and terminal airspace. It targets the job of ERAM and STARS, the role the
FAA's planned Common Automation Platform (CAP) will fill. What exists today and its limits are
in [docs/STATUS.md](docs/STATUS.md). The plan is in [docs/ROADMAP.md](docs/ROADMAP.md).

OpenATCA cannot be deployed into the National Airspace System by its authors. The goal is a
platform good enough, and assured well enough, that qualified organisations would evaluate it.

## Intended uses

Each use needs less approval than the next. The same core serves all of them, and live, recorded
and simulated traffic enter it through one interface.

1. **Independent benchmark.** Recorded traffic is run through OpenATCA with published tracking,
   prediction and alerting metrics, so other systems can be measured on the same data.
2. **Training and research.** Controller training simulators and research testbeds.
3. **Independent safety monitor.** Runs beside the operational system on the same feeds,
   advisory only, and flags disagreements.
4. **Contingency system.** Takes over defined functions when the primary system fails.
5. **Primary platform.** Operational automation, carried by a qualified integrator.

## In scope

- Surveillance processing and tracking.
- Flight data processing and flight-plan-to-track correlation.
- Conflict alert and minimum safe altitude warning; approach path monitoring and area proximity
  warning.
- Sector ownership, handoff and point-out logic.
- The controller display.
- Runway safety on ADS-B surface positions ([design](docs/RUNWAY_SAFETY_DESIGN.md)).
- Migration support: shadow operation, comparison against a legacy system, per-function cutover
  and rollback, and adapters to legacy formats.
- Recording, replay and simulation.

## Out of scope

- Hardware: radars, radios and network equipment.
- Voice communications.
- Traffic flow management and NOTAM origination. These are separate FAA systems; OpenATCA exchanges
  data with them.
- Surface radar and multilateration: aircraft without ADS-B are seen on the surface only where
  ASDE-X output is available.
- Airborne systems.
- Oceanic airspace for now. The data model must not rule it out.

## Requirements context

The FAA's CAP Request for Information (19 November 2025) asks for:
- the operational capability of today's en route and terminal systems;
- coexistence with ERAM and STARS during transition, with phased deployment;
- high availability and real-time reporting of safety-critical events;
- normalisation of heterogeneous and degraded data;
- national scale (more than 45,000 flights a day);
- DO-278A development assurance with hazard analysis, traceability and independent verification;
- a layered, service-based architecture;
- no vendor lock-in: open formats, data export and source escrow.

An open-source platform meets the lock-in requirements by construction. The others shape the
principles below. The bar is the best function of each candidate platform, not parity with ERAM
and STARS. Every function names the method it improves on and the metric that shows it.

## Design principles

1. **Assurance is part of the work.** The safety-related chain is built to DO-278A Assurance
   Level 2, with requirements traced to hazards and to tests from the first commit
   ([RULESET.md](docs/RULESET.md), [program safety plan](docs/safety/PROGRAM_SAFETY_PLAN.md)).
2. **Unknowns and losses are visible.** An unknown value is never made to look safe, and nothing
   is dropped without a count that reaches the controller. Hiding an aircraft is worse than
   showing it twice.
3. **Deterministic replay.** Every input is recorded with its time. Any run replays bit for bit
   on every supported architecture. Replay is how OpenATCA is tested, compared with legacy output
   and investigated after an event.
4. **Overload is designed, not discovered.** Every queue is bounded and every message has a
   priority class. Under overload the platform sheds in a written order and says so. A fault in
   one adapter or site does not cross its boundary.
5. **Never cause, always detect, never propagate.** Every outgoing interface has a traffic
   contract enforced by the sender. Every input feed reports its health continuously, and "no
   traffic" is distinguished from "feed dead". A source that disagrees with independent sources
   is quarantined and flagged, not averaged in.
6. **Migration first.** Every function can run in shadow beside a legacy system, be compared with
   it, be cut over on its own and be rolled back.
7. **Open data model.** Every internal message has a published schema. External formats are
   handled by adapters at the edge, so the core depends on no single source.
8. **Every facility is a full node.** Any facility can compute the picture for its neighbours
   from sensor data. Nodes fed the same inputs reach the same state, and they prove it by
   exchanging state hashes. Control is assigned and moves only by explicit handoff; it is never
   voted on. Replicas catch broken machines, not broken code. Code faults need diversity: an
   independent monitor, and a raw-surveillance display path that bypasses the tracker
   ([node network](docs/NODE_NETWORK.md)).
9. **The controller display shows the data plainly.** The display is a pure function from traffic
   state to drawing commands, redrawn every frame and testable exactly. Stale, coasting and
   doubtful states are always visible. Presentation is direct to the display through Linux
   KMS/DRM, with no desktop stack between the data and the pixels.
10. **Data-oriented design and minimal dependencies.** The rules are in
    [RULESET.md](docs/RULESET.md). Outside code is limited to proven cryptography, entropy and
    the minimal platform layer.

Implementation language: Rust, standard library only in the core.

## Architecture

```
ingest adapters         normalized messages        core                          outputs
ADS-B, ASTERIX     ->   typed, versioned,     ->   surveillance tracker     ->   controller display
SWIM (SFDPS,            bounded, recorded          flight data processing        safety event log
  STDDS, TBFM,          for replay                 plan/track correlation        comparator
  TFMS, FNS)                                       conflict alert, MSAW          replay archive
NASR, CIFP, terrain,                               sector and handoff logic      legacy-format
  obstacles, weather                               adaptation                      adapters
```

Adaptation data (airspace, fixes, routes and procedures) is generated from FAA NASR and CIFP for
each 28-day AIRAC cycle. Health and load of every service and queue are outputs.

## Data sources

The acquisition and handling rules for each source are in [DATA.md](DATA.md).

| Data | Source | Licence |
|---|---|---|
| Airspace, fixes, airways, airports, navaids | FAA NASR | Public |
| Procedures | FAA CIFP (ARINC 424) | Public |
| En route, terminal, flow and NOTAM feeds | FAA SWIM: SFDPS, STDDS, TBFM, TFMS, FNS | FAA terms of service |
| ADS-B | Own receivers; adsb.lol history | ODbL for adsb.lol |
| Weather | NOAA RAP and HRRR (GRIB2); aviationweather.gov | Public domain |
| Aircraft performance | OpenAP, read at run time and not copied in | LGPL-3.0 code, GPL-3.0 data |
| Aircraft registry | FAA releasable registry | Public |
| Terrain | USGS 3DEP 1 arc-second | Public domain |
| Obstacles | FAA Digital Obstacle File | Public |
| Minimum vectoring and instrument altitudes | FAA MVA and MIA charts | Public |
| Encounter models | MIT Lincoln Laboratory, em-model-manned-bayes | BSD-2-Clause |
| LADD list | FAA ADX portal | FAA terms |

## Obligations attached to FAA SWIM data

- Consumption is compressed JMS only.
- No data, including historical data, is displayed or distributed for an aircraft on the FAA LADD
  list, except at the owner's direction. Every display, report, replay export and image filters
  LADD aircraft, and the filter is a tested function. Until the list is held, nothing that names
  individual aircraft is published.
- Redistributed results are described as derived from SWIM data, never as FAA data.
- OpenATCA is not NAS-impacting and is not a sole source of safety information.
- Each feed's service description may add terms.

## Gaps outside the project's reach

| Gap | Effect | Mitigation | Who could close it |
|---|---|---|---|
| Primary and secondary radar feeds | No radar-only traffic, no real radar error | Radar simulated from ADS-B truth with published error models | FAA, an air navigation service provider, a research laboratory |
| ERAM and STARS interface documents | Legacy coexistence is untested | Clean adapter interfaces, tested against simulated legacy systems | FAA William J. Hughes Technical Center |
| Facility adaptation (sectors, letters of agreement, local procedures) | Sector boundaries and local rules are derived, not issued | Derived from NASR, CIFP and SWIM ownership changes, with every assumption recorded | FAA facilities |
| Facility conflict-alert and MSAW parameters | Safety nets cannot run on facility values | Sessions refuse to start or run as declared synthetic sessions | FAA facilities |
| Controller evaluation | Display usability is unproven | Evaluation on recorded traffic | Retired controllers, university ATC programmes, NATCA |
| Assigned assurance levels | The level of each function is assumed | AL2 held for the safety-related chain | FAA safety assessment |
