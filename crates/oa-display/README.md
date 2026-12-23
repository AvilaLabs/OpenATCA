# oa-display

The pure foundation of the controller display (SCOPE design principle 9: the display shows the
data plainly).

Data goes through three plain stages. The model and state become a flat list of drawing commands,
rebuilt from scratch every frame (`scene::build_scene` into a `list::DisplayList`). The list is drawn
into a pixel buffer (`raster::render`). The buffer is presented. Presentation (KMS/DRM page
flipping) is not in this crate: it is in `oa-display-present`, one of the few crates allowed `unsafe`
(RULESET A0). This crate forbids it. Nothing here can
reach the screen, so everything here is testable bit for bit, and every frame carries a SHA-256.

Core versus shell (RULESET B1):

The modules live in `src/core/` and `src/shell/`; existing public modules are re-exported at the
crate root, so `oa_display::traffic` is `oa_display::core::traffic`. The MSAW presenter is
available at `oa_display::core::alert_markers`. Every public function of a module has its module's
class.

| module    | class | role                                                               |
|-----------|-------|--------------------------------------------------------------------|
| `alert_markers` | core | current MSAW alert markers and count header                       |
| `list`    | core  | the fixed-capacity struct-of-arrays display list and its pushes     |
| `palette` | core  | the fixed colour palette and its colour indices                    |
| `project` | core  | WGS-84 to screen: oblique stereographic projection and its inverse  |
| `font`    | core  | the built-in stroke font, const data                               |
| `raster`  | core  | integer software rasterizer into an XRGB8888 buffer, frame hash    |
| `scene`   | core  | airspace model to display list (boundaries, airways, fixes, rings)  |
| `traffic` | core  | live targets to display list: symbols, leader, trail, data block    |
| `coast_list` | core | the coast list: tracks that lost surveillance, by callsign and age |
| `weather` | core | the weather layer: one filled rectangle a cell on layer 0, the legend of the levels and the age row or the stale notice (OA-DSP-187 to OA-DSP-191) |
| `safety`  | core  | net-state banner, inhibition areas, feed states, picture frozen     |
| `text`    | core  | fixed-size stack text buffer: the data block text, no allocation    |
| `interaction` | core | operator target selection, bounded typed-intent queue and status text |
| `ppm`     | shell | binary PPM (P6) writer                                             |
| `cli`     | shell | the `oa-scope` command line, file reads and writes                 |

`safety::build_safety` derives warning lines from the supplied net table, feed states and
newest-track timestamp. It marks the picture frozen once that timestamp reaches the configured
age, and `oa-safety` reports stale net states as unavailable.

`alert_markers::append_alert_markers` presents a bounded set of current MSAW states from their
current observed positions. It requires at least 128 reserved top rows; the count header is
below the standard legend. Alerts whose complete 16 pixel ring would cross a viewport edge
are included in the off-map count. It counts off-map and unlocated alerts in the header, draws visible
caution, warning and protection-lost states with distinct circle patterns and letters, and refuses
malformed records or insufficient reserved list capacity before writing primitives. This presents
supplied alert state; it does not compute MSAW alerts or provide full alert decluttering.

## `oa-scope`

```text
oa-scope render --snapshot <file> --centre <lat,lon> --range-nm <n> --size <WxH> --out <file.ppm>
                [--hide <layer,...>] [--fix-max-nm <n>] [--terminal-max-nm <n>]
                [--runway-max-nm <n>] [--airport-max-nm <n>] [--navaid-max-nm <n>]
                [--label-max-nm <n>] [--major-label-max-nm <n>] [--hash] [--diagnostics]
```

Draws a snapshot built by `oa-adapt` as a static scope picture. `--range-nm` is the range as a
scope sets it: nautical miles from the centre to the nearest edge of the map area. It prints what
was drawn, what could not be placed, and the time of each stage. The frame's SHA-256 is printed
only with `--hash`: hashing costs more than drawing, so it is for tests and checks, not for every
frame.

**Detail follows the display range (the zoom), never a symbol's distance from the centre.** Every
threshold below is compared with `--range-nm`, so at one zoom the same kinds of symbol show over
the whole screen. Defaults, which declutter the picture (all configurable):

