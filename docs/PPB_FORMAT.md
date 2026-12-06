# The STARS plot/playback (`.ppb`) format

This is the format of the radar data files attached to public NTSB accident dockets (STARS data
reduction output, "plot/playback" files). It was worked out from three files and is written down
here so that the reader (`tools/oa-ppb`) and its tests can rest on it. The files are public, but
they are not part of this repository and no row of them is quoted below. Treat them as untrusted
input: the reader bounds every line and every number it takes.

Files read: a Knoxville TRACON (TYS) file of 12 April 2024, a Sarasota (TPA) file of 17 February
2023 and a Potomac TRACON (PCT) pair of files of 30 January 2025. Section numbers below say which
facts are settled and which are not.

## 1. Layout

A file is text with CR LF line ends. It has a header, the line `Start Of Data`, a blank line and
then one record per line, tab-separated, 80 fields to a full record (some status records have
fewer; 53 fields are needed for every column the reader uses). Times are UTC.

## 2. Header

Lines of the form `Name:   value`. The ones used:

- `Site Adapted Sensors and coordinates wrt reference point:` followed by one line per sensor,
  `NAME:  X: <nm> nm - Y: <nm> nm`. These are the sensors that appear in column 1 of the records:
  the radars, and one ADS-B source (`ADS` in the Knoxville and Sarasota files). The offsets are
  nautical miles east (X) and north (Y) of the reference point in the plane below.
- `Selected Reference Point:  ddmmssN - dddmmssW`: the origin of the plane. It is the position of
  the first-listed terminal radar in every file seen (offset 0.00, 0.00).
- `Start Date and Time`, `Begin Time` and `End Time`: the header's start date is not the date of
  the first record in the Knoxville file and the Sarasota file (the data carry their own full
  date), so the reader takes the date of each record from the record.
