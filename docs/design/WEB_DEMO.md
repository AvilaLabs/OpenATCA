# Controller web demo

Row w6-11. Requirements OA-DEMO-004 to OA-DEMO-017, now in `docs/requirements/`
(each has its test, so that `oa-trace` stays green).

Status: Phase A, a design and a feasibility measurement. No product code is written. It is an engineering
design for a prototype and makes no ERAM or STARS claim (`docs/DEMO_FIDELITY.md`).

## What it is

A controller opens a page, runs one sector over recorded real traffic in the browser, types the everyday
commands, sees simulated pilots answer, and sees the safety nets fire live. There are three scripted scenarios
and free play. Everything runs in the visitor's browser from static files: Rust compiled to
`wasm32-unknown-unknown`, no server, no account, no network after the page loads.

## (a) Architecture

Decision taken by measurement, below in (b): the session is built on `oa-demo-engine`, not on the operated
console crate `oa-regional-session`. The engine already composes the product's tracker (`oa-track-core`), flight
table (`oa-flight`), conflict alert (`oa-ca`), safety net state (`oa-safety`), workstation entries
(`oa-workstation`) and scope renderer (`oa-display`: display list rasterised to a BGRX frame). It compiles to
wasm32 today and has a wasm shell (`tools/oa-demo-wasm`) with a CI parity check against the native build.
`oa-regional-session` cannot reach wasm32 without a structural split (table in (b)).

```
 recorded cut (deflate, public) ──► host JS ──► wasm  oa-web-demo (shell, cdylib, scalar ABI)
 typed input events (key, pointer)               │
 virtual clock ticks (1 s)                       ├─ oa-demo-engine   tracker, flights, CA, nets, workstation, raster
                                                 ├─ oa-pilot-sim     new, core: the pilot model of (e)
                                                 └─ oa-web-script    new, core: scenario scripts and checks
 canvas  ◄── BGRX frame packet (1280x720) ◄──────┘
```

Crates. New: `oa-pilot-sim` (core, pure, no allocation after init) and `tools/oa-web-demo` (shell: ABI and
asset loading, replacing `oa-demo-wasm` for this demo). Changed: `oa-demo-engine` and `oa-demo-scenario` are
generalised from the synthetic ORD push to a recorded-report source: row type with variable cadence (the
recording has one report per 3 to 7 s per aircraft, the engine requires exactly 5 s), a track capacity of 128
(it is 60, with a `u64` exit mask), a map that is not CIFP geometry, and the alert volume of (c). The ORD path
keeps its constructor and its golden digests; the existing `check_demo_wasm_parity.py` run is the proof that it
did not change. The recorded cut is converted at build time by a native tool from the pinned OAF1 hour, so the
browser carries no OAF, ADS-B or zstd decoder.

Wasm boundary. Scalar-only ABI as in `oa-demo-wasm` (`f2_*` style): the host passes asset bytes once into
linear memory, then calls `tick(virtual_ms)`, `key(hid, mods, down)`, `pointer(x, y, buttons, kind)`,
`scenario(n)`, `frame() -> (offset, len)`, `log() -> (offset, len)`. JavaScript sends no aircraft truth.

Render loop. The simulation clock is the recording's own time, advanced by `requestAnimationFrame` deltas
quantised to whole 1 s ticks (speed 1x, 2x, 4x, pause). Each tick: apply due recorded reports, step the
pilot-simulated aircraft, run the tracker and conflict alert, and on a change redraw. The frame is drawn only
when something changed, at most 30 per second. The BGRX frame is swizzled to RGBA by one exported wasm
function (about 0.9 M pixels) and put into the canvas with `putImageData`.

Input. Keyboard HID usages and pointer events as the engine already takes them (`handle_key`,
`handle_pointer`; `OA-DEMO-002` keeps every i32 coordinate safe). The entry line is the 96-byte workstation
entry of `oa-workstation`.

Determinism. Session time never reads a wall clock: a command takes effect at the next recorded or tick cutoff,
as in the operated console. Every input is appended to a typed log of `(virtual_ms, kind, bytes)`. The page can
download the log, and a log replays to the same frame digests, natively (`oa-demo-runner` style) and in Node's
wasm (`replay_trace.mjs` style). Pilot arithmetic uses `oa-math` and `oa-ieee` only (RULESET B8).

## (b) Wasm feasibility

Method: `cargo check --offline --target wasm32-unknown-unknown -p CRATE`, one crate at a time, toolchain 1.89.0,
on `origin/main` of 7 Dec 2026 (library targets where a binary of the same package cannot build). The second
column is the unchanged tree. The third is a scratch copy outside the repository with the seam of the last column
applied, to show what stands behind each blocker. The seam is not applied in this branch.

