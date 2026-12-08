# Radar fusion in the regional session (R4)

Status: design, for review before any product code. Rows to be written in Phase B: OA-REG-098
(session) and OA-DSP-144 (display).

## Where things stand

The session (`tools/oa-regional-session`) owns one `Tracker` inside `Surveillance`. ADS-B position
events go in through `tracker_update` (surveillance.rs, `surveillance_event`), the frame advances it
with `tracker_advance` (`prepare_current_frame_rows`), and everything downstream reads that tracker:
the live-track iterator, the row index, the conflict alert, the terrain warning (MSAW), callsign and
altitude evidence, and the scope build. Rows are keyed by Mode S address, which the session bounds at
`MAX_AIRCRAFT_ADDRESS` (0x01FFFFFF).

R1 to R3 are on main. `oa_track::cat048` decodes plots, `oa-sensorsim --grid` writes the synthetic
CONUS grid (543 sites), the importer merges radar into an `OA-RS 2` recording (OA-REG-068), and
`radar_input` splits the radar rows off before the session reads the file, counts them per sensor and
publishes `radar-frames.tsv` (OA-REG-065 to 067). Today radar never reaches the tracker, by design.
The `Fusion` engine (`oa_track::fusion`) takes ADS-B (`fusion_adsb`) and plots (`fusion_plots_for_sensor`),
advances by one-second buckets (`fusion_advance`, `fusion_finish`) into a `TrackOutput`, owns its own
`Tracker` (`fusion_tracker`), and exposes per-radar registration (`fusion_registration`). `tools/oa-ppb`
runs it offline with the network profile (`fusion_new_network`), registration off, and scores the cards.

## 1. How fused tracks enter

`Surveillance` gains `fusion: Option<Box<Fusion>>`, `None` unless the run names a radar site table.
With `Some`, three call sites change and nothing else: an ADS-B position goes to `fusion_adsb` instead
of `tracker_update`; the frame advance calls `fusion_advance` into the same `s.drain`; and every read
of `s.tracker` goes through one accessor that returns `fusion_tracker(f)` or `s.tracker`. The row
chain after the drain (row index, ground evidence, alt conformance, CA rows, MSAW rows, scope rows) is
unchanged and reads the same `OutRow` and `ObservedTrack` types. ADS-B tracks keep their address key,
and radar plots join them, so a fused aircraft is one track under one identity. Fusion replaces the
tracker for the frame; it does not run beside it, since two trackers would make two tracks for one
aircraft.

