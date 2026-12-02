# Memory guard

Two of the worst legacy ERAM outages were memory overloads in mid-shift. OpenATCA sizes every
table at start, but Linux commits a physical page only when it is first written, and it may swap.
The rule here: a memory shortfall must show at start, before traffic is accepted.

## Prefault at start

`tools/oa-regional-session/src/memory_guard.rs` writes the spare capacity of every preallocated
table once per page, after the runtime is built and before the first input. It writes zeroed
`MaybeUninit` slots only, so lengths and contents never change and no `unsafe` is involved.
Tables are listed through the `ReservedTables` trait, which the scale tool's memory report can
share. The switch is `MemoryGuardProfile::prefault_at_start`, default **false**.

TODO: turn `prefault_at_start` on when the capacity-shrink train lands (the reserved tables total
about 1.6 GiB today, 1,152 MiB of it candidate pairs). Move the field into `RegionalRunProfile`,
implement `ReservedTables` for the runtime (CaState, tracker columns, alert logs, flight table,
whose fields are private to their owners), and call `prefault_all` then log `start_line`.

## Start-time line

`start_line` gives one line: `memory: reserved=<bytes> prefaulted=<bytes> ceiling=<bytes|unknown>
headroom=<bytes>`. A negative headroom means the reservation exceeds the ceiling.

## Operator note: ceiling and no swap

`docs/deploy/oa-regional-session.service` sets `MemoryMax`, `MemoryHigh` and `MemorySwapMax=0`.
Set `MemoryMax` to the measured peak plus 25 percent and `MemoryHigh` a little below it. With
prefault on, the session refuses to start if the prefault cannot complete inside the ceiling: the
cgroup kills it at start. That is a visible start failure, which is intended; a technician should
read it as "not enough memory for this profile", never retry with a larger swap.
