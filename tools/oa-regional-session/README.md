# `oa-regional-session`

This offline runner composes the actual flight table, tracker, independent route converter,
shared trajectory baseline, observed-traffic conflict alert, safety status and raster scope.
Every completed frame has one receipt cutoff. Forecast intent never feeds or suppresses the
observed-traffic conflict detector. Inputs are explicitly normalized; raw FAA adapters and a
windowed controller workstation are separate integration work.

```text
oa-regional-session run --input examples/synthetic-session.tsv --synthetic-model --entry-audit NEW_FILE --out NEW_DIR
oa-regional-session run --input FILE --snapshot ADAPTATION --out NEW_DIR
oa-regional-session run --input FILE --snapshot ADAPTATION --profile recorded-peak-rendered --out NEW_DIR
oa-regional-session run --input examples/synthetic-msaw.tsv --synthetic-model --synthetic-msaw --out NEW_DIR
oa-regional-session run --input FILE --snapshot ADAPTATION --msaw-inputs MSAW_MANIFEST --out NEW_DIR
oa-regional-session stage --input FILE --out NEW_DIR
regional-recording-import --sfdps FILE --adsb FILE --centre ZAU1 --out NEW_DIR
regional-bundle export RUN_DIR NEW_DIR
regional-bundle verify BUNDLE [--manifest-sha256 HEX] [--allow-build]
regional-bundle replay BUNDLE [--manifest-sha256 HEX] [--allow-build]
regional-bundle import BUNDLE --signer PROGRAM --trust KEYFILE [--manifest-sha256 HEX] [--allow-build]
```

A session whose input holds controller entries (`COMMAND` rows) does not start without `--entry-audit`: each entry is recorded
on that audit chain before it takes effect (OA-AUDIT-017). A file that already holds records is refused.

`regional-bundle` packs a recorded session (adaptation, input log, evidence, settings, build id and a `MANIFEST`) so
that it can be verified and replayed cold on another machine (OA-REG-091 to OA-REG-095, `docs/design/PORTABILITY.md`).
`import` verifies the bundle's signatures by running the signer program `PROGRAM` (`tools/oa-bundle-sign`, built apart because it
links AWS-LC) as `PROGRAM verify BUNDLE KEYFILE` and accepts only when it exits 0 and reports both signatures valid
(ECDSA P-384 and ML-DSA-87). The program is given by path and never searched for on `PATH`; with no `--signer` or no `--trust`
every bundle is refused. An accepted bundle prints `trust_key_sha256`, the SHA-256 of the key file.

`regional-recording-import` reads up to eight explicitly typed OAF files, including bounded gzip
inputs, and writes `normalized.tsv`, `provenance.tsv`, `quarantine.tsv`, `counts.tsv`,
`manifest.tsv`, and `COMPLETE` last. A run that dropped events at a cap, or lost more than half of a feed's
rows to a source time after receipt, writes `INCOMPLETE` instead, says why in `import_status`, and exits 3. The normalized file is directly admissible to `stage`; provenance binds each
event to its source stream hash, OAF frame and exact subsecond receipt while the normalized issue
cutoff is conservatively ceiled to a positive whole second. Inputs are capped at 16 MiB compressed
and 16 MiB expanded total, 100,000 OAF frames, and 4 MiB per frame. Normalized output is capped at
the session's 16 MiB input limit. This development adapter does not cover the much larger known
STDDS captures or establish operational capacity.

The recording adapter keeps normalized events in local bounded staging, then classifies each
emitted ADS-B row and decoded SFDPS row after bounded decoding, row validation, and receipt-group
checks. It returns normalized output only after the quarantine core returns `Accepted`. Refused rows keep a stream/frame/row locator in
`quarantine.tsv`; raw payloads are not copied. Counts partition flight data, surveillance, and
adaptation decisions, and queue-full events are marked `manual_handling_required` for immediate
operator handling. `counts.tsv` reports `REVIEW_REQUIRED` whenever any refusal locator exists and
separately counts queue-full direct-manual events. The metadata queue holds 128 events per class; the importer retains all refusal
locators in a separately capped output (462,144 records / 64 MiB). This is a manual retrieval
artifact, not a durable acknowledgement or operator workflow. Existing ADS-B ground exclusions
remain intentional. Decoder summary losses that expose only aggregate counts, such as FIXM
not-decoded rows without an ordinal, remain visible in `counts.tsv` but cannot be individually
retrieved from `quarantine.tsv`.

