# oa-techops

Read-only assessment of Tech Ops evidence: processor inventory, performance windows, adaptation
identity, clocks, alarms and certification data. Core crate (RULESET B1): `no_std`, no `unsafe`,
no I/O, no clock reads, no allocation. Used by `oa-adapt`, `oa-certification` and `oa-audit-log`.

Every input is a claim made by the system that reported it. The crate compares claims with
independently supplied expectations. It authenticates nothing. The best result a comparison can
give is `ClaimsMatchUnverified`, never a pass.

## Functions

| Function | What it compares |
|---|---|
| `assess_inventory` | Processor reports against the expected inventory and the declared sequence intervals |
| `assess_metric_window` | A performance window against its contract and declared sequence interval |
| `compare_adaptation_identity` | Issued manifest and adaptation digests against the observed, loaded and on-disk ones. `None` means unavailable, never a match |
| `assess_daily_clock` | Processor clocks against GPS-derived reference samples for one UTC day |
| `utc_to_gps`, `gps_to_utc` | UTC and GPS time, using the IERS leap-second history |
| `parse_ubx_nav_timegps` | One u-blox `UBX-NAV-TIMEGPS` frame into a GPS reference |
| `view_monitor`, `record_alarm_transition`, `ack_alarm`, `configure_thresholds`, `validate_latency_claim`, `inventory_resource_inputs` | The status and alarm view and its control operations |

## Rules

- **Losses count.** Missing, stale, future, duplicate, out-of-order, mismatched and lossy rows are
  counted and keep the result incomplete. Sequence coverage uses declared intervals, never the
  first and last rows seen, so a missing head or tail stays in the denominator.
- **Clock domains.** Times are non-negative nanoseconds in a named monotonic domain. Domains are
  never converted or compared with each other.
- **Epochs.** A previous epoch is compared only with the current one. Without a loss-detecting
  event history, a change from A to B and back to A cannot be detected.

## Bounds

| Bound | Value |
|---|---|
| Expected processors | 128 |
| Inventory reports | 65,536 |
| Sequence slots per processor or window | 4,096 (over 68 minutes at one report per second) |
| Daily clock rows | 128 expected, 512 samples |

Input over a bound is refused before any work. At full inventory, identity matching is at most
8,388,608 comparisons.

## Clock reference

`parse_ubx_nav_timegps` accepts one complete 24-byte frame: `UBX-NAV-TIMEGPS`, class `0x01`, ID
`0x20`, as defined in the u-blox M10 SPG 5.10 Interface Description, UBX-21035062 R03, section
3.15.21. It checks the framing, the checksum, the field ranges and the receiver's leap-second
value against the IERS history. The receiver's `tAcc` is kept as `accuracy_ns`. It is the
receiver's estimate, not a bound.

It does not read a device, assemble a byte stream, or identify or authenticate the receiver. The
checksum detects corruption, not forgery. The tests use synthetic frames; no real receiver has
been tested. A `Complete` clock row means the supplied samples agree within the limit; the
samples themselves remain unverified.

**Conversion horizon.** The leap-second table ends at 2027-01-01T00:00:00Z, the last date IERS
Bulletin C 72 confirms. Every UTC and GPS conversion after it is refused (`UnknownUtcRange`) until
the table is extended from the next Bulletin C.
