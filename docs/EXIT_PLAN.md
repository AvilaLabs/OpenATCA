# Exit plan

This document explains how a facility can stop using OpenATCA, or stop depending on its current
maintainers, without losing data, function or time. It answers the no-lock-in requirement in
[SCOPE.md](../SCOPE.md). Lock-in usually comes from four places:
- closed source;
- closed formats;
- a single supplier for builds;
- records that only the supplier can read.

## 1. Source

All OpenATCA source is public. The engine is under the GNU General Public License version 2 only,
the display interface carries the Classpath exception so closed displays may link it, and the
reference display is under the MIT licence (README, License). Anyone may copy, modify, build and
operate it, a competitor or the FAA included, with no licence fee and no permission needed.
Whoever ships a changed engine ships its source with it. The licence cannot be withdrawn from a
copy already received.

The product depends on no third-party crates. `Cargo.lock` has no registry source, and CI checks
this. The software bill of materials generated in CI lists every crate, and all of them are in
this repository.

## 2. Formats

Every input OpenATCA reads is a published standard or a published FAA or industry format, among
them ASTERIX, ARINC 424, NASR, FIXM, AIXM, IWXXM, GRIB2 and the NAM ICD. Each is documented under
`docs/core-api/formats/` or in the README of the crate that decodes it.

Every record OpenATCA writes has its specification in this repository:
- the recording and replay formats ([FEED_FRAMES.md](FEED_FRAMES.md),
  [ADSB_PAYLOAD.md](ADSB_PAYLOAD.md));
- the adaptation snapshot and its manifest;
- the configuration.

The aim is that a third party can write a reader from the specification alone. Today the
formats are described in docs/M0_DESIGN.md and the source; no standalone specification exists.

## 3. Builds

A build needs only the repository and the Rust toolchain pinned in `rust-toolchain.toml`. The CI
provenance record names the compiler and its components with their digests, and the build host.
Whether two builds are bit-identical has not yet been tested.

A facility that wants independence from public package hosts keeps its own copy of:
- the repository;
- the pinned toolchain archive;
- the provenance record for each release it operates.

## 4. Escrow

The source is public, so source code escrow in the usual sense is not needed. These items still
need a holder the facility trusts:

| Item | Holder | Why |
|---|---|---|
| The facility's adaptation, recordings and configuration | The facility | They are its data, in open formats |
| The repository and toolchain archive of each operated release | The facility, or an escrow agent it chooses | Protects against the public repository disappearing |
| Release signing keys | The facility | Signing authority must not rest with the supplier |
| The validation evidence behind each release | The facility, or an escrow agent | Lets a successor re-establish the safety case |

## 5. Leaving

No export, import or cold-replay route exists yet. When it exists, leaving will take these steps:

1. Export each operated setup and verify its digests.
2. Give the successor the export, the repository at the operated release, the toolchain archive
   and the provenance record.
3. The successor imports the export and replays it cold, and must reproduce the same digests
   before hand-over.
4. If the successor replaces OpenATCA with a different system, the facility migrates under
   [the transition procedure](migration/TRANSITION_PROCEDURE.md), with OpenATCA kept hot behind
   the new system.

## 6. Not covered

This plan does not provide an escrow agent, a successor maintainer or a contract. Those belong to
the facility and its acquisition authority.
