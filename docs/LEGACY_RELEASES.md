# Announced releases of ERAM and STARS, and what each changes for OpenATCA

OpenATCA exchanges data with ERAM and STARS, or reads what they publish. A release of either can
change a message, a field or a rate. This page lists the releases and projects the public record
names, with dates and sources, and says for each whether an interface of OpenATCA is affected.
Checked on 29 December 2026.

**What is not public.** The FAA publishes projects, budgets and end dates. It does not publish the
number, the content or the site dates of a single ERAM or STARS software build, and it does not
publish the interface documents between the two systems. A change of message inside a build can
therefore reach OpenATCA with no public notice. The last section says how such a change would show.

Source quality is marked as in [LEGACY_SHORTCOMINGS.md](LEGACY_SHORTCOMINGS.md): **P** the document
itself was read, **S** a summary of it was read, **U** only a search engine's extract of it was
read; confirm before citing outside this repository. Numbers in brackets are the sources below.

## ERAM

| Project | Dates in the record | What it changes | Effect on OpenATCA's interfaces |
|---|---|---|---|
| Sustainment 2 | began 2017 (P [1]) | Controller displays and processors; AIX to Linux | None. No exchange with another system is named |
| Sustainment 3 | planned to end January 2027 (P [2]) | The remaining servers, storage and network equipment | None named |
| Enhancements 2: trajectory modeling | planned September 2024 (P [1]) | How ERAM computes a flight's path | No format change. ERAM's times and altitudes ahead can differ from recordings made before it, so a comparison names the date of its recording |
| Enhancements 2: handoffs to Canada | planned December 2022 (P [1]); whether it is in use was not found | Automatic handoff to and from Canadian centers | **Affected.** `oa-nam` reads and writes the public message set for this border (NAS-IC-21009205 Rev G). It has been tested only against itself |
| Enhancements 2: ICAO flight plan | planned December 2024 (P [1]) | More of the ICAO plan's equipment and aircraft data shown and passed on | **Affected.** More fields may be filled in the published flight data. `oa-fixm` counts a field it does not know and keeps the flight |
| Enhancements 2: conflict probe at 3 NM | planned December 2023 (P [1]) | The probe works where 3 NM separation is used | None. The probe's results are not published. OpenATCA's own probe uses 5 NM everywhere (OA-REG-073) |
| Enhancements 2, all parts | planned to end May 2025 (P [2]) | The four rows above | No record was found that says which parts are in use |
| Operating system upgrade | present version unsupported from June 2028 (P [2], [3]) | Red Hat Enterprise Linux 7 to 8 | None named |
| Sustainment 4 | 2025 to 2032 (U [4]) | Includes sustaining or replacing the ERAM Communication Gateway (P [2]) | **To watch.** Radar data and messages between facilities enter ERAM through the gateway. A replacement could change the line or the format a neighbour uses |
| Sustainment 5 | money requested for fiscal 2027 (P [3]) | Not described | Cannot be judged yet |
| Enhancement 3 | late 2029 to late 2030; investment decision in 2030 (U [4]) | Not described | Cannot be judged yet |

## STARS

| Project | Dates in the record | What it changes | Effect on OpenATCA's interfaces |
|---|---|---|---|
| Four functions carried over from the older terminal system | planned for a 2018 release (P [5]) | Facility names and the number of aircraft in a flight, in data sent between facilities; airport names in plans from a center; simulated ADS-B for training | **Affected.** The first three are fields of the exchange between a center and an approach facility. Their format is not public. `oa-ifc` uses its own |
| Enhancements after installation | three releases, tested by 2021 (P [5]) | Tracks that froze on the display; data passed from the main system to its backup | None. Both are inside STARS |
| Enhancement 2 | planned after 2021 (P [5]); no later record found | Separation management, merging and spacing, transfer of airspace between facilities | **To watch.** Airspace that moves from one facility to another changes who owns a flight. OpenATCA would have to be told of the transfer |
| Sustainment 3 | planned to end March 2027 (P [2]) | Solaris to Red Hat Enterprise Linux (S [9]), new processors, network lines in place of telephone lines to remote towers | None named for data that leaves the facility |
| Sustainment 4 | July 2024 to January 2033 (P [2]) | Controller workstations, displays, processors, network switches | None named |
| Sustainment 5 | under analysis (P [2]); 2025 to 2030 (U [4]) | Smaller equipment racks, workstations, GPS timing | None named |

## The published data of both systems

OpenATCA reads ERAM through SFDPS and STARS through STDDS. These services have releases of their
own, and a release of one reaches OpenATCA more directly than a release of ERAM or STARS.

| Release | Date | What it changed | OpenATCA |
|---|---|---|---|
| STDDS R5.0 | July 2019 (P [6]) | The ceiling of the terminal tracks it publishes, by facility | Nothing to change. The ceiling limits which tracks can be compared |
| STDDS R6P2 | August 2021 (P [7]) | A letter for the flight rules as typed; tracks with a flight plan published at any altitude; fewer messages lost when STARS changes channel | Read by `oa-stdds`. The namespace no longer changes with a release, so `oa-stdds` does not compare its version |
| A later STDDS or SFDPS release | none found | | Unknown |

SFDPS data is read as FIXM 3.0 with the FAA's extension. No public date for a move to FIXM 4 was
found. Such a move would need a new reader, because `oa-fixm` accepts version 3.0 only.

## The replacement of both

The FAA plans one Common Automation Platform in place of ERAM and STARS. Its public request for
readiness asks for support of FIXM, AIXM and IWXXM and for interfaces compatible with SWIM. It
names no version and no message (P [8]). Until the platform is in use at every facility, some
facilities have it and their neighbours do not, so the exchange with ERAM and STARS stays needed.

## How a change that nobody announces shows

- A field that is not known is counted and named, and the rest of the message is used.
- A message of a kind that is not known is counted with its name.
- A message that breaks a rule is refused and counted with the reason.
- A feed that goes quiet is shown as such, apart from a feed that is refused.

These counts are the check to make after a dated release: read one hour recorded after it and
compare its counts with those of an hour from before it.

## Sources

1. DOT Office of Inspector General, AV2020040, 29 July 2020, Table 1 and pages 5 to 8.
2. FAA budget estimates for fiscal year 2026, facilities and equipment and the capital investment
   plan tables.
3. FAA budget estimates for fiscal year 2027, facilities and equipment, item 2A01.
4. FAA, NAS Enterprise Architecture Infrastructure Roadmaps, Automation, versions 19.1 and 19.3.
5. DOT Office of Inspector General, AV2018020, 31 January 2018, the section on the remaining
   requirements and page 15.
6. FAA, STDDS R5.0 Release Notes, 15 July 2019.
7. FAA, STDDS R6P2 Release Notes, 18 August 2021.
8. FAA, Common Automation Platform solution readiness assessment, 14 January 2026, Appendix A.
9. HigherGov, the page of the FAA program Standard Terminal Automation Replacement System.