| layer name (`--hide`)  | shown by default                                                   |
|------------------------|--------------------------------------------------------------------|
| `own-boundary`         | the facility's HIGH and LOW boundaries, 2 px wide                  |
| `neighbour-boundaries` | other facilities' boundaries, 1 px wide, dimmer                    |
| `high-airways`         | J and Q airways                                                    |
| `low-airways`          | V and T airways                                                    |
| `vors`                 | VOR, VORTAC, VOR-DME always; NDB, DME, TACAN at range <= 40 NM (`--navaid-max-nm`) |
| `airports`             | airports with a coded instrument procedure always; others at range <= 40 NM (`--airport-max-nm`); runway thresholds and localizers at range <= 15 NM (`--runway-max-nm`) |
| `fixes`                | fixes at range <= 40 NM (`--fix-max-nm`); terminal waypoints at range <= 20 NM (`--terminal-max-nm`) |
| `labels`               | labels of fixes, minor navaids, other airports and terminal waypoints at range <= 40 NM (`--label-max-nm`); labels of VORs and instrument airports at range <= 100 NM (`--major-label-max-nm`) |
| `rings`                | range rings, labelled on the 45 degree north-east diagonal         |

With `--diagnostics` a legend line `HIDDEN NM: ...` names every layer switched off and every
threshold that is hiding something at the current range. It, the dropped-label count and the
not-placed alert are developer readouts: a controller screen does not show them, and they are off
by default.

Labels are placed deterministically. Candidates are sorted by priority (VOR-class navaids, then
airports with instrument procedures, other airports, fixes and minor navaids, terminal waypoints),
then ident, then position, then table row. Each takes the first of four fixed offsets (north-east,
south-east, north-west, south-west of its symbol) whose box overlaps no placed label, no ring
label, the legend strip nor the screen edge. A label with no free offset is dropped and counted:
the diagnostics legend shows `LABELS DROPPED: N` in the normal colour. The placed boxes are kept in a coarse
grid of 64 px cells with a bounded list each, allocated once; a full cell drops the label and
counts it, it never overflows. The same input gives the same labels on every machine.

The legend is a fixed 104 px strip at the top of the screen that the projection leaves out of the
map area. The alternative, a legend without a background drawn over the map, can still cover
data and gives text no contrast; the strip guarantees the legend never hides map data and the
range circle always fits, and costs about a tenth of a 1080 px screen. Legs that end at border
crossings (published points outside the data, expected) are counted in the normal text colour
("N LEGS END AT BORDER CROSSINGS"). The alert colour is used only for conditions that need
attention, never expected data: here, points, legs or edges that could not be placed.

## Traffic

`traffic` draws live targets over the map. The display knows a target only as plain data
(`traffic::Target`: position, ground track and speed, altitude, address, callsign, coasting and
uncertain flags, seconds since reacquisition, 95% radius in metres, up to 16 history positions);
the tracker is not a dependency. `build_traffic` appends to the list `build_scene` built, so a
frame is state, then list, then pixels, as for the map. Targets are drawn in set order.

| state                  | drawing                                                                   |
|------------------------|---------------------------------------------------------------------------|
| tracking               | 8 px square outline and a centre dot                                       |
| coasting               | the square with an X through it, no centre dot; tag `CST`                  |
| uncertain              | 12 px diamond and a centre dot, the 95% radius as a circle of true scale; tag `UNC` |
| coasting and uncertain | the diamond with an X through it, the circle; tags `CST UNC`               |
| reacquired (N s)       | a 9 px circle in the alert colour added to any of the above; tag `REACQ`   |
| callsign conflict      | two callsigns heard for the address at one instant: its hex address is shown, tag `CS?` |
| uncertain, radius unknown | the diamond without the circle; tag `R95?`                              |

