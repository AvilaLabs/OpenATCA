# Exit plan

This document says how a facility stops using OpenATCA, or stops depending on its current
maintainers, without losing data, function or time. It answers the FAA's no-lock-in requirement
(SCOPE.md, Requirements context; SEC R-27). Lock-in usually comes from four places: closed source, closed formats, a
single supplier for builds, and records that only the supplier can read. This plan takes each in
turn.

## 1. Source

All OpenATCA source is public under the Apache License 2.0. Anyone may copy, modify, build and
operate it, including a competitor or the FAA itself, with no licence fee and no permission
needed. The licence cannot be withdrawn from a copy already received.

The product depends on no third-party crates (E5). The Software Bill of Materials generated in CI
lists every crate, and all of them are in this repository. Leaving OpenATCA's maintainers does
not mean finding substitutes for anyone else's libraries.

## 2. Formats

Every input OpenATCA reads is a published standard or a published FAA or industry format. These
include ASTERIX, ARINC 424, NASR, FIXM, AIXM, IWXXM, GRIB2 and the NAM ICD. Each one is
documented under `docs/core-api/formats/` or in the README of the crate that decodes it.

Every output and every record OpenATCA writes is in a format whose specification is in this
repository:
- the replay and recording formats;
- the adaptation manifest and its checksums (G2);
- the configuration;
- the frame and trace formats.

A facility's data is readable without OpenATCA's code. A third party can write a reader from the
specification alone.

## 3. Moving out: the portability drill

There is no current-release J2 export, import, or cold-replay route. The historical aggregate
record reports a 23-frame digest match ([pinned historical aggregate source](https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/source/64c44e7/manifest.json#L1201)) and identifies run source commit
[`4793f3d615aef89f2d7d67e324c2fd83b2719afa`](https://github.com/AvilaLabs/OpenATCA/commit/4793f3d615aef89f2d7d67e324c2fd83b2719afa); it is a historical report, not current product evidence. The separate [Evidence package manifest](https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/packages/runs/format-j2/manifest.json) pins source retrieval at `64c44e714bc47bdeb956e671d7e15aa4f06edfde`, includes no run output, and records run-input hashes as unknown. Its [source index entry for the old recipe](https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/source/64c44e7/manifest.json#L406) is provenance for that source, not the run identity.

The open-format specifications remain documentation of serialized formats. A product route, complete run bindings, and a separately reviewed portability procedure are required before an operator can perform a current-release drill.

## 4. Builds

Builds need nothing but the repository and the Rust toolchain version pinned in
`rust-toolchain.toml`. The CI provenance record (E5) names the exact compiler, its component
digests and the build host. Reproducible-build hashes let anyone confirm that a binary was built
from the source it claims.

A facility that wants independence from public package hosts keeps its own copy of three things:
- the repository;
- the pinned toolchain archive;
- the provenance record for each release it operates.

## 5. Escrow

Because the source is public, source code escrow in the usual sense is not needed. These still
need to be held by someone the facility trusts:

| Item | Who holds it | Why |
|---|---|---|
| The facility's adaptation, recordings and configuration | The facility | They are the facility's data, in open formats |
| A copy of the repository and toolchain archive for each operated release | The facility, or an escrow agent it chooses | Protects against the public repository disappearing |
| Release signing keys | The facility, under its own custody (E4) | Signing authority must never rest with the supplier |
| The validation evidence behind each release | The facility, or an escrow agent | Lets a successor re-establish the safety case |

Choosing and contracting an escrow agent is the facility's decision. That arrangement is outside
this repository.

## 6. Leaving, step by step

1. A current-release product route is needed to export each operated setup and verify its digests;
   this release does not provide it.
2. Once that route exists, hand the export, the repository at the operated release, the toolchain
   archive and the provenance record to the successor.
3. A current-release import and cold-replay route must verify identical digests before hand-over;
   the historical receipt does not verify a current release.
4. If the successor replaces OpenATCA with a different system, the facility migrates through
   `docs/migration/TRANSITION_PROCEDURE.md`, with OpenATCA as the system kept hot behind the new
   one.

## 7. What this plan does not cover

It does not provide an escrow agent, a successor maintainer, or a contract. Those belong to the
facility and its acquisition authority.
