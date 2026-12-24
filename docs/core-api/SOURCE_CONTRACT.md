# Source contract

What every input source states and keeps before its input becomes a `Measurement` (or a radar plot
that becomes one). The contract is in code as `oa_track_core::source_contract`
(`SourceCounts`, `SourceFeed`, `FeedRule`, `FeedTracker`, `ContractSource`, `conform`); this page is
its written side, and each row of the table below is checked by that source's own tests calling the
one `conform` function (OA-TRK-461 to OA-TRK-465).

A source may keep counters under its own names and keep them. The contract adds a second view of
them, `contract_counts`, so that every source is held to the same five statements.

## The five statements

1. **Decode with bounds.** The input is decoded by the one decoder of its format, and every field
   has a stated bound. A value past a bound is refused, never clamped.
2. **Refusal.** Every input is admitted or refused with exactly one named reason, and the count
   is kept per sensor: `received == admitted + the sum of the refusals` for each sensor and for the
   source. A reason is named in the source's list (`names()`); the reason that applies is the first
   rule the input fails, in the order of the list.
3. **Feed state.** Each sensor or receiver is `Unseen` (nothing received), `Up`, `Degraded` (it
   delivers, but the last judged window refused more than the rule's share, or inputs arrive and none
   has been admitted) or `Lost` (nothing admitted for longer than the rule's loss time). The rule is
   written for the source in the table.
4. **Time of applicability.** One rule sets `toa_ns` of what is admitted, and a window outside which
   the input is refused (counted as `outside_window` or the source's own name for it).
5. **Sensor identity.** The sensor id given to the tracker. The tracker pools, budgets and its
   duplicate check are per sensor (OA-TRK-450), so two sources must not share an id.

## One row per source

| Source | Decode bounds | Refusal reasons (in order) | Feed rule | Time of applicability, window | Sensor id given |
|---|---|---|---|---|---|
| ADS-B adapter (`oa_track::adsb`, decoded readsb rows) | Latitude within 90 degrees and longitude within 180 degrees (`invalid`); NACp 8 to 11, NIC at least 7, SIL 3, version at least 2, each carried forward at most the quality age | `invalid`, `stale_flag`, `source_not_adsb`, `no_quality_in_age`, `nacp`, `nic`, `sil`, `version` (oa-truth names). In live mode none of the quality reasons applies and every report with a valid position is admitted | Per kind of source: lost when nothing of the kind is admitted for 60 s; degraded when more than 50 % of the last 60 s window (at least 10 reports) was refused. Ours: no standard sets them (`ADSB_FEED_RULE`) | `toa_ns` is the row's own time, never its arrival. No window in the adapter; the decoder drops a time before 2000-01-01 or from 2100-01-01 (OA-ADSB-171), and the recordings layer refuses a report stamped more than 2 s after its receipt | By kind from the readsb source byte: direct 4096, ADS-R 4097, TIS-B 4098, multilateration 4099, other 4100 |
| CAT048 decoder (`oa_track::cat048`, one record to one plot) | Time of day under 11,059,200 counts of 1/128 s; range 500 m (70 counts) to 600 km; azimuth 0 to one turn; flight level -2,000 to 100,000 ft (-80 to 4,000 counts of 25 ft); address 24 bits | `unknown_source`, `missing_position`, `missing_time`, `out_of_range`, `outside_window`, `output_full` | None of its own: a block carries no clock. The session radar input row holds the radar's feed state | `toa_ns` is the record's time of day on the day nearest the caller's clock; the caller's window is inclusive (`SessionWindow`) | The site's sensor number in the caller's site table; a record naming a SAC/SIC not in the table is counted under `NO_SENSOR` |
| Session radar input (`radar_input`, one CAT048 or CAT034 block per row) | The rows of the CAT048 decoder, and one record per block from the row's own SAC/SIC | `unknown_source`, `missing_position`, `missing_time`, `out_of_range`, `outside_window`, `source_mismatch`, `not_one_record`, `malformed_blocks`, `other_category`. Admitted: plots and CAT034 service messages | Lost when no north marker (CAT034 type 1) has come for more than 3 scan periods; degraded while up when the last 10-scan window refused more than 50 % of at least 10 plot rows; unseen before the first row. Ours, `RADAR_LOSS_SCANS`, `DEGRADED_*` | `toa_ns` is the record's time of day on the day nearest the row's receipt; window 10 s either side of the receipt (`RADAR_TIME_WINDOW_NS`). Receipts may not go back, and a sealed timestamp stops the session | The site's index in the sites table (0 to 4095); a row naming no site is counted under `NO_SENSOR` |
| Playback reader (`oa-ppb`, STARS plot lines) | Range 0.3 to 324 NM; azimuth count 0 to 4095 (ACP, 4096 to the circle); for the ADS-B sensor an address and a position | `unknown_source`, `outside_window`, `sealed_window`, `missing_range`, `bad_range`, `missing_azimuth`, `bad_azimuth`, `missing_address`, `missing_position` | None: a playback file is read whole with no clock | `toa_ns` is the line's own time; the window is the run's `from` (inclusive) and `to` (exclusive), then the sealed window | A radar sensor is its index in the file's header plus one; the file's ADS-B channel is 1000 (`ADSB_SENSOR`); a sensor the header does not name is counted under `NO_SENSOR` |
| Multilateration source (`oa_track::wam`, CAT020 reports and CAT019 status messages) | Time of day under 11,059,200 counts; latitude within 90 degrees and longitude within 180 degrees (I020/041 only; Cartesian-only is not a position); flight level or geometric height from -2,000 to 100,000 ft; address 24 bits; system sigma 1 m to 50 km; at most 64 systems | `unknown_source`, `reference_target` (RAB or TST), `missing_position`, `missing_time`, `missing_address`, `out_of_range`, `outside_window`, `bad_status` (NOGO undefined). Admitted: reports (a `Measurement`) and status messages | Per system, from its status messages: lost when none has come for more than 3 status periods or NOGO says not operational; degraded on NOGO degraded, overload, time source invalid, a failed test target, more than 50 % of a 10 s window of at least 10 reports refused, or reports with no status yet; up otherwise. The sensor is lost when every system is, degraded when any is. Ours: no standard sets them (`WAM_REPORT_RULE`, the three periods) | `toa_ns` is the record's time of day on the day nearest the caller's clock; the caller's window is inclusive (`SessionWindow`) | One sensor for every system, 4101 (`ReportKind::Wam`); a record naming a SAC/SIC not in the system table is counted under `NO_SENSOR` |
| Session ADS-B events (`surveillance`, one position event) | The event is decoded by the input layer | `tracker_rejected` | As the ADS-B adapter row, noted at the event's receipt | `toa_ns` is the event's source time | By kind carried in the event, the ids of the ADS-B adapter row |

STDDS (the SWIM terminal data feed) is not in the contract: its parser builds no `Measurement`. It
feeds flight and track facts to their own paths, with their own bounds (64 unknown fields and 4,096
source ids a message, OA-TRK-451), so there is no sensor identity or time of applicability to state.

The session reads ADS-B events one at a time and its tracker does the rest; the quality reasons of
the first row belong to the adapter that scoring and the scope replay read. A live session admits
every kind of ADS-B source, and a report of ADS-R, TIS-B or multilateration carries the low-quality
flag (`M_LOW_QUALITY`), its own count and its own feed state. In quality mode (scoring and the scope
replay) a report of any kind but direct ADS-B is refused, under the first quality reason it fails
(`invalid` or `stale_flag` where that applies, else `source_not_adsb`), and counted under its kind.

## Sensor identities

| Ids | Source |
|---|---|
| 0 to 4095 | Radar sites of the session's site table (and a radar of a CAT048 table: the number the caller gives) |
| 1 and above | Radars of a playback file (header index plus one); 1000 is its ADS-B channel |
| 4096 | ADS-B, direct |
| 4097 | ADS-R |
| 4098 | TIS-B |
| 4099 | Multilateration |
| 4100 | Other (ADS-C, Mode S, Mode A/C, an unknown or out-of-table source type) |
| 4101 | Multilateration, WAM (CAT020 reports from one or more systems) |
| 65535 (`NO_SENSOR`) | Counts only: an input that names no sensor in the table. Never given to the tracker |

Before this contract every ADS-B report was given sensor 1, which a radar site 1 also had, so a
flood of one shared the pool and the share of the other. A report of the readsb source column maps
to its kind as `report_kind_of_source` states: `adsb_icao`, `adsb_icao_nt`, `adsb_other` and a file
with no source column are direct; `adsr_icao`, `adsr_other` ADS-R; `tisb_icao`, `tisb_trackfile`,
`tisb_other` TIS-B; `mlat` multilateration; anything else other.

## Shares of the session total per sensor

The share of the session total that the surveillance source is guaranteed (a hundredth) is divided
among the six sensors of the report kinds, a sixth each (it was a fifth each of five before the multilateration kind), the way the tracker pools are divided; the other
four sources (flight, route, weather, adaptation) keep a hundredth each. One sensor that floods loses
its own events only, and the others keep their places (OA-TRK-466). Position events carry their
kind; the events with no position (ground status, feed state, emergency status) are counted
under direct ADS-B, which is a stated limit.

## Primary-only plots

A CAT048 record whose I048/020 type is a single primary detection (TYP 1) has no code and no
address. It is carried to the tracker as it was (an anonymous plot keyed by no address), with the
flag `M_PRIMARY_ONLY` set on its measurement, and counted per sensor (`primary_only`, a subset of
`plots`). No association decision reads the flag (OA-TRK-469). It joins a track that exists, but
with no height begins none. A playback report of the radar-only type is the same thing and is
flagged the same way. The text tables of the radar input keep the columns they had; the count is
read from `SensorCounts::primary_only`.

## Conformance

`conform(make, cases)` takes a function that makes a fresh source and the cases of that source and
checks, for each source the same way:

- every exact input is admitted with the stated time of applicability and sensor, and counted;
- every refusal reason is reached by an input, refused with that reason and counted under it, and
  every name of the source is reached;
- over random and real inputs the source's counts are those of the verdicts, per sensor, and balance;
- each bound is admitted at its edge and refused one past it with the stated reason;
- the feed script takes a sensor from `Unseen` to `Up`, to `Degraded` or `Lost`, and back to `Up`
  with the states it states. A source with no feed state of its own (the CAT048 decoder, the
  playback reader) gives an empty script, and the check is skipped for it.

A source that fails any one of them returns an error naming the case, and each source's tests also
carry a variant of the source broken in one way that must fail.

| Source | Test |
|---|---|
| ADS-B adapter | `crates/oa-track/tests/source_contract_adsb.rs` |
| CAT048 decoder | `crates/oa-track/tests/source_contract_cat048.rs` |
| Session radar input | `tools/oa-regional-session/src/radar_input_tests.rs` |
| Playback reader | `tools/oa-ppb/tests/source_contract.rs` |
| Multilateration source | `crates/oa-track/tests/source_contract_wam.rs` |
| Multilateration input of the session | `tools/oa-regional-session/src/wam_input_tests.rs` |
| The driver itself | `crates/oa-track-core/src/source_contract.rs` |

## Multilateration

CAT020 target reports and CAT019 system status messages (`oa_asterix::cat020`, `oa_asterix::cat019`,
written from the public Ed 1.8 and Ed 1.3 definitions; the I020/030 code values were checked against the Ed 1.11
page) are read by `oa_track::wam`. A report that
states a position, a time and an aircraft address becomes a `Measurement` of sensor 4101 with the
low-quality flag and no velocity; the flight level, or failing it the geometric height, is its
altitude; its position variance is never under the system's own sigma (stated in the table of
systems). A report of a field monitor or test target is a reference, not traffic, and is refused,
as are a simulated target, a ghost, a report of a system that says NOGO, address 0 and a time after
the receipt. A status message older than the newest applied is ignored; a refused block of sound
length loses only itself; warning codes are counted per system (OA-TRK-470, OA-TRK-471).

**Not wired.** No recorded or live input of a run reads CAT020 or CAT019; only tests call the
session's `WamInput`, which gives each admitted report as a position event of the
kind `wam` (`KIND wam` in a text row, index 5 in the input log). The session's own feed state of the
kind is the one of the other kinds (60 s of silence), counted at the tracker; the system's state
from its status messages is the source's (`WamFeeds`).

## Not in the contract yet

- The playback reader's ADS-B channel stays one sensor (1000): `docs/PPB_FORMAT.md` gives it no kind (the
  file's ADS-B source, `ADS` or `ADB`, has report type `Non-radar` and no field says direct, ADS-R, TIS-B or
  multilateration), so no kind is read from it.
- The FAA ADS-B service feed: no reader. No public specification of the feed was found; the FAA's
  certified ADS-B data given to investigators is CSV and KML files, a format with no stated bounds
  or fields known here, and the service's interface requirements document is not public. A reader
  waits for a specification.
- ADS-B inputs whose source time is later than the frame that carried them (`adsb_source_ahead_refused`)
  are counted at the recordings layer, which has no sensor; they are not in the per-sensor counts.
- Rows an archive scan rejects (`shape`, `time`, `position`, `flags`, `oa_adsb::REJECT_NAMES`) are
  counted at the scan, before the adapter, and have no sensor.