| Crate | As is | Exact blocker | With seam |
|---|---|---|---|
| oa-sha256, oa-ieee, oa-math, oa-geo, oa-track-core, oa-flight, oa-ca, oa-safety, oa-workstation, oa-airspace, oa-arinc424, oa-deflate, oa-demo-scenario | pass | none | pass |
| oa-display | pass (`--lib`) | the `oa-scope` binary needs `oa_display::cli`, which is not built on wasm32 | pass |
| oa-demo-engine | pass (`--lib`) | its native `oa-demo-runner` binary uses `oa-sealed`, a native-only dependency by design | pass |
| oa-demo-wasm | build script refuses | needs `OA_DEMO_SCENARIO_ASSET`, `_SHA256` and `OA_F2_SOURCE_COMMIT`; CI builds it with them | not tried |
| oa-time-window | fail | `compile_error!("... 64-bit targets only")` | pass |
| oa-sealed | fail | `std::os::unix::ffi::OsStrExt` (path sort), `MetadataExt` and `AsRawFd` (`verify_open_metadata`) | pass |
| oa-adsb, oa-feed, oa-track, oa-awc, oa-dof, oa-tiff, oa-mva, oa-regional-input | fail | through `oa-time-window` and `oa-sealed`; then `size_of` assertions (`oa-feed` `Frame` is 88 bytes on 64-bit) | pass |
| oa-hold, oa-msaw, oa-sector-plan, oa-route-conform, oa-terminal-aids, oa-nam, oa-techops, oa-audit-core, oa-quarantine | fail | the 64-bit `compile_error!` in each | pass |
| oa-runway | fail | the guard, then `size_of::<PredictedTracks>() == 128` and four more layout assertions | pass |
| oa-scope-replay | fail | `shell/cli.rs` and `shell/publication.rs` use `std::os::unix::fs::MetadataExt` (`nlink`, `dev`, `ino`) | fail (publication.rs) |
| oa-regional-session | fail | `oa-techops`, `oa-audit-core`, then `oa-adapt` (unix `MetadataExt`), `oa-display-present` (DRM and evdev, `std::os::fd`), `oa-scope-replay`; its own modules call `oa-sealed` in about 30 files and `Instant::now()` (a runtime panic on wasm32-unknown-unknown) | fail |

The seam used for the scratch run, and what it would cost in the tree: the 64-bit guards become the audited
wasm32 form that `oa-demo-engine` already uses (RULESET B10 lists wasm32 exceptions in the checker; 43
`compile_error!` lines in 29 files); 227 single-line `size_of`/`align_of` assertions get
`#[cfg(target_pointer_width = "64")]`; `oa-sealed` swaps `as_bytes()` for `as_encoded_bytes()` (identical bytes
on unix) and puts its inode checks behind `#[cfg(unix)]`; `oa-scope-replay` puts `cli` behind `#[cfg(unix)]`.
Native output is unchanged by all of these, but each crate then wants its own width audit, so this is a
programme, not a patch.

What this means. The demo needs none of the failing rows: the first row, `oa-display`, `oa-demo-engine` and the
pilot crate are enough, and they compile now. The operated console's value to the demo is its entry grammar
(`parse_action`, `Action`, `Intent`, about 110 lines in `operator.rs`, pure) and its input-log idea. The seam
for the grammar is to move `parse_action` and its helpers into `oa-workstation` (core, wasm-clean) and
re-export them from `operator.rs`, so the console and the web demo parse the same text. The seam for time is not
needed in the engine (it takes virtual time as a value); `oa-regional-session` is the only crate that reads
`Instant`. Compiling the whole `oa-regional-session` to wasm is not recommended for this row: it needs the full
programme above plus a split of `operator.rs`, `runtime.rs` and `surveillance.rs` (about 34,000 lines) from their
guarded file access.

## (c) Sector and traffic cut

Data. `validation/real-hour/PIN`: adsb.lol, 17 Nov 2026, 21:00:00Z to 22:00:00Z, 4,505,161 reports, 360,614,480
bytes (asset SHA-256 `d67c6678...7d77`, fetched and re-hashed for this design). Aircraft reports arrive every
2.6 to 7.4 s in the lines checked (6.7 s median over 200 aircraft). The licence line "contains airplane data from
adsb.lol licensed under odbl 1.0" is on the page and in the asset header.

Choice. About 1,000 circle centres on a 1 degree grid over the conterminous US were scanned for circles of 60 and
80 NM, counting aircraft present per 10 s epoch and the pairs that a 120 s straight-line prediction puts inside 5 NM
and 1000 ft. The centre with most predicted-conflict pairs above 10,000 ft was the Colorado Front Range (20 pairs,
mean 38 aircraft per epoch), then Los Angeles (19) and Phoenix (15); the pair count is a screen, not the product's alert. The north-east corridor has more raw reports but ranked well below on such pairs. Sector of the demo: a cylinder of radius 80 NM centred 39.40 N, 104.90 W, from 9,000 ft to
FL450, called "OpenATCA evaluation sector 1". It is evaluation geometry, drawn by us, not an FAA sector.

Cut rule, stated on screen: airborne reports with a barometric altitude of at least 9,000 ft inside the circle,
and only aircraft whose most common callsign matches `^[A-Z]{3,6}[0-9]{1,4}[A-Z]{0,2}$` (airline and military
callsigns). That removes N-number general aviation: with a 3,000 ft floor and no callsign rule the same circle holds 793 pairs
under 5 NM and 900 ft, almost all of them light aircraft at 5,000 to 8,000 ft, which would bury the nets.

