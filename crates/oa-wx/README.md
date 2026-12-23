# `oa-wx`

This crate decodes one public NOAA product, the MRMS merged reflectivity QC composite (GRIB
edition 2, grid template 3.0, packing template 5.41, PNG), and turns it into the weather layer of
the scope: six levels for a terminal scope, the three levels above light for an en route scope,
each with its age and a stale notice. It is not a general GRIB2 or PNG decoder. The requirements
are `OA-WX-001` to `OA-WX-021` in `docs/requirements/weather.md`.

The ASR-9/11 weather channel and ITWS are holes: their feeds are not public, so nothing here
reads them.