- `Input Data System Time Offset`, `System Time`: a different clock (a date of the system's own),
  not used.

## 3. Columns

Column numbers count from 0. "Settled" means the data agree with the meaning on every record type
checked; "evidence" says how.

| Col | Meaning | Status and evidence |
|---|---|---|
| 0 | Time, `Mon dd yyyy hh:mm:ss.mmm`, UTC | Settled. For a radar's plots it is the beam crossing (3.1). |
| 1 | Sensor name, one of the header's | Settled. Some status lines have it blank. |
| 2 | `Yes` on status lines only | Settled for its use: a record with `Yes` here has no sensor values. Its meaning is not known. |
| 3 | Callsign or flight identification, from the flight plan | Settled for use. Blank on most plots; read on track records that name an aircraft address, to join a flight identification to the address (the incident replay). |
| 4 | Mode 3/A code and flag, `1165-V`, or ` -I` | Code: settled (four octal digits written as a decimal number; digits 8 and 9 never occur in a code that has flag V). Flag: see 3.2. |
| 5 | A second code field, almost always ` -I` | Not settled. It carries a code on a few percent of plots of one radar and the same code on every record of one flight, so it may be a second reply or a code from the flight plan. Not read. |
| 6 | Mode C and flag, `133-V`, `-8-V`, or ` -I`, in hundreds of feet (flight level) | Settled: values run from -8 to 450, and equal the altitude of the ADS-B reports of the same aircraft within the 100 ft quantum. |
| 7 | The tracked altitude, hundreds of feet with a flag; `-` on every plot | Settled: it is filled on STARS track records only. Not read. |
| 8 | Assigned or interim altitude (hundreds of feet, three digits) | Probably; it is on records of flight-plan-correlated aircraft only. Not read. |
| 11 | Range in nautical miles from the sensor, two decimals | Settled (3.3). |
| 12 | Azimuth in ACP counts, 0 to 4095 | Settled: counts of 360/4096 degrees clockwise from true north (3.3). |
| 13, 14 | X and Y, nautical miles east and north of the reference point (plane position) | Settled (4, 5). |
| 15 | `R` on a sensor target report; a track number on a STARS track record; `0` on some tentative records | Settled: see 6. |
| 16 | Track status: `Established`, `Initiated`, `Tentative`, `Delayed`; blank on plots | Settled for the four words seen. |
| 17, 18 | Track heading (degrees) and ground speed (knots) of a track record | Settled by agreement with the position change of ADS-B aircraft; not read. |
| 20 | Report type: `Reinforced` (primary and secondary together), `Radar Only`, `Beacon Only`, `Non-radar` | Settled for the four words. `Non-radar` is the type of every ADS-B record. |
| 40, 41 | Latitude `ddmmssN` and longitude `dddmmssW`, whole seconds | Settled: agrees with the plane position to the rounding of a second (section 5). On an ADS-B record it is the aircraft's position. |
| 48 | Aircraft address `0x` and six hex digits | Settled: on ADS-B records, and on radar track records once the aircraft has been correlated. Not on radar plots. |
| 52 | Callsign from the ADS-B message or flight plan | Settled for use. |
| 61, 62 | Track position X and Y of a track record | Settled by agreement with columns 13 and 14 on the ADS-B aircraft. Not read. |
| 63 to 68 | Track heading, speed, vertical rate, a count and a surveillance mode (`Standard`, `Increased`, `Non-radar`) and a radar-tracking word (`Never`, `Current`, `Previous`) | Used by nothing here. |
| other | Alert, runway, airport and coasting fields, mostly blank | Not read. |

### 3.1 Which records are plots, which are tracks

- **Sensor target report (plot)**: column 15 is `R` and column 16 is blank. One per detection of a
  target by a sensor; the sensor in column 1 is the one that made it. Its range, azimuth, code and
  Mode C are that detection's.
- **STARS track record**: column 15 is a track number (a record of the track the STARS system keeps
  from the plots) and column 16 is a status word. A track record follows its plot by 0.1 to 0.6 s
  and is stamped with the same sensor. Its position (13, 14) is the position of that plot after
  STARS's own registration; its tracked altitude, heading and speed are the track's.
- **Other**: status lines and lines with no sensor values; counted and not used.

Counts, for the Knoxville file: 1,361,617 plots (1,182,462 radar plots, 179,109 ADS-B reports),
770,883 track records and 118,875 other lines, of 2,251,376.

### 3.2 The flag of the code and of Mode C (column 4 and 6)

The flag is one letter, `V` or `I`, after the value. `V` is on every code and level that agrees
with the aircraft's ADS-B code and altitude. `I` appears with a value on a small share of records
(the Knoxville file has none on plots from the radars; some track records have it) and with no
value on every plot with no reply. The reader offers a code or altitude only with flag `V`, and
counts those with another flag. The word behind the letters is not settled: validated and invalid
(not validated) fit every record seen, but no document was available.

### 3.3 Range and azimuth

The range is the slant range in nautical miles. Evidence: with the plane position and the sensor
offset, the plane distance from the sensor is within 0.15 percent of column 11 (the difference is
the distance scale of the plane, section 5), and a radar's median range difference against the
plane position, taken through the fitted plane map (section 5) and the exact slant geometry at the
aircraft's Mode C altitude, is 32 to 47 m for the three Knoxville radars.

The azimuth is the ACP count of the radar, counts of 360/4096 degrees clockwise from true north. A
radar's median azimuth difference against the same plane position is 0.011 to 0.012 degrees for
the three Knoxville radars, so STARS applied almost no azimuth registration. (A first reading that
compared the count with the direction on the plane found a 0.65 degree offset at one radar: it is
the convergence of the plane's grid, not a registration.)

### 3.4 Scan timing

The time of a plot is the beam crossing, not the time of arrival at STARS. Evidence: for a radar
that scans with period P, `time - azimuth/360 x P` is the same at every scan. For the Knoxville
radars it is constant to within a coherence (the length of the mean of the unit phasors, 1 for a
perfect period) of 0.996 and 0.993 for the two long-range radars, with periods of 12.0120 s and
11.9999 s, and of 0.62 for the terminal radar at a period of 4.6221 s (a poorer fit: the terminal
radar's rotation is less regular). The reader fits the period and the epoch of each radar from the
file this way (`sites::fit_scan`); there are no north-marker records in the file.

## 4. The ADS-B source

One sensor of the header is the ADS-B source (`ADS` at Knoxville and Sarasota; Potomac names it
`ADB` and gives it the same offset as one radar). Its plots carry the aircraft address, the
callsign, the Mode 3/A code, Mode C, and a latitude and longitude. Its range and azimuth are
measured from its own offset and are not a radar measurement. Its rate is about one report a
second per aircraft. It is the truth of the scoring runs, not an input of the tracker unless a run
asks for it. The latitude and longitude are whole seconds (31 m), so a report is wrong by up to
15 m on that account.

## 5. The plane

The plane (13, 14) is not a map projection that could be identified. A stereographic inverse
about the reference point left a mean error of 145 m against columns 40 and 41, and the error
grew in proportion to the distance with different signs on the two axes: the plane's unit is
about 0.2 percent larger than a nautical mile of true distance on the north axis and 0.2 percent
smaller on the east axis. Exactly which projection STARS uses is not settled. The reader fits a
cubic in X and Y to the file's own plane and latitude and longitude pairs (every fortieth report
that has both) and uses that map to put the sensors at their offsets: on the Knoxville file the
fit's residual is 11.5 m median and 26.9 m at the 99th percentile, the size of the one-second
rounding of the pair. The sites are inside the area the pairs cover, so the map is not
extrapolated for them.

## 6. What a line is, in numbers

Of the records of a sensor, a plot has column 15 equal to `R`. Every plot of a radar has a range
and an azimuth (no plot without them in the Knoxville file); 46 have a range under 0.3 NM and
are set aside. Track records of status other than `Established` are kept out of the reference
track points.

## 7. Radar-only traffic

An aircraft without ADS-B has no ADS-B record. It is followed in the file by the STARS track
records alone, and its records carry no aircraft address (or one from the flight plan). The
scorer treats a STARS `Established` track point (kept once in 2 s per track number) as a reference
position for radar-only traffic when no ADS-B aircraft is within 5 NM at that time. The STARS
tracker is a reference for presence, not a truth for position: it is itself a tracker.

## 8. What is not settled

- The meaning of column 2 (`Yes`), column 5, column 8 and the flag letters beyond V and I.
- The projection of the plane.
- The height of each antenna and the radars' own random errors (the reader gives every site 30 m
  and the network profile's 70 m and 0.08 degrees).
- Whether the time of a record is the beam crossing to the millisecond or only to the scan (the
  fit above says to within the scan's spread).
