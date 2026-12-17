# OpenATCA

**Open Air Traffic Control Automation.** Free, open-source software for the work ERAM and STARS do
today: tracking every aircraft, keeping them apart, and giving controllers the picture and the
tools to run en route and terminal airspace. It is built to be adopted: it speaks the legacy
systems' own interfaces, so a facility can move to it one function at a time and move back if it
needs to.

OpenATCA is an early-stage prototype. It runs on recorded and simulated traffic. It is not
certified or approved, and it is not connected to anything that affects the National Airspace
System. [docs/STATUS.md](docs/STATUS.md) states what works and what does not.

![The OpenATCA en route scope with 20 aircraft. Conflict alert opens on SYN201 and SYN202, and a red CA appears over both data blocks.](docs/media/scope.gif)

One minute of synthetic traffic over synthetic airspace, shown at ten times real speed. The
aircraft come from OpenATCA's tracker, and its conflict alert opens on SYN201 and SYN202 partway
through. [docs/media/make-readme-media.sh](docs/media/make-readme-media.sh) regenerates the clip.

![Every aircraft over the lower 48 states during one recorded hour, drawn as small targets on a dark background. The shape of the country appears from the traffic alone, densest over the East Coast, Chicago, Atlanta, Dallas and California.](docs/media/whole-nas-hour.gif)

