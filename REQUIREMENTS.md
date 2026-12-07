# OpenATCA requirements register

Every requirement has a stable ID. Every requirement must be linked to at least one test or Kani
harness that carries the tag `// REQ: <ID>` on the line above it. `oa-trace` fails the build if a
requirement has nothing linked, or a tag names an ID that does not exist. It checks the links
only; whether the tests pass and the proofs hold comes from running them.

`oa-trace` reports how many requirements each area file holds. The index does not state the
counts, so a change that adds a requirement edits only its area file.

IDs are never reused. A retired ID is listed in `docs/requirements/RETIRED.txt` and is never used again.

| Area | File | Requirements |
| --- | --- | --- |
| General and airspace | [docs/requirements/general-and-airspace.md](docs/requirements/general-and-airspace.md) | 258 |
| Inputs | [docs/requirements/inputs.md](docs/requirements/inputs.md) | 450 |
| Tracking | [docs/requirements/tracking.md](docs/requirements/tracking.md) | 168 |
| Flight data | [docs/requirements/flight-data.md](docs/requirements/flight-data.md) | 55 |
| Safety nets | [docs/requirements/safety-nets.md](docs/requirements/safety-nets.md) | 221 |
| Display | [docs/requirements/display.md](docs/requirements/display.md) | 308 |
| Regional session | [docs/requirements/regional-session.md](docs/requirements/regional-session.md) | 74 |
| Measurement and simulation | [docs/requirements/measurement-and-simulation.md](docs/requirements/measurement-and-simulation.md) | 174 |
| Core API | [docs/requirements/core-api.md](docs/requirements/core-api.md) | 12 |
| Operations | [docs/requirements/operations.md](docs/requirements/operations.md) | 24 |
| Migration | [docs/requirements/migration.md](docs/requirements/migration.md) | 13 |