| Floor | Rows | Aircraft | Compact | Deflate |
|---|---|---|---|---|
| 6,000 ft | 42,328 | 275 | 1.02 MB | 0.73 MB |
| 9,000 ft (chosen) | 26,765 | 257 | 0.64 MB | 0.47 MB |
| 10,000 ft | 20,854 | 244 | 0.50 MB | 0.37 MB |

Compact is 24 bytes a row (10 ms time offset u32, address u32, lat and lon E7, altitude in 25 ft, speed, track,
rate in 16 fpm). The whole hour fits, so the cut is the full 60 minutes of the chosen circle: 26,765 reports,
257 aircraft, mean 56 and peak 76 present at once (5 s interpolation, reports less than 90 s apart). Capacity
asked of the engine: 128 tracks.

Neighbour units are the console's numbers 1 and 2 (`parse_unit`), not facility identifiers; the scenarios name which side each is on.

Nets that run, and what they use. Conflict alert (`oa-ca`), 60 s look-ahead, one volume of 5 NM and 1000 ft
(the en-route minimum of JO 7110.65, public), shown as "DEMO SETTING". Until its first scan the status line says
`CA STARTING` in the normal colour; a net that has scanned and not reported says `CA UNAVAILABLE`. Each open pair is
named in the CA list at the top right (`CA <n>`, then `<callsign>/<callsign>`, with `OFF MAP` or `NO POSITION` when the
pair cannot be seen on the scope, those first). Both aircraft of an open pair carry the `CA` tag, in the alert
colour, on their data blocks; the tag moves with its block and changes no other block's place. Altitude conformance (`oa-track-core`) against
altitudes the controller or script assigns. The terrain warning (`oa-msaw`, unchanged) runs on every scan from a baked terrain asset (OA-DEMO-018, see (j)): `LA` on the block of an aircraft it holds. Off, and drawn as OFF with the reason: the final monitor (the finals of KDEN are below the
floor of the traffic, see (j)), route conformance (no public flight plans) and the area nets (no airspace data). Sign-in and relief of the four
positions run (OA-DEMO-013). Never shown as running when not run (OA-DEMO-014). No CIFP, MVA or NASR file is read by the traffic cut. The sector and the flight plans (section (i)) are a second asset made from NASR.

Base map. Version 1 draws the Colorado state line only. Its boundary is defined by law as the parallels 37 N and 41 N and the
meridians 102 deg 03 min W and 109 deg 03 min W, so five corners draw it; nothing on the display comes from memory, and no outside
map file was fetched. Airport points wait for a public-domain source (not yet chosen); Natural Earth state lines are a later step. Fixes and airways are drawn from NASR since section (i).

## (d) Command list, first version

Decision of 7 Dec 2026: no ERAM-looking codes. The demo accepts the words the product console already accepts
(`parse_action` in `tools/oa-regional-session/src/operator.rs`), and the QZ/QQ/HO prototype forms of
`oa-workstation` do not appear in the demo. Step (a) of Phase B moves the pure part of the grammar into
`oa-workstation` with behaviour identical and the console's tests passing. Correction to (b) above: the move is not
110 lines. `Action` also carries the conflict-alert control, hold, sector and sign-in entries, whose parsers live in
shell modules, so the move takes the pure subset (`NEXT`, `SELECT`, `ACTOR`, the intents, `PREVIEW`, `UNDO`,
`ENTER`, the controller tools, `CA_SUPPRESS`, `CA_RESTORE`) and leaves the rest in the console. Responses are
`ACCEPTED` and `REFUSED: ...`, the banner `OPENATCA R-SIDE PROTOTYPE - NOT ERAM` and the line `OPENATCA ENTRY
APPLIED|UNCHANGED|REFUSED` (OA-DSP-143, in the landing queue as train/r-side-req).