One recorded hour of real traffic over the lower 48 states, 21:00 to 22:00 UTC on 17 November
2026, shown at about 167 times real speed. Around 7,300 aircraft are in the air at once. OpenATCA
tracked every one, ran every safety net that works without flight plans, and drew the scope each
second, taking 108 ms per update (median) on a 4-core machine. Red rings mark aircraft in a
conflict alert on development settings, not a facility's. Contains airplane data from
[adsb.lol](https://adsb.lol) licensed under ODbL 1.0. `docs/media/make-whole-nas-media.sh` makes
the picture again.

## Why

The automation that separates aircraft over the United States is closed, ageing and hard to
change. On 13 November 2026, a communications failure across several en route centers led the
FAA to stop departures across the country for hours. The FAA plans to replace ERAM and STARS with
a Common Automation Platform. The GAO puts that phase at about $10 billion, and the FAA's request
for information asks for open standards, published interfaces, data portability and no vendor
lock-in.

OpenATCA aims to show that the software part does not need billions. The goals:

- **Better on every function we can measure** than the systems it replaces, with the methods and
  the evidence published.
- **Built to the FAA's own rules** for safety, assurance, security, maintenance and testing,
  instead of fitting them on afterwards.
- **Easy to adopt.** It speaks every legacy interface natively, runs in shadow beside the current
  system, and takes over one function or one sector at a time, with the old system ready behind
  it.
- **Free and auditable.** Anyone can read the code, rerun the tests and reproduce the results.
  Fixes reach every user.

## What exists today

An offline regional session replays recorded traffic through these parts:
- an ADS-B tracker built on interacting multiple models;
- flight data from SWIM SFDPS;
- conflict alert;
- minimum safe altitude warning over terrain and obstacles;
- a deterministic controller display.

The airspace model is built from the FAA's public NASR and CIFP data. Decoders and recorders cover
the public SWIM feeds and ADS-B archives. [docs/STATUS.md](docs/STATUS.md) lists each function's
current limits. The most important are:
- conflict alert needs a facility preset; without one it runs on development settings and says so;
- some aircraft are not yet tracked;
- radar fusion is not yet enabled in the product.

Contains airplane data from [adsb.lol](https://adsb.lol) licensed under ODbL 1.0.

## What comes next

- Close the limits listed in [docs/STATUS.md](docs/STATUS.md). Safety-net inputs and settings come
  first.
- Match the legacy system's behaviour (handoffs, sectors and timing) on the same recorded traffic.
- Add migration machinery: per-function shadow running, comparison, cutover and rollback, with
  facility adaptation as versioned, checksummed data.
- Add an independent backup path for the safety-critical services.
- Build a controller workstation that ERAM and STARS controllers can use without retraining.

## How it is built

The rules are in [docs/RULESET.md](docs/RULESET.md).
- **Assurance.** The safety-related chain follows RTCA DO-278A at Assurance Level 2. Requirements
  are numbered and traced to tests. Decoders carry bounded proofs (Kani) and are fuzzed. Mutation
  testing checks that the tests detect faults.
- **Overload is designed for.** Every collection has a stated capacity and a stated behaviour when
  it is full. Invalid input is refused and counted, never passed on.
- **Deterministic replay.** The core is a pure function of its inputs, with time as an input.
- **No outside code in the core.** The core uses the Rust standard library only. Parsers,
  geodesy, hashing and decompression are written here and tested against published references.
- **Data-oriented design.** Plain data, structs of arrays, typed indexes and compile-time size
  checks.

## Repository

| Document | Contents |
|---|---|
| [SCOPE.md](SCOPE.md) | Purpose, scope, principles and data |
| [docs/ROADMAP.md](docs/ROADMAP.md) | Milestones and exit criteria |
| [docs/STATUS.md](docs/STATUS.md) | What works, how it is checked, and current limits |
| [docs/RULESET.md](docs/RULESET.md) | Design and assurance rules |
| [CONTRIBUTING.md](CONTRIBUTING.md) | How to contribute a change |
| [docs/assurance/PSAA.md](docs/assurance/PSAA.md) | DO-278A approval plan, the other plans and standards, and what is missing |
| [REQUIREMENTS.md](REQUIREMENTS.md) | Requirements register, each requirement linked to a test or proof |
| [docs/safety/PROGRAM_SAFETY_PLAN.md](docs/safety/PROGRAM_SAFETY_PLAN.md) | Hazards, safety analyses and safety decisions |
| [docs/CONFIGURATION_MANAGEMENT_PLAN.md](docs/CONFIGURATION_MANAGEMENT_PLAN.md) | Configuration items, change control and baselines |
| [docs/INTERFACES.md](docs/INTERFACES.md) | Interfaces to systems OpenATCA does not control |
| [docs/LEGACY_SHORTCOMINGS.md](docs/LEGACY_SHORTCOMINGS.md) | Documented ERAM and STARS failures, each tied to a requirement or test |
| [docs/resilience/README.md](docs/resilience/README.md) | Disaster scenarios OpenATCA must survive, with every run's result |
| [docs/design/BITCOIN_CORE_LESSONS.md](docs/design/BITCOIN_CORE_LESSONS.md) | Bitcoin Core's security mechanisms, and the decision OpenATCA takes from each |
| [docs/UNKNOWNS.md](docs/UNKNOWNS.md) | Open questions, each with its next step |
| [DATA.md](DATA.md) | Input datasets, with sources and SHA-256 |

| Area | Crates and tools |
|---|---|
| Regional session | `tools/oa-regional-session` |
| Regional input and recordings | `tools/oa-regional-input` |
| Surveillance | `oa-adsb`, `oa-adsb-model`, `oa-feed`, `oa-track-core`, `oa-track`, `oa-truth` |
| Flight data | `oa-flight`, `oa-flight-sfdps`, `oa-fixm`, `oa-nam`, `oa-xml` |
| Safety nets | `oa-ca`, `oa-msaw`, `oa-safety` |
| Airspace, terrain and weather | `oa-airspace`, `oa-adapt`, `oa-nasr`, `oa-arinc424`, `oa-tiff`, `oa-dof`, `oa-mva`, `oa-awc` |
| Display | `oa-display`, `oa-display-present`, `oa-reference-display`, `oa-workstation`, `oa-scope-replay` |
| Migration, not on a live product path | `oa-migration`, `oa-migration-shadow`, `oa-migration-switch` |
| Audit and operations | `oa-audit-core`, `oa-audit-log`, `oa-quarantine`, `oa-sealed`, `oa-techops`, `tools/oa-build-info`, `tools/oa-certification` |
| Foundations | `oa-math`, `oa-geo`, `oa-ieee`, `oa-sha256`, `oa-deflate`, `oa-zip`, `oa-tar`, `oa-csv`, `oa-json`, `oa-time-window` |
| Offline replay and measurement | `oa-replay`, `oa-tfms`, `oa-tbfm`, `oa-notam` |
| Libraries not on a live product path | `oa-runway`, `oa-asterix`, `oa-iwxxm`, `oa-stdds`, `oa-grib2`, `oa-j2k` |
| Simulation and demonstration | `oa-sensorsim` (tests only), `oa-demo-engine`, `oa-demo-scenario`, `tools/oa-demo-wasm`, `tools/oa-web-demo` (the controller web demo's browser build) |
| Assurance | `tools/oa-trace`, the Kani proof registry, fuzz targets |
| Developer libraries | [`openatca-core`](crates/openatca-core/README.md): offline ADS-B replay through the tracker; `openatca-core-ffi`: the C ABI and the Python wrapper |

## Building and testing

```
cargo test
cargo run -p oa-trace          # every requirement must have a test
```

Tests that need full FAA datasets read them from paths in environment variables (`OPENATCA_RAW`,
`OPENATCA_DATA`, `OPENATCA_CIFP`, `OPENATCA_NASR`, `OPENATCA_GEODTEST`, `OPENATCA_ADSB_CLIP`) and
are ignored by default. Run them with `cargo test -- --ignored`; they fail when the variable is unset. [DATA.md](DATA.md) lists where to download each one.

## Data

OpenATCA uses the FAA's public aeronautical data (NASR and CIFP). CIFP recipients agree to pass
reported CIFP errors on to their users and to report errors they find to FAA Aeronautical
Information Services.

## License

OpenATCA is licensed the way Linux is. The engine is under the GNU General Public License version 2
only ([LICENSE](LICENSE)), so whoever ships a changed engine ships its source with it.

The display interface stays open to closed displays. The crates a display links to talk to the
engine (`oa-display-interface`, `oa-display-stream`, `oa-display-kit` and `oa-sha256`) carry the
same licence with the Classpath exception, the one OpenJDK uses, so a display built on them may be
under any licence. The reference display (`oa-reference-display` and `oa-reference-adapter`) is
under the MIT licence, and so is the SWIM bridge in `adapters/scds-bridge`, which links Solace's
closed JMS client. The interface documents and test vectors are CC0. The licence texts are
[GPL-2.0-only](LICENSES/GPL-2.0-only.txt), the
[Classpath exception](LICENSES/Classpath-exception-2.0.txt) and [MIT](LICENSES/MIT.txt).

Versions published before 17 December 2026 were released under the Apache License 2.0 and stay
under it. A contribution is under the licence of the files it changes.

Copyright 2026 Avila Labs.