All of it is in the target colour (index 12). Each target also has history dots in the dim text colour
(default the last 5 positions) and a data block on a leader. The leader has a direction (N, NE, E, SE, S,
SW, W, NW, or centred above the symbol) and a length of 0 to 3 (6, 14, 22 and 30 px from the symbol's
centre to the block; the line starts at the symbol's edge). The default is east, length 1, which puts the
block 14 px right of the symbol and 30 px up, where it always was. The direction and length are set on
the style for every block and per block (`BlockMarks::leaders`); `declutter_leaders` picks a direction
for each block so that blocks do not cover one another or another symbol, keeping the previous frame's
direction while it is clear. The velocity vector, a line along the ground track as long as the target
flies in `TrafficStyle::vector_min` minutes (0, 1, 2, 4 or 8), is a separate control and off by default.
The block holds: callsign (hex address
without one), altitude in hundreds of feet rounded down with its vertical trend, then the tags on a row of their own
(`CST UNC CS? RADAR? MOV? ID? 2AC? FP? LQ GND GND? R95? REACQ`; `2AC?` marks a radar-only track on which two radars report different codes, so it may be two aircraft; `FP?` marks a flight plan that claims the target
but is held back; the row is absent with no tags, and a placer that must shorten a block keeps the callsign,
the altitude and the tags), then line 3: a three-character computer ID (a fixed function of the aircraft
address, so it holds for the life of the track) and the ground speed in whole knots, three digits
(`K7M 486`; `---` when absent), then the Mode A line. A target in a conflict alert carries a red `CA` (`LA` for a terrain warning) a row above its block,
flashing until acknowledged and solid after (`build_traffic_marked`); a static frame draws it solid.
When flight data gives an assigned altitude (`BlockMarks::assigned`), the altitude line takes the ERAM
forms: `350C` at the assigned level, `350↑280` and `350↓380` (assigned, direction, reported), `230+253`
and `230-253` once through the level, `100T253` for an interim altitude and `X` without Mode C
(`altitude_line_text`). Without one, the line is the reported altitude and the trend.
Ownership (`BlockMarks::ownership`): a track the position owns is drawn in white (the text colour) with the
full block; another position's track is green with a limited block (callsign, altitude and the state
tags); a track with no entry (a replay with no sector assignment) is green with the full block and
counted in `TrafficStats::ownership_unknown_tracks`. Ownership is never colour alone: the limited block
carries less.
Every doubt tag is shown at every block detail.
A frame allocates nothing: the data block text is written into a stack buffer, and the list's tables
are sized once (checked by `validation/oa-alloc-check`).

A `TargetSet` has a fixed capacity and private columns: the only way in is `targets_push`. A push past
the capacity is refused, counted and returns `TrafficError::Full`; a target that is not valid (a
position off the globe, a trail over 16, unknown flag bits) returns `TrafficError::Malformed`. The frame
then shows `TARGETS NOT DRAWN: N` and `TARGETS MALFORMED: N` at the bottom left in the alert colour.
Every part of a target that cannot be drawn (a leader, the 95% circle, a history dot, a text) is
counted by reason in `TrafficStats`, and `traffic_loss` sums what is lost. Targets off the map area are
counted in `TrafficStats::off_screen`. Traffic is on layers 7 to 10, above the map and below the
legend strip. [`oa-scope-replay`](../oa-scope-replay/README.md) runs the tracker over a recording
and draws it with this crate.

## Symbol forms by source

The symbol's outline says the state (square; diamond when uncertain; crossed when coasting). A track
with a single surveillance source (`BlockMarks::sources`) has a 3 px tick from the outline, above the
symbol for ADS-B only and below it for beacon only, in the track's own colour, so the source reads
without colour. A track with several or unknown sources keeps the plain symbol. The replay's rows do
not carry the source, so it supplies none.

## Status area

`status_area::build_status_area` draws six rows in the top right corner, right-aligned, 8 px from the
right edge and 8 px under the legend strip: `HHMM SS` (UTC), `RNG n NM`, `ALTIM nn.nn`, `FILTER lll-hhh`
(hundreds of feet; `NONE` when open), `SURV NORMAL|DEGRADED|FAILED|--` and `UNOWNED n`. The rows never
move or change in number; a value that is not known is dashes, never left out or read as normal.
Only `SURV FAILED` is in the alert colour. The replay knows no altimeter or filter, shows the surveillance
state of its safety layer (unknown without one) and counts every drawn track as unowned.

## Coast list

`coast_list::build_coast_list` draws the tracks that have lost surveillance in a list at a fixed place
(8 px from the left edge, 8 px under the legend strip): the heading `COAST n` always, then at most
8 rows of callsign (the address in hex when there is none or two are in conflict) and `m:ss` since the
last update, youngest first, and `+n MORE` for the rest. A track stays listed 5 minutes (a GUESS for
ERAM; the STARS figure); an unknown age is listed as `--:--`. The data block keeps its `CST` tag.