| Entry | Does | Row |
|---|---|---|
| `SELECT address` | select a flight | ERAM-CMD-02 (selection) |
| `ASSIGNED feet`, `UNASSIGNED` | assigned altitude; also the clearance to the pilot | ERAM-CMD-17 |
| `INTERIM feet`, `CLEAR_INTERIM` | interim altitude (data entry, not a clearance) | ERAM-CMD-04, 16 |
| `HO_OFFER unit`, `HO_ACCEPT unit`, `HO_TAKE unit`, `HO_CANCEL unit` | handoff with unit 1 or 2 (the console's units are numbers) | ERAM-CMD-03, 02 |
| `PO_REQUEST unit`, `PO_APPROVE unit`, `PO_REFUSE unit`, `PO_CANCEL unit` | point-out with unit 1 or 2 (neighbours answer by script) | ERAM-CMD-19 |
| `RBL a b`, `HALO address nm`, `SEP a b`, `TRAIL n`, `LOOK unit`, `CLEAR kind` | controller tools | HALO ERAM-CMD-13, others OpenATCA only |
| `PREVIEW entry`, `UNDO`, `ENTER`, `ACTOR unit`, `CA_SUPPRESS address`, `CA_RESTORE id` | console mechanics and alert suppression | OpenATCA only |
| `HEADING degrees`, `SPEED knots`, `RESUME` | new for the demo (added to the same grammar): heading, speed, fly present heading | none, OpenATCA only |

Range and pan use the engine's keys (`-`, `=`, arrows, home). Wheel and trackpad scroll never move the scope.
Not in version 1: ERAM-CMD-08, 11, 12, 15, 20 to 30. The scenarios in (f) use these words.

## (e) Pilot model

An aircraft receives a pilot clearance (`ASSIGNED`, `HEADING`, `SPEED`; `INTERIM` and the handoff entries are data only) and leaves the
recording at that tick, keeping its last position, groundspeed, track and altitude. From then on a fixed 1 s
step flies it with stated numbers.

| Quantity | Model |
|---|---|
| Position | WGS-84 geodesic advance (`oa-geo`) at groundspeed and track; no wind, no IAS or Mach conversion |
| Turn | bank-limited: rate = g tan(25 degrees) / speed, capped 3 degrees per second; shortest way, `HDG` with L or R suffix later |
| Climb | 2,000 fpm below FL240, 1,500 fpm above FL240 |
| Descent | 1,500 fpm; 1,000 fpm for the last 1,000 ft; level-off with a capture of 100 ft |
| Speed change | 1 kt per second, floor 160 kt, ceiling 340 kt (737-800 VMO as in `DEMO_SCENARIOS.md`), 250 kt below 10,000 ft |
| Response delay | 5 s after the entry, fixed |
| Readback | text in the response area, for example `DAL530 DESCENDING 11000` and on capture `DAL530 LEVEL 11000` |

Built in `oa-pilot-sim` (OA-DEMO-008) with these readings of the table. The capture is a placement: within 100 ft of the
assigned altitude the aircraft is put on it and levels, so the last step is at most 100 ft. Until its first clearance
takes effect (5 s at most) the aircraft keeps its recorded vertical rate, then flies level; a heading or speed entry
therefore ends a recorded descent. A speed outside 160 to 340 kt (250 below 10,000 ft) is flown at the limit and read
back with `MINIMUM` or `MAXIMUM`. An altitude outside the sector (9,000 ft to 45,000 ft), a fifth waiting clearance and an
entry with no aircraft selected are refused and leave the aircraft on its recording. The engine uppercases a typed entry
before reading it. `ASSIGNED` is a clearance to the pilot only; it does not yet write the flight table, so altitude
conformance has nothing to compare (step (e)). The console font has no underscore, so entries such as `HO_OFFER` draw a
box for it until a glyph is added.

The numbers sit in one table in `oa-pilot-sim`, each with its source or "demo assumption", and appear in
the demo's about panel. The model is not a type-specific performance model and is shown as such. A pilot never
refuses and never busts a level, so altitude conformance fires only on recorded aircraft that deviate from a
scripted assignment (open point: see Decisions).

## (f) Scripted scenarios (times are minutes:seconds after 21:00:00Z, 17 Nov 2026)

The times and numbers come from the recording at 5 s interpolation and a straight-line screen of the pair
geometry. They are the starting point for Phase B, where the product's own `oa-ca` decides the alert times.

1. Conflict alert you can resolve. DAL530 (A43B91), westbound at 265 degrees, 259 kt, descending from 12,291 ft at
   18:20 through 11,238 at 19:30. UAL1305 (A5DCDE), southbound at 181 degrees, 235 kt, level at 9,075 to 9,100 ft.
   Horizontal distance falls from 12 NM to 5.1 NM at 20:00 and 4.0 NM at 20:20 with 993 ft vertical, and the pair
   stays under 5 NM and 1000 ft until past 21:40 (7 ft apart at 21:30). The alert is expected from about 19:00.
   Resolution: `SELECT` DAL530 then `ASSIGNED 11000` once the alert shows, around 19:30, which stops the descent at 11,000, 1,900 ft above.
   Pass condition: the alert ends within the 5 s hysteresis plus the response delay and does not return.
2. Handoff. UAL499 enters the circle at 11:55 on bearing 262 degrees at FL350 and leaves at 31:50 on bearing 87
   degrees at FL350, 20 minutes inside. At 11:35 the script offers the handoff from unit 1; the controller selects UAL499 and types
   `HO_ACCEPT 1`. At about 30:30 the controller types `HO_OFFER 2` and unit 2 accepts 10 s later by script; the data
   block ownership and the response lines are the check.
3. Level-off. UAL2050 enters at 15:00 at FL220 on bearing 50 degrees, passes 10,421 ft descending at 1,245 fpm at
   26:00 and is level at 10,125 ft at 27:00 in the recording. The controller selects UAL2050 and enters `ASSIGNED 10000` at about 24:30;
   the pilot model descends at 1,500 fpm, slows to 1,000 fpm for the last 1,000 ft, levels at 10,000 ft and reads
   back. A second recorded aircraft, UAL1604, is level near 10,000 ft and 3.2 NM from UAL2050 at 29:15 with 121 ft
   between them, which should raise a second alert for free play.

Each scenario starts 3 minutes before its first event so the tracks are confirmed, and ends 2 minutes after.

Measured in step (e) on the committed cut, with the product's own `oa-ca` (OA-DEMO-009). The estimates above are replaced by these times, in seconds after 21:00:00Z.

1. Conflict alert. DAL530 and UAL1305 alert from 1,178 s (19:38, not 19:00). The reference controller enters `SELECT A43B91` at 1,181 s and `ASSIGNED 11000` at 1,184 s; the pilot acts at 1,189 s, DAL530 is level on 11,000 ft, and the alert has ended at 1,193 s, inside the 5 s delay and 5 s hysteresis of the entry (1,194 s), and does not return. Without the entry it stays open to 1,320 s. Window 998 s to 1,313 s.
2. Handoff. UAL499 is on the scope from 718 s and not 11:55 on the plan's straight line; WEST offers it at 750 s (12:30, the plan's 11:35 is before it is on the scope), the controller enters `SELECT A1272F` at 755 s and `HO_ACCEPT WEST` at 758 s, and `HO_OFFER EAST` at 1,830 s; EAST takes it at 1,840 s, 10 s later (a demo assumption: there is no real neighbour). Window 570 s to 1,960 s.
3. Level-off. UAL2050 and UAL1604 first alert at 1,546 s (a 60 s look-ahead sees UAL2050 coming down through UAL1604's level; the alert has ended by 1,560 s). The reference entries are at 1,552 s and 1,555 s, after the alert. The pilot acts at 1,560 s and UAL2050 is level on 10,000 ft at 1,584 s. Level with UAL1604, the pair alerts at 1,584 s and again from 1,618 s, the scenario's second alert, still open at the end. Window 1,366 s to 1,738 s.

Alert volume of the demo setting (5 NM, 1,000 ft, 60 s): 204 alert records in the hour, an alert open in 2,978 of the 3,600 s, at most 10 open at once; 25, 134 and 25 records start inside the three windows (21, 134 and 23 with the reference entries).

Look-ahead of the demo setting. The look-ahead is 60 s; the volume stays at 5 NM and 1,000 ft. No public ERAM or STARS reference value for the conflict alert look-ahead was found, so the value is measured, not taken from the FAA. It is chosen from the table that `crates/oa-demo-engine/tests/look_ahead.rs` prints (`cargo test -p oa-demo-engine --release --test look_ahead -- --ignored --nocapture`), which runs the recorded hour in free play and the three scenarios at 30 s to 180 s and judges the alerts against the recorded positions. At 60 s against 120 s, free play has 204 against 401 alerts in the hour, 76 against 233 alerts on pairs that never came within 5 NM and 1,000 ft, 51 against 117 alerts that open and close within 10 s, and the same 16 real conflicts missed (13 of them alerted 1 to 4 s late, which no look-ahead changes), with a median warning of 21 s and a minimum of 0 s at both. The look-ahead does not change what is missed or the warning on real conflicts above 45 s, only how many alerts are nuisance or flicker.

## (g) Budgets (enforced in CI)

| Budget | Limit | Basis |
|---|---|---|
| First download | 4 MB total transferred (wasm 2.5 MB gzip, data 0.5 MB, map 0.3 MB, page 0.05 MB) | data measured above; wasm size is an estimate until `oa-web-demo` exists |
| Wasm linear memory | 64 MB peak, hard cap 128 MB | frame and packet 2 x 3.7 MB; cut 1 MB; the native whole-US hour peaks at 51 MB with 4.5 M reports, ours is 1/170 of that load plus fixed tables |
| Tick (apply reports, tracker, alert, pilots) | 8 ms at p95 on a 2020 laptop | 76 aircraft, 128 track capacity |
| Frame (list build and raster 1280x720, swizzle, paint) | 16 ms at p95, 30 frames a second maximum | software raster of the existing display list |
| Input to frame | 100 ms from key or click to the redrawn entry line | |
| Reproducibility | wasm hash stable across the two CI hosts, as for `oa-demo-wasm` | `repro.yml` |

Measured by `tools/check_web_demo_budgets.py`, which serves the built site to headless Chrome and plays free play for
300 s and the three scenarios with the reference controller typing each entry key by key; the page posts the time of every
tick, frame (render in the module, then paint to the canvas) and input. A missed limit fails the build and is reported,
not loosened. Measured on a laptop that was also running other builds (load average 8 to 11), Chrome for Testing 151:

| Figure | Limit | Measured |
|---|---|---|
| Transferred, gzip | 4 MB | 0.71 MB (wasm 0.70 MB, page 4.8 kB) |
| Wasm linear memory, peak | 64 MB | 26.5 MB (4.9 MB at load) |
| Tick p95 | 8 ms | 0.8 to 0.9 ms |
| Frame p95 | 16 ms | 6.8 to 8.8 ms (three runs); p50 5.4 to 5.9 ms, of which render 4.6 to 5.0 ms and paint 0.8 to 0.9 ms |
| Input to frame, worst | 100 ms | 13 to 21 ms |

Where a frame's time goes, from the same code run natively in release mode (600 frames of free play): list build about
0.8 ms (label placement 0.6 ms of it), raster of the list 0.8 ms, and the copy of the engine's BGRX pixels to the page's RGBA about 1 ms
(3.7 MB a frame). The copy moves a whole pixel as one 32-bit word instead of four byte moves, which took the frame p50
from 6.0 to 5.4 to 5.9 ms and the p95 from 7.4 ms to the range above; the drawn picture and every frame digest are
unchanged. Compiling the module with `simd128` made no measurable difference and is not used. A run of 24.3 ms p95
reported when this step was first parked was not reproduced on this laptop with either build; the single worst frames
(14 to 26 ms) were not traced to a cause; they are rare and do not move the p95.

## (h) Out of scope

Voice, real pilots or multi-player, any FAA data beyond the NASR fixes, airways, airports, boundary and published routes of section (i) and the
KDEN thresholds measured in (j) (MVA, an FAA sector file, filed flight plans, terminal procedures), terrain warning, the final monitor and route conformance in version 1, wind and type performance, handoff to a
real neighbour, radar sources other than ADS-B, a claim of ERAM or STARS syntax or layout, saving sessions on a
server, accounts, mobile layout, accessibility beyond keyboard entry (revisit after 0.1.0), and compiling
`oa-regional-session` to wasm.

## (i) Our own sector and synthetic flight plans (OA-DEMO-012)

Decided 7 Dec 2026. FAA airspace data may be published where its licence allows, and NASR is a US government work. No FAA sector
boundary is public, so the sector is ours, drawn inside the real Denver Center (ZDV) boundary, and the screen and the docs say so.

Asset. `validation/demo-cut/denver-sector-1.oads` (OADS1, layout in `.github/scripts/demo_sector.py`, 17,926 bytes), pinned in
`validation/demo-cut/PIN`, built from the NASR cycle of 29 Oct 2026, the pinned hour and the traffic cut by one standard-library script that
reproduces the same bytes (`DATA.md`). It is embedded in the wasm module beside the cut, and the engine refuses other bytes or a sector made
for another cut. The download stays far under 4 MB: the module was 1.98 MB raw before this row and the asset adds 18 KB.

What is real, what is ours, what is synthetic.

| | |
|---|---|
| Real (FAA, public) | fixes, navaids, airports, J and Q airway geometry, the ZDV boundary, the PFR and CDR routes |
| Ours | the ring (twelve real waypoints, one per 30 degrees of bearing, joined by straight lines, checked inside ZDV), 9,000 ft to FL450, the neighbour names WEST and EAST, the choice of what is drawn |
| Synthetic | every flight plan, its filed altitude, and any origin or destination that was not seen |

Plans. One per aircraft of the cut (257). A published route is used when one end of the flight was seen (first or last report of the hour on or
within 2,000 ft of an airport, within 5 NM) and a PFR or CDR from or to that airport fits the recorded track inside the circle (at least 90 percent
of the reports within 7 NM of the route and 45 degrees of its direction, leaving out reports within 30 NM of a seen end, where controllers vector),
and every route that fits equally well names the same far airport. Otherwise the plan is direct from the recorded track. The route is
resolved from NASR (airways expanded between fixes; a SID or STAR name stands for its fix when that is a NASR fix). Where the Virtual Radar Server standing data (CC0, commit `dac8943`) gives the callsign's airports, the leg the track fits supplies the ends
(`ROUTE FROM VRS STANDING DATA`), and the fit above is tried with both ends known. A direct route is written with the NASR fixes along the
recorded track (`DCT BKF DCT EEONS`), never with a position. Result: 34 CDR plans, 2 PFR plans, 221 direct plans. The recorded hour has no origin or destination, which is why
most plans stay direct: an aircraft cruising through the circle has neither end inside the hour. The aircraft type is the `t` field of the adsb.lol archive for 237 aircraft (the standing data is the fallback and adds none) and blank for the other 20 (`docs/UNKNOWNS.md` UK-011).

Scope. The map keeps the top 182 rows for the status lines and the readout and stops above the console band (from row 584), so no data block runs
through either. Both bands are opaque and above the map, and their rows are spaced so that no row meets another (OA-DEMO-014). An aircraft inside the sector ring and altitude band has the full block; any other has the product's limited block (callsign and
altitude, green) through the ownership entry the demo gives it, and the selected aircraft is never limited. Airways are dashed and dimmer than a
leader. WEST and EAST are marked as handoff boundary points on the ring. The Colorado state line is not drawn over the sector.

