# Display

## M1 — Controller display

### Display list, projection, font, rasterizer (oa-display)

- **OA-DSP-001** The display list is a flat struct-of-arrays list of line, polyline (a span of a
  shared vertex array), filled rectangle, circle outline and text primitives. Every primitive
  carries a palette index and a layer, coordinates are `i32` in 1/16 pixel, and a colour index,
  layer, text size or circle radius out of range is refused.
- **OA-DSP-002** Capacity is fixed at creation. A push to a full table returns an error naming the
  table and its capacity and marks the list faulted; a faulted list is never drawn.
- **OA-DSP-003** Clearing a list for the next frame keeps every capacity, so building frames does
  not allocate in the list.
- **OA-DSP-004** The projection puts the centre at the middle of the screen with north up and
  east right, and projecting then unprojecting a screen position, or the reverse, returns it to
  within 1/16 pixel (and the position to within 1e-7 degree plus that quantum).
- **OA-DSP-005** The distance from the centre drawn on screen is within 0.15 % of the WGS-84
  geodesic (oa-geo) out to 400 NM at centres from the equator to 65 N, and bearings are true to
  0.3 degree.
- **OA-DSP-006** The projection refuses a centre off the globe, a range outside 0.05 to 20000 NM,
  a zero-size screen, the absent-position sentinel and positions off the globe, and saturates a
  far projected point instead of overflowing; ring radii are true ground distances.
- **OA-DSP-007** The stroke font has every character of A to Z, 0 to 9 and ` .,/-+:()*#_` with the
  up and down arrows and `<` `>`, sorted for lookup, with every stroke on the 5 by 8 grid; lowercase folds to
  capitals and an unknown character draws a crossed box.
- **OA-DSP-008** The easily confused characters 0 and O, 1 and I, 5 and S, 8 and B, and 2 and Z
  differ in at least 4 cells of the glyph grid, other close neighbours in at least 3, and no two
  glyphs are identical.
- **OA-DSP-009** The rasterizer clips every primitive to the buffer exactly: a clipped line, circle
  and rectangle equal the part inside the buffer of the unclipped drawing; lines entirely outside,
  crossing each edge and on each corner behave correctly; nothing is written outside the visible
  pixels, however extreme the coordinates; and a line is the same whichever end comes first.
- **OA-DSP-010** The rasterizer is integer only and deterministic: the frame depends only on the
  list and the frame geometry, not on what the buffer held before or on the stride.
- **OA-DSP-011** A deterministic sweep of random primitives, including `i32` extremes, every size
  and alignment, odd strings and many buffer geometries, never panics, writes only palette colours
  to visible pixels, writes nothing else, and gives the same hashes on a second run.
- **OA-DSP-012** Small fixed scenes (a line fan with rectangle, circle and polyline; every glyph
  class at several sizes and alignments; layers with clipping; a hand-built airspace map) render
  to pinned SHA-256 hashes.
- **OA-DSP-013** The frame hash is the SHA-256 of the visible pixels in row order, independent of
  stride, and changes with any pixel; an unusable frame geometry or short buffer is refused.
- **OA-DSP-014** A faulted list, or a list whose columns, indexes, spans or text were edited into
  an inconsistent state, is refused before any pixel is written.
- **OA-DSP-015** Text is anchored left, centre or right at the top of its capitals, and its
  extent is the glyph grid scaled by the size.
- **OA-DSP-016** Every foreground palette colour has at least 4.5:1 contrast on the background
  (neighbour boundaries at least 3:1). No two data colours come within 55 (of 255) of each other in
  plain RGB. As seen with protanopia, deuteranopia or tritanopia, the same 55 holds for every pair
  of data items drawn in the same form (same line style and width, or both symbols) and for the
  alert colour against every data colour; items drawn in different forms are told apart by their
  form, never by colour alone. No map, text or target colour lies in the hue of the alert, alarm or
  caution colours of FAA-HF-STD-010A 5.2 (red, orange or amber, yellow).
- **OA-DSP-017** The airspace map draws ARTCC HIGH and LOW boundaries (closed, in distinct colours
  and layers, LOW dashed), airway legs, fixes, navaids and airports as distinct symbols, labels
  below configurable range thresholds, range rings at their true radius with labels, and a legend
  naming the facility, cycles, range, ring spacing and both strata.
- **OA-DSP-018** A scene that overflows any table fails with an error naming it, leaves the list
  faulted and is never drawn, and the capacities computed from the model hold at every range and
  centre including the poles and the antimeridian.
- **OA-DSP-019** The same model and view give the same list and the same bytes however many
  frames come between, and a frame never changes the list's capacity.
- **OA-DSP-020** The PPM writer emits P6 with RGB order, no row padding, and an error, not a
  panic, for a short buffer.
- **OA-DSP-021** A real ZAU snapshot (`OPENATCA_SNAPSHOT`) renders, every frame has the same hash,
  and the time per frame at 1920 by 1080 is reported. Verified by a data run, not in CI.
- **OA-DSP-022** `oa-scope render` draws a snapshot to a PPM and reports the frame's SHA-256, and
  a malformed command line is a usage error naming the problem.
- **OA-DSP-023** Points and legs the map cannot place are counted and said on the screen in the
  alert colour, never dropped silently. A leg that ends at a published border crossing is
  expected data, not an unplaced one (see OA-DSP-027).
- **OA-DSP-024** Lines and polylines are 1 or 2 pixels wide (another width is refused). A 2 pixel
  line is the Bresenham line plus a copy one pixel along its minor axis, deterministic, the same
  whichever end is first, clipped like any line, and pinned by a golden hash.
- **OA-DSP-025** The map hides detail by default and says so. Every layer (own boundary, neighbour
  boundaries, high airways J and Q, low airways V and T, VOR-class navaids, airports, fixes,
  labels, rings) can be switched off. Every range threshold keys on the display range (the zoom,
  nautical miles from the centre to the nearest edge of the map area), never on a symbol's
  distance from the centre, and each is configurable. Defaults: fixes and labels of fixes, minor
  navaids and other airports at a range of 40 NM or less; terminal waypoints 20 NM or less;
  runway thresholds and localizers 15 NM or less; airports without a coded instrument procedure
  and NDB, DME and TACAN 40 NM or less; VOR, VORTAC and VOR-DME and airports with a coded
  instrument procedure always, with their labels out to 100 NM. A `HIDDEN:` legend line names
  everything left out by a layer switch or a threshold at the current range.
- **OA-DSP-026** The own facility's boundary is drawn 2 pixels wide in its stratum colour;
  neighbouring facilities' boundaries are 1 pixel wide in a dimmer colour under it.
- **OA-DSP-027** The alert colour is used only for conditions that need attention, never for
  expected data. Legs ending at border crossings (unresolved role BORDER_CROSSING) are reported in
  the normal text colour as a count; the alert colour appears only when points, legs or edges are
  genuinely unplaced.
- **OA-DSP-028** The legend sits in a fixed strip at the top of the screen that the projection
  excludes from its map area, so the legend never hides map data and the range circle fits below
  it; legend rows stay inside the strip and do not overlap.
- **OA-DSP-029** Each range ring is labelled where it crosses the 45 degree north-east diagonal
  from the centre, and no two ring labels overlap at any ring spacing or screen size.
- **OA-DSP-030** Positions outside a latitude and longitude box around the view are rejected
  before projection, and the box never changes the picture: the list is identical with and
  without it, including near the antimeridian.
- **OA-DSP-031** The frame hash is computed only on request (`--hash`, or in tests), not on every
  frame; the command line takes `--hide` and the range thresholds, and a bad layer name is a usage
  error.
- **OA-DSP-032** Labels are placed deterministically with collision culling. Candidates are sorted
  by priority (VOR-class navaids, airports with instrument procedures, other airports, fixes and
  minor navaids, terminal waypoints), then ident, then position, then table row. Each takes the
  first of four fixed offsets (north-east, south-east, north-west, south-west of its symbol) that
  overlaps no placed label, ring label, the legend strip or the screen edge; otherwise it is
  dropped and counted, and the legend shows `LABELS DROPPED: N` in the normal colour. Placement
  uses a fixed-capacity grid of cells with a bounded list each, allocated once; a full cell drops
  the label and counts it. No two drawn labels overlap, a label is dropped only where every offset
  is taken by a label of equal or higher priority, and the result does not depend on point order.
- **OA-DSP-033** A view whose projection constants are not finite (a centre at either pole) is refused
  with the typed `BadView`; a view one count of 1e-7 degree from a pole is accepted, with finite constants,
  and projects its centre and nearby points on the screen.
- **OA-DSP-034** A legend text that runs past the right edge of a narrow screen (down to the 64-pixel minimum)
  is marked there with a two-pixel bar in the text colour and counted (`legend_cut`), and the command line prints the whole
  legend, so the cycles, range and HIDDEN list are never cut without notice. A wide enough screen prints
  nothing extra (the default HIDDEN line already runs past 800 pixels). The legend stays in its fixed strip (it is marked, not wrapped).
- **OA-DSP-035** A command-line number of `oa-scope render` (centre, range, thresholds) that is NaN, infinite,
  or for the range outside 0.05 to 20000 NM is a usage error when it is parsed, not a value passed on to the view.
- **OA-DSP-036** A list, scene or scratch whose size is derived from the model or the screen is checked in
  128-bit arithmetic against a named display limit before anything is allocated: `MAX_LIST_ROWS` (2^24 rows per
  table), `MAX_LIST_TEXT_BYTES` (2^26) and `MAX_GRID_BOXES` (2^22 label boxes). A request above it is
  `DisplayError::TooLarge`, not an allocation.
- **OA-DSP-037** `build_scene` refuses a view whose range thresholds are NaN, infinite or negative, or whose
  projection has a non-finite constant or an empty screen, with `DisplayError::BadView`.
- **OA-DSP-038** Live traffic enters the display as plain data: one displayed target (position, ground track and
  speed, altitude if known, address, callsign, coasting and uncertain flags, the age of the last reacquisition,
  the 95% radius in metres, a bounded history) and a fixed-capacity set of them per frame. The display crate does
  not depend on the tracker. A style with a leader outside 0 to 30 minutes, a trail above 16 positions, or a
  capacity above 2^20 targets is refused, and nothing is allocated for it.
- **OA-DSP-039** Each target state has its own drawing, never colour alone: a tracking target is an 8 px square with a
  centre dot; coasting adds an X through the symbol and the data block tag `CST`; uncertain is a 12 px diamond with
  its 95% radius drawn as a circle of true scale and the tag `UNC`; a track reacquired within the configured seconds
  has a 9 px circle in the alert colour and the tag `REACQ`. Flags map to symbols exactly as the table in the
  `traffic` module says.
- **OA-DSP-040** Each target has a velocity leader along its ground track as long as it flies in the configured
  minutes (default 1; none without a velocity), a history trail of the last N positions (default 5) as small dots
  in the dim colour, and a data block at a fixed offset: callsign (the hex address without one), altitude in hundreds
  of feet rounded down (OA-DSP-087) with its vertical trend (OA-DSP-086), ground speed in knots over ten rounded to
  the nearest, `---` or `--` when absent, then the state tags (OA-DSP-085). An emergency code is shown at every
  block detail (OA-DSP-084). A symbol-only target (neither altitude nor flight data) has no data block unless it
  carries a doubt tag, and a frame is not refused for it; any other target without a block refuses the frame. Data blocks do not yet avoid one another (LS-401, M8).
- **OA-DSP-041** A target set at capacity refuses the target, counts it and returns a typed error; it never truncates
  silently, and the frame shows `TARGETS NOT DRAWN: N` in the alert colour. Targets off the map area or under the
  legend strip are counted as off screen, not as refused. The traffic tables are sized for the set's capacity and a
  frame allocates nothing in the list.
- **OA-DSP-042** The traffic of a frame is a pure function of the set, the projection and the style: the same
  input gives the same display list and the same frame hash, and a synthetic scene has a golden hash.
- **OA-DSP-043** The shell (`oa-scope-replay`, which links the tracker; the display crate does not) converts tracker
  rows into targets: the newest row at or before the frame's time, none from a track silent for more than 3 s, ground
  speed and track from the velocity (no track under 1 knot), the altitude only with the altitude flag, the
  coasting and uncertain flags, the radius from the covariance, history rows a fixed step apart, the reacquired age
  from the newest flagged row inside the window, the newest callsign heard at or before the time (never a later one).
  Targets off the map are kept out of the set so they cannot use its capacity.
- **OA-DSP-044** `oa-scope-replay` runs the tracker over an ADS-B clip from a warm-up before a start time and writes one
  PPM per step with a `hashes.txt` of `frame_index time sha256` lines. The same inputs give the same hashes, with
  or without the images; a frame does not depend on earlier frames. A bad number, time or step is a usage error and
  a window without reports is a plain failure.
- **OA-DSP-045** Traffic layers draw above the map and below the legend strip's backdrop, so the legend is never covered
  by a target.
- **OA-DSP-046** The traffic target set holds only valid targets, and every part it cannot draw is
  counted.
  - **Entry.** The columns are private, and the only way in is the push. It refuses:
    - a position or history position off the globe;
    - a trail longer than 16;
    - unknown flag bits.
    A refusal is counted and shown on the frame as `TARGETS MALFORMED: N`, as `TARGETS NOT DRAWN: N`
    is for a full set. Nothing is defaulted for a missing column.
  - **Parts not drawn** are counted by reason:
    - a track outside [0, 3600);
    - a leader or 95% circle that cannot be placed;
    - a history dot that does not project;
    - a text that does not fit.
    The loss total names each.
  - **Off the globe versus off the map.** A position is validated before it can count as off the map.
    Off the globe, or not projectable, is loss. Off the map is not.
  - **Tags.**
    - `R95?`: uncertain, with no usable 95% radius.
    - `CS?` with the hex address: two callsigns at one instant.
  - **Altitude.** An altitude the data block cannot hold is written `999+` or `-99-` and counted,
    never shown as a flight level.
  - **Size.** `Target` is 164 bytes, checked by a size guard.
- **OA-DSP-047** The scope replay shows tracker rows as stored, and states how many it drew.
  - **Frame stamp.** The bottom right reads `CURRENT POSITIONS N / DRAWN M`.
    - N counts the latest fresh row with a valid position for each address, before map filtering.
      It includes rows off the map and rows the target set refused.
    - M counts the symbols drawn.
    - N is the display's input, not a facility traffic total.
  - **Store.**
    - Rows are stored per address as plain columns.
    - Columns of different lengths are an error before any row is read.
    - A row with a missing column is refused and counted. Rows before the window are counted as
      such, not as loss.
    - **Capacities:** 2^17 addresses, 2^18 rows per address, 2^24 rows in all. A row over a capacity
      is refused and counted. The total is checked from the declared sizes before any row is stored;
      an excess aborts the run before the first frame.
    - The shell builds the store once per drain. The core reads it without allocating, with a fixed
      number of binary searches per address and frame.
    - Rows of one address at one time keep the tracker's order, and the later one wins.
  - **Values that do not fit** are counted and shown as unknown or clamped, never dropped:
    - a velocity that is not a number is unknown;
    - an altitude beyond `i32` feet is clamped;
    - an altitude marked present that is not a number is absent;
    - a speed beyond the field shows its largest value;
    - a 95% radius that is not a finite `f32` is unknown.
  - **Values that are refused or dropped:**
    - a history dot off the globe is dropped and counted, and the target stays;
    - a reacquired window that could equal the absent age is refused;
    - time differences beyond `i64` are older than any window;
    - an overflow in the history lookup is counted.
  - **Size.** A stored `Row` is 32 bytes, checked by a size guard.
- **OA-DSP-048** Callsigns are the newest heard at or before the frame's time, never a later one. Two different
  callsigns for one address at one instant are a conflict, reported as such and the same whatever order the reports
  came in; the conflict stands until the next report with a callsign. Callsign inputs of different lengths are an
  error.
- **OA-DSP-049** `--start` is parsed with integer arithmetic only: Unix seconds (digits, and a point with up to nine
  more) or `YYYY-MM-DDTHH:MM:SS[.fffffffff]Z` with fields of fixed width, a year from 1970 to 2261 (the last whole year
  an `i64` of nanoseconds holds), a day the month has (leap years included), no leap second. A time that does not fit
  is refused with a usage error and never saturated; fractional nanoseconds are kept exactly. Durations and steps use
  the same integer parser.
- **OA-DSP-050** `oa-scope-replay` refuses an `--out-dir` that is not empty unless `--overwrite` is given, which deletes
  only the files the tool writes (`frame-NNNN.ppm` and `hashes.txt`) before the run writes its own.
- **OA-DSP-051** `oa-scope-replay` ends with a report of everything it excluded or lost, each reason
  on its own with its denominator.
  - **Exit codes.**
    - 0: success.
    - 1: a failure.
    - 2: a usage error, including a duration that is not a multiple of the step.
    - 3: work was lost. The output is still written. `--allow-loss` accepts the loss.
  - **Loss** is work the run was asked to do and did not do:
    - damaged clip frames, undecodable payloads, and reject frames;
    - tracker output overflow;
    - valid measurements the tracker could not use (no slot, a numerical failure);
    - rows the store refused;
    - addresses that could not be put in time order;
    - targets the display refused;
    - positions off the globe, or positions that do not project;
    - any part of a target that could not be drawn (a leader, a circle or a circle drawn too
      small, a history dot, a text), a clipped stamp, and history dots dropped as off the globe.
  - **Not loss.** These are cases where the input was wrong and was refused, or the screen shows the
    result:
    - ADS-B positions removed as invalid (low-quality positions are tracked, not removed);
    - invalid records and measurements;
    - jump rejections;
    - status frames;
    - data outside the window;
    - ended tracks;
    - targets off the map;
    - empty callsigns;
    - callsign conflicts (`CS?`);
    - values shown as clamped or unknown, and altitudes written `999+` or `-99-`.
- **OA-DSP-052** A full traffic frame allocates nothing after the tables are built: the rows to targets conversion, the
  traffic drawing over a full set (every target state, refusals at capacity, a malformed target) and the whole frame
  chain (a non-empty airspace map, traffic, stamp, pixels and the frame hash) run under the counting allocator of `validation/oa-alloc-check`
  (window `display_window`) with zero allocations (the set is refilled, with its refusals and a malformed target, inside the measured window), a positive control for each allocation call and a negative control that injects one.
- **OA-DSP-053** The display API accepts exactly 2^26 pixels (8192 by 8192, 16384 by 4096 and 65536 by 1024 alike)
  through `check_frame`, `scratch_for`, `build_scene` and `rasterize`, and refuses the smallest larger product
  (65536 by 1025) at each before writing pixels; it refuses frame/list combinations whose conservative preflight
  work charge, including repeated polyline/text span visits and the tested maximum glyph stroke count, exceeds
  `MAX_RENDER_WORK` (a charge equal to it is accepted, one more is refused); a smaller retry succeeds. A
  rectangle is charged the pixels it covers inside the frame, as the fill clips it, and not the whole frame, so
  that a scope of thousands of 16-pixel markers at 3,840 by 2,160 is within the limit (OA-REG-089).
- **OA-DSP-054** `build_scene` precharges, against `MAX_SCENE_WORK` and before clearing the destination list, table scans,
  per-boundary-span subdivision (including overlapping and zero-length spans), airway-leg subdivision, the point-label
  sort (the in-crate bottom-up merge sort's bound of n * ceil(log2 n) comparisons, 0 for n <= 1, each costing the longest identifier plus 4, not the string pool) and label-grid slot inspections; each term moves the
  bound by its own cost, a charge equal to the limit is accepted and one more is refused, over-limit work leaves the previous
  complete list intact, and a valid retry succeeds.
- **OA-DSP-055** `scratch_for` refuses a display profile above `MAX_SCENE_PIXELS` before allocating grid storage, while preserving the earlier `MAX_GRID_BOXES` refusal precedence; a profile within the limit succeeds.
- **OA-DSP-056** The raster text stroke-work ceiling equals the largest built-in glyph and covers all glyphs, the fallback glyph and every byte-valued input character.

### Replay and flight state (oa-replay)

Milestone M1, "record and replay; bit-exact replay harness". Recorded feeds go in, one
deterministic flight state comes out.

- **OA-RPL-001** The flight table is a struct-of-arrays of fixed capacity (default 32,768
  flights) allocated once at construction; bad settings (capacity 0 or above 2^24, a non-positive
  age limit or sweep spacing) are errors. Its key indexes are sized to at least twice the capacity,
  so the load never exceeds 1/2.
- **OA-RPL-002** An SFDPS row, applied with the replay time as an argument, fills the flight's
  identity (callsign, computer id, departure, arrival, aircraft type, flight-plan id), last
  position (latitude, longitude, altitude, ground speed, track velocity), position time,
  last-update time, last source and controlling unit, and counts the update.
- **OA-RPL-003** A position older than the flight's last position time never overwrites it: the
  row's position fields are dropped and the row is counted as out of order (per flight and in
  total), while its other fields still apply, with the exceptions of OA-RPL-201. An equal or newer
  position applies. A row without a usable position (absent or malformed) is never out of order,
  and leaves the position time as it was (OA-RPL-200).
- **OA-RPL-004** Identity fields fill when empty and confirm when equal; a different non-empty
  callsign, departure, arrival or aircraft type is a counted field conflict and the held value
  is kept. A TBFM or TFMS row carrying metering or time content for a flight whose identity it
  contradicts applies nothing (OA-TBFM-027). The computer id is not identity (each centre assigns its own) and takes the latest.
- **OA-RPL-005** A TBFM row links to the flight whose flight-plan identifier equals the row's
  `gufi` attribute (the TBFM `gufi` is the SFDPS `flightPlan@identifier`, not the SFDPS GUFI). A
  `gufi` matching no flight creates a TBFM-first flight, which takes its real GUFI when SFDPS
  reports the same flight plan; linked, created and promoted rows are counted.
- **OA-RPL-006** A TBFM row with no `gufi` links through the `(centre, tmaId)` pair, held in a
  second fixed-size index; a row that matches nothing is counted as unlinked and applies
  nothing. The same `tmaId` from another centre is another key.
- **OA-RPL-007** TBFM rows set the metering state of each meter fix (OA-TBFM-026) from their named source points:
  ETA at the meter fix, an STA only when an STA at that same meter fix is present, runway and the
  frozen flag (`sfz`). An STA at the scheduling fix is not substituted for a missing meter-fix
  STA. A TBFM row older than the flight's last TBFM message time is refused whole and counted as
  out of order.
- **OA-RPL-008** A TBFM `DEL` change type, on the `air` or on the `mrp` section, clears the metering
  state: on the `mrp` section only that fix's, on the `air` every fix's. It does not delete the flight,
  and metering can start again. A `DEL` for a flight not held creates nothing and is counted as
  `delete_unknown`.
- **OA-RPL-009** A flight is evicted only when its last update is more than its age limit
  (default 30 minutes, configurable, for a flight with no status seen; see OA-RPL-067 for the others)
  older than the replay time, at a sweep that runs on a fixed
  cadence of replay time (multiples of the sweep spacing, default one minute). Exactly the limit
  is not older than it. Nothing is evicted between sweeps.
- **OA-RPL-010** A sweep visits slots in slot order and returns the evicted slots to a free stack,
  so slot reuse is deterministic; eviction removes the flight from every index.
- **OA-RPL-011** A full table refuses a new flight (from either feed) and counts it; it never
  evicts early to make room. Existing flights keep updating, and the refused flight is admitted
  once a sweep has freed a slot (INTERFACES IF-R1).
- **OA-RPL-012** The state hash is SHA-256 over a canonical serialisation iterating live flights
  in GUFI order, so it does not depend on insertion history: shuffled application of commuting
  updates gives the same hash.
- **OA-RPL-013** The state hash does not depend on slot assignment or eviction history, and
  changes when any column changes; an empty table's hash does not depend on capacity.
- **OA-RPL-014** The open-addressing index (linear probing, backward-shift deletion) agrees with
  a model under random inserts and removes, including with a degenerate hash that forces long
  probe runs; it refuses past load 1/2; its hash functions are fixed, unkeyed, deterministic
  functions of the key (not adversarial-robust, and bounded by the index length per operation).
- **OA-RPL-015** The flight table allocates nothing after construction: every column and index
  keeps its address and capacity through applying, refusing, sweeping and evicting.
- **OA-RPL-016** The pipeline takes replay time from each frame's `recv_unix_ns` and records a
  checkpoint (replay time, frames, rows applied, flights live, state hash) at the first frame at
  or after each multiple of the checkpoint spacing (default 10 s).
- **OA-RPL-017** Every parse, decode and apply failure is counted under its own kind (XML,
  unsupported root, bad GUFI, bad timestamp, malformed field, TBFM field, and the rest); REJECT
  and STATUS frames are counted and not decoded. Nothing is silently skipped.
- **OA-RPL-018** A frame earlier than one already seen, by no more than the clock's step tolerance
  (10 minutes), does not move replay time back and is counted as a time regression; a larger
  difference follows OA-RPL-061 to OA-RPL-063.
- **OA-RPL-019** Replaying the same recordings twice, or with the input read in any chunking
  (1 byte to 16 MiB), or with the streams named in another order, gives identical checkpoints,
  counters and final state hash.
