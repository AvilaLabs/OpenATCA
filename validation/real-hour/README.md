# One real recorded hour (adsb.lol, 17 November 2026, 21:00 to 22:00 UTC)

contains airplane data from adsb.lol licensed under odbl 1.0

Source and licence: https://adsb.lol (globe history, ODbL 1.0; the licence text is in `LICENSE`).
Derived database, so attribution and share-alike apply to this file.

This directory holds no data. The data is the asset `adsblol-2026.11.17-2100Z-conus.oaf.zst` of the release `data-adsblol-2026.11.17-2100Z`,
which CI downloads and refuses unless its SHA-256 matches `PIN`.

| | |
|---|---|
| Day and hour | 2026-11-17, 21:00:00Z to 22:00:00Z |
| Why this hour | The busiest hour of that day in the box below: 16,096 distinct aircraft (the next, 20:00Z, has 15,887) |
| Box | latitude 24 to 50, longitude -125 to -66 (the conterminous US) |
| Made by | `oa-adsb-clip --box 24,50,-125,-66 --from 2026-11-17T21:00:00Z --to 2026-11-17T22:00:00Z --frame-ms 1000` (`crates/oa-adsb`) on the two parts of the adsb.lol day archive `v2026.11.17-planes-readsb-prod-0.tar`, then `zstd -19 --long=27` |
| Contents | 4,505,161 position reports in 3,600 one-second OAF1 frames (format `docs/ADSB_PAYLOAD.md`) |
| Used by | `regional-scale-load --clip` (`tools/oa-regional-session/src/scale_clip.rs`), the same program as the synthetic load |
| Asset size | 90,336,879 bytes (360,614,480 bytes unpacked) |
| SHA-256 of the asset | `d67c66788f0ac88f31b33ac6f4fcae5543bd4e07d9c482cd608763e53fd07d77` |
| SHA-256 of the unpacked `.oaf` | `2d79f793c2cfd4e9e2c32c897b0e4e2659668eaf5ad7cb79157fb93c6fce5354` |

Unpack with `zstd -d adsblol-2026.11.17-2100Z-conus.oaf.zst`.