## Controller interaction

`interaction` is the pure controller-facing foundation. The regional runner supplies a bounded
current view (at most 4,096 rows per operation), a nonzero view sequence, and a full flight key:
the 16 GUFI network bytes, aircraft address, four centre bytes and 12 plan-ID bytes. A target can
be selected as a raw track for display, or bound only when exactly one current row claims the
address and its full identity matches. Raw-track selections cannot queue control. Duplicate
addresses, ambiguous identity claims, stale generations, backwards view/input sequences, malformed
reserved bytes, missing tracks and queue overflow return named refusals and remain visible in the
status overlay.

The fixed queue holds 32 typed requests: assigned/interim altitude set or clear, and handoff
offer/accept/take/cancel using stable unit IDs. Each row captures the full identity, target
generation, source view sequence, operator input sequence and issue-time timestamp. Input sequence
numbers advance only when a request is queued; a refusal does not consume its number, allowing a
caller to retry after refreshing a stale view or freeing queue capacity. Accepted issue timestamps
must be nondecreasing. The timestamp is supplied by the regional runner and is audit evidence, not
authority for applying a command. A later address reuse cannot change that captured key. The bridge
reads the head, explicitly preflights it against a current view, and must complete that exact input
sequence with an accepted, refused or stale outcome; a mismatched completion leaves the head in
place. The display crate does not mutate flight state and has no `oa-flight` dependency. The
approved regional bridge remains responsible for applying the intent through `oa-flight` and
checking authoritative state.

`present_interaction` takes the active `Projection`, places its text below that projection's
reserved top inset, and checks that the complete text fits the viewport and remaining display-list
text capacity before appending either line. It tries top-right, bottom-right, bottom-left, then
top-left positions, keeping 42 pixels clear above bottom notices and avoiding higher-priority filled
rectangles with a bounded scan. A narrow or short viewport, covered positions, or inconsistent
display-list storage return an explicit error without changing the list. The interaction overlay
uses layer 13, above the legend and traffic, below the safety banner.

## Display list

Primitives: line segment, polyline (a span of a shared vertex array), filled rectangle, circle
outline, and text (a span of a string table, a position, a size, an alignment). Every primitive
carries a palette index and a layer (0 to 15). Coordinates are `i32` in 1/16 pixel.

Capacity is fixed at creation. A push that does not fit returns `DisplayError::Full` naming the
table and marks the list *faulted*; the rasterizer refuses a faulted list, so a partial frame is
never drawn by mistake. Clearing for the next frame keeps all capacity: after start-up, a frame
allocates nothing in the list.

## Projection

Oblique stereographic projection of the WGS-84 ellipsoid (the EPSG 9809 method) about a chosen
centre. It is conformal, true at the centre, and its error against the geodesics of oa-geo is
measured in a test; see the module documentation of `project`. Positions are 1e-7 degree `i32` in
and 1/16 pixel `i32` out. Range rings are circles of true radius about the centre.

## Rendering rules

* A point is drawn in the pixel that contains it; a filled rectangle fills the pixels whose
  centres lie inside it. Pixel (0, 0) is the top left.
* The rasterizer is integer only, allocates nothing, and writes into a caller-owned XRGB8888
  buffer (blue, green, red, unused, as a KMS dumb buffer holds it) of `stride * height` bytes.
  Every pixel write is bounds-checked, and every primitive is clipped analytically first, however
  far outside the buffer its coordinates lie.
* Lines are one or two pixels wide. A one pixel line is an exact integer midpoint (Bresenham) line;
  a two pixel line is that line plus a copy one pixel along its minor axis. Both are drawn with no blending: every
  pixel on screen is a palette colour, never a blend that could read as a different colour, and
  the picture is a pure function of the display list. A line is the same whichever end is first.