- **OA-RPL-020** A `.oaf.gz` recording replays identically to its raw `.oaf` (chosen by the
  file's first bytes); a gzip file cut short is counted and its frames up to the cut replay.
- **OA-RPL-021** Recordings are read as streams and merged with a fixed-capacity min-heap, one
  head frame per stream, ordered by `(recv_unix_ns, feed kind, seq, stream index, byte offset)`: a
  total order, equal to a global sort of the same frames whenever each stream is in receive order.
  Memory is bounded by the number of streams times a fixed per-stream buffer, not by the input
  length (peak resident memory on the real recordings is reported by the binary's `timing` line).
- **OA-RPL-022** Corrupted recordings (every single-byte flip, truncations, random garbage and
  damage) and corrupted XML payloads never panic; a damaged frame leaves a count, and a cut inside
  a frame is a counted truncation.
- **OA-RPL-023** The `oa-replay` command line gives each file the feed kind of the flag that
  names it, sets the checkpoint spacing, age limit, sweep spacing and capacity, and rejects
  missing, zero, non-numeric and unknown arguments.
- **OA-RPL-024** In normal mode the `oa-replay` binary prints the checkpoints and a final summary (frames and
  rows per feed, TBFM linking, table totals, errors by kind, flights live and the final state
  hash); checkpoints are printed as they are recorded; a progress line (replay time, frames per
  second, replay-time to wall-time ratio, resident memory) goes to stderr every N minutes of
  replay time (default 10); every stdout line except the `timing` line is identical from run to
  run, whatever the flag order or read size; exit status is 2 for usage errors and 1 for an unreadable file.
- **OA-RPL-277** Opt-in offline replay verification takes a positive admitted-frame count, an
  ordered-input digest and a replay-state digest from an independent witness. The prefix flag
  checks its exact admitted-frame boundary. The terminal flag checks the final count and both
  digests, including when a recording ends cleanly at the wrong boundary. Either flag suppresses
  intermediate checkpoints and withholds the final summary on a mismatch or a partial replay.
  A bridge `REJECT` marker is counted and makes the replay partial.
  A partial replay that reaches the final verification check reports aggregate blocker counts
  on standard error.
  The optional settings precondition verifies a separate versioned digest of the effective
  replay settings and ordered logical feed streams before any recording path is used.
- **OA-RPL-025** Replaying the real SCDS recordings under `OPENATCA_REC` (SFDPS and TBFM) twice and
  with another read size gives identical checkpoints and the same final state hash, with no frame,
  gzip or clock error and TBFM rows linked to SFDPS flights. The final hash equals that of the
  earlier all-in-memory replay. Verified by a data run, not in CI.
- **OA-RPL-026** The canonical serialisation of a fixed table state has a pinned golden hash, so
  a change of the serialisation or of what the state holds is a deliberate, visible edit.

### FNS NOTAM messages (oa-notam)

Built on the survey in `docs/FNS_SURVEY.md` (112 real messages, AIXM 5.1 `AIXMBasicMessage` with
the FAA event extension).

- **OA-NOTAM-001** Decodes an AIXM 5.1 basic message with one `event:Event` into one row, in a
  caller-owned struct-of-arrays: event identifier (UUID), NOTAM series, number, year, type (new,
  replace, cancel), the referenced NOTAM (series, number, year, all three
  or none), location designator, affected FIR, ICAO location, cross-reference id, issue time and
  cancellation time; verified on hand-written messages.
- **OA-NOTAM-002** Times are strict: ISO-8601 UTC (`Z` only, real calendar dates, no leap second,
  1970 to 9999, a fraction of at most three digits) and the compact `YYYYMMDDhhmm` form read to
  exact Unix milliseconds; every other form is refused.
- **OA-NOTAM-003** The output has a stated capacity for rows, features, text bytes, polygons and
  vertices, reserved once; rows round-trip through the columns, a push at capacity writes nothing
  and says so, and the staged row keeps its budgeted size (RULESET A3, A7, C2). The default
  reserves sixteen features per row; a caller may set a larger feature capacity.
- **OA-NOTAM-004** The features of a message (airport, runway, runway direction, runway element,
  taxiway, taxiway element, navaid, unit, obstacle area, vertical structure, radar system,
  primary surveillance radar) are recorded as a kind mask and the most specific kind, with the
  airport designator and ICAO indicator, the runway (or runway direction) designator, the navaid
  type and the unit designator; member order does not matter.
- **OA-NOTAM-005** The classification codes are read: Q code (`selectionCode`), scenario,
  classification (INTL, DOM, MIL) and the traffic, purpose and scope letters as bit sets; short
  codes are trimmed of surrounding white space; a letter outside the vocabulary or repeated is a
  field error.
- **OA-NOTAM-006** The start and end of the effective period come from both the `validTime` and
  the compact `effectiveStart` and `effectiveEnd`; either alone stands, and two that disagree
  are a field error on that field. An end written `PERM` or ending in `EST` sets an explicit
  permanent or estimated flag.
- **OA-NOTAM-007** The NOTAM text and the schedule are kept in a bounded string table,
  entity-decoded with white space kept exactly; a text longer than the limit, empty, or in
  several text nodes is a field error and takes no table space.
- **OA-NOTAM-008** The altitude floor and ceiling are in feet with a reference (MSL, AGL, flight
  level): `lowerLimit` and `upperLimit` (`SFC`, `GND`, `UNL` as a ceiling only, `FLnnn`, feet and
  metres above ground or mean sea level, metres rounded down for a floor and up for a ceiling) and the
  `minimumFL` and `maximumFL` pair are merged by OA-NOTAM-028; an unknown form, a value outside
  -2,000 to 100,000 ft, or a floor above the ceiling in the same reference is a field error.
- **OA-NOTAM-009** The circle is the centre of `coordinates` (`DDMM[NS]DDDMM[EW]`, whole minutes,
  range checked) in 1e-7 degree and the `radius` (1 to 999 nautical miles) in metres; a centre
  or radius alone is kept but is not a circle.
- **OA-NOTAM-010** Polygons (`posList` of runway and taxiway element surfaces) are spans of a
  shared vertex array of 1e-7 degree coordinates, closing vertex not repeated, each with its
  feature kind; a coordinate out of range or not a number, an open ring, fewer than four points,
  an odd number of values, a reference system other than EPSG:4326 as a URN, or a ring over the
  vertex limit is a field error on the row, none of the message's polygons is kept, and nothing is
  dropped silently.
- **OA-NOTAM-011** Every field has its own refusal: a malformed value is a counted field error,
  the row is kept, the field is absent and its bit is set in the row's error word; a
  single-valued field given twice, or an empty value element, is an error rather than first-wins.
- **OA-NOTAM-012** A document with no event, several events, no or an invalid event identifier, no
  or several NOTAM elements, a wrong root or namespace, or that is not well-formed XML is refused
  whole, appends nothing, is counted by reason and does not affect its neighbours.
- **OA-NOTAM-013** Reaching a row, text, polygon or vertex capacity is a refusal naming the
  table, with the rows, string table, polygons and vertices exactly as before (IF-R1); a
  document over the element limit is refused likewise.
- **OA-NOTAM-014** Elements and attributes outside the structure seen in real data, including a
  known name in another namespace and feature kinds not in the survey, are counted per path in a
  bounded table (overflow counted too) and never errors; only the topmost unknown element of a
  subtree is counted and nothing inside it is read. Known elements the decoder does not read are
  counted as `known_ignored` (OA-NOTAM-030).
- **OA-NOTAM-015** The decoder never panics: every truncation, deletion, duplication and
  replacement of each byte of messages with every feature kind and field, and seeded random
  damage, give a row or an error, with every present column inside its model range and the
  tables unchanged after a refusal.
- **OA-NOTAM-016** After construction decoding does not grow any column or table, across accepted
  and refused documents; no state leaks from one document to the next or between decoders.
- **OA-NOTAM-017** Every real FNS message of the local sample (`OPENATCA_SCDS`, directories named
  `fns*`) decodes with no rejection, no field error and no unknown path; the test reports messages,
  rows, rejections by reason, field errors by field, feature kinds, rows with geometry and
  throughput, which must be at least 20,000 messages per second (parse and decode, one thread,
  release builds). Verified by a data run, not in CI.
- **OA-NOTAM-019** Field names, bits and display tables agree.
- **OA-NOTAM-022** A ring coordinate too large for the scaler (twelve integer digits at 1e-7, or a sum past
  `i64`) is refused, not wrapped: the polygons field is a counted error with nothing kept, and a following
  message still decodes.
- **OA-NOTAM-023** A namespace URI written with a character reference compares as its expanded text, so its elements
  are not counted as another namespace.
- **OA-NOTAM-024** A referred number and year without a referred series is a valid reference (the local format
  names the cancelled or replaced NOTAM that way) and leaves the referred series zero; a referred series alone, or
  a year alone, is still a malformed reference.
- **OA-NOTAM-025** The calendar helper refuses years outside 1970 to 9999, months outside 1 to 12 and days that do not exist in the
  month; hour 24 is refused.
- **OA-NOTAM-027** An estimated (`EST`) end is not a hard end: the NOTAM leaves on its cancelled time,
  or after thirty days without an update, counted as `expired_estimated`. A permanent NOTAM never ages
  out. One with an unknown end leaves after thirty days without an update, counted as
  `expired_unknown_end`. Both counts are printed beside `expired`.
- **OA-NOTAM-028** When `lowerLimit`/`upperLimit` and the `minimumFL`/`maximumFL` pair differ in the
  same reference, the wider is kept (the lower floor, the higher ceiling); in different references the
  bound is a field error. Either way the row carries `FLAG_LIMIT_CONFLICT` and is counted once in
  `limit_conflicts`. `UNL` as a floor is a field error.
- **OA-NOTAM-029** An unknown `issued` time never orders. An update with one is applied and counted in
  `issued_unknown`. A cancellation with one is applied, and its tombstone refuses every redelivery
  except one with a known issue time after the tombstone's receive time.
- **OA-NOTAM-030** Known elements carrying a value the decoder does not read are counted as
  `known_ignored`; the replay report prints it with the unknown element and attribute counts.

- **OA-RPL-027** A frame whose receive time goes backwards inside one stream is not reordered
  (that would need unbounded lookahead): it is emitted in file order and the pipeline counts a time
  regression.
- **OA-RPL-028** Rotated recordings of one feed chain in name order (`--sfdps-dir`, `--tbfm-dir`,
  `--tfms-dir`, `--fns-dir`, or several files in one stream, raw or gzip, any mix) and replay
  identically to the unsplit recording, with the same checkpoints and final state hash.
- **OA-RPL-029** TFMS and FNS payloads are decoded (OA-RPL-041 to OA-RPL-059); a payload of the wrong
  kind of document is counted under its typed error, and nothing is left in a "not applied" bucket
  (the `not_applied` count stays in the summary line and is always 0).

### ADS-B in the replay (oa-replay)

ADS-B reports (`docs/ADSB_PAYLOAD.md`) merge with the SWIM recordings in one time-ordered stream
(the input path of the M2 benchmark).

- **OA-RPL-030** The ADS-B aircraft table keeps, per address (the 24-bit address, with the
  non-ICAO bit making a separate key), the latest report (time, latitude, longitude, barometric
  altitude, ground speed, track, flags, source type) and counts; callsign, squawk, category and the
  quality fields (NIC, NACp, NACv, SIL, SIL type, version, GVA, SDA) are carried forward from
  reports that have them.
- **OA-RPL-031** The ADS-B table is a struct-of-arrays of fixed capacity (65,536 aircraft) allocated
  once; a new address when it is full is refused and counted (per table and per feed), known
  aircraft keep updating, and no column moves or grows. Aircraft not heard for a while are freed
  (OA-RPL-065).
- **OA-RPL-032** An ADS-B report older than the aircraft's held report is refused whole and counted
  (per aircraft, in total and per feed); an equal time applies.
- **OA-RPL-033** The ADS-B table is part of the replay state hash (`replay_hash`, used by every
  checkpoint and the final hash) in address order, so the hash does not depend on the order
  aircraft were first seen, and changes with any column or count.
- **OA-RPL-034** Until an ADS-B frame has been fed the replay hash equals the flight-table hash, so
  the checkpoints and final hash of every replay without ADS-B are unchanged (pinned to the value the
  code gave before ADS-B existed).
- **OA-RPL-035** An ADS-B payload whose header or length `oa_adsb::decode_payload_lenient` refuses
  (length, magic, layout, too many records) is counted under its own error kind and applies none of
  its reports; no corruption of a payload panics.
- **OA-RPL-036** ADS-B is a feed kind of its own that sorts after TFMS and FNS in the merge key, so
  at an equal receive time SWIM frames come first and ADS-B last, whatever order the streams were
  named in; the merged order is still the global sort of the total key (OA-RPL-021).
- **OA-RPL-037** A mixed SFDPS, TBFM and ADS-B replay of hand-made recordings gives the same
  checkpoints, counters and final hash in every stream order and read size, with the right frame,
  row, aircraft and error counts.
- **OA-RPL-038** `--adsb <file>` and `--adsb-dir <dir>` give a file or a directory of rotated
  recordings the ADS-B feed kind; the binary prints the ADS-B feed line, an `adsb` table line and
  the errors, identical run to run and across read sizes and rotation.
- **OA-RPL-039** Replaying a real ADS-B clip written by `oa-adsb-clip` (`OPENATCA_ADSB_CLIP`) twice
  and with another read size gives identical checkpoints and final hash, with no error and no
  refused aircraft. CI checks it on the committed excerpt (OA-RPL-278); full clips are checked by
  a data run.
- **OA-RPL-278** Five minutes of real adsb.lol traffic (`testdata/adsblol/`, ODbL 1.0) run through
  the tracker in CI with no private data. The test checks the excerpt's SHA-256 first, accounts
  for every report (applied, jump-rejected, duplicate, refused, no track, tentative track), and
  pins the tracker's counts and output digest. Prediction error on applied reports is pinned at
  p50 and p95 with a 10 % margin, and at p99 and maximum exactly while finding TRK-F1 is open.
- **OA-RPL-040** An `oa-replay` merge of a one-second-frame ADS-B clip and a SWIM feed gives the
  frames in receive-time order, interleaved at about one-second granularity.

### TFMS and FNS in the replay (oa-replay)

TFMS flight and flow messages (`oa-tfms`) and FNS NOTAMs (`oa-notam`) are applied to tables of their
own beside the flight table. Both are bounded, struct-of-arrays, and left out of the state hash until a
frame of their feed has been fed (as the ADS-B table is).

- **OA-RPL-041** The TFMS flight table keeps, per flight reference, the latest value of each estimate and
  time the messages carried (estimated and actual departure and arrival, original, runway, gate, fix and
  coordination times, estimate flags and types, status), leaving a value alone when a later row lacks it; a replaced time takes its type and
  estimate flag from the replacing row, or none (OA-TFMS-032);
  identity (acid, departure, arrival, identifier) fills an empty column and a disagreement is counted.
- **OA-RPL-042** A TFMS flight row older (by `sourceTimeStamp`) than the flight's latest is refused whole
  and counted; an equal time applies.
- **OA-RPL-043** A TFMS flight links to the SFDPS flight whose flight-plan identifier equals its
  identifier, or, with no identifier, to the single SFDPS flight with its acid, departure and arrival;
  an ambiguous key and an identifier that matches nothing leave it unlinked; the link is the SFDPS GUFI,
  retried while unlinked (the identifier every row, the acid key on the 1st, 2nd, 4th, 8th ... row) and counted by method.
  A text link is re-checked under OA-TFMS-031.
- **OA-RPL-044** TFMS programme rows (restrictions, advisories, FCA/FEA, airport configurations) keep one
  row per programme key with the latest row, count rows by program type, refuse an older row, and leave
  the table at the first sweep after the programme's end time.
- **OA-RPL-045** A TMI flight list entry sets the flight's TMI update type, flight-list entry count, first
  FCA identifier, TMI update time and status.
- **OA-RPL-046** The TFMS flight table has a fixed capacity: a new flight with no free slot is refused and
  counted, a held flight still updates, a flight silent for six hours of replay time is evicted at a
  sweep and its slot is reused.
- **OA-RPL-047** A TFMS payload that is not well-formed XML, not a TFMS document, has a refused field or
  is counted under its own typed error and applies nothing; the next good payload applies. A
  document refused whole for a full text table counts every message it holds. A payload
  with more rows than the row tables hold applies the rows that fit (OA-RPL-073).
- **OA-RPL-048** A TFMS flight row with no flight reference is not applied and is counted.
- **OA-RPL-049** FNS new, replacement and cancellation NOTAMs are keyed by series, number and year (a
  local-format NOTAM, which has no series, by its location in the series' place): a
  replacement removes the NOTAM it names and is stored, a cancellation removes the NOTAM it names and is
  not stored, and a replacement or cancellation naming nothing held is counted.
- **OA-RPL-050** A NOTAM re-issued under a held identity replaces it whole, unless it was issued earlier
  than the held one, which is refused whole and counted. An unknown issue time never orders
  (OA-NOTAM-029).
- **OA-RPL-051** A NOTAM leaves the table at the first sweep after its end or cancelled time in replay
  time, under the end rules of OA-NOTAM-027; a reader can ask how many are in force at a time.
- **OA-RPL-052** A NOTAM keeps its circle, altitude limits and references, affected feature, polygon and
  vertex counts and the bounding box of its polygon vertices: the latitude range and the smallest
  longitude interval covering them, with the west end larger than the east end when the interval
  runs through 180 degrees.
- **OA-RPL-053** An FNS payload that is not well-formed XML or is refused by the decoder, and a row with
  no usable identity, are counted under typed errors and applied to nothing; a malformed
  field is counted and treated as absent.
- **OA-RPL-054** The NOTAM table has a fixed capacity and refuses and counts a new NOTAM when full.
- **OA-RPL-055** Until a TFMS or an FNS frame has been fed the replay hash is the one it was before they
  were applied, so SFDPS and TBFM replays (with or without ADS-B) hash unchanged.
- **OA-RPL-056** Once fed, the TFMS flight, TFMS programme and FNS tables are in the replay hash, each
  table's change moves it, and the same frames give the same hash.
- **OA-RPL-057** A mixed SFDPS, TFMS, FNS replay from hand-made recordings gives the same checkpoints,
  errors and final hash whatever the order the files are named in and however they are chunked.
- **OA-RPL-058** TFMS and FNS STATUS and REJECT frames are counted as other frames and apply nothing.
- **OA-RPL-059** Replaying the real 2026-11-14 SCDS TFMS and FNS samples (`OPENATCA_DATA`, `.msg`
  files given synthetic one-second receive times by the test) twice gives identical checkpoints,
  errors and final hash. Verified by a data run, not in CI.
- **OA-RPL-060** The TFMS, programme and NOTAM tables allocate nothing after construction: every buffer
  keeps its address and capacity through applying, sweeping and reusing slots.

### Clock, ages and oversized documents (oa-replay)

- **OA-RPL-061** One frame whose receive time is more than 2 minutes ahead of the replay clock and of its
  feed's last frame does not move the clock, is processed at the old time and is counted as held, and nothing is evicted
  because of it.
- **OA-RPL-062** A forward step of the receive times confirmed by three consecutive frames (each no
  earlier than the one before, all more than 2 minutes ahead) moves the clock to the third frame and
  shifts the last-update times in the flight, TFMS, programme and NOTAM tables by the same amount, so
  no flight is evicted by the step and eviction goes on from the new time.
- **OA-RPL-063** The same for a step back: three consecutive frames more than 2 minutes behind the
  clock move it back (the earlier ones are counted as time regressions as before), the tables' times
  shift with it, and time is not frozen.
- **OA-RPL-064** A replay whose frames are never more than 2 minutes from the clock (small
  regressions included) hashes exactly as it did before the step rules, so the existing hashes hold.
- **OA-RPL-065** The ADS-B table frees an aircraft whose held report is more than 30 minutes older than
  the replay clock, at a sweep each minute of replay time, and reuses the slot; a long run or a flood
  of addresses therefore fills the table only while it lasts, and the hash does not depend on slot
  assignment.
- **OA-RPL-066** An ADS-B report whose time is more than 2 minutes after the replay clock is refused
  and counted before it takes a slot or becomes the held report, so it cannot make the real reports of
  that aircraft look out of order.
- **OA-RPL-067** A flight stays as long as its latest SFDPS flight status allows without a message:
  active 2 hours, proposed 4 hours, completed, cancelled or dropped 10 minutes, no status seen 30
  minutes (each configurable), judged at the sweep.
- **OA-RPL-068** An SFDPS document with more messages than the event table has rows applies the first
  messages that fit; the others are counted, one each, as row-capacity errors.
- **OA-RPL-069** An SFDPS document whose route text does not fit the string table applies the messages
  before the first that does not fit; the others are counted, one each, as string-capacity errors.
- **OA-RPL-070** A TBFM document with more rows than the row table applies the rows that fit; the
  others are counted, one each, as capacity errors.
- **OA-RPL-071** Wild frames that are scattered, or that disagree in direction or order, never confirm
  a step and each is counted as held; confirmed forward and backward steps are counted separately.
- **OA-RPL-072** ADS-B evictions and refusals for time are counted, appear in the replay hash from the
  first of either (under a new tag; a replay with neither hashes as before), and the same history
  gives the same hash.
- **OA-RPL-073** A TFMS document with more flight or programme rows than the row tables applies the
  rows that fit; the others are counted, one each, as capacity errors.
- **OA-RPL-074** The three state ages are settings that must be positive and have command-line flags
  (`--active-age-secs`, `--proposed-age-secs`, `--terminal-age-secs`).
- **OA-RPL-075** A flight's age limit follows its latest status: a message with no status leaves it, a
  new status replaces it.
- **OA-RPL-076** Ten-digit TFMS flight references and restriction identifiers that differ by a multiple of 2^32
  are different flights and programmes; the state hash writes an identifier below `u32::MAX` as four
  bytes as before and a larger one as an escape plus eight bytes.
- **OA-RPL-077** An ADS-B record whose position or flags are out of range is dropped and counted under
  the bad-record error kind, one for each; the other records of its payload are applied, and a record
  with only an unknown source, a bad measurement or a set reserved byte is kept.
- **OA-RPL-078** A frame more than 2 minutes ahead of the clock and of its own feed's last frame is
  held, not accepted: 9.9 minutes ahead, repeated among honest frames, never moves the clock and the
  honest frames are never counted as regressions.
- **OA-RPL-079** Each feed's frames are compared with that feed's own last frame: feeds whose receive
  times differ by a constant under the tolerance count no regressions against each other, a frame
  before its own feed's last is still a regression, and a feed steadily more than the tolerance behind
  the others is held and never steps the clock.
- **OA-RPL-080** A confirmed step marks every flight, programme and NOTAM row as stale until it is
  updated; the marked rows are counted (`stale_marked`) and the rows still stale can be counted at any
  time (`pipeline_stale_count`); eviction ages are as before.
- **OA-RPL-081** A frame time equal to `i64::MIN`, the clock's "no frame yet" value, is held and counted,
  never taken as the clock or as a candidate: five such frames neither step the clock nor let a later
  frame a day ahead be taken as a first frame, and before the first frame it is held as well.
- **OA-RPL-100** (proof) `clock_observe` never panics or overflows for any clock state, feed index (any
  `usize`) and frame time (any `i64`, including the extremes) from any reachable candidate state (every
  candidate count at most `CLOCK_CONFIRM_FRAMES`); a step is returned only on the frame that completes a run of
  `CLOCK_CONFIRM_FRAMES` consecutive candidates of that frame's feed, with the saturated difference as its
  delta, every candidate count is then cleared, no step is returned from an empty candidate state, and a frame
  never adds candidates to another feed.
- **OA-RPL-101** (proof) From any state the pipeline can hold (every feed with an accepted frame has it at or
  before the clock), one frame that is accepted moves a running clock forward by at most `CLOCK_TOLERANCE_NS`
  (2 minutes), or by at most `FEED_GAP_MAX_NS` (30 minutes) when no other feed has ever had an accepted frame,
  and the state stays consistent with the clock that results.
- **OA-RPL-150** A feed's candidate frames behind the clock continue one run only when each is within the
  tolerance of the one before, in either direction: a genuine step back whose three frames arrive up to a
  second out of order confirms on the third; candidates ahead of the clock continue a run when each is not
  more than the tolerance before the one before and not more than 30 minutes after it. Candidates a day apart
  each start a new run and never confirm.
- **OA-RPL-170** A confirmed step shifts every ADS-B report time by the step (when the report times follow the recorder, see
  OA-RPL-250) as it does the other tables' ages, and marks each aircraft stale (counted in `stale_marked`, counted by `adsb_stale_count`): a forward
  step of an hour keeps every aircraft that was live, and a backward step of ten minutes accepts the next
  genuine reports.
- **OA-RPL-250** A confirmed step is held by the ADS-B table as pending, without moving any report time, until
  the next report settles whether the report times follow the recorder's clock or keep their own: the report's
  lag behind the clock is read both ways, and a reading fits when the report is at most 2 minutes ahead and at
  most 30 minutes behind. If only the first fits, or both and its lag is no larger in size, the held times shift
  by the step; otherwise if the second fits the table's `offset_ns` takes the step and the held times stay. A
  report stamped by a clock that did not step, after a forward or backward step, is applied, not refused out of
  order or too far ahead. Each resolution is counted (`domain_follows_clock`, `domain_kept_own`). The
  offset and the pending step are hashed only when either is non-zero.
- **OA-RPL-251** Ages are measured against the clock minus the offset and the pending step, so a sweep while a
  step is pending evicts nobody the step did not age, however long no ADS-B frame comes.
- **OA-RPL-252** A report that fits neither reading while a step is pending is refused as too far ahead and
  counted, and the step stays pending until a report that fits.
- **OA-RPL-253** Steps before the first report add; the resolution uses their sum.
- **OA-RPL-254** The progress line's replayed span is computed with saturating arithmetic: a stream whose
  clock steps are each representable but whose total span is not does not stop the run.
- **OA-RPL-255** A file is read in pieces of at most `MAX_CHUNK` bytes; its size never sets an allocation.
- **OA-RPL-276** Offline stream advance renews its finite reader allowance only between bounded steps; over input of
  six scan quotas of garbage followed by a valid frame it emits that frame, conserves source bytes, takes at least
  five steps, and no step's measured scan, CRC, copy or compaction work exceeds one quota.
- **OA-RPL-171** A stale mark is cleared only by an accepted update that carries what the row shows: an ADS-B
  report that is accepted, an SFDPS row whose position was not refused as older and that carries a position or
  a flight status. A refused older position, or an SFDPS amendment with neither, leaves the row stale.
- **OA-RPL-172** A TBFM row clears the stale mark only when it carries metering state (a delete, a meter fix,
  a runway, a time or a freeze flag); a row of identity alone does not.
- **OA-RPL-173** The stale marks are part of the state hash, in every table, written only when some row is
  stale so a replay with none hashes as it did.
- **OA-RPL-174** A confirmed step whose size does not fit in 64 bits is not applied: the clock and every age
  are kept, the candidate state is kept as it was, and the step is counted under `clock-step-overflow`.
- **OA-RPL-200** The position time is written only together with a position: a row whose position is absent or
  malformed leaves the flight's position time as it was, whatever `positionTime` it carries, so a later valid
  position older than that row's time (but not older than the held one) is applied.
- **OA-RPL-201** Each flight keeps the timestamp of the newest SFDPS message applied to it. A message older than
  that does not change the flight's status, controlling unit or computer id and is counted as a stale amendment
  (`stale_amendments`). A message with no usable timestamp is
  applied as before and counted (`no_source_time`). The source times and the counters are part of the state
  hash, written only when some flight has a source time or a counter is not zero.
- **OA-RPL-202** A claim on a flight-plan identifier held by another flight succeeds only if that flight's
  newest SFDPS message is older than the claiming message; otherwise the old message does not take the
  identifier, and is counted (`plan_refused_old`). A TBFM update for the identifier links to the owner. A claim
  with no source time (TBFM, or an SFDPS message with no timestamp) takes the identifier as before.
- **OA-RPL-203** A cancelled or replaced NOTAM leaves a tombstone (identity, and the `issued` time of the
  cancelling or replacing notice). A new or replacing notice whose identity has a tombstone and whose `issued`
  time is not later than the tombstone's is refused and counted (`tomb_refused`, an out-of-order row), so a
  redelivery cannot bring it back (a tombstone with an unknown issue time follows OA-NOTAM-029); a cancellation or replacement of a NOTAM not held still leaves a tombstone,
  so a cancellation that arrives first holds.
- **OA-RPL-204** A tombstone is kept until the cancelled NOTAM's end (or cancelled) time if it was held and had
  one, else for seven days of replay time from the cancellation (a redelivery arrives within hours; a week is far
  past any seen), then dropped at the next sweep (`tomb_expired`). A confirmed step of the replay clock moves a
  tombstone held for replay time with the clock (OA-RPL-263).
- **OA-RPL-263** A tombstone's deadline records its basis: the notice's own end or cancelled time (feed time) is
  never moved by a clock step; the seven-day span of replay time is moved by it, forward or back, so a step
  never shortens a tombstone's protection (a redelivered old NEW is still refused after a forward correction
  past the seven days).
- **OA-RPL-264** When a merge or an after-frame hook ends the run with an error, the frame and gzip error
  counts found so far are already in the pipeline's own counts, and the error is still returned.
- **OA-RPL-265** `replay_state_digest` covers the basis of each live NOTAM tombstone's time (a span of replay
  time, or the notice's own end), which decides whether a step of the replay clock moves it: two states
  that differ only in that flag have different digests. Nothing is added while no tombstone is held, and
  `replay_hash` is unchanged.
- **OA-RPL-266** A recording with a monotonic time per frame and a genuine gap (the wall time elapsed is the
  monotonic time elapsed, up to a difference within the clock tolerance of 2 minutes, the frame ahead of the
  clock) is accepted at once at its own time (`Tick::RealGap`): no age is shifted, no row is marked stale,
  and a flight silent for the gap expires under its age limit (an ACTIVE flight after 3 hours), also when
  the first frame after the gap waited seconds in the recorder before it was stamped (OA-RPL-272).
- **OA-RPL-267** A frame whose wall time is far from the clock while the monotonic time elapsed is short
  (a step of +3 hours in 1 second, or a step back) is a step of the recorder's clock: handled by rules
  4 to 6 as before, and counted in `Clock::mono_steps`.
- **OA-RPL-268** A recording with no monotonic time (`OAF1` frames, or `process_frame`) replays exactly as
  before the field existed: the same clock, tables, counters and `replay_state_digest`.
- **OA-RPL-269** `replay_state_digest` covers every time-domain decision (counts, a running hash of each
  decision's kind and elapsed times, and each feed's reference), written only once there is a monotonic
  reference or a decision, so two replays that classify a gap differently differ.
- **OA-RPL-270** The classification at its tolerance: elapsed times differing by exactly
  `CLOCK_TOLERANCE_NS` (2 minutes) are time that passed, one nanosecond more is a step; a monotonic time
  that went back, a frame with none, and a frame behind the clock are not classified as a real gap.
- **OA-RPL-271** Monotonic times are compared only between frames of the same stream: two recordings of the
  same feed from different recorder runs, whose monotonic origins happen to make a gap look genuine, are
  not classified, and `process_frame_mono` and `clock_observe_mono` take the stream. A feed's monotonic
  reference is dropped when a step confirmed by another feed forgets or re-bases its record.
- **OA-RPL-272** The wall time elapsed since a feed's last frame is split exactly into the monotonic time
  elapsed (time that passed) and a step (the rest). A step within the clock tolerance is noise; a larger one
  goes through the candidate run, the vote and the confirmation of rules 4 to 6, and when it confirms the
  ages shift by the step alone (never more than the clock's move), so a gap that is partly a step ages
  every row by the time that passed and translates only the step.
  `MONO_AGREE_TOL_NS` (10 seconds) agree, one nanosecond more is a step; a monotonic time that went back, a
  frame with none, and a frame behind the clock are not classified as a real gap.
- **OA-RPL-273** A cancellation removes the held NOTAM it names only when that version was issued at or before
  the cancellation; a version issued after it is kept and the cancellation is counted (`cancel_stale`, hashed
  only when not zero). Either way the cancellation leaves its tombstone, so the NOTAM held and the tombstone
  issued time are the same in every arrival order of a notice, its cancellation and its reissue.
- **OA-RPL-274** The longitude cover of a wide polygon set (more than half a turn) takes the largest gap between
  neighbouring vertex longitudes from one sort, not a scan of every vertex against every other: the work grows as
  n log n, and the cover equals the pairwise method's.
- **OA-RPL-205** The tombstone table is of fixed size (set when the NOTAM table is made, by default the size of
  the NOTAM table); when it is full the oldest tombstone is evicted and counted (`tomb_evicted`). Tombstones are
  part of the state hash, after the NOTAMs, only when there are some or a tombstone counter is not zero.
- **OA-RPL-206** Programmes whose title or element differ after byte 24 are different programmes: a longer
  identity is kept whole in a fixed pool of cells made at init and compared whole on lookup. A new programme whose
  title or element is over 512 bytes, or for which no cell is free, is refused and counted (`refused_long`,
  reported as a full table); two different identities are never merged.
- **OA-RPL-275** A NOTAM is its series (or `!` and its location when it has none), number and year. A local-format
  row that cancels or replaces names the referred NOTAM by number and year; the referred series is `!` and the
  row's own location, so the cancellation removes that office's NOTAM and not another office's of the same number.

- **OA-RPL-180** Frames reach the clock in merged receive order, so a stream whose times run ahead cannot move
  the clock ahead of another stream that still has frames: a stream walking 119 s per frame beside a stream
  talking every second for 30 minutes leaves the clock never more than the tolerance past the second stream's
  latest frame and never evicts its flight.
- **OA-RPL-181** A forward run of `CLOCK_CONFIRM_FRAMES` candidates is a step with no vote (in merged order
  the other feeds are silent over the gap); a backward run is a step only if the feeds backing the new time
  (the stepping feed and every other feed with an open candidate on that side within the tolerance of the
  frame) are at least as many as those backing the old clock (every other feed with an accepted frame, no
  candidate and a last frame within the tolerance of the clock). A refused backward run is counted in
  `steps_outvoted` and asks again on the feed's next candidate.
- **OA-RPL-182** A feed whose times jump ten minutes back while three others agree is outvoted: no backward
  step, the refusals are counted, and the clock ends with the three.
- **OA-RPL-183** A feed ten minutes behind that speaks first in merge order starts the clock; three feeds that
  agree ten minutes later take it with one forward step.
- **OA-RPL-184** A step back of an hour on every feed at once is one backward step, however the frames
  interleave, with every age shifted (nothing evicted) and the rows marked stale.
- **OA-RPL-185** In a single-feed recording a frame later than the feed's last by at most 30 minutes is
  accepted and the clock follows it, so frames 5 minutes apart move the clock each time with no step, and rows
  age out as time passes.
- **OA-RPL-186** In a single-feed recording a gap over 30 minutes is a confirmed step (the ages carry over the
  pause), as for any run of three candidates.
- **OA-RPL-187** Two interleaved feeds that are both sparse (gaps over the tolerance) do not freeze the
  clock: the feed that speaks first runs alone while the other has no accepted frame, then the clock moves by
  forward steps (11 over 30 frames of each feed, 2.5 minutes apart, trailing the newest frame by under 15
  minutes) with no step back.
- **OA-RPL-188** (proof) A step is returned only for three candidates; a backward step also needs the vote
  (at least as many backers of the new time as of the old clock); a refused backward step is held and
  counted with the run kept at the limit; three forward candidates in a row are always a step; a forward step,
  a backward step, a counted refusal and a lone-forward advance are each reachable.
- **OA-RPL-189** The limit of the single-feed rule: in a single-feed recording one wild frame less than 30
  minutes after the feed's last is accepted (a gap and a glitch cannot be told apart), one more than 30
  minutes after it is held as a candidate.
- **OA-RPL-190** A feed that resumes alone after a pause, with another feed's last frame just before the pause
  (merged order), takes a forward step after three frames: the ages of both feeds' rows are shifted and the
  rows marked stale, not refused.
- **OA-RPL-230** The pipeline's checkpoints are held in a ring allocated at construction (`checkpoint_ring`,
  default 8,640, 24 hours at the default 10 s); when it is full the oldest undrained checkpoint is dropped
  and counted (`checkpoints_dropped` in the summary) and the ring never grows, however many checkpoints
  are recorded.
- **OA-RPL-231** Consumers take checkpoints out with `pipeline_drain_checkpoints`: a run that drains as it
  goes (the `oa-replay` binary, the benchmark loader) drops none, even with a ring of one.
- **OA-RPL-232** `checkpoint_ring` of 0 and a checkpoint spacing under 1 second are refused when the
  pipeline is built (a checkpoint hashes every table, so a shorter spacing would hash on every frame).
- **OA-RPL-233** `replay_hash` is the hash of the table contents; `replay_state_digest` adds the replay
  time, every field of the clock and the sweep and checkpoint cadence state: two pipelines with equal
  content hashes but different clocks (one holding a candidate step) have different digests, and the
  same further frames then step one and not the other. `replay_hash` is unchanged.
- **OA-RPL-234** A failed write of a checkpoint line, the summary or the timing line stops `oa-replay`,
  prints one line on stderr (a closed pipe is named) and exits with status 1; the checkpoint whose line
  failed is not counted as printed.
- **OA-RPL-235** A failing after-frame hook stops `run_streams_with` at that frame and its error is
  returned; no later frame is read.

## Current alert presentation (oa-display)

- **OA-DSP-077** Bounded MSAW markers distinguish caution, warning and protection loss by shape and label, use the matching aircraft's current supplied position, and count off-map and unlocated alerts. Complete validation and list-budget checks precede mutation; a count header retains every alert category,
  and an off-map alert keeps the WARNING and CAUTION counts with `OFF n` (OA-DSP-093).
- **OA-DSP-078** Explicit scene and replay top insets preserve the default 104 pixel view, validate additional reserved header space before allocation, and clip map primitives to the resulting map viewport.

- **OA-DSP-084** Codes 7500, 7600, 7700 and 7400 draw `HIJK`, `RDOF`, `EMRG` and `LLNK` in the alert colour at every
  block detail, including symbol only, and are counted in `emergency_tracks`. Two codes reported for
  one aircraft at the same time keep the highest emergency among them (7500, then 7700, then 7600, then 7400),
  shown as `HIJK?`, `RDOF?`, `EMRG?` or `LLNK?`; a later single code ends the conflict.
- **OA-DSP-085** Every track doubt reaches the data block, at every block detail. The one exception is
  the block of an aircraft in an alert that has no room for all of them, which says that more is not shown.
  - **Tags.** Each tracker doubt reaches the target as its own flag and is drawn as its own tag:
    `CST`, `UNC`, `RADAR?`, `MOV?`, `ID?`, `LQ`, `GND`, `GND?` and `R95?`. A full block also
    carries `CS?` and `REACQ`.
  - **Detail.** A full block is the callsign, the altitude row, the tag line and the Mode A line.
    An altitude-only block is the altitude row and the tag line. A symbol-only target has the tag
    line alone, and no block when it has no tag.
  - **Placement.** A block is placed whole if it fits. Otherwise a full block is shortened to the callsign,
    the altitude with its trend, and the tag line; the others are not shortened. If no form fits, no row
    is drawn, and a block that held a doubt tag or an alert tag leaves a dashed outline of radius 9 px on its
    symbol, in the target colour. A symbol-only target, or a suspended block, with no doubt tag is not placed at
    all, in an alert or not. It has no block, and the tags of an alert are drawn where the traffic build puts
    them beside the symbol, whatever lies there: no block keeps clear of them, and they never go missing.
  - **Placement in an alert.** The block of an aircraft in an alert takes the nearest clear place at any
    distance. A full block has more forms, tried in this order, all with the row of alert tags above: the callsign,
    the altitude and every doubt tag; the same with only the doubt tags about the altitude; the altitude and
    those tags; the callsign alone. An altitude-only, symbol-only or suspended block is drawn whole or not at all.
    Shorter forms of these were measured on the recorded hour and put more leader lines through blocks than
    OA-DSP-149 allows.
  - **Doubts about the altitude.** `CST`, `OLD nn`, `OLD?`, `RADAR?`, `MOV?`, `2AC?`, `LQ`, `ADR?` and `POS?`:
    the altitude is not a fresh report, or its report may be wrong or another aircraft's. `RADAR?` (a plot of the
    aircraft's own address outside the gate round its track, position and height together) and `POS?` (OA-REG-106)
    both say that radar contradicts the reports the altitude comes from. An altitude is never drawn
    without the ones the block holds. An altitude that is not known is not kept in the callsign's place.
  - **Mark.** The last row of a shortened block of an aircraft in an alert ends in `»`, in both halves of the
    flash: more of the block is not shown. The mark is part of the box a place is looked for, and nothing
    else on the scope draws it. `ISR` is no row of the block and takes none of its room (OA-DSP-181), so an
    altitude the block shows stays. It stands after the mark on the row of doubt tags, or under the last row. A
    block shortened past its row of doubt tags has no `ISR`; the aircraft is counted in `ISR n, m NOT SHOWN`.
  - **Cost.** Counted in 25 made-up scenes of 400 aircraft on 800 by 600 px, 3,350 of them in an alert,
    against the placing before a block with an alert had these forms (its on half of the flash). With full
    blocks 2,668 of the 3,350 have no block (2,894 before), 25 have one without the altitude (397) and 657
    show the altitude (59); of the 6,650 others 372 have a block (424). With altitude-only blocks
    nothing changes: 2,252 have none, 1,098 show the altitude, and of the others 1,684 have a block. A test run
    on request prints the counts for 50 to 400 aircraft (`tools/oa-regional-measure/tests/alerting_blocks.rs`).
    On the recorded hour, where every block is altitude-only and the view is 1,600 NM, the block-frames of
    aircraft in an alert are 703,914 in the on half of the flash and 703,696 in the off half. With the
    altitude: 19,222 and 19,052 (19,231 and 2,665 before). A block of an aircraft with no altitude: 3,120 and
    3,126 (3,114 and 2,707). No block: 681,572 and 681,518 (681,569 and 698,120).
    An alerting block that keeps its room in the off half takes places from others: aircraft without an alert
    show the altitude in 100,629 and 100,735 block-frames (100,617 and 101,134), 399 fewer in the off half.
  - **No block in an alert.** Such an aircraft shows its symbol and the dashed outline round it, which is in the
    target colour, does not flash and does not say that there is an alert, and it is one of the `<n>` of
    `DATA BLOCK +<n> NOT PLACED`. No alert tag, callsign or altitude stands at the symbol. A conflict
    alert has its line and list row and a terrain warning its marker and list row apart from the block
    (OA-DSP-090, OA-DSP-091, OA-DSP-095). The strip names at most the first three aircraft with `ALT` and the
    first three with `RTE` and with `SUA`, longest raised first, and counts the rest as `+n` (OA-DSP-118, OA-DSP-126,
    OA-DSP-202), so a fourth is counted and named nowhere. The report says that such an alert is presented by the strip
    alone (OA-DIF-054), and that it is not drawn when its line is not whole on the row.
    On the recorded hour an aircraft in an alert has no block in 681,572 of the 703,914 block-frames of the on half,
    97 in 100, at a range where thousands of symbols lie under each block.
  - **Counts.** Blocks not placed are shown as `DATA BLOCK +<n> NOT PLACED` and blocks shortened as
    `DATA BLOCK +<m> DECLUTTERED`, each also in the warnings. A shortened or unplaced block is
    drawn whole again when the obstruction goes.
- **OA-DSP-086** The vertical trend follows the altitude: an up arrow at or above 500 ft/min, a
  down arrow at or below -500 ft/min, nothing between, and `?` when the rate is unknown. The shell
  passes a known rate and marks every other one unknown. An arrow is written whole or refused
  whole.
- **OA-DSP-087** The data block never shows an altitude above the measured one: altitude is rounded
  down to the lower hundred feet (4,949 and 4,950 ft show `049`, 5,000 ft shows `050`, -1 ft shows
  `-01`), in the stored row as on the block.
- **OA-DSP-088** The block shows `GND` while the aircraft's ground report is under 15 s old. It
  shows `GND?` once that report expires, after a ground report and a position at one source time,
  and after a contradicted ground report (OA-REG-022). `GND?` stays until a later airborne
  position clears it or a later ground report shows `GND`; it does not expire. Ground state from
  the session replaces only the target's two ground bits. A fresh ground report for an address with
  a live airborne track also stops that track's airborne extrapolation (OA-TRK-454): the track
  stays where the report found it, at no speed, with the ground state above, for as long as ground
  reports keep coming, and ends by the drop rule when they stop. A ground report of an address
  with no airborne track starts none (no surface tracking).
- **OA-DSP-089** Banner rows are real conditions only, ordered unavailable, then degraded, then
  the rest. Area proximity and approach path, which this build does not provide, take no row while
  they have never reported and are named once on `NOT PROVIDED: AREA PROXIMITY, APPROACH PATH`; one
  that reports or is inhibited keeps its row.
- **OA-DSP-090** Doubt on an alert is drawn without widening it. A doubted MSAW marker has its outer ring
  dashed, with the same pixel bounds as a solid one; a doubted CA pair has a dashed connector between
  the aircraft, labelled `CA`. The first 64 doubted connectors of a frame are dashed.
- **OA-DSP-091** The CA list has one row per active pair, `<A>/<B>` (callsign, or the address), `?` for
  doubt, and `OFF MAP`, `NO POSITION` or `SUPPRESSED` when the pair is not drawn. Its heading is
  `CA <n>`, with `(+k NOT LISTED)` for rows that do not fit (with a position known, OA-DSP-203). Doubted pairs drawn solid past the dash
  cap are shown as `CA DOUBT NOT DASHED <n>` in the alert colour.
- **OA-DSP-092** The frame shows `DATA hh:mm:ss AGE n S`, the newest track update and its age, in the
  alert colour at and after the frozen limit, at the same instant as `PICTURE FROZEN`. No update, or
  one dated in the future, is never shown as fresh.
- **OA-DSP-093** An off-map MSAW alert keeps the WARNING and CAUTION counts in the heading and adds
  `OFF n`; `PARTIAL` is used only for alerts lost for another reason.
- **OA-DSP-094** In lost-surveillance mode the scope draws `SURVEILLANCE LOST` at three times the base
  text size, centred in the scope area; text that does not fit refuses the frame.
- **OA-DSP-095** The MSAW list, headed `LA <n>`, has one row per retained open alert: callsign or
  address, WARNING, CAUTION or LOST, `?` for doubt, and `OFF MAP` or `NO POSITION`. It lists alerts
  in the engine's order (severity, sooner time to impact, longer open, address; where a marker stands is no key; with a position known, OA-DSP-203); rows that do not fit are counted as `(+k NOT LISTED)`.
- **OA-DSP-096** Status-strip notices that share a row are joined with ` | ` in the alert colour and
  fit within the profile's minimum width.
- **OA-DSP-097** Track-loss notices (`TRACKS NOT SHOWN`, `ALERT TRACK LOST`, `DATA BLOCK +<m>
  DECLUTTERED`) have their own strip row below the notice row, so no notice shares a row with
  `NOT PROVIDED` or the data age. The row holds 119 characters, which fits the strip's 1,200-pixel
  minimum width (at its 8 px size the row ends at 962 px). The strip reserves the top 284 rows (280 until the safety row
  was raised from 8 to 10 px, OA-DIF-030).
- **OA-DSP-098** A target whose flight plan is not shown although one claims it carries the tag
  `FP?`: two or more claimants decide the address (OA-REG-002), the plan's identity does not match, or the lookup
  was refused. A target with no plan, a matched plan that is shown, or a matched plan that is not
  active takes no `FP?`. The tag follows `ID?` in the tag order, at every block level.
- **OA-DSP-099** A target whose newest contributing measurement is 30 s old or older carries the
  doubt tag `OLD` with its age in whole seconds, shown `99+` from 100 s. A target whose measurement
  time is missing, later than the frame time, or not computable carries `OLD?`. The age is measured
  from the last measurement applied to the track, never from the predicted state time. Neither
  mark changes conflict alert evaluation or track retirement. The stand-alone replay takes the time
  from the tracker's own output column (OA-TRK-430), so a report the tracker refused never makes a
  track look fresher; a row with no such time shows `OLD?`, and the newest measurement heard from the
  address stands in only for a table that has no column.
- **OA-DSP-100** Each target's data block rows are the rows the traffic build wrote for that target,
  recorded while it draws them, never found by screen position. Targets at any spacing, including
  exactly one block row apart in a column, keep their own rows through declutter, and a frame with
  stacked targets is drawn, never refused. A recorded span that does not cover block text is
  refused as a damaged display list.
- **OA-DSP-101** Both aircraft of a conflict-alert pair carry a red `CA` at the top left of their
  data blocks, and an aircraft with a terrain warning carries `LA`; an aircraft with both shows them
  on one row. In a live frame an unacknowledged tag flashes at 1 Hz, on and off for 500 ms each, and
  an acknowledged one is solid. A still, a report or a source with no clock draws every tag solid.
  A tag that is out leaves its place blank, so the block has the same rows, size and place in both
  halves, and an aircraft with an alert whose block has no place keeps its dashed mark in both.
  The tag shows at every block detail, the limited block included. The regional session draws the
  tags from its open alerts. It has no acknowledge input, so a tag flashes until its alert closes,
  on for one frame and off for the next.
- **OA-DSP-102** A full data block reads callsign, altitude line, state tags when there are any,
  computer ID and groundspeed, then Mode A code. The computer ID is three characters from
  `23456789ABCDEFGHJKLMNPQRSTUVWXYZ` (no 0, 1, I or O), fixed by the aircraft address, so it never
  changes while the track lives; two addresses can share one. The groundspeed is three digits of
  knots; a faster one is marked and counted.
- **OA-DSP-103** The altitude line is in hundreds of feet. With no assigned altitude it is the
  reported altitude and its trend. With one it follows ERAM: `350C` within 200 ft of the assigned
  altitude; `350↑280` or `350↓380` when approaching it from below or above; `230+253` or `230-253`
  once the aircraft has passed through it climbing or descending at 500 ft/min or more away from it;
  `100T253` for an interim altitude; `X` with no reported altitude. An unknown rate is read as
  approaching, never as passed. The 200 ft and 500 ft/min values are placeholders until sourced.
  The regional session takes both altitudes from the corroborated flight view; a flight without one
  keeps the plain form.
- **OA-DSP-104** A track the position owns is drawn in white with a full block. A track another
  position owns is drawn in green with a limited block (callsign, altitude line, state tags, alert
  tag and emergency word). A track of unknown ownership is drawn in green with a full block, the mark `*` after
  its first line (FAA-HF-STD-010A 5.2: colour is never the only code) and counted as unowned. Opening a limited block to the full one is not yet built. The regional session
  marks ownership only when its profile names the position the scope is (`scope_unit`), from the
  owner in the corroborated flight view; a handoff changes the mark on the next frame. The profile
  names none by default, no command sets it, and then the frame does not depend on who owns a flight.
- **OA-DSP-105** Each data block hangs from a leader with a direction (N, NE, E, SE, S, SW, W, NW or
  centred above the symbol) and a length of 0 to 3 (6, 14, 22 and 30 px out), with a line from the
  symbol's edge to the block when the length is not 0 and the block is not centred. East, length 1 is
  the default. The style sets every block's leader and a block's own leader replaces it. Blocks are
  placed by a fixed height, so a block that gains a tag row does not move.
- **OA-DSP-106** The declutter chooses each block's leader so blocks do not cover one another or
  another symbol. Leaders the controller set are kept and placed first. A block keeps the direction it
  had in the previous frame while that is still clear; otherwise it takes the first clear direction in
  a fixed preference order at the style's length, or the one that covers least. At most 2,048
  targets on the map are placed; the rest keep the style's leader. Its result equals a plain model
  that compares every pair.
  A block is kept clear by its measured extent, the width of its longest row and the height of its
  rows, when the caller measures the frame first (`block_sizes`, `declutter_leaders_sized`), and by a
  nominal 60 px box otherwise. `block_row_overlaps` counts the pairs of blocks whose text rows
  intersect, the frame check for blocks; the replay tool prints it. A direction cannot clear blocks
  that are denser than the screen holds: those pairs remain and are counted.
- **OA-DSP-107** A controller screen shows no developer readouts. The hidden-detail distance, the
  dropped-label count and the not-placed alert are drawn only with the diagnostics switch
  (`--diagnostics`), off by default; the replay refuses it together with a raw witness, whose pixels
  it would change. The velocity vector is its own control, 0 to 30 minutes of flight, apart from the
  leader.
- **OA-DSP-108** The coast list sits at a fixed place, the left edge of the map just under the legend
  strip. It always shows the heading `COAST n`, then up to 8 coasting tracks by callsign (or address)
  and time since their last update, least time first, and `+n MORE` for the rest. A track is listed
  for 300 s from its last update, up to and including the stale time. A track whose time since update
  is unknown is listed with `--:--`. A track left out for want of room is counted. The stand-alone
  replay and the operator console draw the list. On the console it stands below the areas reserved
  for the alert lists, so it never moves when an alert appears, and a frame too small to hold it is
  refused by name when the session starts. The other session profiles do not draw it.
- **OA-DSP-109** The status area sits at the top right, just under the legend strip, right-aligned,
  in six fixed rows: time, range, altimeter, altitude filter limits, surveillance state, and the
  count of tracks of unknown ownership. The rows never move or change number, and a value that is not
  known is written as dashes, never left out or shown as a normal value. The stand-alone replay and
  the operator console draw the area. On the console it stands below the areas reserved for the
  alert lists. The other session profiles do not draw it.
- **OA-DSP-110** The legend's third row is a colour key, each entry drawn in the colour it names:
  owned track white, other track green, low boundary dashed. The alert entry is written in the text
  colour, so the alert colour appears only where something needs attention.
- **OA-DSP-111** A track with a single kind of surveillance says so in its symbol's form, not its
  colour: ADS-B only adds a 3 px tick above the symbol and beacon replies only a tick below it, inside
  the space kept clear around the symbol. A track with several sources, or an unknown one, keeps the
  plain symbol.
- **OA-DSP-112** The flight the operator selected has one ownership line, read from the flight
  table and never from a transport acknowledgment: `FLIGHT <callsign> OWNER <unit> | CURRENT`,
  `OFFERED TO <unit>`, `ACCEPTED BY <unit>`, or an offer refused as stale for its frame. An owner or
  handoff in doubt, an owner never stated, a unit that cannot be drawn and a flight no longer held
  read `OWNER <unit>?`, `OWNER ?`, `OWNER NONE`, `HANDOFF ?` and `NOT IN VIEW`, never a missing line.
  The offered and accepted phases have colours of their own, lavender and the FAA Magenta of
  FAA-HF-STD-010A Table 5.13.1-I, each at least 28 apart in CIELUV (5.7) from every map and alert
  colour and from each other, and the words `OFFERED TO` and `ACCEPTED BY` carry the phase without colour (5.2).
  The line follows the flight across frames until another is selected, the operator deselects, input
  is lost or the flight is gone; commands still need a fresh selection. It is an overlay only: a frame
  without a selection is the same bits, and a line that does not fit is left out and reported.
- **OA-DSP-113** The static map layers (rings, airways, boundaries and symbols, below the text
  layer) are drawn once into a cached background and copied under each frame, and the display list
  is grouped by table and layer so each primitive is visited once. Every frame's pixels equal the
  uncached raster. The background is reused only while both the key (frame geometry, view, model
  identity) and a hash of every static primitive match; any change to either, or a key holding a
  NaN, redraws it. A list or buffer the cache cannot serve is drawn uncached with the same pixels,
  a refused list leaves the buffer and background untouched, and a checkpoint starts cold. Only
  the layers the list marks as used are drawn, whole or cached. Every table is allocated once; a
  frame allocates nothing.
- **OA-DSP-114** A range and bearing line joins two targets, or a target and a fixed point given in
  degrees, and reads `nn.n NM bbbT`: geodesic distance to 0.1 NM and true bearing in whole degrees,
  labelled T because no magnetic variation is held. A separation readout joins two targets and reads
  `MIN n.n NM m:ss`, the closest approach on both tracks' current ground velocity in the plane at
  the first target and the time to it; targets moving apart read their distance now and `0:00`, a
  missing velocity reads `MIN NO VEL`, and a time past 3,600 s reads `60:00+`. Both follow their
  targets every frame. Readouts are placed at the line's midpoint on the first of 9 rows each side
  that meets no other readout and no text already on the list, so no two readouts overprint and
  none covers a data block; one that finds no clear row is drawn at the midpoint and counted.
- **OA-DSP-115** A halo is a true-scale circle of 0.1 to 100 NM, in tenths, around one target,
  following it; a second halo on the same target replaces its radius. The history trail shows the
  last 0 to 10 positions per target, set by the controller (default 5), from the next frame.
- **OA-DSP-116** A quick look names a unit, a sector or both (up to 8 letters or digits) and gives
  every flight owned there a full data block from the next frame, at any facility, when its flight
  view is corroborated; it never overrides identity, and an uncorroborated or missing view keeps
  its reduced block. In the regional session every corroborated flight under way has the full block
  in the frame at any facility, under quick look or not. **Not yet built:** a display that knows its
  position draws a flight of another position limited (OA-DSP-104), under quick look too.
- **OA-DSP-117** The controller tools are entered from the console and the device console (`RBL`,
  `HALO`, `SEP`, `TRAIL`, `LOOK`, `CLEAR`) and held in bounded tables: 4 lines, 4 halos (one per
  target), 4 separation readouts (one per pair) and 2 quick looks. A full table or a bad value is
  refused with its reason and changes nothing; a repeated entry adds nothing; each entry is
  journaled. A tool whose target is off the scope is kept and counted as lost. The console row of such an entry adds ", TARGET NOT ON SCOPE" (either end of a line or readout); the row for targets on the scope is unchanged. The tools draw in
  their own layer from palette colours and never read or change alert output; with no tool active
  the frame is the same pixels.
- **OA-DSP-118** An aircraft that was level at its assigned altitude, or at its interim altitude when
  it has one, and then leaves it carries a solid red `ALT` on its data block, beside `CA` and `LA` and
  never in place of them.
  - **Tolerance.** 200 ft when the altitude it is judged against is from FL290 to FL410, both
    included, and 300 ft at any other altitude (ICAO Doc 4444, 8.5.5.1.1 and 8.5.5.2.1). An
    aircraft exactly at the tolerance is within it.
  - **Decision.** It runs once for each track update. The aircraft is level once it has been within
    the tolerance on at least 3 updates in a row and at least 15 s have passed from the first of them
    to the latest, whichever is the greater (ICAO Doc 4444, 8.5.5.2.5). Time is the update's own
    measurement time. An update outside the tolerance before then starts the count and the 15 s
    again, and an update stamped earlier than the first counts as no time passed. Once level, two
    updates in a row outside the tolerance and not moving toward the altitude raise the tag.
  - **Clearing.** The tag clears when the aircraft is back within the tolerance or the altitude it is
    judged against changes. A climb or descent to a new altitude raises nothing, and an update with
    no altitude neither raises nor clears.
  - **Limits.** The two updates that raise the tag are our own value, since no published source gives
    one: it warns early and ignores a single stray update, and its nuisance rate on recorded hours is
    still to be measured. The tag's text is our own choice. Only an aircraft with a corroborated
    flight view is judged, and not while its assigned or
    interim altitude is in doubt (OA-FLT-045). Tagged blocks are counted
    (`altitude_deviation_tracks`). The tag is display only and reaches no alert decision.
  - **Row rule.** (OA-DSP-118, OA-DSP-125, OA-DSP-126 and OA-DSP-202 share it, in one function). Whenever a raised `ALT`, `RTE`
    or `SUA` line or the holds notice is on the track-loss row, the parts stand in this order: the log lines, `ALT`, `RTE`,
    `SUA`, the holds notice, `RTE ENDED .. ROUTE CHANGED`, `ROUTE CHECK n PUT OFF`, then the other notices in today's order. The
    log lines, a lost alert track, `ALT`, `RTE`, `SUA` and the holds notice are never dropped. The row is made by the first
    step that fits it: everything in full; the parts that may give way dropped, last first, with `+N MORE NOTICES` last,
    `N` being exactly the parts dropped; whole names taken off `SUA`, then `RTE`, then `ALT`, down to `+n` on
    each; last, the lost alert, `ALT +n`, `RTE +n`, `SUA +n`, the holds notice, the count and the log lines in that order, cut at the
    end of the row. A row with none of the four goes through the old code unchanged.
  - **Strip.** Whenever the alert is raised, the track-loss row also names the aircraft, up to 3 by the ident the data
    block uses and then `+n`: `ALT UAL12 AAL345 DAL8 +2`. Longest raised first, then by address. It is drawn whether or
    not a block is drawn, so an aircraft whose block is not drawn is still named. It stands before the route line
    (OA-DSP-126), is cut at whole names to what the row and any lead line leave, and leaves the put-off count whole. It
    goes when the alert does. A frame without a raised alert is as before.
- **OA-DSP-119** Two or more tracks of one frame with the same discrete Mode A code, each observed
  within 30 s, carry `DUP` and are counted (`duplicate_code_tracks`), on the map area or off it.
  - **Not duplicates.** Codes ending in 00, and 1200, 1202, 1203, 1255, 1277, 7500, 7600 and 7700,
    which many aircraft may share (FAA JO 7110.66H and JO 7110.65BB).
  - **Limits.** The 30 s is a placeholder and the text `DUP` is our own choice. The mark changes no
    association, and a frame without a duplicate is the same as before the mark existed.
- **OA-DSP-120** A converging-runway ghost is the point on the other approach at the aircraft's own distance back
  along the course and its own signed lateral offset (right of the course is positive), plus the stagger distance
  when that mode is chosen. This is a library (oa-terminal-aids): the regional session runs it on each frame when the
  run gives a CRDA config (OA-FLT-064, OA-DSP-130), which draws it.
  - **Region.** There is a ghost only when the aircraft is inside its own approach's region, both edges included.
    Otherwise there is none. The ghost is not tested against the other region.
  - **Refusals.** A value that is not finite or is out of range is refused by its own name and counted, never
    reported as no ghost. The checks are in the order position, own approach, other approach, mode.
  - **Limits.** The region sizes, the limits and the stagger are the caller's. They are our own, not FAA values.
- **OA-DSP-121** On one final, each aircraft but the nearest the threshold is compared with the aircraft next ahead of
  it by distance, and the pair is reported as clear, below its required separation now, or below it within the
  horizon at the current closure rate. Exactly the requirement is not below it.
  - **Order.** Aircraft at the same distance are ordered by a key the caller gives, so the input order never
    matters. Two with the same key are refused.
  - **Capacity.** 16 aircraft are accepted and a seventeenth is refused and counted, never left out.
  - **Limits.** The caller gives the required separation of every pair used and the horizon; there is no wake
    table here. Only the aircraft next ahead is compared. A requirement behind a heavier aircraft further ahead is
    not checked, so the caller must not treat a clear pair as clear of all wake. The regional session runs it, with the wake table, when the run gives a wake config (OA-DSP-155 to OA-DSP-158).
- **OA-DSP-147** The wake table (oa-terminal-aids, `wake`) gives an aircraft type designator's wake category and a pair
  of categories' required separation in trail on approach, from FAA Order JO 7110.65BB CHG 2: paragraph 5-5-4
  subparagraph h and its TBL 5-5-2 (Wake Turbulence Separation for On Approach), with the categories of the Pilot/Controller
  Glossary entry AIRCRAFT WAKE CATEGORIES. The table is the printed one cell for cell, in tenths of a nautical mile
  (3.5 NM is 35), and a blank cell is no wake minimum, not zero miles to give. Exactly one NM is 1,852 m.
  - **Types.** The category of a designator is the CWT column of FAA Order JO 7360.1K (12 June 2025), Appendix A,
    read by `tools/gen_wake_types.py` into `wake_types.rs` (2,645 designators: A 2, B 16, C 12, D 41, E 2, F 143, G 97,
    H 185, I 2,147), and the edition and the SHA-256 of its PDF are in the file. JO 7360.1K paragraph 2-11 defers the
    definitions of the CWT categories to JO 7110.126, which JO 7110.65BB incorporated for terminal facilities with
    the same nine categories A to I; the Glossary's A388 (Category A) and all B757 (Category E) agree with the CWT
    column, and the table's A to I are those of TBL 5-5-2. A designator the order lists with no CWT (46) or does not
    list is "not in the table" (UK-010), and a flight with no type is "no type". Neither is treated as a small
    aircraft, as a large one or as having no minimum: the answer for a pair with either is the reason (`NoType` before
    `NotInTable`) and the caller counts it.
  - **Log.** `table_text` writes the order's SHA-256 and the minima in a fixed text so that a log can record its digest (OA-DSP-148).
  - **Limits.** The table holds the leader rows A to F and follower columns of TBL 5-5-2 only, and no figure of
    JO 7110.65 TBL 5-5-1 (directly behind), which applies to other cases.
- **OA-DSP-148** A run records the digest of the wake table it read its minima from, and a replay under another table is
  refused. The digest is the SHA-256 of `wake::table_text` (the SHA-256 of the order the types are read from, then the
  nine rows of minima in tenths of a nautical mile), so a change to any figure, to a blank cell or to the edition of
  the order changes it.
  - **Log.** It is the second field of input record 36 (OA-DSP-155), after the config's digest. A replay whose build
    holds another table is refused at that record naming both digests; the config's digest is checked first.
  - **Tests.** `wake_session_tests.rs` (the digest is that of the table's text, and a log under another table is
    refused naming both).
- **OA-DSP-122** Every text role of the scope can take its size from a viewing profile of pixel pitch and viewing
  distance, and the row pitches and anchors follow the size. With no profile every picture is byte for byte today's.
  - **Fit.** Each row kind states the width and height it needs, a frame one pixel under either is refused, and the
    refusal names the first such row with what it needs and has. At today's sizes and at 17 px a frame exactly at the
    limits holds every placed row unclipped and apart.
  - **Limits.** The free-standing safety banner states no need. The session takes the profile through OA-DSP-127; the
    older per-profile fields of the session still refuse a profile while rows do not follow it, naming them.
- **OA-DSP-123** Display brightness is a session setting from 70 to 100 percent in steps of 5. A value below the floor,
  above full or off a step is refused at startup by name. Absent and 100 leave every frame byte for byte as it is. At
  70 the weakest safety text keeps 3.15:1 against the dimmed background.
- **OA-DSP-124** Status text gives way to an alert. The `SURVEILLANCE LOST` notice is drawn centred, or, when a row of a
  conflict or terrain alert list, of the coast list or of the status area stands where it would be drawn, below the
  lowest such row, and again below any row it then reaches. The rows never move.
  - **Overlap rule.** A row is stood where the notice would be drawn when the ink of the row and of the notice overlap.
    The ink of a text row is its padded bounds less their 2 px margin on each side, so the padded boxes of the notice
    and a row may touch or overlap while their ink stays apart. Before the strip's minimum frame was 1,200 px wide (OA-DIF-030) the notice's box touched the conflict list's
    by 1 px with the ink 3 px apart at 962 x 600. The status area's rows are 36 characters wide and reach in under the centred notice
    on a frame narrower than about 1156 px, which the session no longer takes; where such a frame is drawn the notice goes below them, and the least frame height keeps room for it
    there (the status rows' end, 2 px, 2 px of padding, the unit's height and 2 px).
  - **Step line.** The notice is two lines drawn as one unit: the `SURVEILLANCE LOST` word at 24 px, unchanged, and
    `REPORT TO TECHNICIAN` directly under it at the banner's 12 px, centred on the same column, in the same alert
    colour, its top 31 px under the word's top (the word's 24 px and a 7 px gap). A row covered by the ink of either
    line moves the whole unit below it, and again below any row it then reaches. The unit stays centred where there is
    no room below, as the word alone did.
  - **Small frames.** Where there is no room below the rows the notice stays centred over them. It is never left out, and
    a frame is never refused for it.
  - **Refused entries.** A QUIT the console cannot honour is refused on the console row with its reason, and the session
    goes on. The same holds for the other limits of the console (OA-REG-082).
  - **Check.** Tests list every overlap of text, boxes and alert rings of different owners in worst-case frames from
    1200 x 604 to 1920 x 1080. No other text covers an alert in them.
  - **Open.** A data block can be drawn over the stamp line, and an alert mark can stand under an alert list row. The
    first needs a change to two pinned pictures, so it waits for the owner.
- **OA-DSP-125** The strip says when a hold needs the controller: on the track-loss row, after the `ALT` and `RTE` lines, in the
  alert colour. The notice is read once per frame cutoff, at the cutoff's session clock, by one copy of the table and
  one sort of at most 1,024 holds, and not at all while the table is empty.
  - **When it shows.** Only when the run gave the hold limits and the table holds at least one hold and an EFC has
    passed (the clock is at or after it), or a flight with a hold has left the flight table, or an aircraft nears the fix
    of a hold with no EFC or altitude entered (OA-FLT-087), or the library refused the list. Otherwise there is no row. Holds that are due or ahead give none: they are in `HOLDS` only, which also
    shows the row `HOLDS n EFC PASSED p DUE d [FLIGHT GONE g]` on the console row.
  - **Text.** `EFC PASSED p`, `HOLD FLIGHT GONE g` and the row of OA-FLT-087, only the parts that apply, joined by a space. A refused list is
    `HOLD LIST NOT SHOWN: ` and the reason, and the session goes on.
  - **Cut.** The row holds 119 characters shared with the other notices. **The row rule** (OA-DSP-118, OA-DSP-125, OA-DSP-126 and OA-DSP-202 share it, in one function). Whenever a raised `ALT`, `RTE`
    or `SUA` line or the holds notice is on the track-loss row, the parts stand in this order: the log lines, `ALT`, `RTE`,
    `SUA`, the holds notice, `RTE ENDED .. ROUTE CHANGED`, `ROUTE CHECK n PUT OFF`, then the other notices in today's order. The
    log lines, a lost alert track, `ALT`, `RTE`, `SUA` and the holds notice are never dropped. The row is made by the first
    step that fits it: everything in full; the parts that may give way dropped, last first, with `+N MORE NOTICES` last,
    `N` being exactly the parts dropped; whole names taken off `SUA`, then `RTE`, then `ALT`, down to `+n` on
    each; last, the lost alert, `ALT +n`, `RTE +n`, `SUA +n`, the holds notice, the count and the log lines in that order, cut at the
    end of the row. A row with none of the four goes through the old code unchanged.
    The holds notice stands before the other notices. A frame with no holds notice is cut as it always was.
  - **Unchanged.** Without the limits, with no hold, or with holds none of which has passed, gone or been told of by OA-FLT-087, every frame is
    byte for byte what it was. No row or byte reservation is added.
- **OA-DSP-126** An aircraft whose route conformance alert is raised (OA-FLT-062) carries a solid red `RTE` on its data
  block, after `ALT`, beside `CA` and `LA` and never in place of them. It is drawn only when an alert is raised, so a
  frame without one is the same pixels as before.
  - **Status.** Whenever a route alert is raised, the track-loss row names the aircraft, up to 3 by the ident the data
    block uses (the callsign, else the address) and then `+n` for the rest: `RTE UAL12 AAL345 DAL8 +2`. Longest raised
    first, then by address. It is drawn whether or not a block is drawn, so a hidden or unplaced block cannot hide an
    alert. Its place on the row follows the row rule. When an alert ends because
    the route was amended, the next cutoff's row says `RTE ENDED UAL12 ROUTE CHANGED`, once. When flights were put off,
    `ROUTE CHECK 40 PUT OFF` follows. With the feature off, or nothing to say, the row is as before.
  - **Row rule.** (OA-DSP-118, OA-DSP-125, OA-DSP-126 and OA-DSP-202 share it, in one function). Whenever a raised `ALT`, `RTE`
    or `SUA` line or the holds notice is on the track-loss row, the parts stand in this order: the log lines, `ALT`, `RTE`,
    `SUA`, the holds notice, `RTE ENDED .. ROUTE CHANGED`, `ROUTE CHECK n PUT OFF`, then the other notices in today's order. The
    log lines, a lost alert track, `ALT`, `RTE`, `SUA` and the holds notice are never dropped. The row is made by the first
    step that fits it: everything in full; the parts that may give way dropped, last first, with `+N MORE NOTICES` last,
    `N` being exactly the parts dropped; whole names taken off `SUA`, then `RTE`, then `ALT`, down to `+n` on
    each; last, the lost alert, `ALT +n`, `RTE +n`, `SUA +n`, the holds notice, the count and the log lines in that order, cut at the
    end of the row. A row with none of the four goes through the old code unchanged.
  - **Limits.** The text `RTE` is our own choice. The tag is display only and reaches no alert decision.
- **OA-DSP-202** Whenever a special use airspace alert is open, the track-loss row names the aircraft, up to 3 by the ident
  the data block uses (the callsign, else the address) and then `+n` for the rest: `SUA UAL12 AAL345 DAL8 +2`. Longest
  raised first, then by address; an aircraft with alerts for more than one volume stands once, at its longest. It is drawn
  whether or not a block is drawn, and its place on the row follows the row rule. The display makes the line from the
  alerts of the frame: the frame has no strip piece for it, and no byte of a frame changes.
  - **Hazard.** HZ-DISPLAY-003.
  - **Tests.** `crates/oa-reference-display/tests/placement.rs`; `crates/oa-reference-display/src/strip_row.rs`.
- **OA-DSP-203** On a scope with a sector config and a position named (OA-FLT-063), the conflict list, its Mode C intruder
  rows and the terrain list have the position's own alerts first within each grade (terrain: warnings and lost protections,
  then cautions; intruders have no grade). The order is otherwise the written one (OA-DSP-091, OA-DSP-095), and an alert of
  a higher grade stands above one of a lower grade whoever owns it.
  - **Its own.** The position holds the owner sector of an aircraft of the alert, is handed it, or is a party to a point-out
    of it. Doubt counts as its own: an owner or hand-off in doubt, several flights at the address, or a match by code that
    is not confirmed. So does an alert none of whose aircraft has a stated owner, since no other position would take it.
    An aircraft stated to belong to another unit, in the config or not, is not the position's.
  - **Nothing is hidden.** Every alert is in the frame, marked at its aircraft, sounded and reported as without a position;
    the alerts of others take the rows left. A list with more alerts than rows says how many of those left off are the
    position's: `CA 14 (+6 NOT LISTED, 1 YOURS)`. The sounds of a frame are stated in the order of its alerts.
  - **Unchanged.** With no sector config or no position the frame and the picture are those of a session without them.
  - **Why not the position's alone.** An alert whose owner is wrong in the flight data would leave the list of the controller
    who has the aircraft. The rule is ours: no FAA text we have read states which sector's list an alert is in.
  - **Hazard.** HZ-DISPLAY-003.
  - **Tests.** `tools/oa-regional-session/src/alert_position.rs`; `tools/oa-regional-session/src/operator_crowded_tests.rs`;
    `crates/oa-reference-display/tests/alert_lists.rs`.