The queue's monotonic timestamps are measured from the start of the offline conversion. Its
elapsed limit is observational and does not stop a running parser. Actual work is bounded by the
16 MiB byte envelope, 100,000 SFDPS rows, 262,144 ADS-B rows, per-frame row limits, parser tables,
and the per-SFDPS-row operation cap. No wall-clock preemption guarantee is made. The parser and
FIXM decoder retain only scratch tables and aggregate statistics; they do not mutate accepted
flight/session state. This caller protects normalized-output admission, not later live receiver,
runtime, route-store, or durable operator state.
ADS-B's exact header row count is charged against the adaptation cap before per-row decoding; the
FIXM decoder receives its remaining row budget before it decodes message rows.

The first command exercises two-report tracker confirmation, two aircraft, route forecasts,
controller handoff offer/accept/take, unauthorized and authorized altitude requests, feed loss,
reacquisition, a failed route amendment and an explicit assigned-altitude clear. The fixture
and its two-fix adaptation are public synthetic inputs. The older `synthetic-normalized.tsv`
is an input-staging example; its route text is not the converter's supported grammar.

Run an installed standalone executable. Cargo normally hardlinks its build output into `deps/`;
copy that binary to a new installation path before running it. Executable provenance hashing
uses the same guard that refuses multiply-linked inputs, with no exception for build artifacts.

`stage` validates/group-counts input and labels its output `STAGED_INPUT_ONLY`. `run` executes
product cores and writes fixed-point flight/trajectory evidence and PPM scope frames, settings,
a manifest of input/adaptation/executable/settings/frame hashes, and `COMPLETE` last. A run is
closed only when `COMPLETE` matches the manifest digest and every listed file's hash matches.
Existing output directories are refused. An interrupted run is incomplete; reconstruct state
from the original admitted prefix into a new directory. This is recomputation, not restoration
of an in-memory checkpoint. The separate `oa-scope-replay` publisher supports verified raw-frame
publication resume; that feature is not implicitly a regional runtime checkpoint.

Source qualification is external to this runner: the publication gate records the exact clean
source commit alongside the executable and output hashes. This runner alone does not establish
that an executable was built from a claimed source commit. Frame evidence uses source-versioned
formatting and is reproducible for a fixed executable, not a general wire API.

The development envelope is explicit: 32 retained flight records and 32 simultaneous tracks; 512 admitted frames;
whole-second positive receipt cutoffs, each later than the last; 100,000 input events;
256 measurement/flight events per receipt; 256 retained route revisions and 256 cursors across the session; 16 MiB
normalized input; 768 bytes per row; 256 bytes per filed route/cursor text; 64 MiB adaptation.
GROUND and GROUND_UNKNOWN evidence stays in the same atomic receipt group but does not use the
measurement/flight budget. Every event still counts toward the session input bound, and checked
16-bit frame/source totals refuse overflow before a frame commits. The recorded-hour profile's
8,192-event measurement/flight budget uses the same phase-evidence accounting.
Capacity and work exhaustion refuse explicitly. Offline shell allocation is permitted; this
composition makes no real-time allocation or deadline qualification claim.

The ordinary `run` profile remains the default. `--profile recorded-peak-rendered` explicitly
selects the bounded high-volume recorded replay configuration: 4,096 surveillance tracks, finite
alert/pair/work caps, a 4,096-flight/view table, and rendered output under the existing
presentation caps. The separately bounded performance-envelope interface remains limited to 32
rows and does not claim support for performance evidence on every tracked flight.
The profile is retained in `settings.tsv`, which the run manifest hashes. It is intended for
short, recorded ADS-B replay and portability evidence; it is not an operational capacity or
facility-performance claim. J2 cold replay reads this versioned profile from the bound settings
and invokes the same explicit CLI option. Unknown or altered profile capacity tuples are refused.

