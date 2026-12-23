# Memory guard

Two of the worst legacy ERAM outages were memory overloads in mid-shift. OpenATCA sizes every
table at start, but Linux commits a physical page only when it is first written, and it may swap.
The rule here: a memory shortfall must show at start, before traffic is accepted.

## Prefault at start

`tools/oa-regional-session/src/memory_guard.rs` writes the spare capacity of every reserved table
once per page, after the runtime is built and before the first input. It writes zeroed
`MaybeUninit` slots only, so lengths and contents never change and no `unsafe` is involved.

- Tables are listed through the `ReservedTables` trait. It is implemented for `RegionalRuntime`
  (`runtime.rs`), which visits `Surveillance` (`surveillance.rs`), the flight table
  (`flight.rs`), the filed-plan table (`nam_flight.rs`), the route store and the runtime's own
  `views`, `observed` and `known_flights`. The core crates cannot offer callbacks or read an
  allocator capacity (RULESET B5, B8), so they lend their tables plainly: `oa_ca::ca_tables_mut`
  (14 conflict-alert tables) and `oa_track::tracker_log_tables_mut` (the 6 columns of the
  ended-track log); the shell does the prefault. The scale tool's memory report can read the same
  list.
- Source-scan tests fail if a `with_capacity` or `table(..)` table is added to a constructor and
  not to its visitor.
- The switch is `RegionalRunProfile::prefault_at_start`. It is false in the default, recorded and
  scale profiles, and true in `OPERATOR_REGIONAL_RUN_PROFILE`, which the operated console uses.

Not covered, because they are not preallocated `Vec`s with spare capacity: the per-track columns
of the tracker and the flight slots are built filled (`vec![x; n]`; a zero fill is committed lazily
by the kernel, an existing element cannot be rewritten without changing code that must stay
byte-identical); the scope replay and display lists; the declutter grid; and the final-monitor
tables, which are sized from the adaptation at configure time.

## Start-time line

The session prints one line to stderr before any input:

    memory: reserved=<bytes> prefaulted=<bytes> ceiling=<bytes|unknown> [headroom=<bytes>]

`ceiling` is the cgroup `memory.max` of the process. A negative headroom means the reservation
exceeds the ceiling.

## Operator note: ceiling and no swap

The OS ceiling is the measured peak resident size of the profile being run, plus a stated margin
(25 percent is the working figure). Set it on the service as `MemoryMax=`, put `MemoryHigh=`
a little below it, and set `MemorySwapMax=0` so the session's pages stay in RAM, as `mlockall`
would keep them, without `unsafe`. Measure the profile you will run with the "memory measure"
workflow (`render` input for the drawn scope). Example, for the 10,000-aircraft scale load only:
run 46807538871 measured 115,372 KiB with the scope drawn. It says nothing about the operated
console, which runs the small default capacities.

No service unit is shipped: the install path, arguments and limits belong to release packaging.

With prefault on, the session refuses to start if the prefault cannot complete inside the
ceiling: the cgroup kills it at start. That is a visible start failure, which is intended; read
it as "not enough memory for this profile". Do not raise swap to get past it.

Prefault is off in every profile except the operated console's, and must stay off for a
structure whose reservation is far above its proven peak until the reservations are sized.

## What is resident at 10,000 aircraft

The peak of the synthetic 10,000-aircraft load (`regional-scale-load --variant conus --aircraft 10000 --seconds 600`, limit
56,000 KiB in `after-land.yml`) is about 53,000 KiB. Its largest tables, from the report of `--memory` at the peak frame
(row w2-10, 22 Dec 2026). Reserved room that is never written is not resident.

| Table | Reserved, bytes | Resident, bytes |
| --- | ---: | ---: |
| Tracker measurement ring (12 of 72 bytes a track) | 10,616,832 | 8,642,560 |
| Tracker filter state, ring anchor (504 bytes a track) | 6,193,152 | 5,042,176 |
| Tracker filter state, current (504 bytes a track) | 6,193,152 | 5,042,176 |
| Conflict alert per-track tables | 2,654,208 | 2,207,744 |
| Tracker per-track columns | 1,351,680 | 1,327,104 |
| Presentation frame tracks | 3,244,032 | 1,323,008 |
| Tracker output rows | 2,068,480 | 1,142,784 |
| Flight evidence rows | 1,040,000 | 1,040,384 |
| Encoded presentation frame | 9,320,770 | 577,536 |

The program's code and constant data hold about 6,500 KiB more and the C libraries about 2,200 KiB. These file-backed pages
are what differs from one run of a commit to the next (about 250 KiB); the anonymous memory is the same.