* Layers draw in ascending order; within a layer: rectangles, circles, polylines, lines, text.
* The frame hash is the SHA-256 of the visible pixels (each row's `width * 4` bytes in order), so
  it does not depend on the stride.

## Stroke font

Every character is a few line strokes on a 5 by 8 grid, scaled by the text size (the size is the
cap height in pixels). A to Z, 0 to 9, space and `. , / - + : ( ) * # < > ↑ ↓`; lowercase draws as
capitals; any other character draws as a crossed box, so it is seen and never dropped. Confusable
characters look clearly different: zero is slashed, one has a flag and no foot while I has
serifs, and S and 5, B and 8, Z and 2 differ in their corners and curves. A test measures it: each of
these pairs differs in at least 4 of the grid's 40 cells.

## Colour palette

A dark background, so a controller's eyes stay dark-adapted, and line colours from the
Okabe-Ito set, chosen to stay distinguishable under every common form of colour-vision
deficiency. Tests check that every foreground colour reaches at least 4.5:1 contrast against the
background (WCAG AA), and that no two data colours come within 55 (of 255, in RGB) of each other, and, as seen with
protanopia, deuteranopia or tritanopia (Machado et al. 2009 simulation), that no two data items
drawn in the same form (line style and width, or symbol) do, nor the alert colour against any data
colour. Information is never carried by colour alone: LOW boundaries are dashed (8 pixels on, 6
off) and HIGH boundaries solid, and ARTCC HIGH and LOW are named in the legend in their own colours,
and symbol shape separates fixes (triangle), navaids (small ring and dot) and airports (ring and
dot).

| index | name       | colour    | use                              |
|-------|------------|-----------|----------------------------------|
| 0     | background | `#0B0F14` | clear colour                     |
| 1     | text       | `#E8EDF2` | legend, labels                   |
| 2     | ARTCC HIGH | `#56B4E9` | sky blue boundary                |
| 3     | ARTCC LOW  | `#CC79A7` | reddish purple, dashed boundary  |
| 4     | airway     | `#8A97A6` | thin grey-blue lines             |
| 5     | fix        | `#07CDED` | aqua fix and navaid symbols      |
| 6     | airport    | `#F2F5F8` | white airport symbols and idents |
| 7     | range ring | `#2F3B48` | dim rings (decoration, not data) |
| 8     | dim text   | `#7E8B99` | ring labels                      |
| 9     | alert      | `#FF5A4F` | attention conditions only        |
| 10    | neighbour HIGH | `#2F6F96` | dim neighbour boundary      |
| 11    | neighbour LOW  | `#895170` | dim neighbour boundary      |
| 12    | target     | `#7FE0B0` | live targets: symbol, leader, data block |
| 15    | active special use airspace | `#665DC6` | outline of an area a controller set active (OA-DSP-136); the colour is ours, the standard reserves none |
| 16 to 21 | weather levels 1 to 6 | `#16202A` to `#255753` | one dim blue-grey to teal ramp, each step lighter, under every data colour; filled rectangles on layer 0 (OA-DSP-187, OA-DSP-188); the colours are ours |
| 22         | weather, no coverage | `#4A4466` | outline only, a cell the weather product has no value for (OA-DSP-187) |

The legend carries a colour key on its third row (FAA-HF-STD-010A 5.3), each entry in its own colour:
`WHITE OWNED TRACK`, `GREEN OTHER TRACK`, `RED ALERT ONLY` and `DASHED LOW BOUNDARY`. The red entry
is written in the text colour, because the alert colour is drawn only when something needs
attention. The developer rows (`HIDDEN`, `LABELS DROPPED`, `NOT PLACED`) follow it, behind the
diagnostics switch.

FAA-HF-STD-010A 5.2: orange/amber and yellow are reserved for alerts and cautions, so no map colour
is orange, yellow or red; a test keeps every map colour at least 0.04 (CIE 1976 u'v') from the FAA
red, orange and yellow and from the alert colour. Aqua is the standard's own Aqua (Table 5.13.1-I).

## Tests

`cargo test -p oa-display`. The real-data test reads a ZAU snapshot from `OPENATCA_SNAPSHOT`
(build one with `oa-adapt build --nasr <zip> --cifp <zip> --artcc ZAU --out <file>`), skips when
it is unset, and reports the time per frame at 1920 by 1080 at 250 NM and 60 NM. Setting `OA_DISPLAY_DUMP=<dir>` makes
the golden-hash tests write their pictures there as PPM files, for looking at a changed hash.
