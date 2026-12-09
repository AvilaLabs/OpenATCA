# oa-stdds

Parser for the FAA's STDDS (SWIM Terminal Data Distribution System) messages, as received
through SCDS and recorded by `oa-feed`. It is a shell-class crate, like its siblings `oa-fixm` and
`oa-tbfm`: every function depends only on the parsed document and the bytes it came from, with
no I/O and no clock (RULESET B1, B2).

## What it reads

| Module | Messages | Depth |
|---|---|---|
| `kind` | every STDDS message | Classified by root element and namespace. A message of no known kind is counted with its root name and namespace, never an error. |
| `tais` | TAIS `TATrackAndFlightPlan`: STARS terminal radar tracks with their flight plans | Parsed in full into `TaisRecord`, with every field in a fixed unit named in the field. This includes the track flags (ADS-B, coast, pseudo, frozen, new), which tell how independent of ADS-B each track is. |
| `smes` | SMES (ASDE-X) Cat11 `positionReport`: airport surface tracks | Parsed to the same level, including the runway the target is associated with. |
| `status` | the service-status messages | Service name and state. |
| — | Cat10 `mlatReport` and `adsbReport`, the FIXM-mediated forms, APDS, ISMC, RVR and TDES | Classified and counted only. |

The element names come from the FAA's public FIXM-mediated STDDS data overview, through its
mapping tables (docs/requirements/inputs.md OA-STD-001). The parser was first written without a real
message, then checked against the first recorded day. Every element of the TAIS track and flight
plan and of the SMES position report now parses, apart from runway text with damaged encoding,
which is refused.

## Units checked against ADS-B (row w2-66, 9 Dec 2026)

The TAIS units were compared with the same aircraft's ADS-B (adsb.lol history of the same UTC
day), matched by the Mode S address, on one recorded day in the ZJX area. The field names are those
of the FAA's public FIXM-mediated STDDS data overview v2 (section 2.3.4); that document gives no
units for the native fields, so the units below are measured, not read from the schema. The numbers
of the comparison come from FAA data and stay local; this page keeps the findings only.

| Field | Result |
|---|---|
| `lat`, `lon` | Decimal degrees, WGS-84. The two positions agree to tens of metres, which is the scatter of the radar measurement and the ADS-B interpolation. |
| `mrtTime` | ISO-8601 UTC. The positions agree at that time to a fraction of a second, so no hour, zone or epoch shift is present. |
| `recSTARSTimestamp` | Milliseconds since midnight UTC, always a little after `mrtTime` of the same record. |
| `acAddress` | The 24-bit Mode S address in hexadecimal; `000000` means none. |
| `reportedAltitude` | Feet, in steps of 100 ft (pressure altitude, not hundreds of feet). It differs from the ADS-B barometric altitude by up to about one step, larger at low altitude and near zero high up, so it is not a unit effect (likely cause below). |
| `vx`, `vy` | **Knots**, east and north. The speed from them equals the ADS-B ground speed and the bearing equals the ADS-B track; they are not metres per second. |
| `vVert` | Feet per minute (sign and size agree with the ADS-B vertical rate, which is itself noisy). |
| `vxRaw`, `vyRaw`, `vVertRaw` | Not read by this crate; a different native unit (a nearly fixed multiple of `vx`; not identified). |
| `track/adsb` | `true` tracks sit on the ADS-B position far more closely than `false` ones (small sample of the latter), which fits a track whose position comes from ADS-B and so is not an independent radar measurement. This is a finding to confirm in the grader design, not a unit. |

The crate read `vx` and `vy` as metres per second until this check. It now keeps them in
hundredths of a knot (`vx_kt_e2`, `vy_kt_e2`, OA-STD-003, OA-STD-048). The SMES fields of the old
name (`vx_cmps`, `vy_cmps`) were not checked and are unchanged. `vxRaw`, `vyRaw` and `vVertRaw` are
not read; their unit is unknown.

The altitude offset against ADS-B barometric altitude (largest at low altitude, none high up) is
probably the STARS altitude corrected to the local altimeter setting below the transition level,
against ADS-B at 29.92. This is the likely cause and has not been checked. The check is the
altimeter setting of that day at the nearest airports (MCO, JAX), which needs weather reports not yet
downloaded. Until then a comparison of altitudes must either use the same reference or be split
by altitude band above and below FL180.

## Interface rules (`docs/INTERFACES.md`)

- A field that is present but unreadable is a counted field error that names the field and the
  byte offset. The record is kept with that field absent, and nothing is defaulted.
- A message whose structure is unreadable is refused whole.
- The output has a stated capacity, and reaching it is an error, never a truncation.
- Unknown elements are counted, never fatal (`stats`).
- No floating point is used: every value is a scaled integer.

## Historical example behavior

The removed example printed per-kind counts, parse errors and per-field presence for a recorded
feed. It printed no position, identity, time or other message value. This command is not available
from the product workspace; sealed hold-out paths remain refused by `oa-sealed`.
