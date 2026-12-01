# OpenATCA requirements register

Every requirement has a stable ID. Every requirement must be linked to at least one test or Kani
harness that carries the tag `// REQ: <ID>` on the line above it. `oa-trace` fails the build if a
requirement has nothing linked, or a tag names an ID that does not exist. It checks the links
only; whether the tests pass and the proofs hold comes from running them.

IDs are never reused. A retired ID is listed in `docs/requirements/RETIRED.txt` and is never used again.

| Area | File | Requirements |
| --- | --- | --- |
| General and airspace | [docs/requirements/general-and-airspace.md](docs/requirements/general-and-airspace.md) | 248 |
| Inputs | [docs/requirements/inputs.md](docs/requirements/inputs.md) | 441 |
| Tracking | [docs/requirements/tracking.md](docs/requirements/tracking.md) | 141 |
| Flight data | [docs/requirements/flight-data.md](docs/requirements/flight-data.md) | 32 |
| Safety nets | [docs/requirements/safety-nets.md](docs/requirements/safety-nets.md) | 210 |
| Display | [docs/requirements/display.md](docs/requirements/display.md) | 259 |
| Regional session | [docs/requirements/regional-session.md](docs/requirements/regional-session.md) | 42 |
| Measurement and simulation | [docs/requirements/measurement-and-simulation.md](docs/requirements/measurement-and-simulation.md) | 142 |
| Core API | [docs/requirements/core-api.md](docs/requirements/core-api.md) | 12 |
| Operations | [docs/requirements/operations.md](docs/requirements/operations.md) | 21 |
| Migration | [docs/requirements/migration.md](docs/requirements/migration.md) | 13 |
