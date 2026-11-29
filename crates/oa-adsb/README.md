# ADS-B tools

`oa-adsb` reads and writes ADS-B history clips. The archived `surface_counts` example was an
offline, counts-only-by-default diagnostic for a verified private archive manifest; it did not
classify runway or taxiway occupancy and was not a runtime safety product. Its historical source
is recorded in the [pinned evidence manifest](https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/source/64c44e7/manifest.json#L6).

## Historical private position export

The following behavior describes the archived example, not a current product capability.

The historical invocation was count-only; the example is not built from the product workspace.

In that historical example, `--position-csv <private-path>` opted in to raw observation export. The CSV contained
transponder addresses and precise positions, so keep it private. It includes every valid-position
observation accepted by the archive filter's manifest bbox and UTC window, regardless of ground
flag. The fixed header is:

```text
addr,t_ns,lat_e7,lon_e7,ground,stale,direct_adsb,source
```

Addresses are lowercase hexadecimal normalized address words: bit 24 preserves the producer's
non-ICAO namespace (`NON_ICAO`), so the field can contain seven hex digits. Keep that bit when
grouping addresses; equal low 24 bits across the two namespaces are distinct identifiers. These
identifiers do not by themselves establish a unique physical aircraft. Times are Unix nanoseconds;
coordinates are signed integer degrees times 10^7. The three flags are `0` or `1`; `source` is the numeric `u8` index into readsb
`addrtype_t` order. When CSV is enabled, the `.source` sidecar records the exact mapping in
`position_csv_source_index_map`, keyed by `position_csv_source_index_order`.
The mapping also labels `255` as `none_no_source_column` for legacy traces; those rows have
`direct_adsb=0`.

The CSV path must be a new path distinct from the count output, its `.source` sidecar, the
completion manifest, and every archive part. The writer caps the CSV at 256 MiB before each write
and uses the existing 10,000,000 positioned-report limit. On I/O or capacity errors it removes its
uncommitted file; if trace entries were refused, the sidecar labels the CSV
`partial_refused_trace_files_present`, never `complete`. Downstream consumers must require a
`complete` status and verify the recorded CSV SHA-256 and row count before treating the export as a
complete census. The existing address/time-bin summary is bounded to 1,000,000 entries, about 115
addresses observed in every 10-second bin across a full day; sparse stationary traces consume fewer
entries. The report denominator remains position-bearing address/time bins, not all aircraft.