Radar-only tracks are keyed above every address (`KEY_RADAR_BASE`), which the session's address
checks (`> MAX_AIRCRAFT_ADDRESS`) refuse today. Decision: they are admitted as tracks with a key, not
an address. The session's address-keyed maps (callsign, baro, ground, alt conform, flight association)
take them as keys without a flight plan; they show `ID?` (the row's `O_IDENTITY_UNCONFIRMED`) and no
callsign, and the row mapping gives the conflict alert and the terrain warning `F_IDENTITY_UNCONFIRMED`
for it. The session's row mapping does not raise the conflict alert's radar-only flag (`F_RADAR_ONLY`,
`AF_RADAR_ONLY`), and `RADAR?` is the tag of a radar that disagrees with ADS-B (`T_RADAR_DISAGREES`),
not of a radar-only track. How MSAW and the alert read a radar-keyed row is settled in the Phase B
audit, not assumed here. The Mode S address adoption (`fusion_set_addr_adopt`)
is on, as in oa-ppb, so an anonymous track that later reports an address takes the address key. Each
place that rejects a key over the address limit is audited in Phase B; that audit is a list in the
row text, and any place that cannot take a radar key stays out of the radar path and is named.

Fusion settings for the session are the network profile with the radars-split detector on
(`fusion_set_radar_split(true, false)`, which is what produces `O_RADARS_SPLIT`) and registration on.
oa-ppb turns registration off for the offline cards; the session needs it on because REG SUSPECT is a
registration state. The per-site sigma values that R3 left as placeholders (`PLACEHOLDER_SIGMA_*` in
radar_input.rs) are replaced by one named sensor profile, written with its source.

## 2. How the notices reach the scope

`2AC?` already has its path: tracker flags `O_CODE_CONFLICT` and `O_RADARS_SPLIT` become `RF_CODE_CONFLICT`
in the scope adapter, then `T_TWO_AIRCRAFT`, and the data block draws the tag (OA-DSP-131). That path is
live and tested on hand-made rows; Phase B only gives it real rows. REG SUSPECT: `registration_suspect_notice`
(oa-scope-replay adapt.rs) turns a radar's `RegState` into a feed notice `R<n>`, and the status strip
already draws `REG SUSPECT R<n> <count>`. The session adds these notices to the `feeds` slice it passes to
the scope render, one per suspect radar, in radar order, capped by the strip's room with the existing
`+N MORE NOTICES` rule. The input log's state digest already encodes `FeedState::RegistrationSuspect`.

REG NOT CONVERGING does not exist in the repository: no requirement, enum or text mentions it, and
OA-DSP-073 and OA-TRK-074 name only REG SUSPECT. Question for review: what should it mean? My proposal
is a radar whose registration estimate has used at least N residuals and whose range or azimuth
variance has not fallen below a stated bound, shown as `REG NOT CONVERGING R<n>`, with N and the bound
written as guesses with a next step (OA-TRK-037 says the estimate converges to an honest uncertainty).
If you want it left out, the design is unchanged otherwise.

## 3. No radar configured means byte-identical

The switch is the site table argument. With none, `fusion` is `None`, every changed call site takes
the old branch, and no new field is read. Nothing is added to the input log (section 5), the bundle
manifest, `radar-frames.tsv` or the status strip. The guarantee is tested, not argued: the existing
frame digests, input-log digest, memory rows and size_of guards are the oracle, and CI runs them
unchanged. The `Surveillance` struct gains one `Option<Box<_>>`, which is 8 bytes; if that moves a
`size_of` pin, Phase B stops and reports the file:line before changing anything, or holds the field in
a side table instead. Nothing that has a pin gets a new value.

## 4. Memory and time at 543 sites

`fusion_new_network` reserves, at start and never after: the key tables (`KEY_TABLE_SLOTS` = 131,072
slots each, two of them), `MAX_TRACK_RECS` 65,536 track records, pending queues of 16,384, a plot-scan
map of 2,048 slots per source (543 maps), a registration history of 10,080 samples per source (543
vectors), workspaces for eight sources, and a second tracker. `fusion_network_owned_bytes` reports the
total; I have not found a published figure for 543 sites, so the number goes in the design only after
Phase B measures it, as a new memory row (not a moved one). The session's `max_tracks` rises from 32 to
the capacity profile's 12,288 for a radar run only, which grows the candidate table, the drain buffer
(`MAX_OFFLINE_DRAIN_ROWS`) and the per-track maps, all of which are already sized for 12,288 in the
offline profile; a radar run takes that profile. Time: fusion costs CPU per bucket proportional to
plots; the 543-site grid makes 1.17 million plots in ten minutes, about 2,000 a second, and the
capacity tests state the per-bucket work limits (`MAX_BUCKET_TESTS` and the others) that bound the
step. The session's per-frame budget (stage clock) gets a `Fusion` stage so the cost shows beside
`TrackerAdvance`. Tables involved: the fusion parameters above, `MAX_RADAR_ROWS` (8,388,608) and
`MAX_RADAR_TABLE_SITES` (4,096; the fusion refuses over 544, so a larger table is refused by name).

## 5. Replay and the input log

Radar rows must leave the side channel and enter the hash-chained log, or a replay could not
reproduce the frames. Two new `LogInput` kinds, appended after the current last tag, so no existing
record changes: `RadarSites { sha256 }`, logged once before the first step like `CrdaConfig` (a replay
given another table, or none, is refused by name), and `Radar { rows }`, logged before the `Step` that
consumes them, holding each row's receipt time, SAC, SIC and the one-record CAT048 block exactly as
OA-REG-065 carries it. Replay decodes with the same decoder and feeds the same fusion at the same
cutoffs, so the frames are equal. The bundle gains the site table file and a manifest line only when
the log holds a `RadarSites` record, and `regional-bundle verify` and `replay` accept both forms. The
runtime step takes radar plots with receipt at or before the cutoff, in file order, never reading a
clock; fusion is a core function of its inputs, so determinism follows.

## 6. Tests

All on the synthetic grid with ADS-B (a small sub-grid for speed; the 543-site case is one CI test).
End to end: a recording with ADS-B and radar runs through the session and the fused track of an aircraft
is one track under its address; a radar-only aircraft appears as a radar-keyed track; conflict alert and
MSAW rows see both. Scope: a two-aircraft case (two close aircraft that one radar-only track cannot
separate, producing `O_RADARS_SPLIT`) drawn with the `2AC?` tag in the frame; a registration lie on one
radar (the OA-TRK-074 scenario) drawn with `REG SUSPECT R<n> <count>` on the strip. Replay equality:
run, log, replay from the log, compare every frame digest and the log chain. Boundary tests: the site
table at 544 and 545 sites, a radar row at the receipt-order boundary, the notice cap. No-radar identity:
the existing suites unchanged, plus a test that a radar-less recording writes a log byte-identical to
one made by main.

## 7. Out of scope

Live radar input (the session reads recordings; a socket is a later row), a facility sensor profile
from real site data, radar coverage drawing, tracking from NTSB data in the repo (those recordings stay
local), multi-facility fusion, changing any fusion constant, controller commands on 2AC? (a separate row), and the REG NOT CONVERGING text if you drop it.

## Decisions made at review, and what was built

Safety nets on radar-only tracks are required: a radar-keyed track goes to conflict alert and the terrain warning
exactly as an address-keyed track with the same position, altitude and flags, and a test runs conflict alert on the
same geometry under both keys. The row mapping is one code path; the one difference is that a radar-keyed track
takes its barometric altitude evidence from the Mode C altitude of its row and the time of its newest measurement,
so the terrain warning does not read its age as unknown. The audit found one place that cannot take a radar key and
is a control path on alerts: the console commands that name an address (OA-REG-077) refuse anything above the
address range. No run reaches it, because the operated console has no radar option; it is reported, not hidden.

Registration is off by default, as OA-TRK-445 and the hole REG-ON-CARD-REGRESSIONS require; `--radar-registration`
turns it on and the notices are drawn only then. The radars-split detector stays on. REG NOT CONVERGING is the
state of OA-TRK-445 (`RegState::not_converging`), shown by `registration_notice`; nothing was invented.

The option is `--radar-fusion` on `run` (the site table argument became the recording's own table, since an
OA-RS 2 recording already binds it by digest). The bundle and `replay-log` commands carry no table, so a radar
log is replayed through the library; that is recorded as a hole in OA-REG-098.

Measured at 543 sites (`the_543_site_fusion_reserves_a_bounded_amount_once`). The registration history and the
registration reference slots are reserved only when registration is on. With registration off, the default, the
fusion shell reserves 67,334,701 bytes at attach; with registration on it reserves 432,035,221 bytes. Two sites
reserve 35,658,345 bytes off and 37,001,625 on. The default reservation is 0.67 times the 100 MB the 0.1.0 memory
target allows for a whole session. It was 204,794,073 (2.0 times) before the cut of row w2-47 memory: the plots and
decisions of a bucket lie in one pool of at most 16,384 (the pending plots) shared by all sources, the other lists of an
association are the eight of a work unit's, the bucket events are reserved for the pending reports and one event per
pooled plot, and one reference slot per radar is kept with registration off. The 512 plots per source per bucket stay the
limit and a plot over it is refused and counted per source as before. With registration on the history of 10,080
samples per source is 350 MB of the 432 MB, so it is 4.3 times the target; a smaller history is a change of what the
estimator keeps and is left to its own row. The plot-scan maps (26.7 MB) remain.

Review decisions applied in the same train. Conflict alert and the terrain warning each have a test pair, one
geometry under an address key and under a radar key, with the same alert. A notice past the room of the strip
ends in a counted line, `REG NOTICES +N MORE RADARS - REPORT TO TECHNICIAN` (`FeedState::RegistrationMore`, state-digest tag 13), tested at
3, 4 and 10 notices. `fusion_tracker_log_clear` and the registration-history reservation have tests in `oa-track`.
The open holes are one hazard-log entry, FUSION-SESSION-HOLES. The four recordings are run through both the offline
engine and the session's fusion by `ppb-run card-session`, and the cards are in the report of this train.

Four live recordings (A to D, no event named), radar only, offline engine against the session engine. The session
engine gives every site the session's profile, the CAT048 range quantum (1/256 NM) and the session's fusion settings;
the offline cards give the fitted sites 70 m and 0.08 degree with no range quantum, so the one difference of
setting is the range quantum, which the session adds to the range error of every plot. 36 of the 64 card figures
are identical; the rest move by the size of that term. Position p95 changes by at most 1.1 m (A 246.9 to 247.0, B
282.7 to 282.5, C 282.7 to 281.6, D 286.5 to 286.5) and the median by 0.1 m or not at all. Strong swaps longer than
12 s change A 5 to 5, B 16 to 17, C 44 to 47, D 47 to 43; strong swaps of 12 s or less change D 2 to 3 and no other.
The share of flights meeting the 5 NM update limit changes B 0.8850 to 0.8894, C 0.9385 to 0.9426, D 0.9515 to
0.9466. R20 per hour against the ADS-B truth changes A 128.81 to 129.04, B 111.69 to 111.69, C 1028.03 to 1030.69,
D 846.68 to 850.68. Wandering keys are 0 in all eight runs. The tracks that carried the two-aircraft flag are
A 135 to 135, B 23 to 23, C 229 to 226, D 216 to 214. Nothing moves in one direction on every card, which is what
a change in measurement noise gives. The full cards are kept locally and quote no row of a file.
