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
  stays Apache-2.0. A database derived from this excerpt must be shared under the ODbL.