Positions. Our own sector is split at FL240 and, over the same ring, by the line between two of the ring's own corner fixes (HEDDD and SMMUR,
of the twelve), so each position's ring is made of real corner fixes only. LOW NW, LOW SE, HIGH NW and HIGH SE work at most 21 aircraft at once in the
recorded hour (peak, median: 18, 12; 21, 13; 19, 10; 15, 7), measured every second by `crates/oa-demo-engine/tests/sector.rs`. The whole ring
had a peak of 35 aircraft in LOW and 31 in HIGH, which is more than one controller works; narrowing the ring and splitting it were compared on the
recorded hour, and the split along corner fixes was chosen because it keeps every boundary on a real fix. The page carries a position choice; the
conflict and level-off scenarios are LOW SE and the handoff is HIGH NW, where their aircraft are. The other half of the ring is drawn dim.

Altitude. The hour has altitudes, not the altitude asked for. A plan shows `RECORDED LEVEL` for a flight that stays within 1,000 ft of one
altitude in the circle (104 of 257) and `REQUESTED ALT NOT KNOWN` for the rest. The selection and command status text of the scope is moved into the header band.

Product path. Each plan is applied to the flight table with the product's own operations (`OP_ADDRESS`, `OP_IDENTITY`, `OP_REQUEST`) when the
flight registers. The table has no route field, so the route text, the mark and how each end was found are held beside it. Selecting an
aircraft draws its flight data from the table in an opaque readout at the bottom left; the entry line's answer to `SELECT` is still `ACCEPTED`.

