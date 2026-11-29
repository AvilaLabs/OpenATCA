# M9 budget: historical NAS-hour research notes

This file preserves the former M9 measurement design and reports as historical material. The current product tree has no `nas_hour` example target. Its source retrieval locator is the [accepted train59 evidence manifest](https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/source/64c44e7/manifest.json#L426); that manifest identifies source only and is not a run-source SHA or result package. No numeric result here is current product evidence.

## Historical commands

The commands below are archived source material and are not runnable from the current product workspace. The former `nas_hour` source locator is recorded in the [pinned evidence manifest](https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/source/64c44e7/manifest.json#L426).

Data directory `D=$OPENATCA_DATA/derived/nas-hour-20261119`,
archive `R=$OPENATCA_DATA/raw/adsblol/2026.11.19`,
`T=$HOME/.cache/avila-night/openatca-nashour/release`. The archive parts are
`v2026.11.19-planes-readsb-prod-0.tar.aa` and `.ab`. `1795122000` is 2026-11-19T21:00:00Z.

```
systemd-run --user --scope -q -p MemoryMax=5G -p MemorySwapMax=0 env CARGO_BUILD_JOBS=2 \
  CARGO_TARGET_DIR=$HOME/.cache/avila-night/openatca-nashour cargo +1.89.0 build --release \
  -p oa-adsb -p oa-ca-run --example nas_hour

$T/oa-adsb-clip --out $D/conus-1200-2344.oaf --box 23,51,-127,-65 \
  --from 2026-11-19T12:00:00Z --to 2026-11-19T23:44:00Z $R/*.tar.aa $R/*.tar.ab 2> $D/conus-1200-2344.err
$T/oa-adsb-clip --out $D/conus-0000-1200.oaf --box 23,51,-127,-65 \
  --from 2026-11-19T00:00:00Z --to 2026-11-19T12:00:00Z $R/*.tar.aa $R/*.tar.ab 2> $D/conus-0000-1200.err
$T/oa-adsb-clip --out $D/conus-2000-2300.oaf --box 23,51,-127,-65 \
  --from 1795118400 --to 1795129200 $R/*.tar.aa $R/*.tar.ab 2> $D/conus-2000-2300.err
$T/examples/nas_hour census $D/conus-1200-2344.oaf > $D/census.txt
$T/examples/nas_hour census $D/conus-0000-1200.oaf > $D/census-0000-1200.txt
$T/examples/nas_hour census $D/conus-2000-2300.oaf > $D/census-2000-2300.txt

$T/oa-adsb-clip --out $D/conus-2050-2200.oaf --box 23,51,-127,-65 \
  --from 1795121400 --to 1795125600 $R/*.tar.aa $R/*.tar.ab 2> $D/conus-2050-2200.err

# each of track and ca, with no flag (archived points), --rate-hz 1 and --rate-hz 2:
systemd-run --user --scope -q -p MemoryMax=12G -p MemorySwapMax=0 taskset -c 0-3 /usr/bin/time -v \
  $T/examples/nas_hour track $D/conus-2050-2200.oaf --start 1795122000 --max-tracks 65536 [--rate-hz 1] \
  > $D/track-<archive|1|2>.txt 2> $D/track-<...>.time
systemd-run --user --scope -q -p MemoryMax=12G -p MemorySwapMax=0 taskset -c 0-3 /usr/bin/time -v \
  $T/examples/nas_hour ca $D/conus-2050-2200.oaf --start 1795122000 --max-tracks 65536 [--rate-hz 1] \
  --config $D/national.cfg > $D/ca-<archive|1|2>.txt 2> $D/ca-<...>.time
```
