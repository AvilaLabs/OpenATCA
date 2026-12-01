# `oa-notam`

This crate decodes the documented FAA FNS AIXM 5.1 profile into flat NOTAM rows: event fields,
feature time slices, retained designators and airport indicators, and polygon geometry. Feature
order and per-object associations are kept. A concrete end is retained even when the NOTAM
effective end is `PERM`.

The output has a stated capacity for rows, text, polygons and vertices. The default constructor
reserves sixteen feature records per row as a memory-sizing budget, not an AIXM occurrence limit;
callers can set a larger total feature capacity. Reaching a capacity is a refusal that leaves the
output unchanged.

It does not encode or publish NOTAMs, provide SWIM transport, or implement general AIXM.
See the [NOTAM API proposal](https://github.com/AvilaLabs/OpenATCA/blob/main/docs/core-api/formats/aixm-notam.md).

**Tier: Preview.** The proposed external package name in Cargo metadata is not reserved or
published.
