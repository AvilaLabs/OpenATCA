# NOAA MRMS composite reflectivity sample

`MRMS_MergedReflectivityQCComposite_00.50_20261220-235842.grib2.gz` is one file of NOAA's Multi-Radar
Multi-Sensor (MRMS) system: the merged reflectivity quality-controlled composite, as NOAA publishes it on its
public open data bucket (`noaa-mrms-pds`, no sign-in or fee). It is a product of a United States agency; the
bucket states no licence for it and we record none. The file is kept here as fetched, unchanged.

- **URL.** `https://noaa-mrms-pds.s3.amazonaws.com/CONUS/MergedReflectivityQCComposite_00.50/20261220/MRMS_MergedReflectivityQCComposite_00.50_20261220-235842.grib2.gz`
- **Valid time.** 2026-12-20 23:58:42 UTC (the observation time in the file's section 1 and in its name).
- **Fetched.** 21 December 2026, with `curl`, 2,061,770 bytes.
- **Contents.** One GRIB2 message of 2,116,328 bytes: the conterminous US on a 0.01 degree grid
  (7,000 by 3,500 points, 54.995 N 129.995 W at the north-west corner), packing template 5.41 (PNG, 16 bits),
  discipline 209, category 10, number 0. 24,500,000 points: 8,274,490 outside coverage (-999.0), 13,896,194
  covered with no echo (-99.0) and 2,329,316 reflectivities, 56.5 dBZ at the highest.
- **SHA-256.** The file: `0c7f06aa27afb0250acea7bf4186183c2fc5e97634edf816094d9bde692b2ce6`. The message
  inside it: `5d0e54c78fc61520573b81602aa01109ab9f4b0a83ee300a3f782fe3a6a77ced`.
- **Why it is here.** `crates/oa-wx/src/tests.rs` (`the_real_noaa_file_decodes_to_the_counts_and_points_read_from_it_independently`
  and `the_real_file_has_the_level_counts_its_points_have_at_both_scopes`) decodes it, so the decoder is held to a real
  file (real deflate streams, all five PNG filters, the product's own rounding of the last point) and not only to the
  files the test encoder writes. The counts those tests state were read out by a second decoder written separately in
  Python (zlib and a hand-written unfilter).
- **Not FAA data.** It is a public NOAA product. No FAA, SWIM or sealed-day data is in this directory.
