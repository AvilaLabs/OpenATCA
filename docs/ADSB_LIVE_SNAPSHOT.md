# Bounded adsb.lol snapshot decoder

`oa_adsb::decode_snapshot` validates and decodes one adsb.lol V2 JSON response into ADS-B
payload rows. It is a library function; OpenATCA has no live adsb.lol capture command.

Synthetic input example (not recorded data):

```json
{
  "ac": [{
    "hex": "a1b2c3", "type": "adsb_icao", "seen_pos": 1.2,
    "lat": 41.9, "lon": -87.9, "alt_baro": 12000,
    "alt_geom": 12200, "gs": 250.5, "track": 359.9,
    "baro_rate": -640, "geom_rate": -700,
    "nic": 8, "nac_p": 9, "nac_v": 2, "sil": 2,
    "sil_type": "perhour", "version": 2, "gva": 2,
    "sda": 1, "nic_baro": 1, "mlat": [], "tisb": []
  }],
  "ctime": 1795557600000, "msg": "No error",
  "now": 1795557600000, "ptime": 1, "total": 1
}
```

The API schema defines `now`/`ctime` as Unix milliseconds, `seen_pos` as seconds since the last
position update, latitude/longitude as decimal degrees, altitude as feet, ground speed as knots,
track as true degrees, and rates as feet per minute. The decoder estimates the report time as
`now - seen_pos`; it does not replace missing age with zero, clamp future report times, or fall
back to `lastPosition`. Exact source age precision is preserved in the raw response. This timestamp
is a snapshot-derived estimate with cache, age-quantization, and transport uncertainty. Do not
use it as precision benchmark truth without a separate prospective accuracy study.

The response envelope must have matching `total` and `ac` counts and `msg == "No error"`. The
decoder rejects duplicate object keys, malformed envelope timestamps, oversized bodies, and
oversized row sets. Per-aircraft rows without a current `lat`/`lon`, an address, a valid `seen_pos`,
or a known source type are separately counted or refused. Rows older than the configured age cap,
outside the default ZAU box, at reserved addresses, or inside a compiled sealed time window do not
reach the OAF payload. It counts the source `type` distribution and whether `mlat`/`tisb` fields
are present; those flags are not evidence of independent radar. An unknown or non-ADS-B source is
never relabeled as ADS-B.

There are no callsign or proximity joins. Ground state is set only by `alt_baro: "ground"`; a
missing altitude remains missing. Quality values are retained only when within the crate's known
field ranges; absent or malformed values are not filled in. Every JSON object is capped at
128 members and the structural walk is depth/node bounded. The envelope's local receipt, server
`now`, and `ctime` are checked against sealed windows before the aircraft array is decoded;
individual estimated position times are also checked. The `mlat` and `tisb` identity arrays must
be present and well formed on position rows. A direct ADS-B type paired with nonempty
MLAT/TIS-B-derived fields is counted as a source conflict and excluded from reports, so it
cannot be treated as independent ADS-B truth.

The official V2 OpenAPI schema includes `mlat` and `tisb` in
`V2Response_AcItem.required`; this requirement is for that V2 endpoint, not every readsb JSON feed.

The schema and units above follow adsb.lol's official [V2 OpenAPI schema](https://api.adsb.lol/api/openapi.json)
and [open data API documentation](https://www.adsb.lol/docs/open-data/api). The data are
published under the ODbL.