- **OA-DSP-127** The regional session and the scope replay take an optional position profile (`--position-profile FILE`: lines
  `pitch_um`, `distance_mm` and `brightness_pct`, the first two required). Without one every frame, log and digest is
  today's byte for byte.
  - **File.** At most 512 bytes and 16 lines. A line that is not `key value`, an unknown key, a repeated key or a value that
    is not a plain decimal number of its type is refused with its line number. Ranges are those of the viewing profile and
    the brightness steps, refused by name.
  - **Startup check.** Before the first frame the frame's real size is held against the sizes the profile gives. A frame
    that cannot hold a row is refused, naming the row, what it needs, what the frame has and the largest data block size
    that would fit, or saying that not even today's sizes fit. A session that has drawn a frame refuses a profile with its
    reason and goes on; a running session never stops for a size.
  - **Reach.** The sizes reach the data blocks and their notices, the strip rows and notices, the safety lines, the lost
    notice, the legend and map labels, the ownership line, the status area, the final-monitor and terrain markers and the
    conflict-alert status line, and the data block row pitch. Rows with no size in the library (the
    stamp line, the raw display and the controller-tool and interaction rows) stay at today's sizes and are named here.
  - **Log.** The session's input log carries the profile as record 25, once before the first cutoff, so a replay gives the
    same frames.
  - **Command line.** `--position-profile FILE` and `--frame-size WxH` (the session's own 1200 x 604 frame when absent).
    A profile on a frame that cannot hold its rows is refused before the first frame. The position is applied through
    the log record when the run has a log; a replay takes it from the log and is given the same `--frame-size`.
  - **Open.** Only the stamp line stays at today's size; the alert lists, the pair label and the coast list follow the profile (OA-DSP-129).
- **OA-DSP-128** On a scope with a sector config (OA-FLT-063) and a position named by `ACTOR`, a flight whose owner
  sector the position holds is drawn owned and one with another owner not owned, read at each frame cutoff, so a
  move shows from the next frame. The position is the config's of the actor's number, whatever its name (OA-FLT-094).
  - **No sector.** A position that holds no sector owns nothing: every flight with an owner
    is drawn not owned, which is not the same as no scope.
  - **Unchanged.** Without a sector config, or before `ACTOR`, the ownership marks are the ones the profile gave
    (none on the console), byte for byte; no frame, row or byte reservation is added.
  - **Needs action.** The handoffs a change leaves needing action are listed by ident in `SECTORS` and in the plan, not on
    the status strip: every row of the strip is reserved for another use, and a new one would move the plan and its
    byte reservation, so there is no strip line for them.
  - **Mark.** The unknown-ownership mark is on in the default traffic style. The regional session turns it on
    only where a position is configured, so a session without one is drawn as it was.
- **OA-DSP-129** The rows and headings of the conflict-alert list and the terrain-alert list, and the `CA` label of a
  conflict pair, are drawn at the size a position profile gives them, the same arc-minute rule as the data blocks; with no
  profile they are 10 px and nothing moves. The rows of the coast list follow the profile in the same way.
  - **Pitch.** The row pitch is 16 px at 10 px and grows by 7/6 px for each pixel of size (19 at 13, 24 at 17). Margins
    and the eight rows of each list stay. The coast list and status area stand 4 px under the last line of the lists, and
    the lost-surveillance notice below the lowest row.
  - **Coast list.** The heading, up to eight entries and the `+n MORE` row are drawn at the size a profile gives the
    data blocks (10 px with none). The row pitch is 14 px at 10 px and grows by 7/6 px per pixel of size (17 at 13,
    22 at 17). The furniture layout stands the status area and sets the least frame height and width from that pitch
    and from the width of the longest row (14 characters) at the size, so the list is never cut by the frame or
    overlapped by an alert list, the notice, the stamp line or the status area. Entries and their order do not change
    with the size.
  - **Band.** When the radar rectangle left under the band would be at least 320 px tall (the height it has at
    1200 x 604 today), the two alert lists stand in a band of their own under the status strip, and the band is part of the
    scope's top inset: the radar rectangle, its centre and its range begin under it, so no list row stands on traffic
    and no traffic element is drawn in the band. The band is reserved whether or not a list has rows, so the picture
    does not move when an alert opens. Its height is the list margin (8 px), the ten rows of the longer list at the row
    pitch, and the 4 px gap above the furniture: 172 px at 10 px, 202 px at 13 px and 252 px at 17 px. Frames that would
    leave less than 320 px keep the lists where they were, drawn over the radar picture, and every minimum frame size
    (OA-DSP-078 and the fit checks) is unchanged; there the rows can overlap traffic and pair labels. A test at
    1920 x 1080 with 10 and 17 px profiles draws both lists full, with `OFF MAP` rows, and fails on any two rows whose
    boxes intersect, on a row outside the band, and on any trail, leader, symbol, data block, connector or pair label
    drawn in it, including for aircraft whose position lies above the radar rectangle.
  - **Fit.** The frame check has a row kind for the alert lists, both full (the conflict list's heading, note and eight rows;
    the terrain list's heading and eight rows), with its width (two columns of 38 characters) and height. The coast
    list, full (ten rows), has a row kind of its own, last in the check, with its width (8 px and 14 characters) and the
    bottom of its tenth row under the strip. A frame that cannot hold them is refused at startup, naming the row, instead of a list being cut at run time. At today's sizes the
    1200 x 604 frame holds the lists; the frame as a whole still fails first on the legend strip, as before.
  - **Same rows.** The same alerts are listed in the same order at every size; nothing is dropped or cut for the size.
  - **Open.** Only the stamp line stays at 12 px.

## Controller interaction (oa-display)

- **OA-DSP-130** The regional session finds the converging-runway ghosts of each frame (OA-DSP-120) only when the run
  gives a CRDA config (OA-FLT-064). Without one nothing is evaluated or reserved and no byte of a frame, log or digest
  moves. The geometry, the limits and the stagger are our own; no FAA value or rule is claimed.
  - **What is a ghost.** A position on the other approach of the pair, for an aircraft inside an approach's region. It
    is not an aircraft: it has no data block, track number, selection target, alert or place in any list of aircraft,
    and no safety net is given it. Tests assert that the other rows of a run are the same with and without the config.
  - **Which positions.** Each aircraft the tracker reports on the frame, in the plane about the midpoint of the pair's
    two reference points; an aircraft with no plane there is outside both regions and is not counted.
  - **Altitude.** An aircraft is inside an approach's region only between that approach's `floor_ft` and
    `ceiling_ft`, both included, of the frame's pressure altitude (uncorrected). One foot outside either is outside
    the region: no ghost and no count, as for distance. An aircraft inside by position whose frame has no altitude has
    no ghost and is counted `NO ALTITUDE`.
  - **No ghost.** An aircraft whose track is coasting, uncertain (which includes a report under the 91.227 bar), has
    a position jump no second report has confirmed, or is contradicted by a radar gets no ghost, because a ghost of a
    position nobody trusts would show a runway conflict nobody can check. A track with no flag on the frame is also not
    given one. Other flags (a tick row, an altitude, an unconfirmed identity, a reacquired track) do not stop it.
  - **On the ground (OA-CA-079).** An aircraft inside the region and the limits whose own report puts it on the ground
    gets no ghost and is counted `ON GROUND`, after the altitude limits and before the flags; a held track on the ground
    is no traffic on the approach, and an unknown ground state is not stopped.
  - **Counted by name.** Every ghost not kept is counted by its reason in the status row `CRDA n GHOSTS, m NOT DRAWN`
    followed by each reason that has a count (` COASTING 2`): `COASTING`, `UNCERTAIN`, `MOVE UNCONFIRMED`,
    `RADAR DISAGREES`, `FLAGS UNKNOWN`, `NO ALTITUDE`, `NOT PLACED`, `ON GROUND`, `OVER CAPACITY`, and the library's twelve refusals by name
    (`POSITION NOT FINITE` and the rest). A frame with no tracker product gives `CRDA NO TRACK PRODUCT, NO GHOSTS`.
  - **Capacity.** At most 32 ghosts a frame (our own choice), the lowest keys kept (the aircraft address, then the pair,
    then the approach the ghost is on) whatever the order of the tracks; the rest are `OVER CAPACITY`. The session
    reserves 32 ghost rows of 16 bytes and 8 pairs of about 150 bytes when the config is given, and the work of a frame
    is at most 16 library calls for each track and 32 row moves for each kept ghost, with no allocation.
  - **Symbol.** `oa_display::crda_ghosts::append_crda_ghosts` draws each ghost as an open diamond (a closed one-pixel
    polyline 6 pixels from the centre to each point) and the tag `GHOST` and the aircraft's identity, the first line
    of its data block, cut to 8 characters with a final `*` when longer, 10 pixels right of the centre, in the fix
    colour (not the alert colour and not the aircraft colour) on the layer of the history trails: above the map, below
    leaders, symbols and data blocks. It draws no block, leader, trail, halo, selection, probe row or alert mark. At
    most 32 are drawn, in the order given; one whose centre has no place on the projection or is outside the picture
    is not drawn and is counted `OFF PICTURE`, and those past 32 are counted. It reserves 32 polylines, 160 vertices,
    32 texts and 448 text bytes, allocates nothing, and the caller reserves them only when a config is given.
  - **In the frame.** With the config the regional session draws the ghosts on the control frame, after the traffic
    has been placed, so no data block, alert, probe row or list moves for them; the reservation of the 32 ghosts'
    rows is made when the config is given and not otherwise, and a run without it draws the frames it always drew.
    The identity beside the ghost is line 1 of the aircraft's data block, from the same displayed target: its
    callsign, but the hex address when the callsign is in doubt (two heard for one address), and the hex address when
    the aircraft has no displayed target. The order is the ghosts' key order, so a frame is the same whatever order
    the tracks came in. Tests assert that every row of the frame report except the frame digest is equal with and
    without the config, that the pixels that differ are the ghost, its tag and the status row, and that a replay
    draws the same frames.
  - **Status row.** The row's text is for trouble only, because red is for alerts only: the status text, with
    ` OFF PICTURE n` for the ghosts outside the picture, is shown only when a ghost was not drawn (stopped, refused or
    over capacity), a ghost kept is outside the picture, or the tracks were unavailable. When every ghost is drawn the
    ghosts are the status and the row shows nothing, as it does with no aircraft in any region. When shown it is the
    last and lowest priority part of the track-loss row (fitted with the lost alert, `ALT`, `RTE` and the holds
    notice, which it never pushes out): it is dropped first for room and `+N MORE NOTICES` says so. It is drawn in the
    status strip's colour for that row. A ghost can be up to 20 km from its aircraft, so an aircraft at the picture's
    edge can have a ghost outside it; a test stages that.
- **OA-DSP-173** The identity claims of OA-TRK-448 are drawn with the other tags of the block, after the tags of the
  flags and `FP?` and before the point-out tag, at every block level that shows doubt tags: `ADR?` for an
  address reported from two places, `CS2?` for a usable callsign held by two live addresses. A callsign that
  changed and changed back shows the callsign-conflict tag `CS?` and the address in place of the callsign. They are
  carried by the block policy (`TrafficBlockPolicy::identity_claims`), not by a target's flags, whose sixteen bits
  are all in use, so `Target` (176 bytes) and every digest of targets are unchanged. They are drawn in the block's own
  ink, never red, change no position, association, symbol or alert, and a frame with no claim is byte for byte the
  frame it was. A symbol-only block with a claim has the one-line block of a doubt tag
  (`doubt_or_claim_present`). The words are in the tag words of `is_tag_line`.
  - **Tests.** `the_policy_raises_adr_and_cs2_at_every_block_level_after_the_flag_tags` and
    `a_callsign_that_changed_back_raises_the_conflict_bit_through_the_policy`.
- **OA-DSP-131** A track whose tracker output carries `O_CODE_CONFLICT` (OA-TRK-429: two radars report different
  discrete transponder codes on one radar-only track, so it may be two close aircraft) or `O_RADARS_SPLIT`
  (OA-TRK-431: two radars' plots of one radar-only track follow different paths) carries the tag `2AC?` on its
  data block, in the order `CST OLD UNC CS? RADAR? MOV? ID? 2AC? FP? LQ GND GND? CI DUP R95? REACQ`, at every block
  level that shows doubt tags (OA-DSP-085).
  - **Style.** The tag is drawn in the block's own ink, never red: red on the scope is for alerts only. It is
    never drawn in place of, or hides, the alert tag row (`CA`, `LA`, `ALT`), the callsign or any other tag. It
    changes no position, association, symbol or alert, and says only that two aircraft are possible, not that there
    are two. A frame with no such row is byte for byte the frame it was before the tag existed; the digests of the
    existing frames are unchanged.
  - **Where it is mapped.** `T_TWO_AIRCRAFT` (16384) is a target's own flag, accepted from a target and part of the
    doubt tags. The tracker's flags become it in the scope replay's adapter (`O_CODE_CONFLICT` or `O_RADARS_SPLIT`
    to `RF_CODE_CONFLICT` to `T_TWO_AIRCRAFT`; the regional session, including the operated console, draws through the same adapter)
    and in the demo engine's own conversion. `O_CODE_CONFLICT` is 512, above the low byte, so a row's flag field is
    16 bits wide from the tracker to the store (the row stays 48 bytes) and nothing narrows it to 8 bits. Spill
    files, the canonical row and the output digest hold no more than the low byte and are unchanged. A further
    tracker bit that shares this tag is one more pair in each table.
  - **Reach today.** A regional session with radar attached (and so the operated console) runs the radar fusion
    with the code check and the radars-split detector on, so a row with either flag reaches its scope
    (OA-DSP-144 for the code conflict, OA-DSP-201 for the radars split). The scope replay runs no fusion and the
    demo engine's tracker does not run the code check, so neither shows the tag from its own tracker.
  - **Limits.** The text `2AC?` is our own choice, a placeholder like `DUP`: no FAA document gives a display text
    for it.
  - **Text allowance.** `BYTES_PER_TARGET` is 223 bytes (it was 134): 168 for the longest text of each row of a
    block, every tag and a full Mode A line with it, and 55 for the text kept and not drawn that shortens the block
    of an aircraft in an alert (OA-DSP-085). The capacity test in `tests/profile.rs` pins the total for one
    target (415 bytes).
- **OA-DSP-133** The operated console changes the scope's range and centre while it runs, by typed command only:
  `RANGE nm`, `RANGE IN`, `RANGE OUT`, `CENTRE lat lon`, `CENTRE FIX name`, `CENTRE BY north east` and `PROFILE
  pitch_um distance_mm`, each for the position the console acts for (ACTOR). Wheel and trackpad motion are ignored by
  the console, so no view moves with no command typed, and a run that types none has the frames, log and digests it
  had.
  - **Limits.** Range is whole nautical miles from 1 to 1,000, or one step of 1, 2, 5, 10, 20, 30, 40, 60, 80, 100, 150,
    200, 250, 300, 400, 500, 750 and 1,000. No public STARS or ERAM range table is held in this repository, so these
    limits and steps are the console's own, stated and not sourced; they are to be set against the facility's
    when it gives them. A centre is a latitude and longitude of decimal degrees to seven places, the position of
    the one fix, navaid or airport the adaptation names (a name of two places, or none, is refused; a runway end is
    never one), or an offset north and east of the centre now of at most 2,000 NM each way, to hundredths, measured
    on a sphere of the local mean radius (within 0.2 % of the ellipsoid). The display's own refusals (a pole, a
    latitude past 90 degrees) stand.
  - **Viewing profile.** `PROFILE` is the display's: it is refused, naming the text rows that do not follow a
    profile, while any row does not, as at a run's start. Nothing is half applied. No profile can be switched today.
  - **Record.** Every command, taken or refused, is one `VIEW-V1` controller-entry record, appended before the scope
    changes; a command whose record cannot be appended changes nothing. The log carries the command as typed (input
    record 31) and a replay takes it again against the same adaptation and view, with the same result.
  - **Picture.** The next frame is drawn whole at the new view: map layers and rings, targets, trails, data blocks
    and leader lines, alert marks and tools, from the same view, and a frame at a view is the frame of a scope started
    at that view. The legend names the range. The alert, coast and status lists keep their places; an alert whose
    aircraft is off the screen stays in the alert list, marked `OFF MAP`, and is counted. The viewing-range fix limit
    follows the range where a profile ties it to it.
  - **Sign-in.** A controller's saved range and centre (OA-FLT-066) are applied at sign-in and relief by the same
    change, and are no longer reported as not applied; the position's own start-up view comes back for a controller
    with none. A viewing profile is still reported as not applied.
- **OA-DSP-136** The regional session carries special use airspace and draws the active areas, only when the run gives
  an area file (`--sua-file FILE`). Without one nothing is carried, drawn or reserved, `SUA` is refused, and no byte of
  a frame, log or digest moves. A controller sets an area with `SUA area ACTIVE` or `SUA area INACTIVE`, for the
  position the console acts for (ACTOR).
  - **The areas.** The restricted, prohibited, warning, alert, MOA and other special use volumes of the airspace model
    the run was given, which reads them from the FAA CIFP (ARINC 424 section UR, cycle 2026-10-29 held). An area is named
    as pilots write it: a type letter, a hyphen and the designation (`R-3401A`, `M-BOARDMAN`, `A-680`); the volumes of
    one designation share one status. A volume with no complete outline is left out and counted in the area.
  - **Status.** Active, inactive or unknown. A continuous area (time code `C`) starts active; a part-time area starts
    unknown, because neither the CIFP nor the NASR CSV holds a schedule (the CIFP continuation records hold only the
    controlling agency), so no time of day is given for any area and none is guessed. The status is the controller's
    record of the area, not a fact the system checks: no safety net reads it and nothing tells a pilot or another
    system that an area is active.
  - **File.** Plain text of at most 4,096 bytes: `ALL` carries every area of the model, a name carries that area, and
    a status word after the name starts it so; `#` starts a comment. A name the model lacks, a bad name, a bad status
    word, a file that names no area and a file over its bound each stop the start naming the line.
  - **Schedule and expiry.** The file may give a part-time area its own daily window, `AREA SCHEDULE HHMM-HHMM` in UTC
    (it may cross midnight), and may carry one line `EXPIRE <minutes>` (1 to 10,080). These times are the file's own,
    not the source's. A scheduled area that nobody has set is active inside its window and inactive outside it. An
    INACTIVE set by a controller expires at the next change of the area's schedule (the end of the window it was given
    in; the start of the next one when it was given outside) and, with `EXPIRE`, at that many minutes after the entry,
    whichever is first; the area then returns to the state its schedule gives, or to unknown with none. The expiry is
    made in the frame step, so a replay reaches it, is one `SUA-V1` record on the entry chain (`request EXPIRE`,
    `result expired`, under the unit that set the INACTIVE), and shows on the console row as `SUA <area> INACTIVE
    EXPIRED, NOW <status>; ENTER SUA <area> ACTIVE OR INACTIVE`. ACTIVE never expires. With neither a schedule nor
    `EXPIRE` nothing expires, and the start writes one line to the terminal for each part-time area, naming it.
  - **Conflict probe.** The probe keeps each volume's own schedule from the source (the time code: continuous, or
    unknown for part time) and applies the controller's status over it at every cycle. A status is the controller's
    only where it was set: named with a status in the area file, or by a command; an area named without a status,
    or carried by `ALL`, leaves each volume on its own schedule, so a continuous volume beside a part-time one of
    the same designation is probed on its source's word and the part-time one stays unknown. Where a status was set
    it applies to every volume of the area:
    - active is probed from now to the end of the volume's own window if it has one that has not ended, and to the
      look-ahead horizon otherwise;
    - inactive is not probed, except that a volume whose own window has not started stays scheduled from its start,
      so an activation inside the look-ahead is still probed; such a volume is listed as active with basis
      `controller` (it is probed), not as skipped; a window that has started or ended is skipped;
    - unknown is probed and marked schedule unknown.
    A status takes effect at the next probe cycle, up to 5 frames after the command (the probe runs every fifth
    frame); the banner line follows the status at once. The status has no expiry: it is the controller's record and changes only by command (a re-prompt or expiry is
    a hole, `SUA-INACTIVE-NO-EXPIRY`). Because an inactive area is not probed, the session says so: the cycle lists,
    by volume, those probed as active and those skipped as inactive, each with its basis (`controller` or `source`)
    and marked `OVERRIDES SOURCE` when the controller's inactive stands over a continuous source; the safety banner
    carries a standing line `PROBE: SUA INACTIVE (n)` for the areas held inactive (with `NOT LOADED (n)` beside it
    when volumes were not loaded). The receipt line ends ` NO OUTLINE n PROBED p` when volumes of the area are not
    held by the probe (no complete outline, or past its capacity, from what the probe really holds), ` NO AREA n`
    for the volumes the probe holds that no area name reaches, and ` (OVERRIDES SOURCE)` as above. The area set and
    the probe's volumes come from the same model but not the same rows: the set takes the CIFP rows of the area
    letters with a parseable name, the probe every special use row, so a volume of another source or an
    unparseable designation is probed on its source schedule and is counted in `NO AREA`. A caller that replaces
    the probe's volumes (`regional_set_sua_volumes`) keeps the statuses set so far in force over the new ones.
  - **Record.** Every command, taken or refused, is one `SUA-V1` controller-entry record, appended before the status
    changes; a command whose record cannot be appended changes nothing. An area the run does not carry, and a run with no
    file, are refused and the refusal is recorded. The log carries the command (input record 33) and the file's SHA-256
    (input record 32, before the first step), so a replay given another file, or none, is refused by name.
  - **Picture.** The outline of every active area, one closed line a pixel wide, in the display's own dim indigo (`#665DC6`, contrast 3.6:1 on the background)
    (palette entry 15), under the map symbols, text and every target. FAA-HF-STD-010A 4.1.3 names special use airspace
    as something colour may segment and reserves no colour for it, so the colour is ours, not the standard's. It is background map information, so it is dim and of moderate saturation (about 0.5) so that it does not compete with targets (4.1.1: colour that stands out is for attention; 4.6: highly saturated colours differing widely in hue in close proximity on a dark background are avoided). Its luminance contrast is 3.6:1, over the 3:1 minimum for symbols (5.5), and its CIE 1976 v' is 0.33, over the 0.2 floor for blues (5.10). It is kept
    apart from every data colour in every colour-vision type and from the alert and caution hues. An area wholly off
    the picture, or with a position the projection cannot place, is not drawn and is counted. The outline is no
    fill and carries no label.