Scope. The ring, J and Q segments inside it with their names, the fixes on them and the fixes most plans use, the VORs, the towered airports,
and the neighbour names. Map text is on the map-name layer, so label placement keeps data blocks clear of it, and the line `OUR OWN SECTOR, NOT
AN FAA SECTOR` is drawn once under the banner.

## (j) Position desk, terrain and the final monitor (OA-DEMO-013, OA-DEMO-014)

Built 8 Dec 2026 on the decision of (a) to (b): the product's code is reused through a small seam, not written again.

Sign-in and relief. `crates/oa-relief` (split: core `signin`, `brief`, `text`; shell `registry`) holds what the operated console's
`signin.rs` and `relief_brief.rs` kept that is state and text: the plan of every sign-in, sign-out and relief entry, the offer and its 300 s
timeout, the briefing of JO 7210.3EE 2-2-4c.1 with its pages, and the console's answers and refusals. The console re-exports it
(`oa-regional-session` keeps the audit record that is on the chain before a plan takes effect, the registry and preference files and the time
checks) and its own tests and texts are unchanged. The seam is small in lines of the console's, large in lines moved (about 1,300): the
number of positions of a session is now a value (two for the console, `POSITIONS`; four for the demo, `MAX_POSITIONS`), the briefing's
staffing line takes a list instead of two and may carry each unit's name, and the audit word of a line (`AUDIT`) is a parameter, since the
browser has no audit chain and says `ENTRY`. No other crate of the 9 of the estimate was touched; the 64-bit guards of (b) were not needed for this crate, which
carries the audited wasm32 form (`oa-trace` allowlist, 16 packages).