Each frame retains completed CA alert episodes and altitude-loss events as well as currently
open alerts. The core logs are drained only after that evidence is copied. Their payload budget
is one cycle: 496 completed episodes (47,616 bytes) and 32 altitude losses (1,024 bytes), rather
than a completed-alert allocation multiplied by the 512-frame session limit. Log-overflow
counters remain in the cycle statistics; end-of-input open episodes remain explicitly open.

The scope is 1200×604, centred on 41°N, 87°W at 180 NM. The centre view is `ZAU1`. An ADS-B row
without a usable barometric altitude is tracked with its altitude unknown, unless its emitter
category is a surface vehicle or an obstacle; those rows are counted as
`adsb_surface_obstacle_no_baro` and kept as ground-unknown evidence.

Every ADS-B row with a valid position is tracked at its own reported accuracy, whatever its
quality, source type or stale flag. A row that fails the 14 CFR 91.227 bar is flagged low quality,
and each frame counts low-quality and tentative tracks. In the live profile a track confirms on two
reports within 20 s. Ground state lapses to unknown 15 s after the last ground report. A ground
report tied with a position at one source time, or reporting more than 250 kt, is ground-unknown.
Conflict alert and MSAW exclude only aircraft known to be on the ground. An ADS-B row stamped more
than 2 s after its receipt is refused and counted. An anonymous address is tracked but never
attached to a flight. A session
from an issued adaptation package runs conflict alert on the package's verified preset volumes and
refuses to start without one. Snapshot and synthetic sessions use development settings (1,300 m
horizontal, 300 ft vertical, 120 s look-ahead), which are not FAA separation minima, and conflict
alert reads DEVELOPMENT SETTINGS. Other safety nets display unavailable state until they
have actual evaluated inputs. Transport receipt and accepted observation freshness are separate
evidence; a live transport cannot make an old or rejected measurement current.

MSAW is evaluated only when explicitly configured. `--synthetic-msaw` uses a public flat
500-ft terrain model, 500-ft clearance and synthetic weather in the 40–42°N, 88–86°W test box;
it requires `--synthetic-model`. The synthetic descending-aircraft example exercises caution
and warning with the actual core. It does not qualify operational terrain coverage or tuning.
`--msaw-inputs` reads a bounded UTF-8 manifest beside its referenced files:

```text
OA-MSAW-INPUTS<TAB>1
CONFIG<TAB>path/to/config.json
TERRAIN<TAB>path/to/terrain-directory
DOF<TAB>path/to/obstacles.zip
METAR<TAB>actual_file_receipt_unix_ms<TAB>path/to/metar.json
METAR-DIR<TAB>path/to/watched-folder
CHART<TAB>sha256<TAB>path/to/ZAU_TAV.xml
```

`METAR-DIR` is optional and unique: reports (IWXXM `.xml`, or `.json` as above) put in that folder
while the session runs are taken at their cutoff (OA-MSAW-094 to OA-MSAW-097).

CONFIG is required; TERRAIN and CHART are optional and unique; at most 32 DOF and 32 METAR
files are accepted. CHART is an FAA AIXM minimum IFR altitude chart; the session refuses one whose
SHA-256 differs or whose rings are open or cross. A track below the chart is listed and counted,
not alerted. Each weather file must have actually arrived by the first session cutoff; report
observation times also pass causal admission. Missing terrain, obstacles, weather and chart
coverage remain explicit. Automatic CIFP corridor loading and controller-authorized MSAW
inhibition/service requests are not yet bridged and configured requests are refused.
`msaw-data.txt` records supplied settings, source hashes, receipt stamps and loader limits,
bound by the closed run manifest; frame evidence records the exact terrain tiles used.