- **OA-DSP-204** An area file with a `NOTAM-DIR` line (an absolute folder) has the run take the FNS messages of that folder
  while it goes: every new or changed `.xml` file of one AIXM message, watched, stored (`<log>.notam`), bounded and logged
  as the altimeter folder is (OA-MSAW-094, OA-MSAW-095), so a replay, a restart and a standby need neither. Without the line
  nothing is watched. A training session refuses them.
  - **What is read.** The feed carries no airspace geometry and no structured area name. A message gives its number, its
    time of issue, its start and end, a cancel or replace with the number it names, and its text. One wording of the text
    names an area as active: `AIRSPACE [LGT OUT/NIGHT VISION GOGGLE TRAINING] <name> ACT <low>-<high>`, or with
    `UP TO BUT NOT INCLUDING` in place of the hyphen. The name is the area's published name in the airspace data:
    `R`, `P` or `W` and its number (`R2501E` for `R-2501E`, `R2204 HIGH`), or `<words> MOA`. In the 14 November 2026 day
    it fitted 239 of 241 texts of that wording, each the name of an area of the October 2026 CIFP cycle.
  - **Cancel and order.** A message marked cancelled ends the notice of its own number; a `C` or `R` that names a number
    ends that one at its start. A cancel that names nothing ends nothing, and its notice runs to its end time. An ended
    number about airspace is remembered for 90 days, so a cancel read before the notice it names still ends it, after a
    restart that reads the folder again by name too. An older issue of a number never undoes a newer one.
  - **Limits.** 16,384 numbers are held, the one that ended longest ago dropped for a new one; one file is at most
    256 KiB. A permanent, estimated or unknown end holds until the notice is cancelled. No real message has been taken
    from a folder by a session.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-002.
  - **Tests.** `tools/oa-regional-session/src/notam_sua_tests.rs` (`the_one_wording_names_an_area_and_nothing_else_does`,
    `a_message_gives_its_number_times_and_name_or_none`, `the_area_file_names_the_folder`,
    `a_restart_and_a_standby_have_the_notices_of_the_folder_without_it`,
    `a_console_that_never_waits_uses_a_message_within_a_few_cutoffs`, `a_training_session_refuses_the_notices`).
- **OA-DSP-205** A notice read for an area the run carries makes it active from its start to its end: the area's status,
  outline and the conflict probe follow (OA-DSP-136). Its end, or its cancel, gives back what held before it, and changes
  nothing if a controller has entered the area since its beginning. Each change is said on the console.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-002.
  - **Tests.** `tools/oa-regional-session/src/notam_sua_tests.rs`
    (`a_notice_end_gives_back_what_held_unless_a_controller_has_entered_the_area`,
    `a_cancel_and_an_older_version_hold_whatever_the_order_of_the_files`,
    `the_records_and_the_state_come_back_as_they_went`,
    `a_message_put_in_the_folder_is_shown_and_the_log_replays_without_the_folder`).
- **OA-DSP-206** An airspace notice that is not read is never dropped: a temporary flight restriction whose shape is not
  read (OA-DSP-207), a schedule, a start or end that cannot be read, or another wording is listed by its number as NOT
  DRAWN, on the console when it comes and on the status strip (the first and how many more) from 60 minutes before its
  start (at once when the start is not read) until it ends, when its location is this facility's: a center whose
  boundaries the run's airspace model carries (its own and its neighbours) or an airport of that model (`FDC` and `ZZZ`
  name no one center and are every facility's own). A NOT DRAWN notice of any other location is printed on the console
  once, is not on the strip, and is counted apart at the close. A notice whose limits reach above the area's ceiling or
  below its floor, or cannot be compared with them (heights above ground against altitudes, a limit not held), makes the
  area active and is listed as LIMITS NOT DRAWN. A notice naming an area this run does not carry is only counted, and
  the count is said at the close. The strip also says a folder or file not read, a file refused (for an hour) and a full
  list.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-002.
  - **Tests.** `tools/oa-regional-session/src/notam_sua_tests.rs`
    (`the_strip_lists_what_is_not_read_and_counts_the_areas_of_others`,
    `a_notice_of_another_facility_is_counted_and_not_on_the_strip`,
    `what_is_not_drawn_is_on_the_strip_from_an_hour_before_its_start`).
- **OA-DSP-207** A temporary flight restriction whose text states its shape in one of two wordings is an area of the run
  from its start until it is replaced, cancelled or ended, named `T` and its number without location and series
  (`T0123/26`). It is made active when it begins, and a controller's status and hold work on it as on any area.
  - **Wordings.** `WI AN AREA DEFINED AS <r>NM RADIUS OF <position> [(<fix><radial><distance>)] <low>-<high>`, or `WI AN
    AREA DEFINED AS <position> TO <position> TO .. TO [THE] POINT OF ORIGIN <low>-<high>`, positions as `ddmmss[.s]N`
    `dddmmss[.s]W`.
  - **Drawn.** A circle is a ring of at most 256 points that lies outside the true circle by 0.05 NM at most. `EXCLUDING
    AIRSPACE OVER INTERNATIONAL WATERS`, alone after the limits, leaves the whole shape drawn and the notice listed as
    LIMITS NOT DRAWN.
  - **Limits.** The area's row of the list states the floor and ceiling as the notice does (`SFC-3000FT AGL`).
  - **Probed.** The conflict probe tests it as it tests a model area, with its limits (OA-DSP-136), so a status set on
    it holds there too and what was listed of it goes with the next cycle when it ends or moves. A floor above the
    ground or at it is probed from the surface. A ceiling above the ground is added to the terrain under the area, as a
    model volume's is; with no terrain held there the area is not probed and its row says NOT PROBED.
  - **Refused**, listed as NOT DRAWN with the reason on the console: anything that is not the whole of a wording, a
    position that does not parse, a radius of 0 or over 100 NM, two shapes, a polygon of under 3 or over 64 corners, not
    closed on its origin or crossing itself (one across the 180th meridian is read as crossing), any other exception,
    limits, a start or an end not read, a schedule, a center whose distance from a fix the run knows differs by over 2
    NM from the distance the text gives (the radial is not checked: the run holds no magnetic variation), another notice
    holding the same area name, and no room.
  - **Room.** 64 restrictions are held with a shape; the next is not drawn and the strip says so. The display's room for
    them is reserved at the start only with a `NOTAM-DIR` line.
  - **Elsewhere.** One at another facility's location (OA-DSP-206) is counted and not drawn.
  - **Log.** The record carries the shape as read (kind 65), so a replay parses no text; kind 63 is still read.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-002.
  - **Tests.** `tools/oa-regional-session/src/notam_shape_tests.rs`
    (`a_circle_is_drawn_outside_the_true_one_and_within_the_chord_error`,
    `a_polygon_is_its_corners_and_only_the_waters_are_taken_out`,
    `anything_but_the_whole_of_a_wording_is_refused_with_its_reason`),
    `tools/oa-regional-session/src/notam_sua_tests.rs`
    (`a_restriction_is_an_area_from_its_start_until_replaced_cancelled_or_ended`,
    `a_restriction_is_refused_for_its_fix_its_exception_elsewhere_or_a_full_room`,
    `a_message_put_in_the_folder_is_shown_and_the_log_replays_without_the_folder`,
    `a_restart_and_a_standby_have_the_notices_of_the_folder_without_it`,
    `a_log_record_of_the_form_without_a_shape_still_replays`),
    `tools/oa-regional-session/src/runtime/restrictions_tests.rs`
    (`a_restriction_is_probed_between_the_altitudes_the_probe_can_state`).
- **OA-DSP-141** A data block shows the tag `PO` while a point-out is open between the position of the scope and
  another, on the scope of the sending position and of the receiving one and on no other. It is in the row of the state
  tags below the altitude (so a block with no state tag has a row of `PO`, and one with `CST` has `CST PO`), in the
  block's own colour, solid: it is a coordination mark, not an alert, so it is not in the red row of the alert tags and
  does not flash. `PO` is one of the tags that `is_tag_line` knows, so the placer, which shortens a crowded block to
  its callsign, altitude and tag row, keeps the row. The position of the scope is the sectors the console holds when
  it holds any, else the profile's scope unit; with neither, nothing is marked. The marks are set from the point-outs
  open at the end of each cutoff, after the ones whose flight changed have ended (OA-FLT-071), and are tied to the
  flight and not to the address alone: a point-out marks a block only while one claimant decides its address (OA-FLT-071).
  A frame with none open, or none joining the scope, is the frame it was, and the status strip rows are not touched unless a point-out end is not recorded (OA-FLT-071).
  A symbol-only block (no altitude and no flight shown) is not given the row: it holds only the doubt tags and the
  layout counts the symbol-only targets that have none as blockless, so a row there would move other blocks; the
  point-out is still in the entry's result and on the chain.
  - **Tests.** `crates/oa-display/tests/pointout_tag.rs`,
    `tools/oa-regional-session/src/surveillance/tests/pointout_tests.rs` and
    `tools/oa-regional-session/src/runtime/transaction_tests/pointout_tag_tests.rs`.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entry POINT-OUT-SYMBOL-ONLY). A symbol-only block
    carries no `PO` row, so a point-out on such a target is not seen on the scope.
- **OA-DSP-144** A session that runs radar fusion (OA-REG-098) draws what the fusion raises. A track whose row carries
  `O_CODE_CONFLICT` or `O_RADARS_SPLIT` has `2AC?` on its block (OA-DSP-131), and the radar notices of
  `registration_notice` join the scope's feed lines: `REG SUSPECT R<n> <count>` and `REG NOT CONVERGING R<n> <count>`
  (OA-DSP-073, OA-TRK-445), where `n` is the radar's place in the site table.
  - **Only with registration on.** The notices are drawn only when the run turned registration on
    (`--radar-registration`); with it off there is no registration state to show and the feed lines are the five of
    every session.
  - **Order and room.** Suspect radars first, then not converging, each in radar order, after the five feeds. The
    scope has room for 8 feed lines, so at most 3 lines join them. When there are more notices than room, the last line
    reads `REG NOTICES +N MORE RADARS - REPORT TO TECHNICIAN` and counts the radars it leaves out, so none is dropped
    without a count. The lines are shared with the other kinds of notice (lost radars, sources losing reports, wrong
    clocks, reports waiting; OA-REG-098). With more kinds than lines the last line reads
    `MORE NOTICES - REPORT TO TECHNICIAN, COUNT N` and counts what the kinds without a line have to say. The banner's own
    rule then applies, `+N MORE STATES NOT SHOWN` when its lines do not fit the frame, in the priority order of
    `safety.rs`, where a net or feed that is down comes first.
  - **No radar.** A session with no radar fusion adds no feed line and no tag, and its frames are the frames they were.
  - **Tests.** `tools/oa-regional-session/src/surveillance/tests/radar_fusion_tests.rs`.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entry FUSION-SESSION-HOLES). A radar counted in the
    `REG NOTICES +N MORE RADARS - REPORT TO TECHNICIAN` line is not named on the scope, and a kind counted in the
    `MORE NOTICES` line is not either.
