# Core library API

These pages describe the parts of OpenATCA that are candidates for a reusable library. No API here
is Stable or frozen. A tier below is a proposal; what Stable requires is in
[What Stable requires](#what-stable-requires).

The first release would hold L0 and selected L1 formats, limited to what the source implements
today. A capability that is not implemented is out of scope, not an Experimental feature.

## L0: foundations

| Module | Proposed tier | Page | Main gap |
|---|---|---|---|
| `oa-ieee`, `oa-math` | Preview | [math-ieee](foundations/math-ieee.md) | Per-function special-value contract; `oa_ieee::sqrt` of a negative gives a target-dependent NaN payload |
| `oa-geo` | Preview, per operation | [geo](foundations/geo.md) | No intersections; vectors and cross-target evidence incomplete |
| `oa-time-window` | Preview | [time-window](foundations/time-window.md) | Unix-millisecond half-open intervals only |
| `oa-sha256` | Preview, integrity only | [integrity](foundations/integrity.md) | A digest is not authentication; no FIPS 140 validation |
| `oa-deflate`, `oa-zip`, `oa-tar` | Preview, per codec | [containers](foundations/containers.md) | Writer, reader and extraction policies to be separated |
| `oa-xml`, `oa-json`, `oa-csv` | Preview, per grammar | [text](foundations/text.md) | Exact grammar, limits and partial-input behaviour to be stated |

## L1: formats

| Module | Proposed tier | Page | Main gap |
|---|---|---|---|
| `oa-asterix` | Preview: CAT021, CAT048, CAT062 | [asterix](formats/asterix.md), [bindings](formats/asterix-bindings.md) | No CAT034; the CAT021 edition must be explicit |
| `oa-arinc424` | Preview: FAA CIFP | [arinc424](formats/arinc424.md) | Unsupported sections skipped; no encoder |
| `oa-nasr` | Preview, per subscription | [nasr](formats/nasr.md) | Cycle and schema identity not carried with the data; no encoder |
| `oa-notam` | Preview: FAA FNS AIXM 5.1 | [aixm-notam](formats/aixm-notam.md) | No encoder or publisher |
| `oa-fixm` | Preview, decode only | [fixm-sfdps](formats/fixm-sfdps.md) | No encoder or publisher |
| `oa-grib2` | Preview: decoder subset | [grib2-winds](formats/grib2-winds.md), [bindings](formats/grib2-bindings.md) | Partial templates; `f32` cross-platform identity not shown |

## Later layers

| Area | Modules | Proposed tier | Page |
|---|---|---|---|
| Airspace model | `oa-airspace` | L2 Preview | [airspace](modules/airspace.md) |
| Tracking | `oa-track`, `oa-track-core` | L3 Experimental | [tracking](engines/tracking.md) |
| Safety nets | `oa-safety`, `oa-ca`, `oa-msaw` | L3 Experimental | [safety](engines/safety.md) |
| Flight state and replay | `oa-flight`, `oa-flight-sfdps`, `oa-replay`, `openatca-core` | L3 Experimental | [replay-flight](engines/replay-flight.md) |

C bindings and Python `ctypes` wrappers exist for selected L0 operations, ZIP reading among
them ([bindings](bindings.md)), and for the ASTERIX and GRIB2 decoders. Other L1 parsers have
none.

## What every public module must state

- **Edition and provenance:** the exact standard, profile and editions accepted, and what is not
  supported. The profile is never inferred from a file name.
- **Units and time:** the unit and frame of every value, and which time each timestamp is
  (event, applicability, receipt or message).
- **Limits and errors:** every bound, whether a decode is all-or-nothing or keeps a prefix, what
  is counted and skipped, and the position an error reports.
- **Determinism and panics:** only what is shown, with the evidence.
- **Dependencies:** the `oa-*` crates it uses. A public package must not depend on `oa-sealed`,
  scoring or simulation crates.
- **Vectors:** language-neutral test vectors for each profile, which every binding must pass.
- **For a source of measurements:** the [source contract](SOURCE_CONTRACT.md): bounds, named
  refusals counted per sensor, feed state, time of applicability and sensor identity.

## What Stable requires

A module is Stable only when it has all of the following:

- reference tests against the published standard;
- at least 24 hours of fuzzing with no finding open;
- Kani proofs where the module is byte-level or integer logic;
- reviewed mutation results;
- no panic on any input;
- documented limits and editions;
- identical output on x86-64 and aarch64;
- API documentation with a runnable example in Rust and Python;
- published test vectors.