The current MSAW alert markers use the matching current tracker position and retain latched
episode severity. A lost-altitude alert or failed provider is labelled protection lost; no
current position means an unlocated count, never a marker at the alert's historical origin.
Warning, caution, lost, off-map and unlocated counts remain in a reserved panel beneath the
standard legend. The status strip reserves the top 244 rows (the 104-row legend, then alert counts and console
text); the regional map begins at row 244. Alerts whose full marker would cross the map edge count as off-map. A terrain
reader failure isolates MSAW and leaves tracking, observed conflict alerting and scope running;
resuming MSAW requires fresh prefix reconstruction. This display has no aural alert or alert
acknowledgement workflow yet.

## Protocol and identity

The UTF-8 file starts with `OA-RS<TAB>1`. All fields are tab separated:

```text
v1  receipt_ns  source_ns  sequence  source  GUFI_HEX  ADDRESS_HEX  CENTRE  KIND  payload...
```

GUFI is the full 128-bit value; zero explicitly means unknown for raw positions and feed status.
Unbound non-address flight updates may carry address zero until a positive address binding arrives.
Positions, bindings, commands and routes require a positive aircraft address. Address includes the non-ICAO bit where present; centre is four
ASCII bytes. Source cannot follow receipt. Paths and both timestamps pass `oa-sealed`; sealed
time envelopes are refused before identity/body parsing. Receipts increase between groups.
Within one receipt the categories are surveillance, flight, route, weather, adaptation; sequence
numbers increase per category. Older source stamps remain visible and cannot silently replace
newer source state. Flight/trajectory timestamps require exact whole milliseconds.

The serializer may append `RAWRECEIPT<TAB>ns` to retain a decoded SFDPS flight row's exact
frame receipt when `receipt_ns` is rounded up to the runtime issue cutoff. Older rows without this
extension use `receipt_ns` as the raw receipt. The parser requires the raw receipt to be
nonnegative, no later than the issue receipt, and no earlier than the event source time. This
preserves the OA-REG-013 flight-lease clock; `raw_receipt_extension_round_trips_and_refuses_out_of_envelope_values`
and `flight_lease_uses_raw_receipt_at_the_120_second_freshness_boundary` cover the encoding and
runtime consumer.

`POS` carries lat/lon in 1e-7 degrees, optional altitude feet (`-` absent), east/north velocity
mm/s, and optional vertical rate ft/min, then three optional groups in this order:
`CALLSIGN <text>`, `ACCURACY <position sigma mm> <velocity sigma mm/s or -> <lag ms> <LOW|OK>` and
`SQUAWK <four octal digits>`.
The position sigma must be 1 m to 50 km. A row without `ACCURACY` takes the unknown accuracy
(926 m at 95 %) and is low quality. `FLIGHT` carries authoritative upstream plan, address,
identity, clearance and ownership updates, and `DOUBT <mask>` for fields the source could not give. Its bootstrap `OWNER` operation is trusted normalized
source state, not controller authority. `FEED` carries `UP`/`DOWN` and a reason code;
the importer writes `DOWN 2` at a feed's last data before a gap over 60 s and `UP 2` where it resumes.

OA-RS v1 exposes one logical surveillance category and carries no sensor or source-instance ID.
For regional mode selection, `FEED` on `SURVEILLANCE` and surveillance measurements describe one
caller-provided aggregate TRACK stream. `DOWN` therefore withholds the aggregate surveillance,
CA, and configured MSAW products while retaining flight plans, handoff state, and alert history
with explicit per-product unavailable status. A caller must not mix independent sensor streams
and infer individual-sensor health from this format. Per-sensor fallback and Fusion are unsupported;
Fusion selection is refused. Feed states for FLIGHT, ROUTE, WEATHER, and ADAPTATION remain
category-specific and do not declare the TRACK aggregate healthy or unhealthy. No legacy FSL/EFSL
flag mapping is claimed by these OpenATCA functional modes.

