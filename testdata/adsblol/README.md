# adsb.lol excerpt

Contains airplane data from adsb.lol licensed under ODbL 1.0. See [adsb.lol](https://adsb.lol).

`zau-2026.11.14-2100-2105Z.oaf` holds five minutes of real ADS-B traffic over the Chicago
centre area (ZAU) on 14 November 2026, cut from adsb.lol's published globe history for that
day. adsb.lol gave written permission on 30 November 2026 for a small excerpt to be kept here
for automated accuracy tests.

- **Why it is here.** CI runs it through the tracker on every commit (`crates/oa-scope-
  replay/tests/real_adsb_excerpt.rs`), so real-traffic accuracy is checked publicly, not only
  against private data.
- **Provenance.** `oa-feed slice` reproduces it byte for byte from the source day. `MANIFEST.tsv`
  records the source file's SHA-256, the excerpt's SHA-256, the window and the counts. The test
  refuses the file if its hash differs.
- **Not a hold-out day.** 14 November is a development day. The sealed hold-out days are never used
  here.
- **Licence.** ODbL 1.0, in [`LICENSE`](LICENSE). It covers this directory's data only; the code
  stays under its own licences. A database derived from this excerpt must be shared under the ODbL.

## Onset excerpt of the speed rule

`onset-fast-speed-2026.11.13.oaf` (SHA-256 `ab2b8d8260cd97c08eb45f11560233b203c2bc72cf7e460d254286f2d7d0760d`) holds 47 rows of two addresses over 150 s
each, cut from adsb.lol's published globe history of 13 November 2026 (ZAU box, a development day,
not a hold-out day), with the frames' own times. It is read by
`crates/oa-scope-replay/tests/real_onset_speed.rs`, which shows that a tracker without the speed
bound publishes rows up to 1,726 m/s on these reports and that the bound holds them under 1,000 kt.
It is under the same permission and licence as the excerpt above.
