# OpenATCA requirements register

Every requirement has a stable ID. Every requirement must be linked to at least one test or Kani
harness that carries the tag `// REQ: <ID>` on the line above it. `oa-trace` fails the build if a
requirement has nothing linked, or a tag names an ID that does not exist. It checks the links
only; whether the tests pass and the proofs hold comes from running them.

`oa-trace` reports how many requirements each area file holds. The index does not state the
counts, so a change that adds a requirement edits only its area file.

IDs are never reused. A retired ID is listed in `docs/requirements/RETIRED.txt` and is never used again.

| Area | File |
| --- | --- |
| General and airspace | [docs/requirements/general-and-airspace.md](docs/requirements/general-and-airspace.md) |
| Inputs | [docs/requirements/inputs.md](docs/requirements/inputs.md) |
| Tracking | [docs/requirements/tracking.md](docs/requirements/tracking.md) |
| Flight data | [docs/requirements/flight-data.md](docs/requirements/flight-data.md) |
| Safety nets | [docs/requirements/safety-nets.md](docs/requirements/safety-nets.md) |
| Display | [docs/requirements/display.md](docs/requirements/display.md) |
| Regional session | [docs/requirements/regional-session.md](docs/requirements/regional-session.md) |
| Measurement and simulation | [docs/requirements/measurement-and-simulation.md](docs/requirements/measurement-and-simulation.md) |
| Training mode | [docs/requirements/training.md](docs/requirements/training.md) |
| Core API | [docs/requirements/core-api.md](docs/requirements/core-api.md) |
| Operations | [docs/requirements/operations.md](docs/requirements/operations.md) |
| Migration | [docs/requirements/migration.md](docs/requirements/migration.md) |
| Dissimilar thread | [docs/requirements/dissimilar.md](docs/requirements/dissimilar.md) |
| Node network | [docs/requirements/node-network.md](docs/requirements/node-network.md) |
| Interfacility exchange | [docs/requirements/interfacility.md](docs/requirements/interfacility.md) |
| Weather | [docs/requirements/weather.md](docs/requirements/weather.md) |