The functional basis is [FAA JO 7110.65BB §13-1-16](https://www.faa.gov/documentLibrary/media/Order/7110.65BB_Bsc_w_Chg_1_dtd_8-7-25.pdf)
for using electronic flight data to support situational awareness during surveillance or flight-data
outages, and [FAA JO 7210.3EE §3-6-7](https://www.faa.gov/documentLibrary/media/Order/7210.3EE_Bsc_w_Chg_1_and_2_dtd_1-22-26_Final.pdf)
for Fusion degradation and facility contingency procedures. These references do not define this
runner's mode contract or an OA-RS sensor-identity field.

`FILED_ROUTE` carries a 12-byte plan ID, a legacy meter label (not used to guess an active leg),
and the converter's explicit identity-qualified grammar, for example
`FIX:FIXA:K1:1:- DCT:FIXB:K1:1:-`. General ICAO route parsing remains open. Legacy `ROUTE`
coordinates are counted as refused for forecasting because they cannot establish complete
identity/path/cursor semantics. The newest eligible failed or changed-plan route blocks fallback.

`CURSOR` carries plan ID, SHA-256 of the exact filed route text, and one qualified `FIX:...` token.
It explicitly identifies the active next fix; there is no nearest-fix progress inference. The
adapter binds it to the complete converted payload digest, including adaptation and constraints.
Only supported geometry is admitted. Both altitude and speed restrictions survive conversion;
IAS is never treated as groundspeed. The baseline still lacks wind, aircraft performance,
forward uncertainty and altitude-crossing feasibility; these remain explicit output limitations.

`--performance MANIFEST` opts into sequential vertical reachability alongside the unchanged
horizontal baseline. The bounded `OA-PERFORMANCE<TAB>1` manifest contains at most 32 explicit
performance envelopes, each bound to full GUFI, aircraft address (including the non-ICAO bit),
reporting centre and plan ID. `examples/synthetic-performance.tsv` is a public synthetic model,
not measured aircraft capability. Its fourteen tab-separated fields are `v1`, GUFI hex, address
hex, centre, plan ID, source ms, availability ms, message ID, maximum age ms, climb ft/min,
descent ft/min, groundspeed mm/s, `MEASURED`/`EMPIRICAL_MODEL`, and `VALID`/`CONTRADICTORY`.
Zero rates are explicit level-flight bounds. Missing, stale, future or duplicate eligible evidence
has a visible refusal; no aircraft performance is inferred from its name or type. Source bytes
are retained and hashed in the completed run.

These outputs are reachable altitude intervals at each route prefix under the supplied bounds
and constant observed groundspeed. They are not a predicted altitude, a whole-route viable
envelope, an uncertainty estimate or an acceleration/wind model. Assigned altitude is a level-off
target with no invented fix deadline. Only explicit route restrictions impose fix constraints.

`COMMAND` carries plan ID, expected target generation, displayed frame sequence, local actor ID,
and a typed operation/value. Development actor IDs 1 and 2 map to `SECTOR1` and `SECTOR2`.
Operations are `ASSIGNED`, `UNASSIGNED`, `INTERIM`, `CLEAR_INTERIM`, `HO_OFFER`, `HO_ACCEPT`,
`HO_TAKE`, `HO_CANCEL`, `PO_REQUEST`, `PO_APPROVE`, `PO_REFUSE`, `PO_CANCEL`. Handoff values name stable unit IDs. A request must match the exact
visible flight/address/centre/plan/generation and a fresh track; the bridge then rechecks the
authoritative flight and actor's ownership/offer authority. Ambiguous, stale or unauthorized
requests are recorded as refusals. This local actor registry is not network authentication.

The controller interaction core is independent of the flight table. Its queue acceptance is
request acceptance, not authority transfer. A valid handoff acceptance still leaves the original
owner in place until a valid take. A level observation never teleports to a requested altitude.

## Radar in the session's input (OA-RS version 2)

A recording that carries radar starts `OA-RS<TAB>2`. Its second line binds the site table by
digest, and radar rows sit among the ordinary `v1` rows:

```text
OA-RS<TAB>2
RADAR_SITES<TAB><SHA-256 of the table, 64 lower-case hex digits><TAB><file name beside the recording>
RADAR<TAB>receipt_ns<TAB>sac<TAB>sic<TAB><lower-case hex of one CAT048 block holding one record>
```

* **Site table.** The `sites.tsv` that `oa-sensorsim --grid` writes (header
  `sac sic name lat_deg lon_deg height_m period_s coverage_nm bias_range_m bias_az_deg`, ten
  tab-separated fields per site, at most 4,096 sites). The session refuses to start, before it
  creates any output, if the file is missing, its SHA-256 differs from the recording's, a field is
  malformed or out of range, a SAC/SIC is repeated, or a site is outside the tracker's limits.
* **Row.** The record is carried as the sensor sent it, in a block of one record, so the one
  CAT048 decoder (`oa_track::cat048`) reads it and there is no second plot format. Receipt is
  non-negative decimal nanoseconds and never decreases from one radar row to the next. SAC/SIC are
  decimal octets. The block is 3 to 256 bytes (a plot record is under 30), so a row is about 70
  bytes and always inside the 768-byte line limit.
* **What the session does with it.** Before the session reads the file, the radar rows are taken
  out and the header is written back as `OA-RS<TAB>1`: the session reads exactly the text a
  recording without radar gives it, so its frames, tracks, alerts and pictures are the same with
  radar present or absent (tested byte for byte). The radar rows are admitted on their own: each
  is decoded, validated and counted per sensor, and nothing reaches the tracker (fusion is a later
  step). `manifest.tsv` binds the whole input file (radar rows included) and `radar-frames.tsv`;
  `settings.tsv` gains `radar_sites_sha256`, `radar_rows` and `radar_use` lines only when radar is
  present.
* **Service messages.** A row's block may also be one CAT034 record (category 34, one record, I034/010 source, I034/000 message type, I034/030 time of day; the codec is `oa_asterix::cat034`). A north marker (type 1, one per antenna revolution, as a real radar sends it) is what keeps a sensor alive: liveness is never taken from plots, because a healthy radar over empty sky sends none. A sector crossing (type 2) and any other type are counted and do not change liveness. A CAT034 row is refused, and counted under the same reasons as a plot row, if its record is another site's (`source_mismatch`), has no time of day (`missing_time`), has a time of day outside the 10 s window (`outside_window`), is not exactly one record (`not_one_record`) or is malformed (`malformed_blocks`). The records with I034/050 or I034/060 (the compound system status items) are not carried and are refused as malformed.
* **`radar-frames.tsv`.** The table is small by construction (a whole-US hour at 543 sites is a few
  MB, not 180). After the header and five `#` column lines it has five kinds of line. `S`: a
  sensor's state line, written only when its state changes (`UP`, `DEGRADED`, `LOST`; a sensor with
  no row yet has no line), with the latest north marker's receipt and the whole scans passed since.
  `M`: one line per seen sensor, with all its counts, at the first frame of each minute of frame
  receipt time. `D`: written at a frame when either total changes, `reports_dropped` (address-bearing plots the frame buffer had no room for) and `unrecorded` (plots of addresses the 3 NM record had no room for), both session totals. `F`: one line per frame, totals over all sensors (sensors seen, up, degraded, lost,
  rows, plots, markers, sector crossings, other service messages, refused). `T`: each seen sensor's
  final counts, then the last line `END<TAB>frames<TAB>rows<TAB>rows_after_last_frame<TAB>
  rows_naming_no_site<TAB>sensors_seen<TAB>sensors_unseen`. Every row is a plot, a service message
  or exactly one refusal: `rows = plots + markers + sector_crossings + service_other +
  unknown_source + missing_position + missing_time + out_of_range + outside_window +
  source_mismatch + not_one_record + malformed_blocks + other_category`; `mode_a_unusable` and
  `altitude_unusable` count plots admitted without a garbled or not-validated code or altitude. A
  row at a frame's own receipt time is counted in that frame.
* **Loss.** A sensor is `UNSEEN` until its first north marker, `UP` while its latest marker is no
  more than 3 of its own scan periods old (`RADAR_LOSS_SCANS`; exactly 3 periods is still `UP`),
  and `LOST` past that. GUESS: 3, no public source found for the value. A site with plots but
  never a marker stays `UNSEEN`: the feed must carry the service messages (the simulator's grid
  run writes one per revolution into each site's stream).
* **Degraded.** A sensor whose markers arrive but whose plots are refused is `DEGRADED`. The
  sensor's rows are judged in windows of 10 scan periods laid on a grid from its first row
  (`DEGRADED_WINDOW_SCANS`); a window with at least 10 plot rows (`DEGRADED_MIN_PLOTS`) of which
  more than 50 percent were refused (`DEGRADED_REFUSED_PERCENT`) makes the next window's state
  `DEGRADED`, and a window that is not degraded, or that has too few plot rows, clears it. GUESS:
  all three numbers, no source. The state changes at the first row or frame after a window ends.
* **Time.** A record's time of day must be within 10 s of its row's receipt (GUESS: a little
  over one en-route scan); otherwise it is counted `outside_window`.
* **Caps.** At most 8,388,608 radar rows (2^23) and 256 MiB of `radar-frames.tsv`; either refuses
  the session with the count and the limit. The merged recording is also under the recorded-hour
  input limit of 768 MiB. A whole-US hour of the 543-site grid is about 7.0 million rows: the
  measured 10-minute run is 1,170,682 rows in 79.8 MB (68.2 bytes a row), so an hour is about 479
  MB, which leaves about 326 MB for ordinary rows (the importer's own hour output limit is 256
  MiB). `radar-frames.tsv`, measured on the 10-minute 543-site run (1,198,375 radar rows, 1,170,682 plots and 27,693 north markers, 600 frames at one a second): 512,270 bytes (543 state lines, 5,973 minute lines, 600 frame lines, 543 final lines), all 543 sensors UP throughout. The minute lines grow with time and the others do not, so an hour is about 2.6 MB (37.7 KB a minute, 63 bytes a frame, extrapolated from the measured sizes, not run) and a day about 61 MB. The
  default 16 MiB profile does not hold a whole-US hour of radar; the recorded-hour profile does.
* **Importer.** `regional-recording-import ... --radar-sites sites.tsv --radar-cat048 FILE ...
  [--no-adsb]` also writes `radar-recording.tsv` (the version-2 recording), `radar-report.tsv`
  (every record read, written, or refused by reason) and a copy of the table, and binds them in
  the manifest. A radar plot's receipt is its time of day resolved against the date of the
  recording's first row, on the nearest day. At an equal receipt the ordinary rows come first,
  then radar rows by SAC, SIC and file order. `--no-adsb` leaves out every `SURVEILLANCE` row;
  `normalized.tsv` is unchanged.

## Going on after a restart

A served session whose engines are gone, as after a loss of power, is gone on with from its log:
`regional-scale-load --supervise DIR` on the same folder and with the same feed, or `--serve LOG --resume OLD`
for one engine. It begins at the newest state of the log, and the first frame says how long the picture
was absent. A session that was closed is not gone on with (OA-REG-109).

## Operated recorded-session console

`oa-regional-console` is an explicit single-thread operator for normalized recorded replay. It
does not open display or input devices in script mode and it does not label recorded cutoffs as
live time. The model and input must be selected explicitly; output must be a new directory.

```text
oa-regional-console --input FILE --synthetic-model --out NEW_DIR --script ACTIONS
oa-regional-console --input FILE --snapshot FILE --out NEW_DIR \
  --controllers FILE --drm /dev/dri/card0 --tty /dev/tty1 --connector ID --input-device /dev/input/event0
```

A live session at a display needs the registry of its controllers (`--controllers`), or `--no-sign-in` to go without.

`OPENATCA_FIXM_OUT=PATH` in the environment of a console, or of an engine that serves displays, sends each frame's flights
as FIXM to a subscriber on the local socket at `PATH` (`docs/requirements/regional-session.md`, OA-FIXM-029 and 030).
Each document begins with header lines, and their names are ours, not those of any FAA service. A training session refuses
the variable at its start.

The bounded ASCII action grammar is `NEXT`, `SELECT ADDRESS`, `ACTOR 1|2`, `ASSIGNED ft`,
`UNASSIGNED`, `INTERIM ft`, `CLEAR_INTERIM`, `HO_OFFER unit`, `HO_ACCEPT unit`, `HO_TAKE unit`,
`HO_CANCEL unit`, `PO_REQUEST unit`, `PO_APPROVE unit`, `PO_REFUSE unit`, `PO_CANCEL unit`, and `QUIT`. `SELECT` requires one unique, currently displayed, positively bound
full identity. Every command captures that view's generation, frame sequence, identity, plan, and
explicit actor; selection is cleared after advancing a receipt, so stale commands are refused.
Queued local events are inserted after upstream flight updates and before route updates. Their
category sequence numbers are assigned monotonically, with original row ordinal, sequence,
category, and receipt cutoff retained in the operator journal. A full batch refuses queued actions
visibly. The command-result line counts all commands in the current receipt, including recorded
upstream commands; the frame evidence identifies each request and its result. Evdev loss clears pending input and commands; action input remains blocked until bounded
queued-record draining and a fresh key-state snapshot succeed. VT release clears line, actor,
selection, and queued commands. All input is suppressed while KMS is inactive; reacquire drains the
device queue and records held keys as state only, never as commands.

`--weather DIR` (with `--weather-mode en-route` or `terminal`) draws NOAA MRMS precipitation from the files in `DIR` under the
map (`docs/requirements/weather.md`, OA-WX-021). Nothing in this repository fetches those files; without something that puts new
ones in `DIR` the scope says that none was received, or that the last is stale. It is safest to write a file under another name
and rename it to `NAME.grib2.gz` when it is whole; one written in place is taken when it decodes, and refused only when it has
stopped growing. A fixed name such as `latest.grib2.gz` is read again when it changes. The files shown are kept in `LOG.weather`
beside the input log for a replay, up to 2 GiB, which is some 34 hours of a file every two minutes; then the oldest are removed.
Copy that directory with the log after an incident, or the pictures of its first hours can no longer be replayed. Lines in the
`NO COV` colour mean no weather data, never clear air. Blank map is air the radar saw, except that a strip without data up to
2.4 NM wide, or a round gap up to 3.6 NM across (32 points of the product), can be blank too. A gap that holds 5 by 5 points is
always marked. A training session
refuses the option, because real weather over simulated traffic would be read as real.

A log is one file or several (`LOG`, `LOG.000001` and so on), each with its `.evidence` beside it. The log of an engine that
took over from a state has only its own files; `LOG.before` names the folders that have the ones before. Those folders are
part of the record: keep them as long as the log is kept, and copy them with it. A replay that cannot find one says which
files are missing and where they were.

A session can be a training session (`docs/design/TRAINING.md`). `--training SCENARIO` in place of
`--input` starts one: the traffic is simulated from the scenario file (`examples/training-scenario.tsv`),
every frame says TRAINING on the scope, and `HEADING n`, `SPEED n` and `RESUME` are told to the simulated
pilot of the selected flight, who answers after 5 s. A handoff offered is accepted by the neighbouring
position 10 s on. The mode is chosen at the start and never changes while the session runs. A training
session refuses any live input, any output to a live consumer and any live node-network link, and a live
session refuses simulated input and the words of the pilot, each with its reason and counted.

The device mode requires a 1200×604-or-larger KMS mode and displays the fixed view at native pixel
size with black letterbox borders. It uses one owner thread and finite VT/input waits. Every
session is capped at 100,000 input-loop polls, 4,096 actions, and 30 minutes; irrelevant device
traffic and key repeats cannot refresh the inactivity timer. The dedicated process exits on
every error, including failed CRTC/VT restoration; embedding this loop in a continuing process
does not satisfy its ownership contract. Output
contains per-frame debug evidence and PPM images, the action/resequence journal, settings and
manifest hashes, and a `COMPLETE` marker written last. Any unresolved input loss, queued action,
device error, or incomplete session prevents that marker. Logical frame state and pixels are
deterministic for fixed inputs and executable; actual wall and monotonic receipt timestamps in the
action journal vary between runs, so complete bundle bytes are not deterministic. This is operated
replay evidence, not a live surveillance console or an operationally qualified display.