- **OA-DSP-134** The Mode C intruder alert (MCI) is a pair alert between a controlled track and an untracked Mode C
  target: the two are inside caller-supplied horizontal and vertical limits now, or will be within a look-ahead time
  at their own velocities and climb rates. It is a library (`oa-terminal-aids`, `mci`) and an option of the regional
  session (`--mci-config FILE`) that is off unless given: without it nothing is read, held or evaluated and no frame,
  log or digest byte moves. With it nothing is logged; the alerts and the counts are read from the
  session and reported, and the reference display lists an open pair in the conflict list, after the conflict pairs,
  with a connector tagged `MCI` (OA-DIF-015); the pictures of a run with the config differ from one without by that.
  - **Source.** The Pilot/Controller Glossary defines the alert as a function that alerts radar controllers to
    existing or pending situations between a tracked target and an untracked target that requires immediate
    attention or action. JO 7110.65 para 5-14-6 has the controller evaluate a CA or MCI alert without delay and
    coordinate when another controller is involved, and treats a suppress message as an acknowledgment. JO 7210.3
    para 12-6-12 says the MCI parameters are the nominal values of the NAS Configuration Management Document and Site
    Program Bulletins, and that the base altitude is set between ground level and 500 feet AGL at the facility's
    discretion. Those documents are not public, so no threshold is an FAA value: the look-ahead, the base altitude,
    the two limits and every range limit are the caller's or our own, and none has a default.
  - **Shared with conflict alert.** The prediction is not a second predictor: `mci` calls `oa_ca::solve::predict`, the
    solver the conflict-alert engine uses for a pair, with the relative position, the relative velocity, the
    horizontal limit and the vertical part (relative altitude, relative climb rate, vertical limit). Its edges are
    therefore conflict alert's (a pair exactly at a limit is not yet in loss), and an altitude or climb rate unknown
    on either track is judged horizontally only, as conflict alert judges it, and counted. Not shared: the grid scan
    of the CA engine, its tracks table, its hysteresis and its alert log, which are those of a pair of tracks the
    engine owns; this alert has its own candidate search and its own counts. The limits are widened for a poor track
    as conflict alert widens them, for every track whatever its flags: the horizontal limit by each track's 95 %
    position radius (each held to 5,000 m, our own choice, so a very long coast is under-covered beyond that) and the
    vertical limit by `COAST_V_ALLOWANCE_FT` for each coasting or uncertain track.
  - **On the ground (OA-CA-079).** A track whose aircraft reports on the ground is not judged on either side and is counted
    `OnGround`; it is not kept placed, so no target near it is read as not clear.
  - **Who is judged.** A pair is one controlled track (a flight plan associated and a code that is not VFR) and one
    untracked target (no plan, or a VFR code) that reports an altitude above the base altitude. A target at or below
    the base altitude is not judged; the base altitude is not applied to the controlled track. Every target not
    judged is counted by its reason: `NotControlled`, `UnderControl`, `NoAltitude`, `BelowBase`, `TrackUnreliable`,
    `NoFlags`, `PairBudget`, `AmbiguousFlight`, and one for each value that is not finite or is out of range (position, altitude, speed,
    climb rate, look-ahead, base, limit).
  - **Session.** The config is a strict text file of four lines (`look_ahead_s` 0 to 600, `base_ft`, `horizontal_m`
    1 to 100,000, `vertical_ft` 1 to 20,000), every number a whole number, nothing defaulted; a repeated, missing,
    unknown or out-of-range line is refused with its number. A track is controlled when the flight table holds a controlled flight for it, asked
    directly and not through the display's policy, so the alert runs in every automation mode. A flight controls an
    address when it is keyed by a GUFI, the address is not zero and not anonymous (above 24 bits), and this centre's
    own view of the flight is active or departed. A proposed plan does not control (our choice: an aircraft on the
    ground with a plan filed is not under this centre's control); a completed, cancelled or dropped view does not; and a
    view of another centre counts for nothing, whatever its state, so a flight handed off from this centre, whose view
    here is completed while the next centre's is active, is not controlled here. A plan that has ended beside a
    controlling one does not make the address ambiguous, so the second leg of a flight is controlled. An address two
    or more controlling plans of this centre name is ambiguous: the track is still controlled, so the untracked
    targets near it are judged against it and alerted, and it is counted on the controlled side as `AmbiguousFlight`
    in place of what its own pairs came to (a track that cannot be judged, by flags or a range, is counted
    `AmbiguousFlight` too). A plan not keyed by a GUFI never controls. Once a frame one walk of the flight table gathers
    the controlling flights into a sorted buffer reserved at the table's size, and each track is one binary search of
    it; the walk counts nothing in the flight driver. In a lowered mode the tracker's rows the alert reads are copied into a
    buffer kept from frame to frame, which grows to the most rows a frame has had, so a frame allocates nothing for them
    once it has. The session has no beacon code per track, so the VFR-code rule is not used there. Every track is
    counted on its side, controlled or untracked, so the two sides together are the tracks seen: judged (clear,
    inside or entering, by the worst of its pairs) or not judged by reason. A track the tracker marks as moved
    without confirmation or contradicted by a radar is not judged (`TrackUnreliable`), so a new fast intruder can
    stay unjudged for the few frames until the tracker confirms it; one with no flag row is
    counted `NoFlags`; a coasting or uncertain track is judged with the widened limits above; a track with no known
    velocity is judged as standing still and counted (`velocity_unknown`), apart from the pairs judged horizontally
    only (`pairs_horizontal_only`). A pair is formed only when the untracked target can reach the controlled one (within
    the horizontal limit plus the controlled track's 95 % radius and the largest 95 % radius among the frame's untracked
    targets, each held to 5,000 m, plus what both can travel in the look-ahead and a metre of margin, held to the library's coordinate
    range so a pair is never formed beyond it, and the range is the solver's own 1,000 km, so the largest reach, 958 km, is never held), found by latitude band, a pair first dropped without trigonometry when its longitude difference at the least east scale of the band is already past the reach (the pairs formed are those of the exact plane, tested on a seeded sweep across 180 degrees). A formed pair is then screened on its own: when its distance now is
    more than the limit plus its two radii plus its relative speed times the look-ahead plus a metre of margin it cannot come inside, and it
    is counted screened out and not predicted. Pairs formed, screened out and predicted are counted apart, and the
    pairs per controlled track-frame in the report are the predicted ones; alerts come in controlled-track
    order, then in latitude order of the untracked targets. The plane of a pair is east and north at the pair's
    midpoint latitude on a 6,371,008.8 m sphere, the longitude difference wrapped across 180 degrees (a pair across
    the Aleutians is the true distance); the poles are out of scope. The error of this plane grows with the square of
    the separation and was not measured beyond 100 km. The trigonometry is `oa_math`'s, so a pair at a boundary is
    the same on every machine. Per frame at most 200,000 pairs are formed, screened out or not (our own choice; the measurement
    predicted 951 a frame on average) and the controlled tracks not reached (an ambiguous one included) are counted `PairBudget` with the frame counted, and the untracked targets in their reach are counted `SkippedNeighbour`; the
    budget is checked before each controlled track, so a frame can overshoot it by one track's pairs. The tracks are taken in table
    order while the untracked targets in the reach of all of them are no more than the budget; when they are more, the tracks
    with the most untracked targets in reach come first, ties to the lower address (and the alerts then come in that order), so the budget is spent where the exposure is; at most
    256 alerts are kept and the rest counted; an episode is a pair newly in alert. The report gives the counts of
    each side with every reason, the pairs predicted and the pairs per controlled track-frame.
  - **Volumes.** Class B and C airspace is not the alert. The first version judged an untracked target inside a
    Class B or C volume and raised 227,879 episodes an hour on a recorded hour; it is kept as the bundle
    `openatca-audit/bundles/mci-intrusion.bundle` and not landed. Volumes may later be adapted as areas that inhibit or enable the alert, if a source supports it; none is
    read here.
  - **Measurement.** `regional-scale-load --clip CLIP --sfdps FILE --mci-config FILE` streams a recorded ADS-B clip
    with a recorded SFDPS file (only the flights of ZAU are kept, under the runtime's own centre code), so that a
    track whose address a flight claims is controlled. On 24 November 2026 (a development day), 00:01 to 01:11 UTC
    (70 minutes, 4,200 frames of the continental clip), with the first SFDPS file and the limits 60 s, 1,000 ft
    base, 5,000 m and 1,000 ft (made-up values for the measurement, not FAA values), with the rules as they stand
    at the commit that records this: 618 alert episodes (562 first seen inside), which is 530 an hour, and at most
    15 pairs in alert at once, the same as the run before the radii and the screen were added. 619,913 controlled
    track-frames (about 148 a frame, at most 251) of which 619,852 judged (61 `TrackUnreliable`); no frame at the pair
    budget, no pair not judged and no controlled track `AmbiguousFlight`. Pairs: 3,253,395 formed (775 a frame), of
    which 2,653,291 (82 %) were screened out and 600,104 predicted (143 a frame, 0.97 per controlled track-frame);
    the reach of twice the radius cap, which this alert used before the real radii and the screen, predicted
    3,992,905 (951 a frame) for the same alerts. None horizontal only; 0.034 alert pair-frames per controlled track-frame.
    Untracked target-frames: 18,963,368 clear, 10,411 inside, 7,422 entering, and not judged `BelowBase` 1,203,313,
    `NoAltitude` 11,279, `TrackUnreliable` 22,430, `RateOutOfRange` 28, `AltitudeOutOfRange` 7. The output of the run
    is otherwise the same as the run without the alert.
    The plan state of the controlled track-frames: active and airborne (reporting an altitude above the base) 22,231,
    active and not 414, departed and airborne 587,795, departed and not 9,473; 455,106 of them coasting or uncertain
    (judged, with the limits widened). Most controlled track-frames are therefore departed aircraft in the air, as a
    centre's flights are.
    The first version of the alert (the commit that added it) found 170,554 controlled track-frames on this clip and
    file, which was reproduced with a binary built from that commit before the figures here were taken. The growth to
    619,913 is the tracks the tracker marks coasting or uncertain: the first version did not judge them at all, and
    455,106 of the controlled track-frames are of that kind; the 164,807 that remain are within 5,747 of the first
    version's figure, which also counted plans in states that no longer control (proposed or dropped). The table walk
    and the older per-track flight lookup find the same controlled tracks on this run, so the change is not the rule
    that finds the flight. Because the controlled sets of the two versions are not the same, the episodes of
    this version (530 an hour) are not set against the first version's 1,810 an hour here, and neither is an alert
    rate to adopt: they depend on the made-up limits, on the flights of one file for one centre, and on one hour.
    Cost, from the step's stage clock (`--stages`, 2,400 frames, final monitor and CRDA, which is the alert alone and
    1 microsecond with it off): 2,164 and 2,351 microseconds at the median with the per-track flight lookup, 2,100,
    1,979 and 2,657 with the table walk, of a 36 ms step, so about 6 % of it; the walk itself is 4 microseconds a
    frame. The step's own on-CPU median with and without the alert (32.0 against 32.0 ms, 36.0 against 38.0, 39.7
    against 34.3) is inside the run-to-run noise of the shared laptop, an earlier +6.1 ms was that noise, and the stage
    figure is the cost. By a timing inside the alert, the building of the track rows takes about 0.75 ms of it and
    the pairs 0.5 to 1.7 ms as the number of controlled tracks grows. Peak resident 88 MiB against 87. The measure
    workflow with `mci_real_hour` runs the public recorded hour with and without the alert (no flight plans in it, so
    no pair is made) and checks that nothing else in the run changes.
  - **Not done.** The alert is not drawn, has no suppression, is not logged to the input log and does not read a
    beacon code; a replay is given the same file again and the digest is not checked. Each of these is a hole to revisit after 0.1.0 (`revisit: true` in the
    hazard log): OA-CA-064's rate bound is not adopted (`MCI-CA-RATE-BOUND`); there is no hysteresis, which inflates
    the episodes (`MCI-HYSTERESIS`); the base altitude is pressure altitude, not height above the ground
    (`MCI-BASE-PRESSURE-ALTITUDE`); a climb above the base within the look-ahead is not predicted
    (`MCI-CLIMB-ABOVE-BASE`); an intruder with no altitude is never alerted (`MCI-NO-ALTITUDE-INTRUDER`); an unknown
    velocity is judged as standing still (`MCI-UNKNOWN-VELOCITY-STILL`); a speed over 500 m/s is not judged
    (`MCI-SPEED-LIMIT-500`); and the checkpoint does not hold the alert's state (`MCI-CHECKPOINT-STATE`). Further holes: the pair budget
    can overshoot by one track's
    pairs (`MCI-BUDGET-OVERSHOOT`); the cost of about 6 % of the step (`MCI-COST`); the 5,000 m cap on
    an untracked target's 95 % radius under-covers a long coast (`MCI-R95-CAP`).
  - **Targets near a track not judged.** A controlled track that is not judged (the tracker's flags, no flag row, a refusal of the
    library, a radius over the cap, or the pair budget) is kept placed, and every untracked target inside its reach box (its limit,
    its own radius not held to the cap, the widest untracked radius, what both can travel, a metre) is counted not judged,
    `SkippedNeighbour`, unless a judged track alerts on it: it is never counted clear. A controlled track whose 95 % radius is over
    5,000 m is judged on all of it, never on less than the cap (a radius that is not a number or is negative is judged on the
    cap), so its alerts are those the cap gave and more; it is counted (`over_cap_judged`), with the alert pairs of such tracks
    and the ones the cap's radius would not have given. Its reach is held to the range of the solver (1,000 km): an untracked
    target in the part of the reach beyond it is not judged (`PositionOutOfRange`) and never clear. The report gives the marks, the count of controlled and untracked radii over the cap, and the
    radius at the 99th and 99.9th percentile and the largest of each side (bins of 100 m). A frame whose tracker output could not
    be built is `tracks_unavailable`, in every mode; a lowered mode reads the withheld rows, and the report counts the unavailable frames.
  - **Tests.** `crates/oa-terminal-aids/tests/mci.rs` (the edges, every refusal, and a seeded sweep against the solver
    and a stepping reference), the unit tests of `mci_session` (the pairs, the reach with the two radii set apart and
    held to 5,000 m, the screen at its edge and with the relative velocity, a seeded sweep that the reach and the
    screen drop no pair the solver alerts, the budget counting formed pairs, an ambiguous track staying controlled and
    counted ambiguous, the plan-state counts, the antimeridian in both directions and with a latitude difference, and
    the withheld rows keeping one buffer), and `tools/oa-regional-session/tests/mci_session.rs` (a run with the
    config, a flight plan and a nearby untracked aircraft is byte for byte the run without it, also with the
    automation mode lowered; and the controlled tracks are those of the flight table: a flying plan, not an empty,
    proposed, completed or cancelled one, nor an anonymous address, with the boundary at 0xFFFFFF and 0x1000000; a
    completed plan beside a flying one; two controlling plans, which stay controlled and are counted ambiguous; a
    flight handed off, with this centre's view completed and another's active, which is not controlled, and the
    reverse, which is; and the alert reading the tracks with the automation mode lowered).

- **OA-DSP-142** A redraw that changes part of the list draws only the pixel rows it changes, and its digest
  is taken from the hasher's state above those rows. The pixels and the digest are those of drawing and hashing
  the whole list; the log, the evidence and every digest are the bytes they were. The display keeps, for each
  primitive of the list as last drawn, a hash of the fields that reach a pixel, its layer and the pixel rows it can
  touch (a margin over the rows it writes, held by a test over random primitives, far-off coordinates and every
  glyph). A redraw compares the list in hand with that and takes the rows of every primitive that was added,
  removed or changed, old or new, as the band: the cached background of the static layers there, then every
  primitive of the other layers that can touch the band, in the whole draw's order, clipped to the band. The whole
  list is drawn when a static layer changed, when the state does not belong to the buffer (any other write to it,
  a change of brightness or frame size, a checkpoint), or when the list has more rows than the state holds;
  when no row changed nothing is drawn. The digest keeps the hasher's state every 16 rows of the frame it last hashed
  and hashes from the last state above the first row changed since. Every table is allocated once, with the list.
  A check mode (`--check-redraws`) draws and hashes the whole list beside each redraw and fails the frame on a
  differing byte or digest; the tests run it over a scale load, every cutoff step and command.
  The digest of a control redraw may be taken after the frame is shown (`FileLog::defer_digests`, the
  response measure, which takes them so by default and takes them on the response path with `--digests-at-once`): the redraw holds its frame, a later band redraw first saves the
  rows it is about to overwrite (up to an eighth of the frame's rows, else the frame is hashed then), and the digest is
  that of the buffer with the saved rows put back, which is the frame as it was shown. Two frames can be held; a
  third, a whole draw, or any input that is not a control redraw takes the held digests first. The evidence file is
  the same bytes in the same order as with the digests taken at once, except the word `on time` or `late` of a
  display report's line, which the clock sets (how long the display took to put the frame on the screen) and
  which no digest or record number carries: each held record's line is written, in record
  order, before the line of any later record that is not itself held and before the next frame record. A digest
  that fails is written as the refusal the failure would have been, a frame that is gone as a refusal that says so, and
  a log that closes with a line waiting writes a refusal for it; no line is dropped.
- **OA-DSP-146** When the regional session finds that tracking has failed, the scope steps down to a raw picture of the
  latest position reports instead of going blank, says so, and returns to tracks only after tracking has been healthy
  for a stated number of frames. The signals, thresholds and frame counts are our own choices; no FAA value or rule is
  claimed.
  - **Failure.** Decided once per frame, after its events, from what the session already sees. Three signals. (1) The
    tracker refused at least 5 position reports in the frame and took none (`ALL REPORTS REFUSED`). A refusal here
    is the tracker failing to take a report it should have (validation, a jump, a numerical failure, a full table, or
    nothing counted at all). A duplicate, a late report and a report held by the time gate are what a reconnect replay
    or a clock step looks like: each is counted apart (`duplicates`, `late`, `held`) and counts toward neither signal.
    (2) The tracker panicked while applying a report in the frame (`TRACKER FAULT`). (3) Reports are
    still arriving (the newest arrived at most 3 s before the frame time) and the tracker has taken none for 3 s or more:
    the newest arrival is 3 s or more after the first report that arrived in the first frame, since the tracker last
    took one, in which it took none (`OUTPUT STALE`). Both clocks are arrival (receipt) times, never a report's own
    stamp, so a report stamped long before it arrived moves neither. A frame in which the tracker took any report
    clears the clock, and a report it refuses after one it took in the same frame (a late or duplicate one) starts
    nothing and does not break the count of healthy frames. A frame with no report at all is a feed outage, which the
    feed status already reports, and is not a tracking failure.
  - **Partial failure.** (4) The tracker takes some reports and silently drops the rest (`REPORTS DROPPED`). A report
    offered to the tracker that moves none of the counters that say what became of it is unexplained. Those counters
    are the ones the decision above reads (applied, started, re-filtered, restarted, duplicate, late in the window or
    the ring, held by the time gate, dropped ahead of it), the restart or expiry of a tentative candidate by the report
    (`init_implausible`, `init_window_expired`) and every refusal (by validation, a jump, a numerical failure,
    a full table, an internal refusal of a move, a rejected move decision); no other counter (ticks, rows computed, tracks ended or confirmed) counts. A frame is short when at least 5 of its reports are unexplained and they are at least 1% of the reports
    offered in it (5 of 500 is short, 5 of 501 is not, 4 of any number is not). The failure is decided when 3 of the
    last 5 frames are short: 2 of 5 do not trip it, the 3rd short frame of 5 does, and an alternating run of short and
    ordinary frames trips it on its 3rd short frame. While the picture is in force a short frame is not healthy, so the
    return needs the 10 frames in a row that are not short; alternating short and ordinary frames neither return nor
    escape detection. The normal refusals (jumps, speed, stale, duplicates, late, held, capacity) each move a counter,
    so they are counted reasons and never make a frame short. Measured on the real recorded hour and on the synthetic
    loads, the unexplained reports in normal running are 0 in every frame. Sensitivity limits of this check, by
    design: one short frame in five is tolerated; an alternating run of short and ordinary frames keeps the picture
    in force indefinitely; a tracker that restarts every tentative candidate counts each report as explained
    (`init_implausible`, `init_window_expired`), so this check cannot see it; and the replay of held reports of other
    addresses when a time step moves forward can move the applied or `init_*` counters on behalf of a confirming
    report that was dropped, the same class as the masking by an applied report. Under the radar fusion, which queues a report
    and applies it when its time bucket completes, every report it takes in, ADS-B and plot, ends in exactly one
    counted disposition and one that ends in none is unexplained. An ADS-B report ends in a refusal when offered
    (an address out of range, a full queue that refuses it), a displacement by a newer one, a bucket already
    closed (late), a full event list, or the tracker, which counts a reason or takes it (the disposition counters
    above); a plot ends in a refusal when offered, a displacement, a closed bucket, the bucket's cap, or the
    decision made for it (applied to a track, held, refused, a mismatch, deferred, or taken by no track), and a plot
    decided to be applied ends in the tracker's counters or a key that had ended. A plot taken by no track is
    counted as such; what initiation then does with it (starts, joins or ends a candidate, or leaves it) is counted
    by the candidate counters and not plot by plot. Merging: ADS-B reports are not merged; a candidate formed of
    several plots is counted as merged (`cand_merged_on_confirm`). The fusion's ledger is read after each frame's
    advance, and what it finds unexplained, with the reports of both kinds offered, joins the next frame's count
    on the one rule above (the fusion applies a frame's reports when the frame advances, after the frame's
    decision), so a frame is judged one frame later; a plot applied also counts as input taken, so a session with
    no ADS-B recovers on its plots. The scale tool's report and the log print the counts by kind. LIMIT, listed in
    the hazard log as `RAW-FALLBACK-HOLES`: under fusion, the raw picture omits aircraft seen only by radar (it
    draws the ADS-B reports), and is a condition to be met before the fusion is switched on in the product. The
    decision is made on counts the session already keeps and is replayable from the input log.
  - **Unbuildable output.** When the tracker's output for the frame cannot be built for want of room (the output lost
    work, a full table, a full snapshot, a count that overflowed, the live identity budget), the frame has no rows and the session goes
    on, counted (`build_faults`). A frame that was to show tracks is drawn as the raw picture with the same notice and
    products (`OUTPUT UNBUILDABLE`), logged with its first error; a frame the mode withheld keeps its own reason, is
    counted, and does not enter the picture. The nets hold their alerts as in the raw picture (every open alert is
    counted as withheld), the callsigns are kept, no rows are held for the mode C intruder alert (which reports the
    tracks unavailable and clears its pairs for the frame, as for any unavailable frame), and the live tracks that have no row are counted as such. A broken
    invariant (an emitted row with no live track, evidence from the future, an invalid radius, a missing column) is
    not a lack of room and ends the session as before, with its own error. The failure is a function of the input, so
    a replay of the input log builds the same frames.
  - **Drills.** The scale tool can make the tracker take nothing (`--inject-tracker-failure FROM,TO`), silently drop
    one report in EVERY (`--inject-tracker-drop FROM,TO,EVERY`) or fail to build its output
    (`--inject-output-failure FROM,TO`), on the synthetic load and on a recorded clip; the reports still reach the
    raw picture. Each is checked for the step down by the stated frame (the 1st failed frame, or the 3rd for the
    dropped reports), the notice on every raw frame, no frame with no target drawn, the alerts withheld and counted,
    and the return on the stated frame. The fusion drill silently drops one report in EVERY (ADS-B or plot) where the fusion applies it, from a
    session call (`regional_inject_fusion_drill`); the scale tool carries no radar, so it is run in the tests, on
    synthetic radars and ADS-B, and the fusion's ledger finds each report it dropped. A drill is a measurement on
    the scale tool and is not replayable from the input log. HOLE, listed in the hazard log as `RAW-FALLBACK-HOLES` for revisit after 0.1.0: upstream, a report
    rejected at staging never reaches the tracker, so a failure that rejects every report there is not seen as a
    tracking failure.
  - **The picture.** The newest report of each address, kept as it arrives and dropped after 4 s, drawn through the
    offline raw reducer's own rules applied to the time each report arrived, so a report is drawn when it arrived at
    most 3 s before the frame (exactly 3 s is drawn) and a feed whose stamps lag its arrivals is not blanked: a plain
    position symbol, no track number, data block, leader, history, velocity or alert. A report stamped ahead of the
    frame time, at its source or on arrival, is left out and counted, and sets no time. The banner
    `TRACKING FAILED - RAW POSITIONS ONLY` and a line `NEWEST REPORT s.t S OLD`, the age of the newest report's own
    source stamp (or `NO POSITION REPORT RECEIVED`), are drawn below the status header band, so no pixel of that band
    moves. When the picture could not show some
    positions, the line adds `n NOT SHOWN`: reports the table refused for room, targets the reducer refused for room,
    positions not on the globe or that do not project, and addresses with two payloads at their newest time. These
    never refuse the frame; the reducer's counts for room, age and contradiction are kept in the frame's raw stats.
    A frame of tracks that lost a target for room is still refused. The notice is also among the frame's warnings. Reserve: two text rows.
  - **Marks.** Point-out and ownership marks are not drawn in the raw picture, because no track anchors them. The
    pending point-out list is kept through it and returns with the tracks. The raw frame builds its reducer columns in
    place, so it allocates nothing once the table has been that large.
  - **Nets.** The conflict-alert and terrain-alert cycles do not run. Their state-table entries report `Unavailable`
    with reason `Maintenance` each frame, no alert is shown, and the frame's track, conflict-alert and terrain-alert
    products read `Withheld(TrackingFailed)` (`TRACKING_FAILED` in the text report). Open alerts are not closed and
    not shown: every open conflict alert and open terrain warning is counted as withheld in each raw frame, and the first
    cycle after the return carries on from them with no new onset and no closure.
  - **Recovery.** The picture ends on the 10th healthy frame in a row, a healthy frame being one in which the tracker
    took a report and neither signal holds. Any other frame starts the count again. A console that no longer shows
    surveillance ends the picture at once (cause `MODE CHANGED`).
  - **Counted and logged.** The session keeps the frames drawn raw, the steps down, the returns, the reports left out
    for room, the reports the drill refused, and the changes lost to a full log; each change (frame, time, direction,
    cause) is kept, 64 at most. They are read from the runtime and printed by the scale tool; they are not in the frame,
    so no recorded frame text moves.
  - **Reach.** The offline raw fallback (`replay_build_raw`) is unchanged. A frame of tracks is byte for byte as before.

- **OA-DSP-149** A data block sits beside its symbol at the standard leader length in the standard direction when
  that place is free, and otherwise in the nearest free place; a leader line does not run through another block.
  Shared by the regional session's declutter and the demo's (`core/block_places.rs`).
  - **Standard place.** East of the symbol, 30 px out to the nearest point of the block's box, the block centred on
    the symbol's height: leader length 3, the longest, east of OA-DSP-105. The first length, 14 px, which the traffic
    build draws a block at before any placement, puts the block against its symbol's history dots and its leader line
    against the text, so that an altitude reads as a minus sign and digits; 30 px leaves a gap of about the symbol's own
    size. The value and the direction are ours. A search of the public documents already held for this project found no
    ERAM or STARS leader length or default direction (UK-012); the controller's own direction and length (OA-DSP-105)
    replace it where the console sets them.
  - **Search.** Rings of places, nearest first, each of the eight directions in the order east, north east, south east,
    north, south, west, north west, south west: 30 px (the longest style leader), 46 px, 60 px and 160 px, and for a block that
    may be anywhere a last ring at 320 px. The first place whose box is wholly in view and touches no warning
    text, placed block or symbol is taken, so a block moves away only when the nearer place is taken. A block that
    has no place within the leader cap of OA-REG-085 (160 px to the nearest point of its box) is shortened or not placed
    as before.
  - **Leader lines.** Within that order a place whose leader line crosses no other block's box and no other leader line
    is taken first, then one whose line crosses only other lines, then any clear place. A placed block's own line is
    the one OA-REG-085 draws: from 8 px out of the symbol centre to the nearest point of the box.
  - **Limit.** On the recorded hour at most 1.038 leader lines run through another block's box for each one
    drawn, in each half of the alert flash by itself (approved by Connor, 23 December 2026). It is per half
    because an average over the hour looks better when labels are missing in one half.
  - **Missing labels.** A block that is not drawn has no leader line and is in the way of none, so missing labels
    lower the rate of a half. The blocks drawn for aircraft in an alert, with the altitude, without it and of aircraft
    with no altitude, are therefore counted in each half. The half with fewer has at least 95 in 100 of the
    other's, and each half at least 21,000 on that hour (22,342 and 22,178 now). With the alert tags left out of the
    off half it had 5,372 against 22,345, and by the rate alone it passed. A half with no leader line fails, and so
    does a report with a row missing or there twice. The tag audit job checks all of it (OA-REG-085).
  - **Room left.** The drawing is close to the limit: 1.0375 in the on half and 1.0358 in the off half, so 63 more
    crossings on the 123,501 lines of the on half are too many.
  - **No place in an alert.** What is shown of an aircraft in an alert whose block has no place is in OA-DSP-085:
    its symbol, a dashed outline round it, and a count. It has no block and no leader line, so the rate
    above says nothing of it.
  - **Stability.** A block keeps the direction it had in the last frame while that place is clear and no nearer
    place is, the standard direction excepted, which is taken whenever it is free, so a block does not hop between
    scans; the regional session keeps the place of each address. The demo keeps none, since a frame there must be
    the same whether or not the frames between were drawn (OA-DEMO-009): it places its blocks in callsign order, so a
    place changes only when the scene around it does.
  - **Tests.** `block_places.rs` (the places, the line, the crossing tests at their edges, the order within a
    ring), `surveillance.rs` (the search against the exhaustive one, the cap, the crossing and the kept place) and
    `oa-demo-engine` (`label_placement_*`).
- **OA-DSP-155** The regional session takes the wake cue config from `--wake-config FILE` on `run` and on `replay-log`, and
  runs no wake check and draws no cue without it (HZ-WAKE-001). Every region size, limit and the caution margin are our own,
  not FAA values.
  - **Config.** Strict text of at most 4,096 bytes, read through the guard, in the form of the CRDA config (OA-FLT-064): one
    line `caution_margin_m METRES` (186 to 20,000, whole metres; a margin under the release margin of OA-DSP-170 is refused
    with its line number), then at most 8 lines `final NAME lat_e7=N lon_e7=N course_mdeg=N length_m=N
    half_width_m=N floor_ft=N ceiling_ft=N`, with the same keys, units, ranges and refusals as the CRDA approach line. The
    reference point of a final is its threshold and the course is the direction of flight on final, degrees TRUE. The
    margin comes first and is given once. A repeated, missing, misplaced or out-of-range line, a repeated name, a ninth
    final and a file with no final are refused naming the line. Nothing has a default: the file states every number, the
    margin included.
  - **Fit.** A final whose region reaches more than 20 km from its threshold (the local plane's extent, taken as the
    square root of length squared plus half-width squared) is refused at startup, naming it.
  - **Log.** Input record 36 is the SHA-256 of the file and the SHA-256 of the wake table (OA-DSP-148), written after
    the CRDA and code bank records. A replay is given the same file again; another file is refused at that record
    naming both digests, another table is refused naming both, and a replay given none is refused naming the digest.
    A replay given a config whose log has no record 36 is refused, by name, at the first record after the setup
    records (or at the end of a log of setup records alone). The run settings name the digest, the margin and each
    final.
  - **Tests.** `wake_session_tests.rs` (the file's every refusal at its bound) and `tests/wake_session.rs` (the digest,
    the settings, the replay with the same file, another file and none).
- **OA-DSP-156** Each scan, for each final of the config, the aircraft inside its region (OA-DSP-130's region test, both
  edges included, and the altitude limits, both included) are put in order of distance to the threshold and each is
  compared with every aircraft ahead of it (OA-DSP-121) against the wake minimum the table gives for the two
  types (OA-DSP-147). The type of an aircraft is the type of the flight live at the centre that holds its address
  (OA-FLT-072) and nothing else.
  - **Binding leader.** For each follower the candidates are the aircraft ahead of it in the order whose pair can be
    checked (below) and whose minimum is a distance the in-trail check takes (0 to 100,000 m). The shortfall of a
    candidate is its minimum less its gap along the final to the follower, metres, so a negative shortfall is a
    margin. The severity of a candidate is the state OA-DSP-157 gives its pair alone (alert, caution or normal). The
    most severe candidate is the binding leader, and among those of that severity the one with the largest shortfall.
    On equal shortfalls the nearer leader binds, and when two leaders are at one distance, the one with the lower
    address. The cue is drawn for the binding leader and its state comes from that pair, so the cue is never less
    severe than any candidate's. A candidate whose minimum the in-trail check cannot take (not finite, or outside 0
    to 100,000 m) is left out and counted, by the library's reason (`REQUIRED NOT FINITE`, `REQUIRED OUT OF RANGE`,
    OA-DSP-158), as an adjacent pair's is. A leader past the one next ahead binds only when its minimum less the
    gap the aircraft between give is more than that aircraft's own minimum: a Heavy (A388), a Small (B738) 7,000 m
    behind it and a Small (C172) 7,500 m behind that is short of the Heavy's 14,816 m (14,500 m) and is held to
    the Heavy, but at a gap of more than 7,408 m of the B738 behind the Heavy it is held to the B738, and at 7,408 m they
    tie and the nearer binds. Cost: the pairs of a final are at most 15 x 16 / 2 = 120, in fixed arrays, nothing allocated.
  - **Count.** A cue whose binding leader is not the aircraft next ahead is counted in `WakeFrame::non_adjacent` and
    shown on the status row as `BINDING NOT ADJACENT n` (OA-DSP-158). It is for the report: the row shows nothing
    when every cue is drawn.
  - **Types.** `flight::aircraft_types` lists `(address, type)` of every flight live at the centre, sorted by address.
    A flight with no type gives all zero bytes, and so do two live flights holding one address with different types:
    the type is never picked between two. An aircraft whose address no flight holds has no type. A type that is missing
    or not in the table is never read as small, as a large aircraft or as having no minimum.
  - **Reasons.** A pair is unchecked when it is the pair of an aircraft and the one next ahead of it and cannot be
    checked. It is counted once, under exactly one reason, whatever the other aircraft ahead of the follower: a
    follower has one adjacent pair, so it is counted at most once. A pair of a follower and an aircraft further ahead
    that cannot be checked is not counted and is not a candidate: the aircraft that makes it unchecked is in an adjacent
    pair of its own and is counted there, or the table has no minimum for the two (a blank cell, which asks for
    nothing). An unchecked adjacent pair has no cue of its own, but the follower is still held to a leader past it
    that can be checked, and has that cue. The reasons, in this order of precedence: a position the tracker does not vouch for (`COASTING`, `UNCERTAIN`, `MOVE UNCONFIRMED`,
    `RADAR DISAGREES`, `FLAGS UNKNOWN`, `NO ALTITUDE`, the leader's before the follower's), then `NO TYPE`, then `TYPE NOT
    IN TABLE`, then `NO WAKE MINIMUM` (both categories known and the table's cell blank). Such an aircraft stays in the order
    and is never a leader or a follower of a checked pair; the aircraft ahead of it still lead the aircraft behind it.
    The position reasons are those of OA-DSP-130. `NOT PLACED` counts a cue
    whose far end has no place, and `OVER CAPACITY` the pairs of a final with more than 16 aircraft inside it (none of
    its pairs is checked, since leaving one out would pair another with the wrong leader). A refusal of the library's
    own checks is counted by name (duplicate address, a value out of range).
  - **Source.** JO 7110.65BB CHG 2 paragraph 5-5-4h separates an aircraft on approach "behind another aircraft to the
    same runway" by the TBL 5-5-2 minima, which is read here as any aircraft ahead of it and not only the next. The
    shortfall and the choice of one binding leader for the cue are ours, so that one cue is drawn per follower.
  - **Limits.** A follower with no checkable leader at all has no cue, and a follower whose only checkable leader is
    not the one that binds in the field is not clear of all wake. The cue's figures are the gap
    now against the requirement now; JO 7110.65BB paragraph 5-5-4h asks for the TBL 5-5-2 minimum to exist at the
    time the preceding aircraft is over the landing threshold, which OA-DSP-171 adds as an alert on the predicted
    gap, with its own limits. A pair ends when
    its leader crosses the threshold: an aircraft at 0 m still leads and one just past it is not on the final. A final
    holds at most 16 aircraft and a frame at most 120 cues (8 finals of 15 pairs).
  - **Pair gate.** A follower is paired with an aircraft ahead only inside the gate of OA-DSP-172: lateral and
    vertical, so that aircraft on parallel finals inside one wide region, and aircraft stacked at different altitudes
    on one final, are not paired as if one behind the other. A pair the gate refuses is counted (OA-DSP-158).
  - **Altitude band.** An aircraft inside the region on the map and outside the final's altitude limits is not on the
    final. It is left out of every pair and counted, by aircraft, as `OUT OF ALT BAND` (OA-DSP-158).
  - **Tests.** `wake_session_tests.rs` (each reason once, the input order, the binding leader at its ties and at each
    candidate it skips, a leader past the next one at the gap where it starts to bind, an aircraft leaving by
    altitude, distance and width at their edges, two finals, the capacity, the library refusal, the synthetic scenes
    that count the cues not bound by the next aircraft) and
    `flight.rs` (`aircraft_types_are_those_of_the_live_flights_by_address_and_a_contested_address_has_none`).
- **OA-DSP-157** A pair that is checked is drawn as a cue (ATPA style) on the scope: a line along the final from the
  trailing aircraft, ahead of it, to the point at the required wake distance, a tick across its far end and the gap now
  against the required distance in nautical miles to a tenth (`3.2/4.0`), in `oa_display::wake_cue`. The cue is drawn
  on the layer of the history trails, after the traffic is placed, so no block moves for it and a cue never hides an
  aircraft. Nothing is added to the palette.
  - **States.** Alert when the gap is under the required distance, caution when it is at least the required distance and
    under it plus the margin the config gives, normal otherwise. Reaching a bound exactly is not under it. These are
    the bounds a state is entered at; a state is left by the bounds of OA-DSP-170. The
    states are told apart by form and not by colour alone: normal is a solid one-pixel line in the dim text colour;
    caution is a dashed one-pixel line in the alert colour with `C` before the figures; alert is a solid two-pixel
    line in the alert colour with `W` before the figures, as the alert markers write caution and warning. An alert
    raised by the gap predicted at the leader's crossing alone (OA-DSP-171) is the same line with `P` in place of `W`,
    and its figures are the predicted gap against the required distance.
  - **Figures.** The gap is rounded down to a tenth (a shortfall is never shown as the requirement, and exactly 2.0 NM is
    shown as 2.0), and the required distance is the table's own tenths. A figure past 99.9 is shown as 99.9.
    The far end is at the follower's own lateral offset and may lie past the threshold.
  - **Placement.** The figures are placed clear of the ink already on the scope: every text row (data blocks, map
    labels, other cues' figures), every line, polyline, rectangle and circle on the layer of the cues or above it
    (leaders, symbols, other cues), and the cue's own line and tick. Sixteen places are tried in a fixed order and the
    first whose bounds (the conservative bounds of the text, two pixels on every side) touch none of that ink and lie
    on the picture is used: right of the far end (8 px out) then left of it (12 px out, since right-aligned bounds end
    4 px past their anchor), at the far end's height, one row above, one below, two above and two below; then centred
    above and below the far end, one and two rows out; then centred above and below the middle of the line. A row is
    18 px. When no place is clear the line and tick stay, the figures are dropped and the cue is counted, `FIGURES NOT
    PLACED n` on the status row (OA-DSP-158); the figures never overlap. Lines on the map layers below the cues
    (rings, airways, boundaries) are not ink here: the figures may cross them.
  - **Source.** The required distance is the table's (OA-DSP-147, JO 7110.65BB CHG 2 TBL 5-5-2). ATPA is the FAA's
    terminal automation function that gives a controller the required spacing between aircraft on final. The FAA's
    own display rules for it (the cone, its colours, the states and the margin that gives a caution) were not found in
    JO 7110.65BB chapters 2, 5, 13 and 14, in JO 7210.3 or in any public FAA document held for this project
    (UK-013). So the form of the cue, the three states, the caution margin (stated by the config), the colours and
    the figures' format are ours, not the FAA's.
  - **Capacity.** At most 128 cues are read; a cue whose trailing aircraft is off the picture, or whose far end has no
    place on it, is not drawn and is counted off the picture. The rows are reserved only when the run gives a
    config, so no frame moves without one.
  - **Tests.** `wake_cue.rs` (the text, the form of each state, the tick in every direction, off the picture, the
    capacity, each kind of ink and the order of the places, no clear place, the picture's edge), `wake_session_tests.rs`
    (a frame test that the figures' pixels never fall on aircraft ink in the normal, caution and alert scenes and a
    crowded one, and that a very crowded one drops them; each state at, just under and just over the required distance and the margin,
    the far end's place, the figures' rounding) and `tests/wake_session.rs` (a cue drawn in each state, and a replay).
- **OA-DSP-158** The status area speaks of the wake check only when a cue cannot be drawn, and every alert start and end is
  in the alert log.
  - **On the ground (OA-CA-079).** An aircraft inside the region that reports on the ground is left out of every pair and
    counted by aircraft as `ON GROUND`, after `OUT OF ALT BAND` on the row.
  - **Status.** After the CRDA notice on the track-loss row, `WAKE n CUES, m NOT DRAWN` and each reason by name with
    its count (`NO TYPE`, `TYPE NOT IN TABLE`, `NO WAKE MINIMUM`, the position reasons, `NOT PLACED`, `OVER CAPACITY`,
    `OUT OF ALT BAND` (aircraft, not pairs), the library refusals), then `GATED LATERAL n` and `GATED VERTICAL n` for pairs the gate
    refused (OA-DSP-172) and `PREDICTION NO VELOCITY n`, `PREDICTION LEADER SLOW n` and `PREDICTION OVER HORIZON n` for pairs
    whose crossing is not predicted (OA-DSP-171), each shown only when not zero, then `OFF PICTURE n` for cues off the picture, `ALERT LOG FULL n` for records the log had no
    room for and `FIGURES NOT PLACED n` for cues drawn without their figures (OA-DSP-157). When every cue is drawn the cues are the status and the row shows nothing. Without a track product the
    row says `WAKE NO TRACK PRODUCT, NO CUES`. The notice gives way before any other, as the CRDA notice does.
    Of these, only `PREDICTION NO VELOCITY` is a degradation (the pair is not checked ahead for want of a velocity) and
    it reaches the track-loss row by itself when it is not zero. `GATED LATERAL`, `GATED VERTICAL`,
    `PREDICTION LEADER SLOW` and `PREDICTION OVER HORIZON` are normal operation: a pair outside the gate or a slow or
    distant leader is not a fault, and they are on the status text and never bring the track-loss row up alone.
  - **Alert log.** An alert is a pair (final, follower, leader) in the alert state. Each scan, a start is recorded
    for a pair newly in alert, and an end for a pair that was in alert and is not, with its reason: `CLEARED`
    when the follower still has a cue, `NO CUE` when it has none (an aircraft left the region, the pair cannot be
    checked, or the frame had no tracks). A new leader ends the alert behind the old one and starts one behind the new.
    A state held under OA-DSP-170 is in force: an alert held between the required distance and the release bound is
    one alert, with one start and one end; an alert that changes basis (gap now, predicted) while held is the same alert.
    Ends come before starts, each in order of final, follower and leader. A start holds the gap and the requirement of
    the scan it began on and an end those of the last scan the alert was in force. The log holds 65,536 records; one
    past that is counted (`ALERT LOG FULL`). The run writes it as `wake-alerts.tsv` (listed in the manifest) when it
    was given a config. The file is version 2: its last column is the basis, `NOW` for an alert on the gap now and
    `PREDICTED` for one raised by the predicted gap alone (OA-DSP-171), the figures being those of that basis.
  - **Limits.** The log is of the cue's alert state, which is ours (OA-DSP-157), and not a record of a loss of
    separation. No other safety net reads it.
  - **Tests.** `wake_session_tests.rs` (the status text with every count, silence when drawn, no track product, the
    log's starts, ends and reasons, a new leader, a full log, a cloned session, the log under oscillation across
    the bounds) and `tests/wake_session.rs`.
- **OA-DSP-170** The state of a pair on final is held from scan to scan, so that a pair holding at a bound does not
  flicker between states. The state is entered at the bounds of OA-DSP-157 and left only at a release bound.
  - **Entry.** From any state, the gap under the required distance is an alert, and at least the required distance and
    under it plus the caution margin is a caution (OA-DSP-157). A pair with no state held (a normal pair, a new pair)
    is entered at these bounds.
  - **Release.** An alert is left only when the gap is at least the required distance plus the release margin, to a
    caution when the gap is under the required distance plus the caution margin and to normal otherwise. A caution is
    left only when the gap is at least the required distance plus the caution margin plus the release margin. Reaching
    a release bound exactly is leaving; being under it is holding.
  - **Release margin.** 185.2 m, one tenth of a nautical mile (`wake_session::RELEASE_M`). Ours, not an FAA value
    (UK-013): the figure the cue shows is in tenths of a nautical mile (OA-DSP-157), so a state is not given up before
    the figure has moved by one step, and a gap that wanders by less than that does not change the state.
    A config whose caution margin is under 185.2 m is refused when it is read. The least whole number of metres it may
    state is 186 (`wake_session::MIN_MARGIN_M`), so that the release bound of an alert (the required distance plus
    185.2 m) is under the caution bound (the required distance plus the margin) and a gap that opens gradually leaves
    an alert for caution. A gap that opens past both bounds in one scan goes from alert to normal.
  - **Held per pair.** The state is held for the pair (final, follower, leader) in `WakeSession`, from the cues of the
    last frame that were in alert or caution. A pair with no cue on a scan (an aircraft left the region or the final,
    the pair cannot be checked, the follower has another binding leader, or the frame had no tracks) holds nothing on
    the next: it is entered at the bounds, and its alert has ended in the log (OA-DSP-158). The hold is reserved once
    at the capacity of the cues and a frame allocates nothing.
  - **Source.** Ours. JO 7110.65BB gives the minimum and no display rule for a spacing cue (UK-013), so neither the
    states nor the hold between them is the FAA's.
  - **Held leader.** The leader a follower was held to on the last scan stays its binding leader (OA-DSP-156) only
    while its pair is at least as severe (alert over caution over normal, as OA-DSP-157 gives the pair alone) as the
    most severe candidate. A candidate of greater severity binds at once, whatever the margin between the shortfalls,
    so a leader held at a caution or a normal never hides another in alert or caution, and a new alert is logged.
    Among candidates of the severity of the held leader, it stays until another's shortfall is at least the release
    margin (185.2 m) more than its own; reaching that margin exactly is changing. A follower whose two leaders trade
    the largest shortfall by less than the release margin at one severity keeps one cue, one alert and one start in
    the log. The hold is lost when the held leader leaves the final or its pair cannot be checked, and the best
    candidate binds. Ours, like the release margin.
  - **Limits.** When the binding leader of a follower does change, the pair with the new leader is a new pair and is
    entered at the bounds, and the alert behind the old leader ends in the log and one behind the new leader starts
    when it is in alert.
  - **Tests.** `wake_session_tests.rs` (`a_held_state_is_left_only_past_the_release_bound_exactly` at each bound, a unit
    either side; `a_pair_at_a_bound_holds_its_state_and_the_log_holds_one_start_and_one_end` for the oscillation across
    the entry bound and across the caution bound, and the log; `a_pair_that_dissolves_holds_nothing`;
    `a_held_leader_stays_binding_until_another_exceeds_it_by_the_release_margin` at the release margin and a unit
    either side; `leaders_trading_the_largest_shortfall_do_not_swap_the_cue_or_the_log`;
    `a_held_leader_never_hides_a_more_severe_pair` (a caution held with an alert elsewhere, a normal held with a
    caution elsewhere, at the margin, and through the session with the start logged);
    `a_frame_of_a_full_final_allocates_nothing`).
- **OA-DSP-171** The cue also alerts on the gap predicted at the moment the leader crosses the threshold (JO 7110.65BB
  5-5-4h), from both aircraft's speeds along the final.
  - **Rule.** The leader's time to the threshold is its distance along the final over its speed along the final. The
    predicted gap is the follower's distance less the follower's speed times that time (a follower not closing is
    taken as holding its distance). A leader at or past the threshold has crossed and the predicted gap is the gap
    now. The speeds are the tracker's filtered ground velocity along the course. A predicted gap under the required
    distance is an alert, on the basis `PREDICTED`, entered at that bound and held under OA-DSP-170 until the
    predicted gap is at least the required distance plus the release margin. The prediction only adds: the state
    from the gap now (OA-DSP-157, OA-DSP-170) is computed as without it and is never lowered, and an alert on the gap
    now has the basis `NOW`. The binding leader is chosen as OA-DSP-156 with the shortfall the greater of the two.
  - **Not predicted.** The crossing is not predicted, and the pair is counted under its own reason on the status row
    (OA-DSP-158), when either aircraft has no velocity (exactly zero east and north), when the leader's speed is
    under 20 m/s or it is moving away, or when the leader is more than 120 s from the threshold. The 20 m/s and the
    120 s are ours, with no FAA source (UK-013): a leader under 20 m/s is taken as not on a final approach, and
    beyond 120 s a speed held constant is too long an extrapolation to trust.
    The reasons are said in this order, no velocity first.
  - **Display and log.** `P` in place of `W` and the predicted gap in the figures (OA-DSP-157); the basis column of
    the alert log (OA-DSP-158).
  - **Limits.** The speeds are held constant to the crossing, so the leader slowing on final is ignored: the leader
    crosses later than predicted, so the predicted crossing is early. A follower decelerating on final makes the
    predicted gap at the crossing smaller than it will be, an early alert and at worst a false one. A predicted alert
    drops with no hold when the velocity becomes unknown or the leader falls under 20 m/s, since the pair is then not
    predicted. Exactly zero east and north is read as no velocity because the track carries no velocity-valid flag, so
    a real stationary aircraft is also read so. The velocity is the tracker's, mapped to the final's plane at the
    aircraft as the final monitor maps it, and carries its error. An alert held on the gap now is released as without
    the prediction: only an alert that entered or was last raised on the prediction is held on it.
  - **Tests.** `wake_session_tests.rs` (`the_gap_at_the_crossing_is_predicted_and_each_refusal_is_its_own`,
    `a_predicted_alert_is_entered_at_the_minimum_held_to_the_release_and_never_lowers_the_gap_now`,
    `a_gap_that_will_be_short_at_the_crossing_is_an_alert_on_the_prediction_and_logged_so`,
    `the_prediction_never_drops_an_alert_on_the_gap_now`, `a_predicted_alert_is_held_and_the_log_holds_it_once`,
    `an_alert_held_on_the_gap_now_is_not_held_on_the_prediction`,
    `the_basis_of_a_held_alert_decides_whether_the_prediction_holds_it`,
    `the_speed_is_the_velocity_mapped_to_the_plane_at_the_aircraft`,
    `a_crossing_not_predicted_is_counted_by_reason_and_only_no_velocity_reaches_the_track_loss_row`), `wake_cue.rs`.
- **OA-DSP-172** A follower is paired with an aircraft ahead only inside the gate of JO 7110.65BB 5-5-4g and the note to
  TBL 5-5-2.
  - **Rule.** Lateral: the two aircraft's lateral offsets from the final differ by at most 762 m (2,500 ft),
    inclusive. Parallel runways less than 2,500 ft apart are one runway and so one final of the config. Vertical: the
    follower is less than 1,000 ft below the leader's pressure altitude, or less than 500 ft for a leader of
    category E. A follower above the leader is never refused. A refused pair is counted on the status row (OA-DSP-158),
    the lateral reason first, and is no candidate for the binding leader.
  - **Hold.** A pair that passed the gate on the last scan stays paired until it is clearly outside: the lateral
    offsets differ by more than 862 m (762 m plus 100 m), or the follower is 1,100 ft or more below the leader (1,000 ft
    plus 100 ft; 600 ft for a category E leader). A pair not paired on the last scan, including one new on this scan,
    enters only inside 762 m and above the limit, and a pair absent from a scan is new again. Both 100s are ours, with
    the reason that the tracker's lateral scatter on one aircraft is of that order and 100 ft is one step of Mode C
    altitude, so a pair at the edge does not enter and leave with each scan; no FAA value gives them.
  - **Source.** 5-5-4g1 and 5-5-4g2 name the 2,500 ft, the 1,000 ft for category A to D and the 500 ft for category E.
    Taking the leader's current altitude as its flight path is ours.
  - **Limits.** The path of a descending leader is below its current altitude, so a same-runway follower more than
    1,000 ft below a high leader is not paired until it is inside the gate, and today it would be. This gate can
    remove an alert that exists without it. The lateral offset is of the aircraft now and not along the path, and
    a final's region has the config's own altitude limits (a floor and a ceiling, required for each final) and
    nothing else keeps an overflight inside them out of the region.
  - **Tests.** `wake_session_tests.rs` (`the_gate_refuses_at_762_m_and_at_1000_ft_below_and_500_for_category_e`,
    `the_gate_counts_each_refused_pair_once_and_only_a_pair_that_could_be_checked`,
    `aircraft_on_parallel_lines_in_one_region_are_paired_only_inside_the_gate`,
    `a_paired_pair_leaves_the_gate_only_100_m_or_100_ft_past_it`,
    `a_pair_jittering_at_the_edge_of_the_gate_keeps_one_alert_and_one_that_left_is_new_again`).
- **OA-DSP-140** The number of tracks not eligible for a minimum below 5 NM where one can apply (OA-CA-070) is shown as `ISR n` on
  the status strip's track-loss row, after the stop lines (INPUT LOG STOPPED, ALERT END NOT AUDITED) and before every other
  notice (route, ALT, hold, CRDA, codes), never dropped or cut (the other notices give way, last first); when marked aircraft
  show no tag on the scope the count goes on `, m NOT SHOWN` (OA-DSP-181). `n` counts every marked aircraft the session holds, those
  off the screen included; `m` only those the scope draws, so an aircraft off the screen is in `ISR n` and not in `NOT SHOWN`. When the host gave the separation settings, the basis
  and the declarations that are on are a notice of their own after the capacity notices (OA-CA-091), which may give way.
  The selected aircraft has a 3 NM ring only where conflict alert would use 3 NM for it: eligible (OA-CA-070), and 3 NM, within a
  metre, the minimum of the first volume whose area and altitude band hold it at its position and altitude, else the default
  volume's (`oa_ca::in_three_nm_area`). The ring speaks of the selected aircraft alone: a pair takes the largest minimum of its
  two aircraft and the point midway (OA-CA-008), so it may be judged at 5 NM while the ring shows 3. The ring is the
  controller's halo tool at 3.0 NM, drawn without entering a tool; an aircraft marked ISR has none, and the controller's own
  halo can still be requested for any aircraft. The glyph, the colour and the place are our own, labelled as ours; no FAA display specification of ISR was found beyond the data block text.
  - **Source.** FAA JO 7110.65BB para 5-5-4 (STARS Fusion: fusion target symbol 3 miles; ISR displayed in the data block 5
    miles, with its NOTE that an unexpected ISR may require action); the glossary entry INCREASED SEPARATION REQUIRED (ISR)
    ("the confidence level of the track requires 5 NM separation"); para 5-4-4 b.2 (5 miles during ISR alerts under STARS
    Fusion); JO 7210.3EE para 3-6-4 (ISR is required outside the range for PAM or normal use of certified tower radar
    displays). ERAM's 3 NM target symbol is the symbol of the 3 NM condition of 5-5-4. What in STARS sets ISR is not in
    these pages; the rule here is OA-CA-070's.
  - **Our own choice.** The sources put ISR in the data block, and OA-DSP-181 draws it there where it has room. All sixteen bits
    of a target's flags are in use, so the tag is carried as a mark of the block policy (as `POS?` is), which changes neither the
    target's wire format nor any frame without an ISR aircraft. A track new to the mode's record, or after a gap in a radar's
    plots, is ISR for that radar's first two scans even with every setting off (OA-CA-092), so the ISR count and tags are not only
    a marking of tracks that were already held at 5 NM.
  - **Not done.** A tone or a message when ISR newly appears; the equipment's own ISR trigger; the ERAM 3 NM target symbol's
    shape; a request command for the 3 NM ring beyond the halo tool. Each is a hole to revisit.

- **OA-DSP-181** An aircraft marked ISR, where a minimum below 5 NM can apply and not eligible for one (OA-CA-070), has the word
  `ISR` by its data block, in the block's own ink, never in the alert colour. The word changes no placing: the blocks are laid
  out as if no aircraft were marked, so every block, row, leader, count and notice of placing is what it would be without the
  mark, and the word is written last, after the block's tags or, where the block has no tag or the word does not fit there, on a
  row under the block's last shown row (where its first row would be for a target with no block), only where it is wholly in view
  and covers no text, no position symbol and no swatch of the weather legend (OA-DSP-189). It never costs an alert tag, a
  callsign, an altitude or a block. Where it has no
  such room, or its block is left out or shortened past its tags, it is left off and counted: `ISR n, m NOT SHOWN`. A frame tests its
  words against at most `BOX_TESTS_MAX` (100,000) boxes of text, symbols and swatches in all; a mark whose turn comes after that is
  not tried, and is counted the same. The tag is
  the block policy's mark `MARK_ISR` (`TrafficBlockPolicy::identity_claims`, bit 5) and the tag table's row `TAG_ISR` (kind
  `separation`); it is not a flag of the target, and it sets no alert, position or association. An aircraft that is eligible,
  or outside every 3 NM area, has no tag.
  - **Source.** FAA JO 7110.65BB para 5-5-4b (STARS Fusion): "When displaying ISR in the data block - 5 miles", with its NOTE on an
    unexpected ISR; the pilot/controller glossary: INCREASED SEPARATION REQUIRED (ISR) "Indicates the confidence level of the track
    requires 5 NM separation. 3 NM separation, 1 1/2 NM separation, and target resolution cannot be used." No FAA display
    specification of the tag's text, colour or place was found beyond the words "ISR" and "in the data block".
  - **Our own choice.** The text `ISR` (the order's own word), its place and its ink (not red, because red is alert only) are
    ours, as is that it gives way to every other thing on the scope.
  - **Hazard.** `HZ-NET-STATE-001`: an aircraft held at 5 NM whose block does not say so.
  - **Residual risk.** In packed traffic many marked aircraft show no `ISR`; the count on the strip says how many, not which,
    and the ring withheld is seen only for the selected aircraft. A controller who applies 3 NM to one of them does so to an
    aircraft the alert holds at 5 NM.
  - **Tests.** `isr_moves_shortens_and_leaves_out_nothing`,
    `a_shortened_alerting_block_keeps_its_altitude_beside_isr`, `a_lone_aircraft_has_the_word_after_its_tags_or_under_its_block`,
    `a_mark_the_work_bound_leaves_untried_is_counted_as_not_shown` and
    `a_swatch_of_the_weather_legend_is_not_covered`
    (`tools/oa-regional-session/src/surveillance/tests/isr_block_tests.rs`), `the_cells_give_the_answer_of_every_box`
    (`crates/oa-reference-display/src/isr.rs`),
    `the_isr_count_says_how_many_are_not_shown` (`crates/oa-reference-display/src/controls.rs`),
    `each_state_tag_of_the_table_is_drawn_from_its_condition_and_in_the_table_order` (`crates/oa-display/tests/tag_table.rs`, the
    tag's row).
- **OA-DSP-182** The session sets the ISR mark of every track the 3 NM mode marked ISR in the frame, and carries it to the display in
  the presentation frame: bit 5 of `ScopeTarget::claims`. The mark, the count `ISR n`, the withheld ring and the conflict alert's 5 NM
  minimum are one verdict, read from one list written by one pass over the frame's rows (`SeparationMode::classify`); a track that is
  eligible or outside every area is not in the list, and the list is rewritten each frame.
  - **Source.** As OA-DSP-181 and OA-CA-070.
  - **Our own choice.** The claims byte of the presentation frame carries the mark, so the frame's layout and its minor version do not
    change; a frame in which no aircraft is marked is byte for byte what it was.
  - **Hazard.** `HZ-NET-STATE-001`.
  - **Residual risk.** A display that ignores the bit draws no tag; the count on the strip is still there.
  - **Tests.** `with_the_areas_validated_a_good_direct_adsb_track_is_eligible_and_the_others_carry_the_isr_mark` and
    `by_default_adsb_alone_is_not_a_basis_and_every_track_in_the_area_carries_the_mark`
    (`surveillance/tests/separation_tests.rs`), `the_clock_only_moves_forward_and_a_checkpoint_copy_carries_the_new_tables`
    (`separation_mode.rs`).

- **OA-UI-001** Selection, intent queue, completion and presentation are pure functions over caller-supplied plain values.
- **OA-UI-002** Bound flight identity includes all GUFI network-order bytes, aircraft address, reporting centre and plan ID, compared in full.
- **OA-UI-003** Target-view operations refuse more than 4,096 rows before scanning.
- **OA-UI-004** Selection distinguishes absent, raw-track-only and full-flight-bound states.
- **OA-UI-005** Address selection requires exactly one current target row and the expected generation.
- **OA-UI-006** A raw-track-only selection is displayable but cannot enqueue a control intent.
- **OA-UI-007** Binding refuses absent, ambiguous or mismatched full identity claims.
- **OA-UI-008** Missing tracks, duplicate addresses, malformed reserved fields and stale views/generations have named refusals.
- **OA-UI-009** Clearing selection never erases or retargets pending intents.
- **OA-UI-010** Assigned and interim altitude set/clear requests are typed intents, separate from authoritative flight mutation.
- **OA-UI-011** Handoff offer, accept, take and cancel intents name stable unit identifiers.
- **OA-UI-012** The fixed 32-row SoA queue reports capacity without allocation, panic or silent drop.
- **OA-UI-013** Each intent retains full identity, generation, view/input sequences, supplied issue timestamp and original typed request.
- **OA-UI-014** Accepted input sequences increase strictly; retries and backwards sequences have explicit outcomes.
- **OA-UI-015** Dispatch preflight rechecks current address uniqueness, generation and full identity against a non-backwards view sequence.
- **OA-UI-016** Completion names the exact pending head sequence; a mismatch cannot remove it.
- **OA-UI-017** Address reuse, disappearance and selection changes never rebind a queued intent.
- **OA-UI-018** Selection/queue refusals and completion outcomes remain explicit and presentable.
- **OA-UI-019** Interaction status uses the existing display list with bounded text and explicit viewport/capacity refusal.
- **OA-UI-020** Display interaction does not mutate or depend on the flight subsystem; the regional bridge remains responsible for authoritative identity and authority validation.
- **OA-UI-021** Before an entry is sent, the console row shows what it will do, built from the current flight view and stated as the change it makes: `AAL123 ALT 240 -> 310` for an assigned altitude, `AAL123 INT NONE -> 100` for an interim altitude, `AAL123 HO -> SECTOR2` for an offer, `AAL123 ACCEPT FROM SECTOR1` for an accept and `AAL123 TAKE FROM SECTOR1` for a take. When the preview cannot be built (no actor, no selection, a stale selected view, or no fresh flight view) the row says why and the entry is not queued. The preview is display only; the preflight and the bridge still decide the entry.
- **OA-UI-022** A take (forced handoff) is the only entry that waits for a second entry. The first `HO_TAKE` is held with its flight, generation and unit and shows `TAKE PENDING`; `ENTER` within 5 s sends it. The pending take expires when 5 s have passed (5 s exactly is expired), is recorded as expired and shows `TAKE EXPIRED: ENTER THE TAKE AGAIN`; it is also dropped when the frame advances or input is lost. Every other intent is sent on its single entry.
- **OA-UI-023** `UNDO` issues the reverse typed intent for the last accepted entry, within 10 s of that entry: an assigned or interim altitude returns to the value the flight view held just before the entry, or is cleared when it held none; an offered handoff is cancelled; a cancelled handoff is offered again to the unit it named. The reverse goes through the same identity, freshness and authority checks as any entry. An accepted undo spends the entry, so an entry is undone once.
- **OA-UI-024** `UNDO` is refused, with the flight unchanged and the entry kept where the refusal does not spend it, as `UNDO REFUSED: NOTHING TO UNDO` when there is no entry (including a second undo), `NOT YOUR ENTRY` when another unit made it, `TOO LATE` more than 10 s after it, `HANDOFF BACK INSTEAD` for an accept or a take, `CHANGED SINCE` when the field it changed has changed since (another entry or a flight-data update), and `CANNOT RESTORE` when the prior value was an altitude form no typed intent can restore. `NOT YOUR ENTRY`, `TOO LATE`, `CHANGED SINCE` and `CANNOT RESTORE` each end ` - ENTER A NEW ONE` (OA-REG-102).
- **OA-UI-025** Each entry shows its own result on the console row for 5 recorded seconds: the preview followed by `ACCEPTED`, `UNDONE` or `REFUSED: <reason>`.
- **OA-UI-026** Every accepted, refused, expired and undone controller entry is appended to the `oa_audit_log` chain before it takes effect, with the actor unit, the flight's full identity, the intent, the prior value, the new value, the result, the recorded time and the wall and monotonic clock readings; each record says `PRINCIPAL UNAUTHENTICATED` because the unit, not a named person, stands in for the principal. An entry whose record cannot be appended is refused and the flight is unchanged; a flight-data refusal after the record was written is appended as a second record, and one that cannot be appended is counted on the strip (OA-AUDIT-018). A session with no chain refuses the entry (OA-AUDIT-017). The console journal keeps its own rows, including `PREVIEW`, `UNDO`, `TAKE_PENDING`, `TAKE_EXPIRED` and `RESULT`.
- **OA-UI-027** The queue stores, with each entry, the value it replaces; the bridge captures it from the flight view just before applying the entry. The last accepted entry, with the actor and a fingerprint of the field it changed, is kept in the interaction state for undo. Replaying a script that includes undo gives identical state.
- **OA-UI-028** The operated console takes four point-out entries, in the grammar of the handoff entries (a verb and one
  unit, 1 or 2 or a sector of the config by OA-FLT-094, the same refusals for anything else): `PO_REQUEST unit` asks that unit, `PO_APPROVE unit` and
  `PO_REFUSE unit` answer with the actor's own unit, and `PO_CANCEL unit` cancels the actor's request to that unit.
  They are typed intents (`RequestPointOut`, `ApprovePointOut`, `RefusePointOut`, `CancelPointOut`) that go through
  the selection, freshness and identity checks of every entry, and the same recorded COMMAND row. Only the owner of
  the flight asks, and not of its own position; an owner in doubt (`OWNER IN DOUBT`) cannot. The previews are
  `AAL123 PO -> SECTOR2`, `AAL123 PO APPROVE FROM SECTOR1`, `AAL123 PO REFUSE FROM SECTOR1` and
  `AAL123 PO CANCEL -> SECTOR2`. Each refusal is the result row `REFUSED: ` and the reason in upper case: `POINT-OUT
  ALREADY OPEN TO THAT POSITION`, `NO POINT-OUT FOR THIS FLIGHT AND POSITION`, `INVALID POINT-OUT POSITION`,
  `POINT-OUT CAPACITY REACHED`, `OPERATOR UNIT HAS NO AUTHORITY FOR THIS REQUEST` and `UNKNOWN LOCAL CONTROLLER UNIT`, `OWNER IN DOUBT`, and the core's `POINT-OUT TIME BEFORE THE EPOCH` and
  `POINT-OUT TIMED OUT` (a time before the epoch, and an answer to one that has waited out its time and awaits its
  expiry record). All are in `tools/oa-regional-session/tests/point_out.rs` and `crates/oa-flight/tests/pointout.rs`.
  An answer from a position other than the one asked, or to a flight whose owner, handoff state or plan is not what
  it was asked about, is the `NO POINT-OUT` one; an owner in doubt is `OWNER IN DOUBT`.
  An entry is tried on a copy of the book, its record is appended to the chain before the book takes it, and an
  entry whose record cannot be appended changes nothing (OA-UI-026). Every entry is accepted or refused on the
  chain with its intent; the prior and new values are the position asked and the unit that answers. `UNDO` of a request
  cancels it while it is open, and `UNDO` of a cancel asks again, for the 10 s the undo window gives (OA-UI-024; OA-FLT-070
  has the rules); an approval or a refusal is not undone and says `UNDO REFUSED: CANNOT RESTORE`, and a request that is no
  longer open says `UNDO REFUSED: CHANGED SINCE`. The undo is recorded on the chain as the cancel or the request it is.
  - **Tests.** `tools/oa-regional-session/tests/point_out.rs`, `tools/oa-regional-session/tests/operator_point_out.rs`
    and `crates/oa-display/tests/pointout_tag.rs`.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entry POINT-OUT-NAM-RUNTIME). The ICD carries a
    point-out between facilities (POI, PLA, POA and POJ, NAS-IC-21009205 Rev G 3.7.1 to 3.7.4, in `oa-nam`). An adapter
    (OA-A7-010) applies those messages to these entries, but the session does not call it yet, so it takes
    point-outs between its own positions only.

- **OA-UI-029** The entry line is edited in place. It holds 96 characters and a cursor; a typed character replaces the one
  under the cursor (overstrike, the default) or, in insert mode, goes in at the cursor and pushes the rest right; the insert
  key toggles the mode and the line shows `INS` while in insert mode; the cursor moves by Ctrl+Left and Ctrl+Right and by the
  End key to the end of the line, is drawn on the line, and Backspace takes off the character before it and closes the gap. A
  full line refuses an added character, and overstrike still replaces in it.
  - **Sources.** The recall key and the editing keys are vNAS ERAM's, which this follows as a community emulation of the
    R-side's keys, not an FAA document. Ours, marked: the 96-character line, the End key as the way to the end of the line
    and Ctrl+Left and Ctrl+Right as the cursor keys.
  - **Tests.** `crates/oa-display/src/core/entry_line.rs` (appending, overstrike and insert, Backspace, a full line) and
    `crates/oa-demo-engine/tests/flyout.rs` (`overstrike_is_the_default_insert_toggles_it_and_the_cursor_moves_by_ctrl_arrows`).
- **OA-UI-030** Ctrl+R puts the last line entered back on the entry line, once the line has been emptied or replaced, without
  sending it; the controller sees it, may edit it and sends it with Enter. A click on a block does not replace the recalled
  line. Only a line that was entered is remembered, and the one before it is lost.
  - **Sources.** vNAS ERAM's recall key (community emulation, as OA-UI-029). Ours, marked: Ctrl+R as the key.
  - **Tests.** `crates/oa-display/src/core/entry_line.rs` (`the_line_entered_is_recalled_after_the_line_is_emptied`) and
    `crates/oa-demo-engine/tests/flyout.rs` (`ctrl_r_recalls_the_last_line_entered_and_a_click_does_not_replace_it`).
- **OA-UI-031** A click on the altitude field of a data block of an aircraft the position works selects the aircraft and opens
  a flyout of altitudes beside the block: the aircraft's present altitude in the middle, steps of 1,000 ft, the sector's
  stratum and one step beyond each end, an UP and a DOWN row at the ends that scroll it, and the arrow keys and the End key
  scroll it too. A click on the fourth line opens a flyout of three sections, heading, speed and text. Escape, or a click
  outside the flyout, shuts it. A click on any other part of a block, or on a symbol, only selects. The flyout of an
  aircraft with no Mode C altitude has an ASG and a RPT tab (OA-UI-037).
  - **Sources.** FAA TC-TN06/04 Table 8 (the pointing entries, 68.2 percent of the entries a controller makes) and FEWS II
    1.2.2.4 (entry by pointing at the field the entry changes). Ours, marked: the steps, the seven rows, the tabs, the UP and
    DOWN rows and the keys that scroll.
  - **Tests.** `crates/oa-display/src/core/flyout.rs` (the altitudes offered, scrolling) and
    `crates/oa-demo-engine/tests/flyout.rs` (`a_click_on_the_altitude_field_opens_the_altitude_flyout_and_selects_the_aircraft`,
    `a_click_on_the_fourth_line_opens_heading_speed_and_text_and_escape_or_a_click_off_shuts_it`,
    `the_arrow_keys_and_the_end_arrows_scroll_the_altitudes_a_thousand_feet`).
- **OA-UI-032** A choice in a flyout writes the line a keyboard would type for it, the aircraft named last (`ASSIGNED 11000
  UAL2064`, `HEADING 270 UAL2064`, `SPEED 250 UAL2064`), onto the entry line, where it is previewed and shown in the result
  area; Enter, or a second click on the same choice, sends it. What is sent, logged and answered is byte-identical to the
  same line typed: the same input log, the same encoded entry, the same response and the same frames.
  - **Sources.** FAA TC-TN06/04 Table 8 and FEWS II 1.2.2.4. Ours, marked: sending on a second click on the same choice.
  - **Tests.** `crates/oa-display/src/core/flyout.rs` (`a_choice_is_the_line_a_keyboard_would_type_with_the_aircraft_named`) and
    `crates/oa-demo-engine/tests/flyout.rs` (`a_choice_is_a_preview_and_is_sent_exactly_as_the_typed_entry_is`,
    `heading_and_speed_choices_write_the_pilot_words_with_the_aircraft_named`).
- **OA-UI-033** A flyout stands beside its block on the side away from the nearest alert, and never covers a conflict alert,
  the conflict list, an alert text, or another block or symbol; when no place satisfies this the flyout is not opened and the
  response area says so (`NO ROOM FOR A FLYOUT ON <aircraft> CLEAR OF THE ALERTS AND OTHER AIRCRAFT. TYPE THE ENTRY, OR USE
  SMALLER TEXT`). It is drawn over the frame as a separate display list, so a frame without a flyout is the frame without
  the feature.
  - **Sources.** Ours, unsourced: the placement, and the rule that no flyout hides an alert.
  - **Tests.** `crates/oa-display/src/core/flyout.rs` (`a_flyout_opens_on_the_side_away_from_the_alert_and_never_over_an_alert`)
    and `crates/oa-demo-engine/tests/flyout.rs` (`no_flyout_hides_an_alert_in_the_frame`, the demo's conflict scenario with
    both alerting aircraft, at every pan and text size the test steps through, checked on the pixels of the frame).
- **OA-UI-034** A click on the block of an aircraft that is offered to the position accepts the handoff, and is the entry the
  callsign typed alone is: the same log and the same answer. A hover that dwells on a block marks it in the frame.
  - **Sources.** FAA TC-TN06/04 Table 8 (accepting a handoff by pointing). Ours, marked: the mark of the dwell.
  - **Tests.** `crates/oa-demo-engine/tests/flyout.rs`
    (`a_click_on_an_offered_aircrafts_block_accepts_it_as_typing_its_callsign_does`).
- **OA-UI-035** A pointer that has dwelt on a block keeps it, highlighted, while it stays within 6 px of the block's box, and
  not farther; a pointer that leaves the frame clears it.
  - **Sources.** TC-10/06 p.60 (a short dwell mark and a margin that holds it). Ours, marked: the 6 px margin.
  - **Tests.** `crates/oa-display/src/core/flyout.rs` (`the_dwell_margin_holds_a_pointer_just_outside_the_box_and_no_farther`) and
    `crates/oa-demo-engine/tests/flyout.rs` (`the_dwell_mark_is_in_the_frame_and_held_within_the_margin`).
- **OA-UI-036** The fourth line of a block carries free text of 1 to 16 letters or digits, entered as `QS text aircraft`,
  taken off by `QS CLEAR aircraft`, and shown under the block. A text of another length is refused as `FOURTH LINE TEXT TAKES 1
  TO 16 CHARACTERS`, one with another character as `FOURTH LINE TEXT TAKES LETTERS AND DIGITS ONLY`, and a handoff offer on
  an aircraft that holds text is refused as `REMOVE THE FOURTH LINE TEXT BEFORE THE HANDOFF: QS CLEAR`. A refused entry
  changes nothing. The TXT section of the flyout writes `QS ` on the entry line, for the controller to finish.
  - **Sources.** JO 7110.65 5-4-10 (a controller's free text and its removal before the handoff). Ours, marked: the entry form
    `QS`, the 16-character limit and the three refusal texts.
  - **Tests.** `crates/oa-display/src/core/flyout.rs` (`free_text_is_one_to_sixteen_letters_or_digits`) and
    `crates/oa-demo-engine/tests/flyout.rs` (`fourth_line_text_has_its_limits_shows_under_the_block_and_goes_before_a_handoff`).
- **OA-UI-037** A reported altitude, entered as `REPORTED hundreds aircraft` (10 to 450), is taken only for an aircraft that has
  no Mode C altitude, is shown as a note on its block and never as its altitude, and is not a clearance: nothing is sent to a
  pilot and the assigned altitude is left as it was. An aircraft that has a Mode C altitude is refused as `<aircraft> HAS A
  MODE C ALTITUDE. A REPORTED ALTITUDE IS ENTERED ONLY FOR AN AIRCRAFT WITH NONE`, a value outside the range as `REPORTED TAKES
  10 TO 450, HUNDREDS OF FEET`, and a table that is full as `TOO MANY REPORTED ALTITUDES`.
  - **Sources.** JO 7110.65 5-13-4 (an altitude reported by the pilot of an aircraft with no Mode C). Ours, marked: the entry
    form `REPORTED` and the three refusal texts.
  - **Tests.** `crates/oa-demo-engine/tests/flyout.rs`
    (`a_reported_altitude_is_refused_for_an_aircraft_that_has_mode_c_and_outside_its_range`) and
    `crates/oa-demo-engine/src/core/mod.rs` (`a_reported_altitude_is_taken_for_an_aircraft_with_no_mode_c_and_is_only_a_note`).
- **OA-UI-038** The response area shows the flight plan of the selected aircraft from the session's flight data: its identity,
  origin, destination, type, requested altitude, route and departure and arrival, as the flight data lines of the console.
  - **Sources.** FEWS II 1.2.2.4 (a response area for what the entry concerns). The lines are the existing flight data of
    OA-DEMO-030; this row only holds them to the selected aircraft.
  - **Tests.** `crates/oa-demo-engine/tests/flyout.rs` (`the_response_area_reads_out_the_flight_plan_of_the_selected_aircraft`).

- **OA-UI-039** The toolbar is a band at the top of the scope, under the header, drawn by the display crate
  (`oa_display::toolbar`) for the demo's frame; the product's scope does not draw it yet (`oa-scope-replay` and
  `workstation::build_r_side` have no toolbar, held from 9 Dec under row w2-70, which stays open for it). The map, the data blocks, the symbols and
  the alert list start under it, so it stands over none of them: the band is reserved, not laid over the scope. It is off (no
  band, and the frame is the frame without the toolbar), folded (one row: the master toggle, the name of the map and the
  range) or open (the master toggle, the range, the map, the vector length, the lists and views, and a row of the groups). The
  master toggle folds it and opens it. A larger text flows the controls to more rows and never off the frame, and a text size
  at which the band leaves the map too little room is refused. A press in the band on no control does nothing and selects
  nothing.
  - **Sources.** JO 7210.630C 8-2-12 (the name of the map on the toolbar), FAA TC-TN06/04 Appendix A (show or hide a window,
    view or toolbar, 2.3 percent of the entries logged, and the range and brightness controls), the vNAS ERAM Master Toolbar
    and STARS display control bar pages (community emulation, for a master toggle and rows of buttons). Ours, marked: the
    layout, the rows, the folded form, the text size of the band and the reserved band itself.
  - **Tests.** `crates/oa-display/src/core/toolbar.rs` (`the_open_toolbar_holds_every_control_and_each_one_is_inside_the_band_and_clear_of_the_others`,
    `a_larger_text_flows_to_more_rows_and_no_control_leaves_the_frame`,
    `the_folded_toolbar_is_one_row_with_the_master_toggle_the_map_name_and_the_range`,
    `a_pointer_finds_the_control_under_it_and_a_miss_in_the_band_finds_none`,
    `the_band_is_drawn_inside_its_room_and_a_list_without_the_room_is_refused`) and `crates/oa-demo-engine/tests/toolbar.rs`
    (`the_map_starts_under_the_band_and_the_band_covers_no_block_symbol_or_alert`, the conflict scenario at every text size,
    folded and open, checked on the boxes of the blocks and symbols, on the alert regions and on the pixels of the band;
    `the_band_covers_nothing_with_the_view_panned_and_every_aircraft_in_free_play`;
    `the_toolbar_names_the_map_and_the_range_open_or_folded`).
- **OA-UI-040** Each control has a typed entry, and the keys that already change the view still do. `RANGE nm` (5 to 250),
  `MAP n` (1 to 4), `SHOW name` and `HIDE name` (`CALIST`, `RESPONSE`, `FLTDATA`, and the map groups `SECTOR`, `AIRWAYS`,
  `FIXES` and `AIRPORTS`), `BRIGHT group percent` (the four map groups and `DATA`, 70 to 100 in steps of 5), `VECTOR minutes`
  (0, 1, 2, 4 or 8) and `TOOLBAR OPEN`, `TOOLBAR FOLD` or `TOOLBAR OFF`. An entry out of range or with a word it does not know
  is refused with the reason (`RANGE TAKES ONE NUMBER, 5 TO 250 NM`, `MAP TAKES 1 TO 4`, `VECTOR TAKES 0, 1, 2, 4 OR 8
  MINUTES`, `DATA CANNOT BE HIDDEN: SET ITS BRIGHTNESS`), and changes nothing. The minus and equals keys, the arrow keys and
  Home change the range and the view as before. The words are typable with the letters, digits and space of the entry line,
  so a log holds them as any entry.
  - **Sources.** Ours, marked: every word and form of these entries. The vNAS ERAM and STARS emulations have their own entries
    for these controls (community) and are not followed; no FAA document found gives the product's.
  - **Tests.** `crates/oa-display/src/core/toolbar.rs` (`each_entry_of_the_toolbar_is_read_and_a_word_of_another_entry_is_left_alone`,
    `an_entry_out_of_range_or_incomplete_is_refused_with_its_reason`, `an_entry_sets_the_state_and_answers_in_words`) and
    `crates/oa-demo-engine/tests/toolbar.rs` (`every_control_has_a_typed_entry_a_keyboard_takes_and_a_refused_one_changes_nothing`,
    which also steps the range by the keys).
- **OA-UI-041** A control pointed at writes the line a keyboard would type for it (`Control::line`) and the session enters that
  line as a typed one is entered: the same entry in the input log, the same answer, the same state, the same frame. Text
  already typed and not entered stays on the entry line, and the line to recall is not the pointed one. A log with toolbar
  entries replays to the same frames every time.
  - **Sources.** Ours, as OA-UI-032 (a choice in a flyout is the typed line).
  - **Tests.** `crates/oa-display/src/core/toolbar.rs` (`a_control_gives_the_line_a_keyboard_would_type_and_that_line_reads_back`) and
    `crates/oa-demo-engine/tests/toolbar.rs` (`a_pointed_control_is_the_typed_entry_with_the_same_log_state_answer_and_frame`, two
    sessions, one pointed and one typed, over twenty presses of every kind of control;
    `a_press_in_the_band_on_no_control_does_nothing_and_text_typed_is_kept_when_a_control_is_pointed`;
    `a_log_with_toolbar_entries_replays_to_the_same_frames_and_they_are_in_them`).
- **OA-UI-042** A map is a name and a set of the groups of the map, selected by `MAP n`: 1 ALL, 2 SECTOR, 3 ENROUTE and 4
  TERMINAL. The toolbar shows the number and name of the map selected, and a `*` after it when a filter has changed what the
  map shows. A filter toggle, `SHOW` or `HIDE` of a group (sector, airways, fixes, airports), takes the group off the scope
  or puts it back, and shown again the scope is as it was, byte for byte. The scope's line saying whose the sector is and the
  traffic are no group and are never filtered.
  - **Sources.** JO 7210.630C 8-2-12 (the map name on the toolbar); the vNAS ERAM GeoMap and STARS MAPS pages (community
    emulation) for maps and filters. Ours, marked: the four maps, the four groups and what each holds. The demo holds one
    geographic map, drawn from public NASR data (OA-DEMO-012), and these are its sets.
  - **Tests.** `crates/oa-demo-engine/tests/toolbar.rs`
    (`a_map_group_hidden_leaves_the_frame_and_shown_again_restores_it_byte_for_byte`,
    `the_toolbar_names_the_map_and_the_range_open_or_folded`) and `crates/oa-display/src/core/toolbar.rs`
    (`an_entry_sets_the_state_and_answers_in_words`).
- **OA-UI-043** The brightness of each group is set apart: the four groups of the map and `DATA` (the data blocks, symbols and
  the text of the lists: the palette entries they are drawn in), each from 70 to 100 percent in steps of 5. A map group below
  full is drawn on a pass of its own in the palette dimmed to its setting; the data are the palette entries dimmed. The
  alert colour is never dimmed, and no setting is below the floor of the display's brightness (`profile::BRIGHTNESS_FLOOR`). At
  full the frame is the frame without the control. A dimmed map group's names are drawn on its own pass and are not moved
  aside for a block by the placement of the names of the other groups.
  - **Sources.** FAA TC-TN06/04 Appendix A (brightness controls); the vNAS ERAM Brightness menu and STARS BRITE submenu (community
    emulation) for a brightness for each group. Ours, marked: the five groups, the floor and step (the display's own), and
    that the alert colour is held.
  - **Tests.** `crates/oa-display/src/core/toolbar.rs` (`the_brightness_of_a_group_dims_its_own_entries_and_never_the_alert_colour`) and
    `crates/oa-demo-engine/tests/toolbar.rs`
    (`a_group_dimmed_is_drawn_in_its_dimmer_colour_alone_and_the_alert_colour_is_never_dimmed`).
- **OA-UI-044** `VECTOR minutes` sets the length of the velocity vector of every track (0 off, 1, 2, 4 or 8 minutes of flight).
  `SHOW` and `HIDE` take the conflict alert list, the response area and the flight data of the selected aircraft off and back,
  and each says it is off where it was (`RESPONSE AREA OFF`, `FLIGHT DATA OFF`). The conflict alert list is never taken off
  the scope: hidden, the banner keeps its title and the count of the pairs (`+2 MORE`) and every `CA` tag stays on the blocks.
  A control, pointed at, answers (the click and the frame it draws) in under 250 ms at the 95th percentile over a hundred
  presses of every kind of control, the limit of OA-REG-088 (row w2-50).
  - **Sources.** Ours, marked: the vector steps, the lists the toolbar hides and the rule that an alert is never hidden. The
    250 ms limit is Avila Labs' own (OA-REG-088).
  - **Tests.** `crates/oa-demo-engine/tests/toolbar.rs`
    (`the_vector_length_draws_the_velocity_leaders_and_zero_takes_them_off`,
    `a_list_or_view_hidden_says_so_and_the_conflict_alert_is_never_taken_off_the_scope`,
    `a_control_answers_in_under_250_ms_at_the_95th_percentile`) and `tools/oa-web-demo/ci/test_toolbar.mjs` (a press and the
    next frame painted in the page, under 250 ms).
- **OA-UI-045** The toolbar's default layout and touch entry are unknown. No public source names where a working position's
  toolbar sits, which rows it opens with or whether it is open or folded at the start (the demo opens it, ours), and no public
  source found names touch entry on the ERAM R-side or on STARS.
  - **Sources.** None found: ERAM_RSIDE_REFERENCE.md section 27 (default screen positions, unknown in public sources) and the
    sweep of 9 December 2026 (touch entry, no source).
  - **Unknown.** The default layout, and whether touch entry exists. Next step: ask a working or retired controller in the demo
    test. Until then the page opens the toolbar, and a touch on the scope acts as
    a click through the pointer events the browser gives it.
  - **Tests.** None; an unknown has no test, and the page text says so (`tools/oa-web-demo/ci/test_toolbar.mjs` reads the About text).

## Experimental workstation core (oa-workstation)

These requirements describe only the recovered OpenATCA prototype grammar and its synthetic
state model. They make no claim about current ERAM/STARS command syntax, response text, or
operational procedure; see `docs/DEMO_FIDELITY.md` for the prototype scope.

- **OA-WS-001** The experimental parser accepts only the documented bounded prototype grammar;
  unknown commands, extra fields, malformed numbers and entries over 96 ASCII bytes are refused.
  Source test: `bounded_grammar_refuses_unknown_ambiguous_and_malformed_commands`.
- **OA-WS-002** Prototype altitude edits preserve assigned/interim distinction, enforce the
  current owning-sector check before shared flight-state mutation, and clear interim altitude
  with the existing nil form. These are OpenATCA model behaviors, not an ERAM procedure claim.
  Source test: `shared_altitude_edits_require_ownership_and_preserve_interim_distinction`.
- **OA-WS-003** Prototype point-out request/acknowledgment and handoff offer/accept/control are
  distinct operations with recipient/owner checks; the tests exercise only the `oa-flight`
  coordination contract and do not assert operational-system parity. Source test:
  `handoff_and_pointout_have_distinct_shared_state`.
- **OA-WS-004** Display range and per-position data-block preferences remain local to each
  position, while the prototype annotation and voice status use their shared coordination state.
  Position preference storage is fixed at 32 records. Source test:
  `position_preferences_are_separate_while_annotations_are_shared`.
- **OA-DSP-143** The R-side demonstration frame (`oa_display::workstation::build_r_side`) draws the traffic of the target
  set, a banner, the line of the last entry's outcome when there is one, and the typed-interaction status, onto the
  display list it is given; it is the OpenATCA difference view of `docs/DEMO_FIDELITY.md` and claims no ERAM layout.
  It refuses, with the list unchanged, a position whose role is not the R side (`R-side demonstration requires an
  R-side position`), a projection under 40 pixels high (`R-side prototype banner needs at least 40 pixels of height`;
  40 is drawn) and a projection so wide that its width in sixteenths of a pixel does not fit an `i32` (`R-side banner
  width overflows`; 134,217,727 pixels is drawn and 134,217,728 is refused). The banner is one rectangle from (0, 0) to
  (width x 16, 384) in the background colour on layer 12 and the text `OPENATCA R-SIDE PROTOTYPE - NOT ERAM` at (128, 80)
  in size 12, the dim text colour, layer 13. A receipt adds one line at (128, 432), size 11, layer 13: `OPENATCA ENTRY
  APPLIED` in the text colour, `OPENATCA ENTRY UNCHANGED` in the dim text colour or `OPENATCA ENTRY REFUSED - SEE CONSOLE` in the alert
  colour. The overlay asks the list for exactly one rectangle and two texts in 80 bytes (`r_side_overlay_caps`), and a
  list without that room is refused by the list's own error. The report counts 20 traces, the rows of
  `R_SIDE_TRACES` that the caller shows in the differences list.
  - **Tests.** `crates/oa-display/tests/workstation.rs`.
- **OA-DSP-145** Every character of every command word and fixed console text has its own glyph, so none draws as the
  crossed box. The underscore (`CA_SUPPRESS`, `CA_RESTORE`, `CLEAR_INTERIM`, `HO_OFFER`, `PO_REQUEST` and the rest) is
  one bar `[0, 7, 4, 7]`, on row 7 below the baseline like `,` and `|`; it is not the hyphen (row 3) or a space, and
  differs from each in at least 4 cells. A test over the command words of the console grammar, the demo list, the
  `oa-workstation` verbs and the fixed texts finds no character without a glyph.
  - **Tests.** `crates/oa-display/src/core/font.rs`.

- **OA-DSP-150** A position draws in one of two looks, chosen when the frame is rasterised (`oa_display::eram::Look`). The
  product look is the default and every frame it draws is byte-identical to what it drew before the second look was
  added (`rasterize` is `rasterize_in` with the product palette, and the pinned digests of the display tests hold). The
  ERAM look is a second table of the same sixteen colours: a near-black ground, one pale yellow-green data colour,
  bright for a track the position owns or is handed and dimmer for a limited block, and grey map lines.
  - **Sources.**
    - The near-black ground, the one data hue and the dimmer limited block: NTSB CEN15FA316 Figure 2 and ERA20LA315
      Figures 3, 4 and 7 (photographs of ERAM R-side displays), read by eye; no document gives a value.
    - Grey map lines: the same photographs.
    - The hex values, the amber-red alert colour and the orange of special use airspace are ours, chosen to match the
      photographs; none is an FAA value.
    - A look that is picked per position, beside the product look: ours.
  - **Tests.**
    - `crates/oa-display/src/core/eram.rs` (`the_eram_palette_has_one_data_hue_bright_for_full_blocks_and_dimmer_for_limited`, `a_look_names_its_own_palette_and_the_product_default_is_the_product_table`).
    - `crates/oa-display/tests/eram_look.rs` (`the_product_table_draws_the_same_pixels_as_the_plain_raster`, `the_eram_frame_is_drawn_in_the_eram_colours`).
- **OA-DSP-151** In the ERAM look a data block is one of two kinds. A full block, for a track the position owns or is
  handed, is four lines: the callsign; the altitude field; the computer ID and the ground speed, or `CST` while the track
  coasts; the destination. A limited block, for a track another position owns, is two lines: the callsign and the
  three-digit Mode C altitude, with no trend arrow. Zero is drawn with a slash.
  - **Sources.**
    - The four lines and their order: FEWS II (TC-08/14) 1.2.2.2, TC-12/62 p.13 and NTSB ERA20LA315 Figure 4.
    - The two-line limited block: TC-12/62 p.13 and ERA20LA315 Figure 4.
    - `CST` in place of the speed for a coasting track: ERA20LA315 Figure 7.
    - An assigned altitude written without its leading zero (`90C`, `160C`) and the up arrow between an assigned and a
      reported altitude: ERA20LA315 Figure 4. The arrow form (`160` arrow `120`) is community emulation (vNAS).
    - Slashed zeros: the photographs.
    - Ours: the doubt-tag row that follows the altitude, the `PO` tag, the Mode A conflict line, a destination that is
      not known leaving no fourth line, and the computer ID itself, which is the product's own hash of the address.
  - **Tests.** `crates/oa-display/tests/eram_look.rs`: the full block field by field, the altitude field forms, the
    limited block, `CST`, a block with no destination, a Mode A conflict and the slashed zero.
- **OA-DSP-152** In the ERAM look the conflict alerts are one framed banner, `CONFLICT ALERT`, that names both aircraft
  of each alert on a row of its own, and replaces the corner list. It lists as many rows as it has room for and counts the
  rest (`+n MORE`).
  - **Sources.** The framed `CONFLICT ALERT` banner with both callsigns: NTSB ERA20LA315 Figure 3 and TC-12/62. The
    number of rows, the `+n MORE` line, the pixel geometry and the position on the scope are ours.
  - **Tests.** `crates/oa-display/src/core/eram.rs` (`the_banner_with_one_alert_is_a_framed_title_and_one_row_naming_both_aircraft`, `the_banner_with_several_alerts_lists_a_row_each_and_counts_the_rest`, `the_banner_fits_the_capacity_it_asks_for`).
- **OA-DSP-153** A position draws the traffic between the limits of an altitude filter, the stratum of the position plus
  1,200 ft each way (2,200 ft where 2,000 ft separation applies, above FL410): `078-252` for a low position and
  `228-472` for a high one. An aircraft the position owns or is handed, has selected or is alerted on is drawn
  at any altitude, and so is one with no altitude. The status block states the limits (`ALT FILTER 078-252`), the hidden
  aircraft are counted (`altitude_filtered`) and a `FILTER lo hi` entry, in hundreds of feet, changes the limits; an entry
  with the floor above the ceiling is refused.
  - **Sources.** The margin of the stratum: JO 7110.65BB 5-13-5. The altitude filter as a per-position setting: FEWS II
    (TC-08/14) and TC-12/62. The `FILTER` entry's form is community emulation (vNAS). The status words are ours.
  - **Tests.**
    - `crates/oa-display/src/core/eram.rs` (`the_default_limits_are_the_stratum_plus_the_margin_of_the_rule`, `the_filter_includes_both_limits_and_hides_a_foot_beyond_them`, `the_status_text_gives_the_limits_in_hundreds_of_feet`).
    - `crates/oa-demo-engine/src/core/mod.rs` (`the_altitude_filter_draws_one_foot_inside_its_limits_and_not_one_foot_outside`, `an_owned_aircraft_is_drawn_whatever_the_filter_says`, `hidden_aircraft_are_counted_and_the_filter_entry_changes_the_limits`, `each_position_starts_with_the_filter_of_its_stratum`).
- **OA-DSP-154** The recorded demo is drawn in a square frame of 960 by 960 pixels, centred and ranged to fit the half of the
  ring of the position worked (Home restores it). Its status block is small: the time, the altimeter setting and the range
  readouts and the filter limits at the top right, then the conflict alert status, the terrain status, the desk line, one
  dim `NOT IN DEMO` line, and the prototype and sector marks. No row says it is a development build. The status rows lie
  on an opaque band above the map, and the console rows on one below it.
  - **Sources.** The readouts and the square scope: NTSB CEN15FA316 Figure 2 and ERA20LA315 Figure 3. The rows, the
    wording of the demo's marks, the fit and the pixel positions are ours.
  - **Tests.** `crates/oa-demo-engine/src/core/mod.rs` (`the_recorded_frame_is_square`,
    `the_status_rows_of_the_recorded_demo_are_the_eram_ones_and_none_says_dev`),
    `crates/oa-demo-engine/src/shell/desk_tests.rs` (`the_status_block_and_the_console_rows_are_clear_of_the_map_and_of_each_other_at_every_position`).
- **OA-DSP-160** In the recorded demo a click on an aircraft's symbol, or anywhere on its data block (its rows and an alert tag
  above them), selects that aircraft. Where two aircraft are under the pixel the nearer is taken, measured to the middle
  of the symbol or the block that was hit, and a second click on the same spot (within 2 px) takes the next one, then
  the first again. The pointer over an aircraft marks it with a dim box about its symbol and block (a dwell, not logged
  and not a selection); the selected aircraft has a bright box about both. Selecting changes no block: it keeps its
  place, its rows and its kind (full or limited), whoever owns the aircraft. The product's `SELECT FLT <address>` row is
  replaced by `SELECT <callsign> <altitude> <type>`, and the console's flight data carries no hex address. The data block's
  fourth row, the destination, moves with the block in the placement.
  - **Sources.** A controller names an aircraft by trackball click on the target or its data block, CID, beacon code or call
    sign (TC-TN06/04 section 3.2.2, near Table 4: CID 54.8 percent and trackball 44.2 percent of implied selections). Dwell
    emphasis exists in the ERAM lab entry types (TC-10/06 table, PDF p.60); the emphasis drawn here is community
    emulation (vNAS). The box, the 2 px spot, the nearer-first rule, the second-click rule and the words of the
    selection are ours.
  - **Tests.** `crates/oa-demo-engine/tests/select.rs` (`a_click_on_a_symbol_or_a_block_selects_that_aircraft_and_no_other`,
    `a_click_anywhere_on_a_block_selects_it_unless_another_is_there_too`,
    `with_two_aircraft_under_the_cursor_the_nearer_is_picked_and_a_second_click_takes_the_other`,
    `the_selection_says_callsign_altitude_and_type_and_never_the_address`,
    `a_block_does_not_move_or_change_when_its_aircraft_is_selected`, `the_hover_marks_the_aircraft_and_is_not_logged`),
    `crates/oa-demo-engine/tests/select_geometry.rs` (`the_pick_radius_is_twelve_pixels_and_round`,
    `aircraft_under_a_pixel_come_nearest_first_by_the_middle_of_what_was_hit`,
    `a_click_two_pixels_away_is_the_same_spot_and_three_pixels_away_is_not`, `the_hover_box_is_drawn_exactly_about_the_symbol_and_the_block`).

## Raw scope replay restart witness (oa-scope-replay)

- **OA-SCP-200** Raw-only scope replay writes and verifies a restart witness.
  - **The witness binds:**
    - the adaptation and clip bytes;
    - the declared receipt basis;
    - the effective settings;
    - the frame count;
    - each frame's index, time (ns) and pixel hash.
  - **Limits.** At most 1,000,000 bytes and 10,000 frames. Unknown fields, partial lists and wrong
    times are refused.
  - **Verification.**
    - The checksum and metadata are checked before any output is created.
    - Each recomputed frame is compared before it is published.
    - A mismatch stops publication. Earlier matching frames may already exist, and the error says
      so.
    - A successful restart reproduces the same hashes.
  - **Loss.** A lossy replay cannot write or pass a witness, even with `--allow-loss`.
  - **Writing.** Nothing is overwritten.
    - A recovery copy is synced under an exclusive partial name. Then a distinct final file is
      created exclusively and synced.
    - Both files remain after success.
    - An interrupted final file is refused by strict verification; the complete partial can be
      selected instead.
  - **Limits.**
    - SHA-256 gives integrity, not authentication.
    - Replay restarts from the beginning, with no process state, supervision or failover.
    - The sealed-data guard has no hard-link exception.
- **OA-DSP-174** The grade of a conflict alert (OA-CA-074) is drawn on the list, the label and the block, and the lists
  show the written order (row w2-72). Every drawn word comes from `oa_ca::grade::Grade`, one answer for all of them.
  - **List.** A row of the CA list begins with the grade word and a space: `WARN`, `CAUT` or `ADV`, as wide as
    four characters, so a row is at most 38 characters (the heading's width). Rows are in the order of
    `list_order_cmp`; of alerts alike in grade, time to loss and time open, the pair that cannot be seen comes
    first, then the alert order the session gives. Rows past the eight the list holds are counted in the heading,
    `CA <n> (+<k> NOT LISTED)`, and the most urgent alerts are the ones listed.
  - **Label and block.** The label on the connector and the first row of each aircraft's block read `CA`, `CA!` or
    `CA!!` by the grade (`traffic::CA_TAGS`, equal to `Grade::tag`); an aircraft in two alerts shows the higher. A
    grade of 0 (no grade given) draws `CA`. `is_alert_tag_line` accepts the three.
  - **Demo.** The conflict alert banner of the ERAM look puts `!` or `!!` between the two names of a row (nothing for
    an advisory) and lists its rows in the same order, in a scenario as in free play; `+<k> MORE` counts the rest. The demo has
    no place of its own for the pair of the scenario being worked.
  - **Not here.** Approach runway verification (JO 7110.65 5-14-9) is held, by Connor's decision of 9 Dec 2026: held 9 Dec:
    terminal function, not in the en route demo scope.
  - **Tests.** `the_ca_list_is_in_the_written_order_and_counts_the_alerts_that_do_not_fit`
    (`crates/oa-reference-display/tests/alert_lists.rs`),
    `the_row_the_label_and_the_block_tags_carry_the_one_grade` (`surveillance.rs`), `crates/oa-display/src/core/eram.rs`
    (`a_graded_banner_...`), `crates/oa-demo-engine/tests/scenario_view.rs`.

- **OA-DSP-175** The reference display shows a mark for each aural event that sounds (OA-DIF-032) and plays nothing:
  `SND` and then, for each event that is not a stop, the net's two letters and the grade (`CA3`, `MS2`, `MC0`, `EM0`), on
  the strip's data-block row in the alert colour, right-aligned between the room of the longest data-block notice at
  its left and that of the data age at its right, as many as fit in that room and in 64 bytes. An event the room
  runs out for, or of a kind the display has no word for, has no mark and its report entry is not shown
  (OA-DIF-033), which the kit fails; a stop has none. The strip's text reservation grows by that row.
  - **Tests.** `the_reference_display_marks_each_sounding_event_and_a_stop_has_none`
    (`tools/oa-display-kit-reference/tests/reference.rs`).
- **OA-DSP-180** The reference display reports an emergency-code alert (net 10) as shown only when it drew the emergency
  word of the code (OA-DSP-084) beside the aircraft's symbol: the aircraft is on the map and its scope target states the
  observed code or the code of a same-time conflict, or the alert states the ADS-B status as a source and the
  display has the target: the word of the code that stands is then drawn (`BlockEmergency`, a sorted list by
  address in `BlockMarks`, each entry a code with a word) whatever the aircraft squawks, in place of the word of its
  own code, counted once in `emergency_tracks`, and the Mode A line keeps saying what is squawked. An aircraft off
  the map is reported off the area, and an alert with no target to draw beside is not drawn. The mark of its sound
  is `EM` and the grade. The word for 7400 is `LLNK`, and `LLNK?` in a same-time conflict that includes it (JO
  7110.65BB 5-2-6).
  - **Tests.** `an_emergency_alert_is_shown_when_its_word_is_drawn_beside_the_aircraft` and
    `an_emergency_the_adsb_status_states_is_shown_beside_a_target_with_any_code`
    (`crates/oa-reference-display/tests/report.rs`);
    `an_emergency_stated_beyond_the_own_code_draws_its_word_and_leaves_the_mode_a_line`
    (`crates/oa-display/tests/traffic.rs`).
- **OA-DSP-187** The display draws the weather layer of a frame (`docs/requirements/weather.md`, OA-WX-016) as one filled
  rectangle for each cell, in the colour of its level, on the lowest layer of the map (layer 0, with the range rings), and
  nothing else of the layer on any other layer than the legend and the age row (OA-DSP-189). The projection places a
  rectangle as the bounds of its four projected corners; a cell any corner of which the projection cannot place, or whose
  level is not 1 to 6 or 7 for no coverage, is not drawn and is counted (OA-DSP-191), and a cell wholly outside the picture
  is neither drawn nor counted. A cell of no coverage (level 7) is its four edges, a pixel thick, in palette entry 22, a dim
  violet-grey that no level uses, and is never filled, so it is not read as a level. The rectangles keep clear of the legend strip at the top.
  Blank map is air the product saw, but for a strip without data up to 4 points of the product wide (2.4 NM) or a round gap
  of up to 32 points, 6 across (3.6 NM), which the engine does not mark (OA-WX-018): whatever else has no weather data has the no-coverage pattern, lines a pixel thick in the
  colour of entry 22 at every 48 pixels each way of the map. It is inside a no-coverage cell wider and taller than 48 pixels, whose edges
  may be out of sight; over what the map shows past the area the frame says its cells speak for (record kind 15; the whole
  map when a current layer gives none); and over the whole map while the layer is stale, none has been received, the window is
  outside the grid or the drawing failed for a cause that leaves room for it. A cell of no coverage the display has no room
  for or cannot place is such a failure: the others are not drawn without it (OA-DSP-191).
  - **Tests.** `crates/oa-display/src/core/weather.rs` (`a_cell_is_one_rectangle_of_its_level_on_the_lowest_layer`,
    `a_cell_that_cannot_be_placed_is_counted_and_one_outside_the_picture_is_not`,
    `a_cell_of_no_coverage_is_its_four_edges_and_is_not_filled`,
    `a_cell_of_no_coverage_wider_than_the_picture_still_marks_it`,
    `the_pattern_covers_what_the_map_shows_outside_the_area_and_nothing_inside`,
    `each_cell_is_projected_once_however_it_ends`),
    `what_has_no_data_is_marked_at_every_range_and_what_has_data_is_not`
    (`tools/oa-regional-session/src/weather_tests.rs`).
- **OA-DSP-188** The six weather levels are palette entries 16 to 21, one ramp from blue-grey to teal, each step lighter
  than the one before in relative luminance, and all of them under 70% of the luminance of every data colour and of the text (the range ring, which is decoration, is
  the one entry the upper levels may exceed), each step
  at least 1.3 times as luminous as the one before, so that a
  level is told from the next by lightness and the layer stays under what is drawn on it. The ERAM palette carries the same
  six. They are not a colour the standard reserves for an alert, caution or data.
  - **Source.** FAA-HF-STD-010A 5.2, as the palette's own checks hold it (`crates/oa-display/src/core/palette.rs`):
    orange and amber are for alerts and yellow for cautions, so no map role is red, orange or yellow; the ramp is held
    off those hues.
  - **Our own choice.** The six values (`0x16202A`, `0x192831`, `0x1D3138`, `0x203C40`, `0x234849`, `0x255753`), each step
    about 1.40 in luminance, the factor 1.3, the no-coverage outline (`0x4A4466`, entry 22), and that no hue other than
    blue-green is used for a level; ERAM's own weather colours are not public.
  - **Residual risk.** Levels are told apart by lightness only; six steps of one hue are hard to tell on a dim display, so
    the legend gives each level's number (OA-DSP-189).
  - **Tests.** `crates/oa-display/src/core/palette.rs` and `crates/oa-display/src/core/weather.rs`
    (`the_weather_ramp_is_dim_ordered_by_luminance_and_quieter_than_every_data_colour`).
- **OA-DSP-189** While the layer is current the display draws a legend of the levels the mode shows (terminal 1 to 6, en
  route 2, 4 and 6: a swatch of the level's colour and its number, right to left, and an outlined swatch labelled `NO COV`) and the layer's own words (the age row, the
  header's text, messages 753 and 754) above the bottom edge, at the right, on layer 7 (not the map's text layer, whose labels
  give way to a data block) as priority text that a data block keeps clear of, as it keeps clear of the legend's swatches, in the text colour. When
  the layer is stale, none has been received, the window is outside the product's grid or the last file was refused, the
  words (messages 755, 756, 758 and 779 to 782) are in the alert colour, and in the first three no legend and no rectangle
  of a level are drawn. The display does not rest on the engine: a cell after such a header, and in an en route layer a cell of level
  1, 3 or 5, is not drawn (the odd ones are counted).
  - **Tests.** `crates/oa-display/src/core/weather.rs` (`a_current_layer_draws_the_legend_of_its_mode_and_its_age_row`,
    `a_stale_or_absent_layer_draws_its_notice_in_the_alert_colour_and_no_legend`),
    `a_display_draws_no_rectangle_a_header_does_not_allow` (`tools/oa-display-kit-reference/tests/weather.rs`),
    `a_data_block_keeps_clear_of_a_legend_swatch` (`tools/oa-regional-session/src/surveillance.rs`).
- **OA-DSP-190** The weather never hides a target, a data block, a map line, a label or an alert. Every rectangle is on layer
  0 and the rasterizer draws a layer's rectangles before everything else of the layer and the layers in ascending order, so
  the weather is under every other primitive of every layer; the legend and the age row are on layer 7, under the leaders,
  symbols and data blocks of layers 8 to 10 (they may cover a trail dot of the same layer). A pixel a target, data block, line or alert touches is theirs whatever the weather under it.
  - **Hazard.** `HZ-DISPLAY-006`. **Residual risk.** A target drawn in a colour near the weather's would be hard to see; the
    palette check (OA-DSP-188) holds the weather below every other colour of the scope.
  - **Tests.** `crates/oa-display/src/core/weather.rs` (`weather_is_under_every_other_primitive_of_the_picture`,
    `a_target_a_data_block_and_an_alert_keep_their_pixels_over_the_weather`).
- **OA-DSP-191** A cell the display has no room for or cannot place is not drawn and is counted, and with the engine's own
  count of cells it left out (`not_sent`) the display says `WX {count} CELLS NOT DRAWN` (message 757) in the alert colour
  above the legend, so a picture with part of the weather missing says so. When the room runs out the cells off the picture
  take none and the highest levels are kept. A cell of no coverage is never left out of a picture that shows the rest: when
  one has no room or no place, no rectangle is drawn, the whole map has the no-coverage pattern and the row says that the
  drawing failed. A failure to draw the weather is said in the
  weather's row (`WX DRAWING FAILED; REPORT TO TECHNICIAN`) and the rest of the picture is drawn: what the weather had put in
  the list is taken back, so the list is not one the rasterizer refuses. When only the legend or the row does not fit, the
  rectangles already drawn stay under the words that say the drawing failed. The room is reserved with the list's capacities
  (`weather_caps`) and a draw never reallocates.
  - **Hazard.** `HZ-DISPLAY-006`.
  - **Tests.** `crates/oa-display/src/core/weather.rs` (`cells_past_the_room_are_counted_and_stated`,
    `the_not_drawn_words_carry_the_count`),
    `room_runs_out_from_the_lowest_level_and_never_hides_a_place_without_data`
    (`tools/oa-display-kit-reference/tests/weather.rs`), `a_weather_draw_that_fails_leaves_the_list_as_it_was`
    (`crates/oa-display/src/core/weather.rs`), `weather_that_cannot_be_drawn_says_so_and_the_rest_of_the_picture_is_drawn` and
    `a_legend_that_fails_half_way_is_taken_back_and_the_short_row_drawn` (`tools/oa-regional-session/src/weather_tests.rs`).
    The list is given the room of the worst case, so the last three take it away to make the drawing fail.
- **OA-DSP-192** The reference display draws weather only when its profile reserves room for it (`weather_cells` above 0): a
  profile with 0, which is every profile of the regional session unless the run is given weather (OA-WX-021), reserves no row, reads no weather record and draws no
  weather, so the picture and the frame of a session are the bytes they were. A frame with weather records and a display
  with no room draws the picture it would without them.
  - **Tests.** `tools/oa-display-kit-reference/tests/weather.rs`
    (`a_display_with_no_room_for_weather_draws_none_and_the_picture_is_unchanged`,
    `a_display_with_room_draws_the_rectangles_the_legend_and_the_age_and_nothing_else_changes`,
    `the_real_file_is_drawn_by_the_reference_display_at_the_place_it_has_heavy_weather`).

## Display interface (oa-display-interface)

- **OA-DSP-201** In a regional session with radar attached, a radar-only track that carries `O_RADARS_SPLIT`
  (OA-TRK-431: two radars' plots of it lie apart on the pair's calibration, OA-TRK-477) is drawn with `2AC?` on its
  data block as OA-DSP-131 says, through the same adapter as the code conflict, with no code involved: two aircraft
  at one level with no address and the same code or none, each seen by one radar and joined into one track, carry
  the tag for part of the time they are joined when they are far enough apart for the radars to tell them from
  one aircraft, and not otherwise: on the recordings, with pairs planted 500 m apart, for 34 to 57 % of the joined
  time, and 63 of 175 such pairs never (OA-TRK-481; row w1-10).
  - **Source.** None: no FAA document gives a display for it. The finish line of the row is ours (7 Dec 2026): the
    tag drawn in a live session, and the false flags on the NTSB recordings scored and explained (OA-TRK-481).
  - **Our own choice.** That the two flags share one tag. A controller cannot tell from the tag which check raised
    it; both mean the same thing to do (treat the target as possibly two aircraft).
  - **Residual risk.** The tag does not appear for a pair closer than the radars can tell from one aircraft (the
    session test's pair 222 m apart at 34 km is not flagged), for a pair of radars with fewer than 8 common tracks
    judged on the prior, or for aircraft with no Mode C. No flag does not mean one aircraft.
  - **Hazard.** HZ-SURV-ASSOC-001.
  - **Tests.** `two_aircraft_joined_into_one_track_draw_the_two_aircraft_tag` (`radar_fusion_tests.rs`): a pair
    445 m apart on one track is flagged and drawn, one aircraft seen by both radars is not, and a pair 222 m apart
    is not.
- **OA-DIF-001** The engine publishes one presentation frame for each update, in the format of
  `docs/interface/PRESENTATION_FRAME.md` (row w2-73): little-endian, a 128-byte header (magic `OADF`, major and minor
  version, length, section count, sequence, engine time, build and adaptation digests, frame digest) and length-prefixed
  sections with a tag and a required flag. The frame digest is SHA-256 of the frame with its digest field zero. The decoder
  refuses a malformed frame by a named reason and never draws it. The golden vectors in `docs/interface/vectors/` are the
  bytes and digests the encoder writes, and a frame survives encode and decode unchanged.
- **OA-DIF-002** A display skips an unknown section whose required flag is clear and reads the rest. An unknown section
  whose required flag is set, or a major version other than the one the reader knows, refuses the whole frame as
  "interface version not supported". A later minor version is read, and bytes added to the end of a record are skipped.
- **OA-DIF-003** Every text of an alert, status, list row or entry result carries the number of the message of
  `docs/operations/messages.toml` it is: the text equals the message's text or fits its template exactly, each placeholder
  one or more characters. A text that only begins with a message, or fits two, carries 0. A number is never made up.
- **OA-DIF-004** The engine decides the order, grade, marks and status ranking of what the frame carries. An alert has its
  rank within its own net (no order across nets is imposed), grade and the aircraft it marks; a status has its rank; every alert and standing status the engine raises is marked
  required, except the count of tracks not eligible for reduced separation. A display may not reorder, merge or drop a
  required item. A picture not updated for the frozen limit is a required frozen status that carries its message number
  and next step.
- **OA-DIF-005** The frame is built from the same code the scope's renderer uses, not a copy of it: the conflict alerts are
  in the order of `list_order_cmp` with the grade of `grade_now` and the row text of the CA list, the marks are those of
  `scene_marks_into`, the status lines are those of the banner (`status_lines`), and the frozen decision is the one the
  data-age colour uses (`picture_state`). A frame is the same whether or not the scope was drawn for the update.
- **OA-DIF-006** The frame states only what the engine holds. A field with no source in the engine carries its explicit
  not-provided value (`source_mix` 0xFF, velocity, vertical rate and radius of a first report, an altitude that is not
  known, the scope's doubt bits and the coast list of a profile that draws no scope, an estimate not held), never a
  default that reads as a fact. The join kind, held beacon code, RCAP and first-report doubts, route
  points, estimate, probe and special use airspace alerts, quarantine and coast lists and the states of console entries
  are filled from the engine. An alert of a net that keeps no start has the engine time of the first update that
  published it. The list of not-provided fields is in section 7 of `docs/interface/PRESENTATION_FRAME.md`.
- **OA-DIF-007** The reference display draws the scope from the decoded presentation frame, the adaptation and its own
  state, and from nothing else the engine holds. What it draws is the engine's statement: the targets and blocks, the
  alert marks, lists and banner, the position doubt of an aircraft (`POS?`), the outlines of the special use and
  interference areas, the wake cue and converging runway marks, the 3 NM ring of an aircraft the engine states eligible,
  the ownership line of the followed flight, the sectors the position holds, the final monitor's markers and the
  pieces of the strip's track-loss row. What the frame does not state, the display decides for itself: where a mark
  stands on its map, whether it fits, what it leaves out and how many data blocks it could not place. The drawing is
  in a crate that depends on no engine crate, so the compiler refuses a drawing that reads engine state, and a change
  of engine state that the frame does not carry moves no pixel.
- **OA-DIF-008** A display sends an entry as one versioned binary request, written in `docs/interface/ENTRY_REQUEST.md` byte
  by byte: a magic, the major and minor version, little-endian, its length, a display sequence, the kind, the position and
  principal it claims, and the arguments of the kind in a fixed order and type. There is one kind for each action the
  console grammar and the session grammar can express. A request of another major version is refused with the version
  reason; a request of a higher minor is read and its extra bytes skipped. A request is refused by a named reason for a
  bad magic, a length that is not the bytes given, a kind or an argument tag the version does not define, arguments that
  are not those of the kind, a bad text or name, bytes after the arguments in minor 0, or a flag the kind does not take.
  The codec is in the crate that names no file, clock or socket; golden vectors are checked in.
- **OA-DIF-009** The session takes every entry through one entry point: a request. The position and principal it claims
  are checked against the sign-in (a claim that does not hold is refused, one that states none passes), its values by
  the rules and with the refusal texts the console grammar has always held, and its aircraft by the flight data's own
  checks against the current frame. The reference console reads typed text with its grammar into a request and submits
  that request through the same point, so a typed entry and the same entry from any display take one path and leave the
  same session. A display can acknowledge an emergency code alert with kind 56 (the aircraft and the code).
- **OA-DIF-010** Each request the session takes is written to the input log as the request's own bytes, as a record of
  its own, before anything the entry does, so a replay reads the entry without the console grammar. A replay refuses a
  request record that is not a request, by the decoder's reason. A log written before the record existed, with its
  console records, replays to the same state.
- **OA-DIF-011** The result of an entry request is published in the entry results of a frame under the display sequence
  of the request it answers, in each state it passes through (recording, then accepted, recording late or not recorded;
  or refused), so a display matches its request to its result. Each result is in the frames of 10 s, or until there is
  a newer one of the same entry, so a frame that a display is not given takes no result with it. The display program
  takes a result said again as no news.
- **OA-DIF-012** Each value rule an entry meets (an address, a unit, a point, a hold course, turn, leg or time, a control's
  seconds, reason, members, vertices, volume or role, a sign-in unit or page, a profile size, a status, the sectors of a
  move) is one function that the console grammar calls on what it has read from typed text and the entry point calls on
  what a request carries, with the refusal texts and message numbers unchanged, so the two cannot drift apart. A test
  feeds each boundary value through both and requires the same action or the same refusal text.
- **OA-DIF-013** A display answers each frame with one versioned binary report, written in
  `docs/interface/PRESENTATION_REPORT.md` byte by byte: a magic, the major and minor version, little-endian, its length,
  the display's position and its own report number, the digest of the frame drawn, the time the frame became visible,
  and one item for each required alert and status of the frame with its place in the frame, whether it is presented and,
  when it is not, why: off the visible area, list full, hidden under an allowed rule, or not drawn. A report of another
  major version is refused with the version reason; one of a higher minor is read and its extra bytes skipped. A report is
  refused by a named reason for a bad magic, a length that is not the bytes given, items that do not fit the bytes, a
  section, outcome or reason the version does not define, items out of order, or bytes after the items in minor 0. The
  codec is in the crate that names no file, clock or socket; golden vectors are checked in.
- **OA-DIF-014** The engine marks as required every alert of every safety net but the conflict probe, whose results are a
  planning aid that is listed and not alarmed, and every status that reports a failure,
  a limit, a loss or a degraded function; the one status that is not required is the count of tracks not eligible for
  reduced separation. The items of a report are the required items of its frame, each once, in the frame's order
  (but for those a full report counts as left out, OA-DIF-053); the engine refuses a report that lists others. Adding the report changes no byte of a frame that has no report status, and
  no pixel or safety digest.
- **OA-DIF-015** The reference display builds its report after each draw from what the draw placed, not from the frame:
  the list rows it drew and had places for, the targets on its map and their alert tags, the markers, ghosts and cues, the
  banner lines it had room for, and the track-loss row as it was fitted. An item it has no place for is reported not
  drawn. A mode C intruder alert has a connector tagged `MCI` and a row in the conflict list after the pairs. An `ALT`,
  `RTE` or `SUA` alert is presented when the row of tags of its aircraft is in the picture, on its block or beside a symbol
  with no block, in both halves of the flash, or when the strip names or counts it (OA-DIF-054). A tag beside a symbol that another block covers is still reported presented (OA-DSP-085). A conflict pair below
  the warning grade that the list had no row for is counted but does not raise REQUIRED NOT PRESENTED: the list is in order
  of grade, and its heading, `CA n (+k NOT LISTED)`, shows how many are not listed.
- **OA-DIF-016** The engine takes every report through one entry point, whatever display sent it: the bytes are read
  and matched to one of the last 16 frames it sent by digest. A report for a frame it never sent, one repeated, one whose
  bytes are not a report, and one that does not list the frame's required items are each refused by a named reason and
  counted. The bytes of each report taken go to the input log as a record of their own before the engine takes them, so
  a replay takes the same reports at the same places and raises the same statuses.
- **OA-DIF-017** A display that reported and then goes 4 frames without a report on time (within 250 ms of the engine's
  time of the frame) raises the standing status DISPLAY NOT PRESENTING in the frame that follows, required, ranked with
  the other statuses, drawn on the banner like the other failure statuses, carrying its own message number and sending the controller to the technician,
  through the path the engine's other failure statuses take; the first good report clears it from the next frame. A run
  in which no display has reported raises none. The 4 follows from one frame a second and the 250 ms limit at the 95th
  percentile, and the status stands five seconds after the last good report, as the frozen picture does.
- **OA-DIF-018** The engine counts the required items a display reports not presented, by reason, over the run, and while
  the newest report on time holds any that raise it (all but a conflict pair below the warning grade that found the list
  full, the two statuses of this requirement and the one above, and the status of missing entry records (OA-AUDIT-018) that
  a display made before it reports not drawn, which are counted and never raise a status), a standing
  status REQUIRED NOT PRESENTED states the count of each reason, with its own message number and the same path as the
  status above. A status that raised itself when it was not presented would hold itself up for good,
  and the count of missing records stands to the end of the session, so a display that has no line for it would hold the
  status up as long and hide the next item it does not show.
- **OA-DIF-019** A report of minor 1 states the rows of the lists the display shows: a count, then for each row the list
  (the conflict list, which holds the conflict pairs and then the mode C intruder pairs, or the terrain list) and the
  place of its alert in the frame, in the order drawn. A report of minor 0 is read as before and states no rows; a report
  of minor 1 is refused by a named reason for a row count with no room, over 256 or not fitting the bytes, a list that is
  neither, or bytes after the rows. The reference display states the rows it drew. The engine reads the rows and acts on
  none.
- **OA-DIF-020** The conformance kit (`crates/oa-display-kit`, whose only dependency is the interface crate) defines the
  trait a display implements, in process: a frame as bytes in, a reply of a report, entry requests and a refusal out. It
  plays recorded frames at the display, times each call with its own clock and checks, for each frame and across all:
  that every required alert and status is reported, once, and no item the frame did not send; that each is presented, or
  not presented only for list full on a conflict pair below the warning grade; that the report names the frame sent by its
  digest; that the frame is visible within 250 ms at the 95th percentile, by the kit's clock and by the reported times;
  that the rows of each list keep the published order, ties excepted; that an entry request is well formed and is the
  entry made; and that an unknown required section is refused with the version message and not drawn. A check the report
  cannot support (the text shown by message number, the state shown for each entry) is named not checkable with its reason.
- **OA-DIF-021** The scenarios of the kit are recorded from the session's synthetic scene, with no FAA data and under 2 MB:
  a quiet frame, conflict alerts at mixed grades past the rows of the list, mode C intruder pairs, terrain alerts, every
  failure status including kinds 20 and 21, an entry round trip in which the frame answers the request the display sent,
  and unknown sections, each with a manifest that names what it exercises. A tool writes them and a test and the CI step
  require the committed bytes to equal a fresh recording.
- **OA-DIF-022** The kit prints, as its first line, that it checks what the display says it did and cannot see pixels, so a
  display that lies defeats it; then one line for each check, pass, fail or not checkable, with the reason; and exits
  non-zero when any check fails. CI runs it against the reference display on the committed scenarios on every change.
- **OA-DIF-023** The engine serves presentation frames to each display on a local stream, a Unix socket made readable
  and writable by its owner alone. Frames go one way; entry requests and presentation reports come back. Each message
  is a 32-bit little-endian length, a kind byte and the payload; a length of zero, a length over the reader's limit and
  a kind the version does not define are refused before the message is read, and a display must say hello (magic,
  stream version, position) first. The time from the engine's publish to a display reading the frame is measured in
  the tests.
- **OA-DIF-024** A display has a queue of at most a stated number of frames and a stated largest frame, each
  configurable. A frame over the size is not queued and is counted. A display that falls behind loses its oldest queued
  frame, the loss is counted for that display, and the display is told with the next frame it reads how many it missed.
  Another display is not affected, and the engine's call to publish never waits for a socket: a thread for each display
  writes its queue, and a display that stops reading is disconnected after the write timeout. With no display connected
  the call keeps the frame for the next one (OA-DIF-059). The largest frame of the stream is 32 MiB, a guard against a
  broken peer above what the engine makes at its table caps; a reader makes room for a message as its bytes arrive, not
  for the length it claims. A frame over the limit is among those the display is told it missed, is not one whose report
  is waited for (OA-DIF-017), and does not replace the newest frame. The session counts such frames, with or without a
  display, and says their count on the frames after until 60 s have passed with none (message 884).
  - **Limits.** The alerts of the conflict probe have no cap that keeps a frame under 32 MiB: a flight has one for each
    special use volume it meets, of up to 1,024, and one for each pair in conflict within the solve budget. A profile
    of up to 2^20 open alerts, as the recorded peak's, is over it too; no session offers one to a display. Not said to
    anyone: a `refused` or `frame` line dropped because 60 wait to be written; a frame not offered to a display whose
    queue has closed; the frames queued for a display that is closed by a write error or timeout, or still queued when
    the session ends; a message a reader refuses, after which `serve_display` connects again and the screen and the web
    page show the link down with no reason; and a display's refusal of a frame it cannot read, which a served session
    drops, leaving only DISPLAY NOT PRESENTING.
- **OA-DIF-025** A display that disconnects, or whose reports stop for any reason, is read by the engine as missed
  reports and by no rule of its own: the frames without a good report count, and after 4 DISPLAY NOT PRESENTING (kind 20)
  is raised and the next good report clears it (OA-DIF-017). The disconnect is also given to the harness so it can say
  why.
- **OA-DIF-026** The conformance kit's trait is implemented over the stream (`StreamDisplay`), and CI runs the kit
  against the reference display through the stream beside the in-process run; the two runs give the same verdicts and
  the same account of what was played, no frame is dropped, and the run fails when they differ.
- **OA-DIF-027** A browser is a display of the stream through a bridge that binds to 127.0.0.1 alone and serves one
  page and a WebSocket. The page is sent what the reference display placed for each frame, draws it, and says when it
  has; the bridge then sends the engine the report, timed from the frame's arrival to the page's word. The page's entries
  are sent as entry requests, and a request the interface does not take is not sent. The page is a demonstration of the
  round trip and not a controller workstation.
- **OA-DIF-028** No engine crate is reachable from the reference display (`oa-reference-display`), its adapter for the kit
  (`oa-reference-adapter`) or the web bridge (`oa-display-bridge`): a test reads each one's normal dependencies through
  `cargo tree` and fails, naming the crate, when one is a crate that tracks, runs a safety net, reads a feed, holds the flight
  table or the session, or is any crate outside a stated list of the display's own, the readers of the adaptation and
  arithmetic. The state of the safety nets is in `oa-net-state`, which has no dependency; the scope's picture from plain inputs
  is in `oa-scope-core`.
- **OA-DIF-029** The reference display built from an adaptation as bytes and a plain description of the scope
  (`oa_reference_display::display::Display`) draws and reports each frame of the kit's scenarios as the display hosted in the
  session's scope state does: the same report items and the same list rows.
- **OA-DIF-030** A report of minor 2 states, after the rows of minor 1, the smallest text the display drew in the frame:
  for the text read quickly (data blocks and alert rows) and for all other text, the angle it subtends at the position's
  viewing distance in tenths of an arc minute, 0 for a class the display drew no text of. A report that states them states
  its rows, possibly none. A report of minor 0 or 1 is read as before and states no text; a report of minor 2 is refused by
  a named reason for sizes that do not fit its bytes or bytes after them, and a higher minor is read as minor 2 with its
  extra bytes skipped. The floors are 24.0 arc minutes for text read quickly and 16.0 for all other text
  (FAA-HF-STD-010A 5.6.3.2 and 5.6.3.1). The engine counts the reports taken that state the sizes (`text_stated`) and, of
  those, the frames drawn with text under a floor (`text_below_floor_frames`), one count for each report taken, whatever
  its time, and acts on nothing else. The engine cannot see a pixel: the angle is the display's own statement from its
  pixel pitch and the viewing distance it was set up for, so a display that states a larger angle than it draws defeats
  the count. The reference display states its sizes against 350 um pixels seen from 500 mm (the scope's default profile). Its
  smallest text read quickly was the 8 px safety row of the status strip, 19.3 minutes there, under the floor, so the row
  was raised to 10 px (24.1 minutes, with its pitch from 12 to 14 px), which widens the strip's minimum frame from 962 to
  1,200 px and raises the frame's least height from 600 to 604 px; the session's default frame is 1200 x 604.
- **OA-DIF-031** The conformance kit's check `text_size` reads the sizes of the reports of minor 2 and fails a frame in
  which either class is stated under its floor (OA-DIF-030), naming the class and the size; a class stated as 0 is not
  checked, and a run whose reports are of minor 0 or 1, or state no text in any frame, is not checkable and says why. The
  kit's floors are the interface crate's, which the engine counts against.
- **OA-DIF-032** A frame states the sounds of its alerts as aural events, in an optional section 11 of minor 2 that is
  written only while the frame has one (row w2-69, `docs/design/AURAL_ALERTS.md`). A record states the event's kind (1
  conflict alert, 2 terrain, 3 Mode C intruder, 4 emergency code, net 10), the alert's net, three keys and start (the
  alert's identity, as the alert list has it), its grade, the phase (start, continuing, stop, raised), the reason of a
  stop (acknowledged, alert closed, diverging) and the time the sound started. A frame with no event is minor 1 with
  ten sections, the same bytes as before the section; one with an event is minor 2 with eleven, and a reader of minor 1
  skips the section. A frame is refused, by the reason named, for a kind of 0, a grade, phase or stop reason out of range, or
  a stop with no reason or another phase with one. The engine decides what sounds and when it stops; the display keeps
  no state and plays what the frame states. The sound's design, volume and playback belong to the buyer.
  - **Tests.** `crates/oa-display-interface/tests/codec.rs` and `golden.rs` (the vector `aural_events`).
- **OA-DIF-033** A report of minor 3 states, after the text sizes of minor 2, what the display showed of each aural
  event of the frame that sounds (not a stop): the event's place in the frame's aural section and whether its marker
  was shown. A report of a lower minor states none, and one that states them states its text sizes, as minor 2 holds
  minor 1's; entries are in ascending order of place, an outcome other than shown or not shown is refused by a named
  reason, and a higher minor is read as minor 3 with its extra bytes skipped. A display that shows none says so by
  an empty list. The reference display draws the sound marks of OA-DSP-175 and reports them from what it drew.
  - **Tests.** `crates/oa-display-interface/tests/report.rs`; `crates/oa-reference-display/tests/report.rs`.
- **OA-DIF-034** The conformance kit checks the sounds: `aural_stated` (an event for every conflict, terrain, Mode C
  intruder and emergency-code alert that is unacknowledged and not diverging, with the kind of its net, its grade, a start in the first
  frame it sounds and a continuing phase after), `aural_stop_follows_ack` (a sound stops once, with its reason, in the
  first frame it is acknowledged, its alert has closed or its pair diverges, none sounds for an acknowledged alert, and
  a stop is stated only for a sound of the frame before), `aural_none_for_diverging` (no sound for a pair that is
  diverging) and `aural_presented` (the report says each sounding event was shown). The kit writes the rule of
  OA-CA-083 for a pair moving apart on the frame's own data with a dead band, because it cannot link the engine, and
  leaves out of its checks a pair too near the line of the rule to call, and a pair with a track whose newest report
  (`meas_age_ms`) is over 1.5 s old: the engine judges on its own forecast of the frame's time, and the velocity the
  frame states of a coasting track can be another (OA-TRK-493). The kit does not catch a wrong sound, or a wrong
  silence, for such a pair. A test holds the kit's rule to the engine's
  over 2,400 pairs. Five recorded scenarios (`aural_conflict`, `aural_diverging`, `aural_emergency_codes`, `aural_intruder_suppressed`, `aural_terrain_and_intruder`) are
  recorded from the session's own decision (`AuralBook`) and the kit's other scenarios that carry alerts now carry their
  events. A run whose frames carry no event, or whose reports state no aural entries, is not checkable and says why.
  - **Tests.** `crates/oa-display-kit/tests/kit.rs`; `tools/oa-display-kit-reference/tests/reference.rs`.

- **OA-DIF-036** The track entries, the departure release and the auto-acquisition area are entry request kinds
  (110 to 115, 120 to 124, 125, 126 and 130; `ENTRY_REQUEST.md`). A request is read by the rules the console grammar reads:
  the point of a start, a coast or a tag by the one range rule, the name of an area or a callsign (of a coast or a tag, with the key of a tag by its own range) by the one name rule, the
  state of an area by the one state rule, and the age, the speed and the minutes by the grammar's own bounds, with the
  grammar's texts. A typed line and the request made from it give the same action or the same
  refusal. The conformance kit has a scenario, `track_control_round_trip`, in which a drop is requested and refused
  because another position owns the aircraft.
  - **Tests.** `oa-regional-session` `entry_request_tests.rs`
    (`every_boundary_value_of_a_track_entry_is_accepted_or_refused_alike_typed_and_as_a_request`); `oa-display-kit-reference` `reference.rs`.
- **OA-DIF-037** Every degraded state the session detects is published in the frame as a required status that names
  what failed, with the product's own text, a message number and the next step for the technician: a lost, slow,
  silent or refused feed (kind 8, `subject` the feed's place in the feed list), the loss of the flight feed (kind 22),
  the loss of surveillance (kind 9, with the frozen picture, kind 1), the raw picture after a failed tracker (kind
  10) and the nets then unavailable (kinds 4 and 5), and a display that has stopped reporting (kind 20). A status
  stands while its fault does and is not in the frame once the fault has ended. A radar that has sent no north marker
  for more than three of its scans is a lost feed (kind 8, named by its site), known from the radar rows the session is
  given (the input log's too) and not from any host bookkeeping. A state the session cannot detect
  (loss of interfacility connectivity, a failed network, a STARS or ERAM service level, the fallback of a lost host
  to another system) has no status, and `docs/design/DEGRADED_STATES.md` says why and what comes next.
- **OA-DIF-038** A degraded state has one text: the frame, the reference display, the message table
  (`docs/operations/MESSAGES.md`), the handbook's feed table and `docs/design/DEGRADED_STATES.md` carry the same
  words. The loss of the flight feed (kind 22) carries the feed line's words and is written in place of that feed's
  kind 8 status, never beside it, and only while the feed is lost (it reported itself down, is silent past its limit
  or is disconnected): a flight feed that is slow, has sent nothing or sent a bad message is kind 8, and a frame
  with no loss of flight data is the bytes it was.
- **OA-DIF-039** The reference display draws kind 22 as a line of the safety banner and reports it presented or not
  presented by the rule of the other banner kinds. The conformance kit's required statuses are kinds 1 to 18 and 20
  to 22, and its `degraded` scenario is recorded from the session after faults are injected into it (no feed down,
  the flight feed lost, the route, weather and adaptation feeds lost, the track feed lost and back, the tracker
  failed), not written by hand; the reference display passes the kit on it.
- **OA-DIF-040** Each degraded state the session detects is drilled: a test injects the fault into a session (a feed
  reported down, the track feed silent, the tracker made to fail), checks that the status is raised with its words, shown
  and reported by the display in the session and by the display with no engine behind it, and that the engine takes
  the report on time with no required item unshown; then ends the fault and checks that the status is gone.
- **OA-DIF-041** When the main engine is lost, a display on the interface keeps presenting from the dissimilar backup,
  the fallback LS-005 asks for. The adapter (`tools/oa-dis-adapter`) reads only the backup's documented `DIS2` stream
  (`dissimilar/FORMAT.md`) and writes frames from its tracks and its conflict alert pairs, with the status of kind 23
  (`BACKUP TRACKING - MAIN SYSTEM LOST - REPORT TO TECHNICIAN`, message 645, and what the backup holds, message 646),
  and a status when its alert work was incomplete in the cycle (message 647). A block is trusted only when its end line
  agrees; a stream that is not `DIS2` is refused. Every field the backup cannot give is marked not provided and never
  filled: the vertical rate, source, radius, callsign and beacon code of a track, its flights, routes, entries and
  lists, and the grade and margin of an alert. The same reference display presents the frames, the kit run against
  them has no check that fails, and the first frame after the main engine's carries the next update number.
- **OA-DIF-045** Net 10 is the emergency-code alert and kind 4 its sound (row w2-69, OA-CA-086). The alert carries the
  emergency's Mode 3/A code in `key_b`, grade 0, and in `state` the sources that state it (1 the code, 2 the ADS-B
  status, 3 both); the event carries net 10, kind 4 and grade 0. The kit's checks read them as they read every other net
  (`aural_stated`, `aural_stop_follows_ack`, `aural_presented`), the reference display marks the sound `EM0`, and the
  recorded scenario `aural_emergency_codes` holds the three codes, a change of code in flight, a code that leaves and
  the close of the rest; `aural_emergency_adsb` the status alone, both sources agreeing and both differing (the higher
  stands), the end of a status and the status that goes on after the code; `aural_emergency_acknowledged` an
  acknowledged alert that stays listed, silent, and the aircraft under a new code that sounds again.
  - **Tests.** `an_emergency_code_alert_and_its_sound_are_read_back_as_sent`
    (`crates/oa-display-interface/tests/codec.rs`); `crates/oa-display-kit/tests/kit.rs`;
    `the_aural_scenarios_state_the_sounds_the_design_lists` (`tools/oa-display-kit-reference/tests/reference.rs`).

- **OA-DIF-067** The engine counts, over the run, the reports that state a sounding event not shown
  (`aural_not_shown_frames`) and the reports that state one shown whose alert they state not presented
  (`aural_without_alert_frames`), one count each for each report taken (row w5-06).
  - **Hazard.** `HZ-DISPLAY-006`.
  - **Limits.** Both are the display's own statement. The second needs the frame the report answers, so it is looked at
    only for a report of the newest one. A sound event the report left out counts in neither. No report says whether a
    sound was played: the reference display plays none.
  - **Tests.** `display_report_tests.rs`.

- **OA-DIF-068** A session of the console that took or refused a display report writes, as it closes, one row on the
  terminal and in the operator journal (`DISPLAY_COUNTS`, then `name=value`): `taken`, `late`, `refused` (by the four
  reasons), `not_presented` (by reason), `text_stated`, `text_below_floor_frames`, `aural_not_shown_frames` and
  `aural_without_alert_frames` (OA-DIF-067). The counts are over the run and part of the session's saved state. A session
  no display reported to writes none.
  - **Hazard.** `HZ-DISPLAY-006`.
  - **Limits.** Written at the close; a session that does not come to it writes none.
  - **Tests.** `display_report_tests.rs`.

- **OA-DIF-042** The faults of the host the engine runs on are published in one status kind, 24 (`STATUS_HOST_FAULT`),
  required, with the technician as its next step: subject 0 the engine was restarted and the picture was absent
  (message 700), subject 1 the host clock stepped and the log times are not reliable (message 701), subject 2 the
  picture is late (message 702), subject 3 the engine has no supervisor (message 850), subject 4 it has no standby (message 851), and
  subject 5, which is no fault and has no next step, the session was started without a standby (message 852). Each is in the frame from the record that gives it, is shown and reported by the
  reference display with no required item unshown, and ends as its own text says. The kit gains the `os_faults`
  scenario, recorded from the session; the frame numbers of the other scenarios are unchanged.
  - **Tests.** `tools/oa-display-kit-reference/tests/os_faults.rs`, `tests/reference.rs`.

- **OA-DIF-046** A display notices by its own monotonic clock that no new frame has come, and does not wait for the
  engine to say so. The rule is `silence_take` and `silence_of` (`crates/oa-display-interface/src/silence.rs`; time in,
  no clock read inside): a frame is new when it decoded and its sequence is not that of the newest taken (a lower
  sequence is new, the engine having restarted; a repeat and a frame that does not decode are not); the picture is silent
  once the age of the last new frame, from its arrival, reaches the limit, which is that frame's `frozen_limit_ns` when it
  is above zero and under `SILENCE_LIMIT_MAX_NS` (5 s) and 5 s otherwise, so a frame makes the limit tighter and never
  looser (the engine publishes every second whatever its sensors do); a display that has taken no frame has no picture. The notice
  states the age to a tenth of a second, rounded down, with messages 740 and 741 (`REPORT TO TECHNICIAN`), and the first new
  frame ends it. The rule does not overflow, panic or read a clock, at any time or sequence.
  - **Tests.** `crates/oa-display-interface/tests/silence.rs` (the boundary one nanosecond either side of the limit, the
    limit of the last frame, repeats, restarts, an independent model over random arrivals and polls, and
    `docs/interface/vectors/silence.txt`).
- **OA-DIF-047** While no new frame comes a display states it in a place no other layer can cover, and does not hide
  what it last showed. The reference display draws the notice as a list of its own, opaque, on the layers above the
  scope's, over the scope's list and not into it, and wraps a row that is too wide at its dashes; it moves, extrapolates
  and re-ages nothing, starts no sound from the old frame and does not blank the picture. A controller's entry made
  while the picture is silent, or before any frame, is sent as any entry is, never sent again by the display on its own,
  and shown as not confirmed (message 742), never as recording or accepted: the engine answers an entry in the entry
  results of a frame, so none can come while the engine is silent. The bridge page keeps the same rule in script, on the
  browser's own clock, in an element fixed above every other layer, so that a dead bridge is also caught, and runs the
  vectors of the interface crate in a test.
  - **Tests.** `crates/oa-reference-display/tests/silence.rs`, `tools/oa-display-kit-reference/tests/silence.rs`,
    `crates/oa-display-bridge/ci/test_silence.mjs`.
- **OA-DIF-048** The conformance kit checks the silence, in addition to what it checked, and no existing scenario, frame,
  report or check changes: the scenario step `wait` moves the clock the kit gives the display (`DisplayUnderTest::at`),
  and `DisplayUnderTest::silence` is the display's statement of what it shows then. `silence_stated` fails when a display
  that is silent does not say so within 250 ms of the limit, says it without an age within a second, blanks the picture, or
  keeps the notice for a repeated frame or one that does not decode or past the first new frame; `silence_quiet` fails when
  one says it before the limit; `silence_entries` fails when an entry made in the silence is not shown as not confirmed or
  the display keeps saying so after the silence. A display that does not state its silence at a question the rule asks
  fails; a run with no wait is not checkable. The stream carries the clock and the question as kit message kinds.
  - **Tests.** `crates/oa-display-kit/tests/silence.rs`, `crates/oa-display-kit/tests/scenarios.rs`,
    `crates/oa-display-stream/tests/stream.rs`, `tools/oa-display-kit-reference/tests/silence.rs`.

- **OA-DIF-049** The work the engine has shed is published in one status kind, 25 (`STATUS_SHED`), required, with no next
  step: subject 0 the host is on battery (messages 743, 744, 746) and subject 1 late frames have shed the conflict probe
  (745, from the late frame that sheds it). It is written only while such work is shed, so a frame from an engine that sheds nothing is the bytes it always was,
  and it changes no other status, alert or track of the frame.
  - **Tests.** `tools/oa-display-kit-reference/tests/power_shed.rs`.

- **OA-DIF-050** The reference display shows the status of kind 25 as a line of the safety banner and reports it as
  presented, as it does the status of kind 24, and with the engine's own report no required item is left unshown.
  - **Tests.** `tools/oa-display-kit-reference/tests/power_shed.rs`.

- **OA-DIF-051** The kit gains the `power_shed` scenario, recorded from the session: all clear, on battery with 45 minutes
  left, with under a minute, with no figure, the late notice standing (no status for its first three frames, then the probe named), and the probe back. The frame numbers
  of the other scenarios are unchanged.
  - **Tests.** `tools/oa-display-kit-reference/tests/reference.rs`.

- **OA-DIF-052** Each text of the status is a row of the message table (743 to 746) and its number is found by the
  template of the row; no text of it fits two rows.
  - **Tests.** `tools/oa-regional-session/src/presentation_tests.rs` (`each_text_of_the_status_is_a_numbered_message_and_no_other`).

- **OA-DIF-053** A display answers every frame with a report, however many items the frame requires. A report holds at most
  1,024 items and 1,024 aural entries. When the frame requires more, the report holds the most urgent, in the frame's
  order: terrain warnings, lost protections and the alerts of nets without grades; then level bust, route conformance and
  special use airspace alerts, at most 128 of the three together, the oldest first; then conflict warnings; then the rest
  of those three nets; then cautions, advisories and statuses. Of the last of these that has room the first in the frame
  have items. The 128 is ours: a scene with a thousand aircraft in one special use area keeps 896 items for the others. A report of minor 4 states, after the aural entries of minor
  3, how many it left out of each net, status kind and net of a sound; one that left nothing out is of minor 3 and keeps
  its bytes. An entry with no aural entries before it, of another section, with a count of 0 or out of order is refused by a
  named reason. The engine takes the report when its items and its counts together are the required items of the frame, and
  refuses one that leaves items out and is not full. What was left out is counted, and all of it but the two statuses of
  OA-DIF-017 and OA-DIF-018 raises REQUIRED NOT PRESENTED, under `NOT REPORTED`: nothing is known of it, so no grade excuses
  it. The conformance kit has a frame of 1,103 required items (`crowded`) and fails a report that misses an item without
  counting it, leaves one out with room to spare, counts wrongly or leaves out an item more urgent than one it holds.
  The text file the console and the recorded run write of a frame is cut at its 512 KiB, with a last line that says so.
  Neither limit ends an update.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-003.
  - **Tests.** `crates/oa-display-interface/tests/report.rs`; `crates/oa-reference-display/tests/report.rs`;
    `crates/oa-display-kit/tests/left_out.rs`; `tools/oa-regional-session/src/operator_crowded_tests.rs`;
    `tools/oa-regional-session/src/frame_text.rs`;
    `tools/oa-display-kit-reference/tests/reference.rs`.

- **OA-DIF-054** An `ALT`, `RTE` or `SUA` alert whose tag is not at its aircraft is reported presented when the strip's line
  of that kind is whole on the track-loss row and names or counts (`+n`) every aircraft the frame has such an alert for.
  When the line is cut, is not on the row or accounts for fewer aircraft, the alert keeps its reason, off the visible area
  or not drawn, and raises REQUIRED NOT PRESENTED (OA-DIF-018). A report of minor 5 states, after what minor 4 left out,
  the place of each alert presented by the strip alone, so it is told apart from one whose tag is at its aircraft; a report
  with none is of a lower minor and keeps its bytes. An entry that is not an alert the report has as presented, one out of
  order or twice, and entries with no aural entries before them are refused by a named reason. The engine counts these
  alerts over the run and raises nothing for them.
  - **Limits.** `+n` says how many more there are and not which. A controller who has to know which finds them by the ring
    round a symbol (OA-DSP-085), which does not name the kind of alert.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-003.
  - **Tests.** `crates/oa-display-interface/tests/report.rs`; `crates/oa-reference-display/tests/placement.rs`;
    `tools/oa-regional-session/src/display_report_tests.rs`.

- **OA-DIF-055** An engine that offers its frames at a path takes the path over when the socket there is a dead engine's, in one
  step, so that a display that connects never finds no path. It refuses the path, with the reason, and leaves it as it was,
  when something answers there or what is there is no socket; an engine that hangs still answers. A display that hangs is
  dropped after the write timeout and counted, and the session's step takes the time it takes with no display.
  - **Limits.** Two engines that start on one path at the same instant can both find it free, and the later one has it, until
    the engine's lock on its session is asked first (row w5-04). The counts are kept for the last 256 displays that are gone.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-003.
  - **Tests.** `crates/oa-display-stream/tests/stream.rs` (`a_dead_engines_path_is_taken_over_and_one_that_answers_or_is_no_socket_is_left`),
    `tools/oa-display-demo/tests/demo.rs` (`a_hung_display_is_dropped_and_counted_and_the_step_takes_the_time_it_takes_with_none`).

- **OA-DIF-056** `regional-scale-load --serve`, `--standby` and `--supervise` with `--displays SOCKET` offer the frames of the session on the local
  stream at that path. An engine's first line says where, or that no frames are offered when no path is given or the standby has no feed to go on
  with. A session is not started at a path that is not free (OA-DIF-055). The standby follows with the path of the engine it follows and opens it
  as soon as the session is its own (OA-REG-139), before its first frame, on a thread of its own, trying every 10 ms: the old engine's lock can be
  free before its socket is closed. An engine that is closed lets the path go before the lock. A supervisor gives both engines the one path.
  The end says how many displays there were, how many went, and the frames sent and lost.
  - **Limits.** The reports and entries of these displays are not taken, so a display that does not present is not told to the controller here (OA-DIF-017).
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-003.
  - **Tests.** `tools/oa-regional-measure/tests/serving_displays.rs` (`a_display_hears_the_engine_that_serves_and_then_the_standby_at_the_same_path`,
    `a_display_sees_every_switch_of_a_supervised_session_inside_the_limit`, `an_engine_given_no_path_says_that_it_offers_no_frames`).

- **OA-DIF-057** A display whose stream ends, or that finds no engine, connects again by itself every 100 ms until one is there
  (`CONNECT_EVERY`). Its silence watch (OA-DIF-046) runs on across the break and is told of frames alone, so over a gap under its limit it shows the
  last picture with nothing moved and says nothing, and from the limit on it states the notice with the age of the last new frame, until a new
  frame comes. The first frame of another engine is drawn whole, with nothing kept of what the one before sent. The web bridge keeps its page over the break and tells it; an entry made while no engine is connected is not sent, not
  held for the next engine, and said not to be sent. The page connects to the bridge again in the same way.
  - **Limits.** Under the limit a controller is not told that the connection broke: the picture is then no older than a late frame's may be.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-003.
  - **Tests.** `tools/oa-display-demo/tests/demo.rs` (`a_display_connects_again_by_itself_and_says_the_picture_is_old_only_when_no_engine_comes`,
    `a_page_stays_over_a_switch_and_an_entry_made_with_no_engine_is_said_not_to_be_sent`),
    `tools/oa-regional-measure/tests/serving_displays.rs` (`a_display_over_a_killed_engine_says_nothing_when_a_standby_comes_and_the_age_when_none_does`),
    `tools/oa-display-kit-reference/tests/silence.rs` (`the_first_frame_of_another_engine_is_drawn_as_by_a_display_that_never_saw_the_one_before`).

- **OA-DIF-058** `oa-display-screen` is the reference display on a real screen as a process of its own. It is started once, connects to
  the engine's path, and stays on the screen when that engine is lost and another goes on (OA-DIF-057, by the connection of a program with
  one thread, `Polled`). It draws and reports each frame on the adaptation of the snapshot it was started with, and refuses a frame of another aloud.
  An entry typed at it is read by the console's grammar and sent with the position the engine has taken for it and the name signed in there. After
  a break, or a frame dropped for it, an entry with no result after two frames is said to be not confirmed (`PRESENTATION_FRAME.md` section 8), unless
  the engine that follows is one that went on, whose answers it waits for (OA-DIF-063). It is
  never sent again. An entry made with no engine is not sent, not held, and said not to be sent. QUIT closes the display and no session.
  - **Limits.** Views and controller tools (range, centre, halo, range line, quick look) are not taken there yet: the view is the one the display was
    started with. Such an entry is not sent, and the display says so on its own line (883). It has no list of who is signed in, so an entry at a
    position another display signed in at is refused by the engine until the name is entered here. The devices themselves are tested by hand.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-003.
  - **Tests.** `tools/oa-display-screen/src/desk_tests.rs` (`one_display_stays_over_two_engines_and_reports_and_enters_to_each`),
    `tools/oa-display-screen/src/entries_tests.rs` (`an_entry_claims_the_position_and_the_name_the_engine_has_taken`,
    `an_entry_with_no_answer_after_a_break_is_said_not_to_be_confirmed_and_is_not_sent_again`,
    `an_entry_made_with_no_engine_is_said_not_to_be_sent_and_is_not_held`,
    `a_view_and_a_tool_are_not_sent_and_the_controller_reads_why_nothing_moves`).

- **OA-DIF-063** A display tells an engine that went on from the log of the one before by its first frame's number, 2^20 or more past the last it was
  given (OA-REG-109), and takes the results that engine sends for the one before (OA-REG-139): a result may come again under a number that had one, and the
  newest wins. An entry of its own, made before that frame, with no result in any frame of the new engine's first 10 s of engine time was never taken: the
  display says it was not made (message 902), until the controller clears it, and does not send it again (`PRESENTATION_FRAME.md` section 8).
  `oa-display-screen` names each by its line, on a row of its own that Escape clears when nothing is typed; a frame dropped for it in those 10 s leaves
  its open entries not confirmed instead, and an old result neither takes the words from a later entry's nor gives the display a position. The reference
  display states how many, in its notice. The conformance kit's `switch_entries` fails a display that does not state the count the rule gives
  (`SilenceShown::entries_not_made`).
  - **Limits.** A request that only reads, and a selection that left no record, have no result from the new engine (OA-REG-139), so one the old engine
    died holding is said to be not made though it may have been shown or applied. An engine that began without the log numbers its frames from the start
    and is not told from a restart, so entries are then said to be not confirmed. The reference display has no key that clears its count.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-003.
  - **Tests.** `crates/oa-display-interface/tests/switch.rs`, `tools/oa-display-screen/src/entries_tests.rs`
    (`an_entry_the_engine_that_went_on_does_not_answer_for_in_ten_seconds_is_shown_as_not_made`,
    `an_entry_whose_answer_may_have_been_dropped_is_not_said_to_be_not_made`), `crates/oa-display-kit/tests/silence.rs`
    (`a_display_that_says_nothing_of_entries_not_made_fails_the_switch_check`), `tools/oa-display-kit-reference/tests/reference.rs`
    (`the_reference_display_passes_every_check_and_names_the_two_it_cannot_make`).

- **OA-DIF-065** A display that hears two engines (`serve_display` and `Polled` with two paths, stream version 3) is connected to both and
  takes frames of one at a time, of the highest term it has heard from either. It takes no frame whose counter it sent more than 2,000 ms
  before, by its own clock, or never sent: the engine takes the counter before it asks whether it may serve, and sends it with the frame
  made then. It keeps the engine it has while that one is there, serves and has the highest term, and changes at the first frame of the
  other that passes. Two that serve in one term: it keeps the one it has, sends entries to neither and states `TWO ENGINES SERVE - REPORT TO
  TECHNICIAN` (message 905), until one says that it does not serve, goes higher or has been gone 5 s. Just started it takes no frame for
  1 s or until both have said their standing. A frame not taken is no new picture, and the silence rule runs on (OA-DIF-046). `serve_display` tells
  the display of an entry that has no result: one that went to no engine, and one sent to an engine that was then lost, or that the other
  has gone on for, before a frame the display took gave its result (`DisplayUnderTest::entry_without_result`, which does nothing unless a
  display says otherwise; a display on `Polled` learns the same from `send` and `Came::Down`). An engine that
  does not serve sends no frame and counts the ones offered; displays of versions 1 and 2 are sent the bytes they were. The rules are in
  `docs/interface/STREAM.md`, section 7. An engine of a served session with a seat (OA-REG-144) says the term of its seat's record and that it
  serves as its path opens, before anything is sent there, and again with the next frame once the term has changed; for every frame it sends, one
  held for the copy at its release, it looks and then asks its seat. An engine with no seat keeps term 0.
  `oa-display-screen` draws `SERVED BY ORDER hh:mm:ssZ: CHECK ENTRIES MADE BEFORE IT` (message 906) once it hears a term of an order past the rule
  (`STREAM.md` section 7), until Escape on an empty line, and again for a later order.
  - **Limits.** A picture taken may be up to 2 s old when an engine was held after its look. The web bridge and its page hear one engine,
    and speak version 2: they refuse no frame by term or counter. `oa-display-screen` takes the second path with `--also` and draws 905 above its
    words on the entries.
    A newest frame given at connecting carries no counter, so what it took from the engine's write to the display's read is not judged.
    A display that cannot send its beats for 2 s, held by its own drawing, takes no frame until a later one. With one path an entry is now
    sent only after a frame was taken.
    An engine does not step down for a display that has heard a higher term, since whoever can open a display's socket could then stop it: it says
    so in one line, once a term.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-003.
  - **Tests.** `crates/oa-display-stream/tests/two_engines.rs`
    (`an_engine_held_after_its_look_is_not_shown_and_one_of_an_older_term_is_told`,
    `a_switch_goes_over_at_the_new_engines_first_frame_and_entries_go_with_it`,
    `of_two_that_serve_in_one_term_one_is_shown_no_entry_leaves_and_it_is_stated`, `an_engine_that_hangs_holds_up_nothing_of_the_other`,
    `the_highest_term_is_kept_when_both_go_and_the_older_comes_back_first`,
    `a_display_on_one_thread_says_that_its_engine_changed_and_enters_at_the_new_one`,
    `a_display_of_version_1_or_2_is_sent_the_bytes_it_was`,
    `an_entry_with_no_result_from_an_engine_that_is_lost_is_told_to_the_display`), `tools/oa-display-demo/tests/demo.rs`
    (`pictures_that_are_all_refused_as_too_old_leave_the_notice_standing`), `crates/oa-display-stream/src/choose_tests.rs`
    (`a_counter_is_good_for_two_seconds_and_one_never_sent_for_none`,
    `two_that_serve_in_one_term_are_stated_until_one_steps_back`,
    `a_display_just_started_waits_a_second_or_for_both_to_say_their_standing`,
    `an_order_is_stated_with_its_time_and_a_switch_states_nothing`,
    `in_20_000_orders_of_what_comes_no_old_frame_is_taken_and_no_entry_goes_to_two`), `tools/oa-display-screen/src/desk_tests.rs`
    (`two_engines_that_serve_in_one_term_are_drawn_on_the_screen_before_any_picture`,
    `an_order_past_the_rule_is_on_the_screen_until_it_is_taken_away`), `tools/oa-display-screen/src/main.rs`
    (`the_second_engines_path_is_read_and_without_it_there_is_one`), `tools/oa-regional-measure/src/offer.rs`
    (`a_display_that_has_heard_a_higher_term_is_said_once_a_term`), `tools/oa-regional-measure/tests/serving_seat/pair.rs`
    (`seat_supervisors_bring_the_lost_engine_back_as_a_standby`, `seat_supervisors_six_switches_in_a_row_lose_no_entry`,
    `seat_supervisors_the_word_that_a_run_ended_frees_the_witness_at_once`).

- **OA-DIF-059** A display that connects is given the engine's newest frame at once, with the time since the engine made it by the engine's own
  monotonic clock (`Kind::Newest`, stream version 2). It is one frame, the newest, and takes one place in that display's queue with no further copy, however
  often a display connects. An engine that does not serve gives none (OA-DIF-065). The age of the picture runs from when the frame was made. A display that has shown that frame, or one made after it, takes
  it for no new picture: it draws nothing, starts no sound, sends no report, and its silence runs on (`silence_is_new`, `silence_take_late`). A frame an engine has made
  before its path was open is given to the displays that connect then. A display of stream version 1 is not sent it, and one that does not say that it counts
  the age (`DisplayUnderTest::present_late`) passes it over; both have the next frame.
  - **Limits.** What the frame took from the engine's write to the display's read is not in its age. After a frame over the size limit the one given is the last that was under it, with its age.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-003.
  - **Tests.** `crates/oa-display-stream/tests/stream.rs` (`a_display_that_connects_is_given_the_newest_frame_once_with_its_age_and_then_the_next`,
    `a_display_of_stream_version_1_is_given_no_newest_frame_and_waits_for_the_next`), `tools/oa-display-kit-reference/tests/silence.rs`
    (`the_newest_frame_is_drawn_once_and_ages_from_when_it_was_made`), `docs/interface/vectors/silence.txt` (the `late` lines, run by the interface crate and by the page).

- **OA-DSP-193** The reference display draws the status of kind 26 as the first line of the safety banner, the line of
  the status of kind 24, so TRAINING is on the scope itself and not on the border or a window. The word is the frame's
  (message 763).
  - **Source.** Ours. The status banner is the one OA-DIF-050 describes.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `crates/oa-reference-display/tests/report.rs` (`a_training_status_is_a_banner_line_and_is_presented_with_the_banner_full_behind_it`).

- **OA-DSP-194** The reference display reports the status of kind 26 as presented when it drew it, and the engine's
  report taken for the frame leaves no required item unshown.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `tools/oa-display-kit-reference/tests/training.rs` (`the_display_draws_and_reports_the_training_status_in_every_frame`).

- **OA-DSP-195** Every frame of a training session reaches the display with the status in it, from the first frame to the
  last, and a frame of a live session has none; the status does not move any other status, alert or track.
  - **Source.** Ours.
  - **Tests.** `tools/oa-display-kit-reference/tests/training.rs` (`a_live_frame_has_no_such_status_and_the_display_reports_none`),
    `tools/oa-regional-session/tests/operator_training.rs`.

- **OA-DSP-196** The text of the status is a row of the message table (763) and no other row has it.
  - **Source.** Ours.
  - **Tests.** `tools/oa-regional-session/src/presentation_tests.rs` (`the_training_text_is_a_numbered_message_and_no_other_text_is`).

## Neighbour links (row w4-17)

- **OA-DSP-197** Each neighbouring facility whose link is lost is one required status of the presentation frame, kind 29,
  with the text `LINK <name> LOST - ALERT DATA MAY BE AFFECTED - REPORT TO TECHNICIAN` (message 765), where the name is the
  neighbour's facility; the subject counts the lost links from 0. It is not sent for a link that is up, and it is no line of
  the banner.
  - **Source.** JO 7110.65BB 13-1-15, "Interfacility connectivity": "In the event of a loss of connectivity to an adjacent
    ERAM facility, continue use of EDST with appropriate recognition that alert data may be affected." The words, and the
    next step for the technician, are ours.
  - **Residual risk.** A controller reads that alert data may be affected and not which; the paragraph does not say either.
    On the reference display the words about alert data are in the frame and not on the screen, which names the lost link.
  - **Hazard.** `HZ-DISPLAY-004`.
  - **Tests.** `tools/oa-regional-session/tests/interfacility_drill.rs`
    (`a_link_cut_in_the_middle_of_a_handoff_is_followed_to_the_status_the_ownership_line_and_the_end`).

- **OA-DSP-198** The reference display says the lost links as the last part of the track-loss row: `LINK LOST <name>` for
  one, and `LINKS LOST <n>: <names>` for more, with as many names as the row has room for and always the number. No other
  part of the row is cut or dropped for it, but for the separation settings (OA-CA-091), which are not required: they are left
  out where the links have no room beside them and have it without them.
  - **Source.** Ours.
  - **Residual risk.** A row its other parts have filled to within 15 characters of its 119 has no room even for the number;
    the status is then reported not presented, and the engine says that a required item was not shown.
  - **Hazard.** `HZ-DISPLAY-004`.
  - **Tests.** `crates/oa-reference-display/src/controls.rs`
    (`the_lost_links_end_the_row_in_the_room_left_and_cut_nothing`,
    `the_separation_settings_give_way_to_a_lost_link_that_has_no_room_beside_them`).

- **OA-DSP-199** The banner is as it is with no link: a lost link takes no line of it and no place among the feed lines, so
  it never takes the place of a lost radar or a registration notice. A session with no link lost has the frames it had.
  - **Source.** `docs/design/DEGRADED_STATES.md` state 5.
  - **Residual risk.** A lost link is one row lower in prominence than a lost feed.
  - **Hazard.** `HZ-DISPLAY-004`.
  - **Tests.** `tools/oa-regional-session/tests/interfacility_drill.rs`
    (`a_link_cut_in_the_middle_of_a_handoff_is_followed_to_the_status_the_ownership_line_and_the_end`,
    `a_session_with_no_link_lost_has_no_link_status`).

- **OA-DIF-066** With a sector config a frame tells a display the positions and the sectors, each with the number an entry names it by and
  its name, and each sector with the position that holds it (overlays of kinds 16 and 17, `docs/interface/PRESENTATION_FRAME.md`). A sector
  moved has its new holder in the next frame the engine makes. Without a config there are none. A display that does not know the kinds reads
  the frame as before.
  - **Limits.** The reference display does not draw the list. A profile that draws no scope has no overlays, so no list. A frame made
    from the backup's adapter has none.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-003.
  - **Tests.** `tools/oa-regional-session/tests/real_positions.rs` (`a_display_is_told_the_positions_and_who_holds_each_sector`),
    `crates/oa-display-interface/tests/codec.rs` (`an_overlay_of_an_unknown_kind_is_kept_as_sent`), `docs/interface/vectors/kit/sector_list.scenario`.