The demo's four positions are units 1 to 4 (LOW NW, LOW SE, HIGH NW, HIGH SE). The roster is ours (ALPHA, BRAVO, CHARLIE, DELTA; the console has no
default controller). ALPHA holds the position worked at the start, so a relief can be offered at once. The briefing is built from the engine at the
last tick (the aircraft the position owns by its ring and band or by handoff, handoffs to it, conflict alerts open) and lists the nets that are off with
their reasons. Only the position worked can be briefed: the demo draws one position's traffic and has no handoff book for another.
Decision: that is a refusal, with its reason, and not a briefing of traffic the demo does not hold.

Terrain warning (OA-DEMO-018). Built. The twelve USGS 3DEP tiles of the circle (`USGS_1_{n39,n40,n41}_{w104,w105,w106,w107}`, 42 MB each, SHA-256 in
`validation/demo-cut/denver-terrain-1.oadt.json`) and the Colorado obstacles of the FAA Digital Obstacle File of 27 Sep 2026 are baked by `.github/scripts/demo_terrain.py` (stdlib
only, with its own TIFF LZW and floating-point predictor readers) to a hashed asset of 638,944 bytes (284,349 gzipped): the highest ground of each cell of 1/240 degree (15 arc-seconds) in steps
of 64 ft rounded up, over 38 to 41 N and 107 to 103 W, and 346 obstacles of 8,000 ft and above. The page's download rose from 0.77 to 1.08 MB gzipped (limit 4 MB); the wasm module is 2.14 MB raw. The engine gives each
sample point of `oa-msaw` the highest cell its radius touches, the tallest obstacle in its box, and the console's development terminal area (5 NM, 3,000 ft above the airport, 200 ft clearance) around each airport of the sector
asset. There are no runway corridors and no MVA floors in it: the ZDV and D01 MVA charts are on disk (`raw/mva-zdv`) as PDF and XML but are not turned into floors, and the MVA is not an alert floor of
`oa-msaw` in any case. The altitudes are pressure altitudes: the day has no altimeter setting, so a track below FL180 is lowered 300 ft and flagged. The clearances (500 ft terrain and obstacle) are development values, not FAA values, and say so on the status row.
Over the recorded hour the warning raises seven cautions (the hour's arrivals descending toward the foothills at 8,800 to 10,000 ft) and no warning; the pilot model has no response to a terrain alert. The briefing says `TERRAIN ALERTS OPEN n`.
The terrain alert is a tag on the block, with no list of its own, and the net's unavailability is shown on the status row.

Final monitor. Measured on the committed cut (26,765 reports) against the twelve KDEN landing thresholds of CIFP 29 Oct 2026: the monitor's finals are at
most 16,000 m (8.6 NM) of extended centreline (`oa_runway::adaptation`), whose 3 degree path is at about 8,200 ft at the far end over a field at 5,434 ft. The cut starts at 9,000 ft.
112 reports lie within 1 NM of such a segment; the lowest is 9,000 ft and every one is an overflight or a departure crossing the line at 90 degrees or
the reverse, none a final. The finals themselves are in the raw hour: 56 aircraft (54 with an airline callsign) fly a KDEN final below 9,000 ft (track within 20 degrees of the runway, 0.5 NM of
the centreline, 8.6 NM), all on the 34 and 35 ends, because the cut drops them. So the sector of the demo, 9,000 ft and above, has no final in it, and the monitor is OFF with that
reason. The smallest honest scope for turning it on is a second traffic cut of the same hour: airline aircraft within 25 NM of KDEN from 5,600 to 9,000 ft
(2,925 reports of 128 aircraft, about 70 KB at 24 bytes a row), a KDEN approach position below the sector, with `OAFM-1` adaptation pairs for 34L/34R and 35L/35R from the CIFP
thresholds and `oa-runway` made wasm-clean (the 64-bit guard of (b) and its layout assertions). That is a new traffic asset and a new position, and is not done here.

## Requirements

Numbers as used in `docs/requirements/general-and-airspace.md`. Done: OA-DEMO-004 the pilot entries `HEADING`, `SPEED`
and `RESUME`; OA-DEMO-005 the shipped traffic is the public cut of the pinned hour, made by a script, with its hash
pinned and nothing FAA-derived; OA-DEMO-006 the engine takes 128 tracks, reports of any cadence, a caller's map and an
alert volume of its own, refuses what the screen would misstate, and keeps the ORD digest; OA-DEMO-007 the console's
entry grammar is read by one function for the console and the demo; OA-DEMO-008 the pilot model follows the
table in (e) and is deterministic. Done: OA-DEMO-009 each of the three scenarios reaches its stated outcome and a session
replays from its input log to the same frame digests natively and in wasm; OA-DEMO-010 the download, memory and time
budgets of (g) hold in CI; OA-DEMO-011 the page is static files with one network call, the fetch of the wasm module; OA-DEMO-012 the sector and the synthetic plans of (i); OA-DEMO-013 sign-in and relief of the four positions with the console's own code
and words; OA-DEMO-014 the status block names every function that runs and every one that is off with its reason (j).

## Decisions taken (7 Dec 2026)

1. `oa-demo-engine` is the base. The 64-bit seam programme of (b) is not started. Terrain warning in the browser
   needed only the pointer-width guard of `oa-msaw` widened to the audited wasm32 target, as `oa-ca`'s is (OA-DEMO-018).
2. Alert volume 5 NM and 1000 ft, 60 s look-ahead (see "Look-ahead of the demo setting" below), shown as "DEMO SETTING".
3. Simulated pilots never bust an assigned level in version 1.
4. OA-DSP-143 lands from train/r-side-req; Phase B uses it from main.
5. Commands are the console's own grammar, see (d).
6. The screen says "airline traffic at 9,000 ft and above, from public ADS-B". The scenario metadata keeps the
   count of aircraft the cut rule hides.

## Phase B order

(a) grammar move into `oa-workstation`; (b) generalise `oa-demo-engine` (128 tracks, any cadence, non-CIFP map,
demo alert volume, ORD scenario and parity check byte-identical); (c) the sector cut as a scenario asset built by
a script from the pinned hour, hash pinned; (d) pilot model; (e) the three scenarios with alert onset confirmed by
`oa-ca`, and free play; (f) wasm build with size and headless browser timing in CI against (g) (built: `tools/oa-web-demo`, `tools/check_web_demo_parity.py`, `tools/check_web_demo_budgets.py`). Each step is its
own commit with tests; OA-DEMO-004 to 010 enter `docs/requirements` as each gets its test.

## (k) Problem report, failure drills and guide (OA-DEMO-015 to OA-DEMO-017)

Report: the `?` key (not a letter, so it never types into the entry line) or the Report a problem button opens a box for
a note and pauses the demo. Saving downloads one JSON file with the input log in hex, the note, the SHA-256 of the
wasm module, the scenario code, title and position, and the recorded time. Nothing is sent. The parity check makes a
report in a live browser session and replays it natively and in wasm to the same digests.

Drills use the product's own paths. Feed loss stops reports reaching the tracker and uses the product's `feed_line` and
`frozen_line` at the product's 1 s period, 2x slow, 5x lost and 5 s frozen limits. Tracker failure uses the OA-DSP-146 raw
step-down (banner, age of newest report, 3 s cutoff, symbol-only blocks, nets unavailable, 10 healthy frames to return).
Conflict alert unavailable uses `ca_publish_refused` and the product's `CA UNAVAILABLE` status. A drill is a log entry
of kind 2 (`DRILL FEED`, `DRILL END FEED`, and so on), so a report replays it. Where the demo places a notice and
how large it is are the demo's; the words are the product's.

Guide: the `G` key or button. The engine lists the screen's parts with their boxes (`ws_guide`); the page draws labels
and lines in an HTML/SVG layer over the canvas, so no frame digest depends on it.
