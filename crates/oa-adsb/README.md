# oa-adsb

`oa-adsb` reads adsb.lol and readsb `globe_history` day archives and turns them into ADS-B
position reports. The format and its sources are documented in `src/lib.rs`.

- **Decoding** (core): pure functions of the archive bytes. A row with a structural error refuses
  its whole trace file. A malformed measurement is left absent and counted, and the row is kept.
- **`scan_archive`** (shell): reads the archive parts as streams.
- **`oa-adsb-clip`**: writes a recording clip in the format of
  [ADSB_PAYLOAD.md](../../docs/ADSB_PAYLOAD.md):

  ```text
  oa-adsb-clip --out <file|-> [--box lat_min,lat_max,lon_min,lon_max] [--from <time>] [--to <time>]
               [--frame-ms <n>] [--allow-truncated] <part>...
  ```

- **`decode_snapshot`**: validates one adsb.lol V2 API response
  ([ADSB_LIVE_SNAPSHOT.md](../../docs/ADSB_LIVE_SNAPSHOT.md)).

adsb.lol data are published under the ODbL. This crate holds no data.
