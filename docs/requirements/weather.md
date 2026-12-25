# Weather on the scope (oa-wx)

Row w4-03. The finish line agreed on 8 December 2026: NEXRAD precipitation from public NOAA data drawn on the en route
scope, and six-level terminal weather drawn from the same source binned to the six levels, each with its age shown and a
notice when the feed is stale. The crate is `crates/oa-wx` (class `shell`: bytes in, plain values out, no I/O and no
dependency outside this repository); the display half is `crates/oa-display/src/core/weather.rs`, the frame records are
in `docs/interface/PRESENTATION_FRAME.md` 3.12, the texts are messages 753 to 758 and 779 to 782
(`docs/operations/messages.toml`), and
the real sample is `testdata/noaa-mrms/`.

Every test of this file names a break (a one-line change to the code it must catch) in its own comment.

- **OA-WX-001** The one product read is NOAA's MRMS merged reflectivity QC composite (`MergedReflectivityQCComposite_00.50`,
  GRIB2 discipline 209, category 10, number 0), as the file NOAA publishes: one gzip member holding one GRIB2 message of one
  field. Any other product, product template, or second field is refused by name. The two scope-side sources the finish line
  does not have are holes, stated here and nowhere hidden: the ASR-9 and ASR-11 weather channel (six-level terminal weather as
  the radar itself computes it) and ITWS (the terminal weather system's products) are not read, because their feeds are not
  public. Terminal weather here is the national mosaic binned to the six levels, not what a terminal radar or ITWS would show.
  - **Source.** AIM 7-1-12 (read on faa.gov on 21 December 2026, `https://www.faa.gov/air_traffic/publications/atpubs/aim_html/chap7_section_1.html`):
    "ARTCC facilities normally use a WARP [Weather and Radar Processor] to display a mosaic of data obtained from multiple
    NEXRAD sites"; the same section describes the ASR-9 weather channel (the Weather Systems Processor, which accesses "the
    weather channel capabilities of the existing ASR-9 radar") as a separate terminal source. MRMS is NOAA's public mosaic of
    the WSR-88D network (with Canadian and terminal radars), every two minutes, on `https://noaa-mrms-pds.s3.amazonaws.com`.
  - **Our own choice.** The product: the composite reflectivity (the highest echo in each column) is the field the levels
    are read from; one radar's Level III product is a polar patch that would need a mosaic of our own and a bzip2 decoder.
    MRMS adds radars that are not NEXRAD, so "NEXRAD precipitation" is satisfied by NOAA's mosaic that contains it, not by
    NEXRAD alone.
  - **Residual risk.** MRMS is not the data a controller's ERAM or STARS shows, and its quality control is NOAA's, not the
    FAA's. Nothing here says the picture equals the facility's.
  - **Tests.** `only_the_merged_reflectivity_qc_composite_is_read` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-002** The message is checked as a whole before any section is used: the `GRIB` indicator, edition 2, a length equal
  to the input's own and within 32 MiB, the `7777` end, sections 1, (2), 3, 4, 5, 6, 7 in that order and once each, and every
  section's length within the message. A section out of order, a second set of sections 3 to 7 (a second field), a missing
  data section and an impossible length are each a refusal of the whole file; nothing is passed on after one.
  - **Source.** WMO FM 92 GRIB Edition 2, section order and lengths (Regulation 92.1; the same rules `oa-grib2` holds).
  - **Our own choice.** 32 MiB: the CONUS composite is 2.1 MB, so about 15 times headroom.
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** A file that is well formed and wrong in its values is not caught here.
  - **Tests.** `the_indicator_edition_length_and_end_are_checked`, `a_message_longer_than_its_bound_is_refused_by_its_length_alone`,
    `sections_must_come_in_order_and_once`, `a_section_length_that_is_impossible_is_refused` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-003** The grid is template 3.0, a regular latitude and longitude grid scanned west to east, north to south
  (scanning mode 0), with both increments given and positive, angles in microdegrees, the last point agreeing with the
  increments to 10 microdegrees, no wrap past 180 degrees east or a pole, a count equal to the product of the sides, a side of
  at most 16,384 points and at most 32 Mi points (33,554,432). Anything else is refused with the number it refused.
  - **Source.** WMO GRIB2 template 3.0 and Code Table 3.2; the sample file's own grid (7,000 by 3,500 points of 0.01 degree,
    first point 54.995 N, 230.005 E).
  - **Our own choice.** The 10 microdegree tolerance: NOAA writes the last point rounded (the sample's is 1 and 2
    microdegrees from exact), and a whole row is 10,000. The point and side bounds.
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** A grid positioned a whole row wrong by NOAA itself would be drawn
    where it says it is.
  - **Tests.** `the_grid_template_scan_mode_and_angle_unit_are_the_products`, `the_grid_size_is_bounded_at_exactly_its_limits`,
    `the_last_point_must_agree_with_the_increments_to_the_tolerance`,
    `an_increment_that_is_zero_and_a_grid_past_a_pole_or_the_antimeridian_are_refused` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-004** The data are template 5.41 (PNG): the reference value a whole number, binary scale 0, decimal scale 1, 8 or 16
  bits, no bitmap, and a value count equal to the grid's, so a sample `X` is `(R + X) / 10` dBZ. A sample is one of the
  product's two codes (OA-WX-007) or a reflectivity from -40.0 to 100.0 dBZ; a file with any other value is refused, with
  the count of them. The PNG is greyscale of the
  grid's size and the packing's depth, not interlaced; every chunk's CRC-32 is checked, the first chunk is `IHDR` and the
  last `IEND`, `IDAT` chunks are consecutive, a critical chunk the profile does not use is refused and an ancillary one is
  skipped, the chunks are at most 65,536, the zlib header and Adler-32 are checked, the inflated size is exactly the image's
  and each row's filter is 0 to 4. A refused file changes nothing.
  - **Source.** WMO GRIB2 template 5.41; PNG specification (W3C, second edition) for chunks, filters and the CRC-32; RFC 1950
    and 1951 for zlib and deflate (through `oa-zip`).
  - **Our own choice.** The profile (greyscale only, 8 or 16 bits) is what MRMS writes; the chunk bound; -40 to 100 dBZ, as
    we hold no description of the product that gives its range (the sample's reflectivities are -28.0 to 56.5 dBZ).
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** The sample file covers the compressed streams NOAA writes, not every
    deflate encoder. A wrong value between the bounds is drawn as it is.
  - **Tests.** `a_value_that_is_neither_a_code_nor_a_reflectivity_refuses_the_file_with_the_count`,
    `the_packing_is_png_with_an_integral_reference_and_the_scales_the_product_uses`,
    `a_message_with_a_bitmap_is_refused`, `a_reference_value_other_than_the_products_is_applied_and_codes_are_by_value`,
    `eight_bit_samples_decode_too`, `each_png_filter_is_undone_on_its_own_rows_at_both_depths`,
    `a_one_row_image_and_a_one_column_image_decode`, `the_png_header_must_say_what_the_grid_says`,
    `the_png_chunk_structure_is_checked`, `a_png_chunk_that_fails_its_crc_or_is_cut_short_is_refused`,
    `the_zlib_stream_is_checked_in_its_header_size_and_adler32`, `a_flood_of_empty_chunks_is_stopped_at_the_chunk_bound`,
    `a_message_whose_image_is_replaced_is_checked_against_the_grid` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-005** Terminal weather is six levels from reflectivity. The boundaries the FAA states are exact: below 26 dBZ is
  LIGHT (level 1), 26 to 40 dBZ inclusive is MODERATE (level 2), above 40 to 50 inclusive is HEAVY (levels 3 and 4), above 50
  is EXTREME (levels 5 and 6). Ours, because the FAA gives only the pairs: level 3 ends at 46.0 dBZ inclusive, level 5 ends at
  57.0 inclusive, and a reflectivity below 18.0 dBZ is no level. The words of a level are the FAA's.
  - **Source.** JO 7110.65BB 2-6-4 (read in the document held at `openatca-data/raw/standards/faa-jo-7110-65bb`) and the
    Pilot/Controller Glossary entry WEATHER RADAR PRECIPITATION INTENSITY (`https://www.faa.gov/air_traffic/publications/atpubs/pcg_html/glossary-w.html`,
    read on 21 December 2026): "LIGHT (< 26 dBZ)", "MODERATE (26 to 40 dBZ)", "HEAVY (> 40 to 50 dBZ)", "EXTREME (> 50
    dBZ)"; 2-6-4e, "In STARS, correlate precipitation descriptors from subparagraph d as follows: 1. Level 1 = LIGHT 2.
    Level 2 = MODERATE 3. Levels 3 and 4 = HEAVY 4. Levels 5 and 6 = EXTREME".
  - **Our own choice.** 46 dBZ, 57 dBZ and 18 dBZ. To our recollection they are the National Weather Service video integrator
    and processor level boundaries; we do not hold that document, so they are marked ours and unsourced. A point at exactly a
    boundary the FAA states belongs to the band the FAA's "to" puts it in (26.0 and 40.0 are MODERATE; the real sample has
    11,975 points at exactly 26.0 and 559 at exactly 40.0).
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** The 3-to-4 and 5-to-6 splits and the floor may differ from STARS's; a
    controller reading level 3 against level 4 on this picture is reading our boundary.
  - **Tests.** `terminal_levels_change_at_exactly_the_faa_boundaries_and_ours`, `the_descriptors_are_the_faa_words_for_the_levels`,
    `the_real_file_has_the_level_counts_its_points_have_at_both_scopes` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-006** En route weather is three levels from the same reflectivity: MODERATE, HEAVY and EXTREME, never LIGHT. They
  are numbered 2, 4 and 6 (the terminal levels at which each descriptor starts), so a frame always carries the terminal
  numbering and a display colours by it.
  - **Source.** JO 7110.65BB 2-6-4 note, "Light precipitation is not displayed in ERAM"; 2-6-4g, "Describe the lowest
    displayable precipitation intensity as MODERATE. Describe the highest displayable precipitation intensity as HEAVY to
    EXTREME"; AIM 7-1-12, "En route ATC radar's Weather and Radar Processor (WARP) does not display light precipitation
    intensity".
  - **Our own choice.** Levels 2, 4 and 6 for the three descriptors; ERAM's own levels and colours are not public.
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** ERAM may draw HEAVY and EXTREME at other boundaries than ours.
  - **Tests.** `the_en_route_scope_shows_moderate_heavy_and_extreme_and_never_light`, `both_scopes_are_drawn_from_the_same_mosaic_at_their_own_levels`
    (`crates/oa-wx/src/tests.rs`).
- **OA-WX-007** The valid time is the observation time of section 1 (significance 3), exact in seconds and refused when the
  date or time does not exist (years 2000 to 2099). The decode counts every point: no coverage (MRMS's -999.0), no echo
  (-99.0) and reflectivity, which add up to the grid's points, and keeps the first two apart from each other and from any
  reflectivity, by value, whatever the reference value. A file whose production status says test is refused (1, 5, 7, 9, 11
  and 13).
  - **Source.** WMO GRIB2 section 1 and Code Tables 1.2 and 1.3 (the sample's status is 2, research products);
    the MRMS product's own two no-value codes, read from the sample file
    (-999.0 lies outside the radar network's coverage, -99.0 inside it).
  - **Our own choice.** The year range; naming the codes "no coverage" and "no echo" from where they lie in the sample.
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** If NOAA changes what a code means the names are ours to correct.
  - **Tests.** `a_small_message_decodes_to_every_point_the_grid_and_the_valid_time`, `the_two_no_value_codes_are_kept_apart_and_counted`,
    `the_valid_time_is_exact_at_the_ends_of_its_range_and_in_a_leap_year`, `a_time_that_does_not_exist_is_refused`,
    `a_reference_time_that_is_not_an_observation_time_is_refused`,
    `a_file_whose_production_status_says_test_is_refused` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-008** The `.grib2.gz` file is one gzip member, whole, with its CRC-32 and length right, inflated to at most 32 MiB
  and at a ratio of at most 8 beyond the first MiB; a second member, a cut file, a wrong CRC, a wrong method or magic and a
  file that inflates past the bound are refused.
  - **Source.** RFC 1952 (through `oa-zip`).
  - **Our own choice.** The size bound and the ratio.
  - **Residual risk.** A gzip file is read whole in memory (at most 32 MiB inflated).
  - **Tests.** `a_gzip_file_of_one_message_decodes_and_anything_else_is_refused`, `a_gzip_file_that_inflates_past_the_bound_is_refused`
    (`crates/oa-wx/src/tests.rs`).
- **OA-WX-009** The layer is the mosaic cut to a window (the points whose centres lie in it, edges inclusive), pooled in
  blocks of 4 by 4 source points (about 4.4 km), each block at the level of its highest point, so the level a controller
  must see is never smoothed away. The blocks are counted from the grid's north-west corner, are made once with the decode of
  the file, and are the same for every window. A block with no
  echo in which more than half of the points have no value is a no-coverage block (OA-WX-018), and any echo makes a block its
  level. A block that is neither is not drawn. A rectangle is the blocks it covers, edges half an
  increment outside the outer centres, and a block at the window's edge is clipped to the window's points and keeps its level.
  The window is first held to the grid and 64 points about it, so a wide view cuts the whole grid, and the layer states the
  area that leaves: what a view shows past it has no coverage and is marked so (OA-WX-018).
  - **Source.** JO 7110.65BB 2-6-4h: "highest available level of precipitation intensity within their area of jurisdiction is
    displayed" (quoted from the document held at `openatca-data/raw/standards/faa-jo-7110-65bb`).
  - **Our own choice.** The 4 by 4 block, and drawing the window cut as latitude and longitude rectangles.
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** A cell is drawn at the level of its highest point, so a block with one
    strong point is wholly that level, also where the window's edge cuts the point off: the picture overstates area, never
    intensity.
  - **Tests.** `one_rectangle_covers_a_flat_window_with_its_exact_corners`, `a_block_takes_the_highest_level_among_its_points`,
    `the_window_selects_the_points_whose_centres_lie_in_it_inclusive`, `the_window_cuts_rows_by_latitude_and_a_partial_block_is_clipped`,
    `the_real_file_makes_a_layer_at_both_scopes_that_loses_no_heavy_point`,
    `the_layer_is_the_same_without_the_samples` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-010** Blocks of one level along a row are joined into a run, and identical runs in the rows below into one
  rectangle, at most 16 blocks each way, so a frame carries rectangles and not points. Each rectangle is drawn as the box of
  its four projected corners. Up to block size 8 that box departs from the rectangle's true edges by at most 0.5 NM: a run is
  cut shorter where the lean of the meridians and the bow of the parallels would pass it, the lean taken from the display's
  centre when the caller gives it and from the window's whole span otherwise. Past block size 8 a run is one block and the
  departure is larger. For a window 600 NM across with the display at its centre the most it is:

  | display latitude | block 16 | block 32 | block 64 |
  |---|---|---|---|
  | 30 N | 0.53 NM | 1.07 NM | 2.20 NM |
  | 40 N | 0.75 NM | 1.50 NM | 3.05 NM |
  | 48 N | 0.98 NM | 1.96 NM | 3.95 NM |

  Blocks of 128 and 256 points, which only a view that does not fit at 64 has, depart by two and four times the last column.
  The box holds the whole true cell but for the bow of its
  south parallel, at most 0.03 NM (a run is at most 38 NM wide): weather may be drawn wider than it is, and is never left
  undrawn. The age row says `BLOCK n` past block 4 (OA-WX-014).
  - **Source.** None for the figures. The departure is geometry of the display's conformal projection.
  - **Our own choice.** 0.5 NM (about a pixel at a range of 250 NM), 16 blocks, block 8 as the last size that keeps it, and
    one block a run past it (joining coarse blocks would add departure to a picture that is already coarse).
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** At coarse block sizes weather is drawn up to the figures above away from
    the point that has it, and by up to the bow a south edge is drawn short. The 0.5 NM holds for cells within about
    360 / tan(latitude) NM east or west of the display's centre; farther out a run is one block and the departure larger.
  - **Tests.** `the_box_of_each_rectangle_holds_its_cell_and_departs_within_the_stated_figures`
    (`tools/oa-display-kit-reference/tests/weather.rs`), `past_the_run_factor_a_run_is_one_block_and_the_age_says_the_block`,
    `runs_are_longer_when_the_display_centre_is_given`, `runs_of_different_levels_or_spans_are_separate_rectangles`
    (`crates/oa-wx/src/tests.rs`).
- **OA-WX-011** A frame carries at most the cell budget of rectangles: by default 4,096 en route and 2,048 terminal, 8,192 at
  most. When a window needs more, the block size doubles (8, 16, 32, up to 256 points) until it fits, the highest level of
  each block kept. From 64 points on the no-coverage blocks are joined up to 4 by 4 whatever the departure (OA-WX-010) before
  the size doubles again, so their marks may reach over air that has data and are not missing from air that has none. No
  rectangle is ever left out: a window that does not fit at 256 points has no rectangle and no area the layer speaks for, so
  the map has the no-coverage pattern all over, and the words are `WX NOT SHOWN AT THIS VIEW, {age} MIN OLD` (message 784).
  - **Our own choice.** The budgets (about 180 kB and 90 kB of frame), the doubling and its end. The whole grid with
    64 points about it is 28 by 15 blocks of 256 points, 420 rectangles at most, so with the default budgets every window fits.
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** At the largest block size a rectangle is 256 points (about 285 km)
    across, all of it at the level of its highest point; the age row says `BLOCK 256`.
  - **Tests.** `the_block_size_doubles_until_the_cells_fit_the_budget`,
    `past_64_points_the_blocks_go_on_doubling_and_no_level_is_left_out`,
    `no_coverage_that_does_not_fit_is_joined_before_the_blocks_double_again`,
    `the_default_budget_is_4096_en_route_and_2048_terminal` (`crates/oa-wx/src/tests.rs`),
    `a_scattered_sheet_past_the_room_at_64_points_goes_on_doubling_with_every_hole_in_it`,
    `when_no_block_size_fits_no_picture_speaks_for_any_part_of_the_view` (`crates/oa-wx/src/hole_tests.rs`),
    `a_view_that_fits_at_no_block_size_is_marked_all_over_with_the_words` (`tools/oa-regional-session/src/weather_tests.rs`),
    `a_full_en_route_frame_fits_and_is_drawn_whole`,
    `the_whole_grid_is_cut_at_every_block_size_and_its_time_is_written_down` (`tools/oa-display-kit-reference/tests/weather.rs`).
- **OA-WX-012** A layer is current while its age (whole seconds from the valid time to the clock, never below 0) is at most the
  stale limit, 360 seconds, and stale one second after; a stale layer sends no rectangle at all and says its age, and no weather
  is drawn from an old file. The limit is configurable from 1 to 900 seconds.
  - **Source.** AIM 7-1-12 (21 December 2026): "There is a time delay between actual conditions and those displayed to the
    controller. For example, the precipitation data on the ARTCC controller's display could be up to 6 minutes old".
  - **Our own choice.** Treating 6 minutes as the limit past which the layer is withheld, not merely labelled; the 900 second
    ceiling, so a configuration cannot switch the rule off.
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** Within 6 minutes the weather may still be old by that much (the age is
    shown: OA-WX-014).
  - **Tests.** `a_layer_is_current_up_to_its_limit_and_stale_one_second_after` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-013** The clock and the configuration are checked: a valid time more than 120 seconds ahead of the clock is refused
  (up to 120 is age 0), a window must have area within plus or minus 90 degrees and 180 degrees, the stale limit is 1 to 900
  seconds and the cell budget 1 to 8,192; each refusal names what it refused.
  - **Our own choice.** Every number here.
  - **Hazard.** `HZ-WEATHER-001`.
  - **Tests.** `a_valid_time_ahead_of_the_clock_is_current_to_the_tolerance_and_refused_past_it`,
    `the_configuration_is_bounded_at_exactly_its_limits` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-014** The layer says its age on the scope: `WX ENROUTE MRMS {age} MIN OLD` or `WX TERMINAL MRMS {age} MIN OLD`
  (messages 753 and 754) in whole minutes rounded down, with `BLOCK {n}` after it when the block size is over 4, `WX STALE {age} MIN OLD, NOT DRAWN; REPORT TO TECHNICIAN` past the
  limit (755), and `WX NOT RECEIVED, NOT DRAWN; REPORT TO TECHNICIAN` while none has arrived (756), with no cell in the last
  two.
  - **Our own choice.** The wording; the technician action, because no facility procedure for a weather feed is known to us.
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** A minute is the finest age shown.
  - **Tests.** `a_layer_with_nothing_received_says_so_and_draws_nothing`,
    `the_age_is_shown_in_whole_minutes_rounded_down_in_the_words_of_the_message_table` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-015** The engine holds the last good file and the clock between frames. A refused file (one that does not decode or
  is too long) is reported as `WX FILE REFUSED: {reason}; REPORT TO TECHNICIAN` (message 758) with the refusal's own words,
  or, while a good file is held, with that file's age and `LAST GOOD {age} MIN OLD` in the age row's place; the good file
  stays drawn until it is stale. What the row says of the view, `BLOCK {n}` and `WX NO COVERAGE`, stays behind a refusal; a
  reason too long for the row is cut. A file whose valid time is not after the held one's is passed over, counted, and changes
  nothing. A file is judged by the clock of the frame that first shows it, not by that of the frame before, so one that is due
  at this cutoff is taken at this cutoff; at most two wait for a frame, and one that is refused does not cost the other. A view
  the held file cannot be cut to (no source point in it, or too much for any block size) says `WX NOT SHOWN AT THIS VIEW, {age}
  MIN OLD` (message 784) in a header that says there is none to show and has the age, not that the window is outside the grid;
  it refuses nothing and keeps the file, which is drawn again when the view allows. The age never goes back: the
  feed adds up the forward movement between clock readings, so after a clock steps back the data goes on ageing, and its age
  is never less than the time since its valid time. A new window or display centre cuts the held file again.
  - **Our own choice.** The wording, keeping the last good file, and counting forward movement rather than trusting a reading.
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** A clock that steps forward and back adds the step to the age for good,
    which withholds weather early until the next file and never shows it as newer than it is.
  - **Tests.** `a_refused_file_is_reported_with_the_reason_in_the_refusals_own_words`,
    `a_refused_file_leaves_the_last_good_one_drawn_and_is_said`, `an_older_file_does_not_replace_a_newer_one`,
    `a_view_the_held_file_cannot_be_cut_to_says_so_keeps_it_and_shows_it_again`, `a_view_wider_than_the_bound_cuts_the_whole_grid`,
    `a_refusal_keeps_the_block_size_and_no_coverage_in_sight`, `the_age_of_a_file_never_goes_back_with_the_clock`,
    `the_same_file_turns_stale_at_the_limit_with_no_new_file`, `a_file_that_came_before_any_clock_reading_is_judged_at_the_first`,
    `a_new_window_cuts_the_held_file_again`, `a_file_is_judged_by_the_clock_of_the_frame_that_first_shows_it`
    (`crates/oa-wx/src/tests.rs`), `a_file_that_comes_due_in_the_middle_of_a_run_is_shown_and_replays`
    (`tools/oa-regional-session/tests/weather_session.rs`).
- **OA-WX-016** The layer is published in the presentation frame as one record of kind 13 (age, limit, a count of rectangles left
  out, which this engine always gives as 0, block size,
  valid time, product `MRMSCREF`, source `NOAA`, the words), for a layer that shows weather one record of kind 15 (the
  four edges of the area its rectangles speak for), and one record of kind 14 for each rectangle (level 1 to 6,
  or 7 for no coverage, and the four edges). The frame decoder refuses a layer that shows weather without its area, a second
  area, one after a rectangle or after a header that shows none, a second header, a mode or freshness out of range, a negative age, a
  limit below 1, a level outside 1 to 7, a rectangle after a stale or empty header, after a current header whose age is not
  from 0 to its limit, or after one saying the window is outside the grid, an odd level (1, 3, 5) in an en route layer, a rectangle with no area or outside the globe, a record with vertices, and more than
  8,192 rectangles.
  - **Our own choice.** The record layout (`docs/interface/PRESENTATION_FRAME.md` 3.12).
  - **Hazard.** `HZ-WEATHER-001`.
  - **Tests.** `the_layer_is_published_as_one_header_and_one_record_a_rectangle`,
    `the_records_survive_the_wire_and_the_decoder_refuses_malformed_ones` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-017** The real file, NOAA's `MRMS_MergedReflectivityQCComposite_00.50_20261220-235842.grib2.gz` (URL, date and
  SHA-256 in `testdata/noaa-mrms/README.md`), decodes to the counts and points an independent read of it gave (24,500,000
  points of which 8,274,490 no coverage, 13,896,194 no echo and 2,329,316 reflectivity), its terminal level counts and its
  en route level counts.
  - **Tests.** `the_real_noaa_file_decodes_to_the_counts_and_points_read_from_it_independently`,
    `the_real_file_has_the_level_counts_its_points_have_at_both_scopes` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-018** No coverage is never drawn as clear. A block with no echo in which more than half of the points have no value
  is a no-coverage cell (level 7), drawn as a dim outline that no level uses, with `NO COV` in the legend; any echo in a block
  wins over missing points around it. This is judged at the 4-point block and carried up: a larger block with no echo that
  holds one no-coverage block of 4 points is no coverage, so a hole is not lost as the range grows. A gap that holds a square
  of 5 by 5 points without a value has more than half of some 4-point block in it wherever it lies, and is always marked. What
  can be blank, at any range and any block size, is a strip up to 4 points wide (2.4 NM), however long it is, or a rounder gap
  of up to 32 points, 6 across (3.6 NM): 6 by 6 without its corners, centred where four blocks meet, has 8 of 16 points in
  each. No round gap of more than 32 points can be blank, and no circle without data wider than 4.0 NM on the ground from 20 to
  55 degrees north, where the product lies. A point of the window outside the product's grid is a point without a value. The layer
  states the area its rectangles speak for, the display marks everything it shows past that area with the no-coverage pattern
  (OA-DSP-187), and so at any range and centre a gap that holds 5 by 5 points is under a mark or an echo. A
  window wholly outside the grid has the pattern over the whole map and says `WX NO COVERAGE` (message 781); a layer that is
  stale, was never received, or cannot be cut to the view has it too, with its own words. A point with no echo is never drawn
  as a level.
  - **Source.** The product's two codes (OA-WX-007).
  - **Our own choice.** More than half of the 4-point block, the outline, the pattern and the words.
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** A 4-point block with up to half of its points missing and no echo is
    drawn blank, so a strip up to 4 points (2.4 NM) wide, however long, and a round gap of up to 32 points, 6 across (3.6 NM),
    can go unshown, and so can a larger area in which no block has lost more than half of its points. Blank is not a statement
    that the air is clear. At a large block size a mark covers a whole block for one hole of 5 points in it, so more is marked than
    has no data; and a hole in a block that has an echo is under the colour of the echo's level, not under a mark. An en
    route scope is blank where
    precipitation is LIGHT, as the FAA's is (OA-WX-006).
  - **Tests.** `points_with_no_value_and_points_with_no_echo_are_never_drawn`,
    `a_block_of_mostly_missing_points_is_no_coverage_and_any_echo_wins`,
    `outside_the_grid_is_no_coverage_and_a_window_wholly_outside_says_so`,
    `a_view_wider_than_the_bound_cuts_the_whole_grid` (`crates/oa-wx/src/tests.rs`),
    `a_hole_past_the_stated_size_is_seen_at_every_place_and_every_block_size`,
    `the_largest_round_gap_that_can_be_blank_is_32_points`,
    `a_round_gap_of_32_points_is_blank_at_the_one_place_in_16_and_marked_with_a_point_more`,
    `a_hole_centred_on_a_line_or_a_corner_between_blocks_is_seen`,
    `no_hole_past_the_stated_size_is_unseen_in_pictures_drawn_at_random`,
    `no_hole_of_the_real_file_past_the_stated_size_is_unseen` (`crates/oa-wx/src/hole_tests.rs`),
    `every_hole_wider_than_the_stated_size_has_a_mark_on_the_scope`,
    `a_place_deep_in_no_data_is_under_a_mark_at_every_range`,
    `what_has_no_data_is_marked_at_every_range_and_what_has_data_is_not`,
    `the_map_is_marked_while_no_weather_is_shown_and_not_when_it_is` (`tools/oa-regional-session/src/weather_tests.rs`).
- **OA-WX-019** Both scopes are drawn from the same mosaic: the same grid, valid time and age, at their own levels (terminal 1
  to 6, en route 2, 4 and 6), each with its own words.
  - **Tests.** `both_scopes_are_drawn_from_the_same_mosaic_at_their_own_levels` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-020** The same inputs (mosaic, configuration, clock) give the same layer and the same frame bytes; the crate reads
  no file, clock or environment and uses no dependency outside this repository.
  - **Tests.** `the_same_inputs_give_the_same_layer_and_the_same_bytes` (`crates/oa-wx/src/tests.rs`).
- **OA-WX-021** The session draws weather when a run is given a directory to watch (`--weather DIR`, with
  `--weather-mode en-route|terminal`, en route by default), and not otherwise: without it no frame, log or memory bound
  changes. The settings are a logged setup record.
  - **Nothing here fetches the files:** no program of this repository downloads weather, so until something else puts new files
    in the directory the scope says `WX NOT RECEIVED` or `WX STALE`.
  - **Training.** A training session refuses `--weather`, and a weather record in its log, with the reason in the refusal: the
    weather is real, and simulated traffic drawn over it would be read as real (OA-TRN-005).
  - **Which file.** A thread of its own lists the directory at each cutoff, keeps the 8 newest product names (ending
    `.grib2.gz`, dated no more than 120 seconds past the cutoff; newest by the time in the name, a name with none last) and
    takes the newest not yet taken. A file that does not decode may still be being written: it is looked at again at each
    cutoff, and refused only when its length and time of change have stayed the same for two looks. A file taken before is
    read again when either changes, and taken again when its bytes differ, so a fixed name such as `latest.grib2.gz` works.
    A file older than the newest taken that decodes is not taken: by the time its name states, or by its valid time when its
    name states none. A file that is refused or too long does not cost the older ones, which are taken at the next cutoffs. A directory or file that cannot be read is
    stated on the scope at the next frame (messages 785 and 786), and so is the end of the thread.
  - **The log and the store.** The log record of a file holds its length, its SHA-256 and whether it was stored. The bytes
    go once, under that digest, into the directory `<log>.weather` beside the log, at most 2 GiB. Every file stays until its
    room is needed for a new one; then the oldest go first, and only files the store wrote in this run and that still have
    the bytes it wrote; one that cannot be removed is tried again. A store with no room even so, or that cannot be written, is stated on the scope while that file is
    shown, and the log goes on. A file is written under a name of its own ending in `.part` and renamed; one of that kind the
    store did not write is left as it is.
  - **The engine.** The thread reads, hashes, stores and decodes, and the engine is given the decoded grid before the record
    of the file. A recorded session waits for the thread at each cutoff; a live console never does, and takes what it has
    finished, so a file shows a cutoff or more after it was seen. The layer's making and drawing are pieces of the frame's
    work list, safety, after tracking and the alerts (OA-REG-117).
  - **Replay.** A replay reads each file from the store, or from the store of a log that wrote the files before (OA-REG-109),
    checks its SHA-256 and decodes it, and needs no directory. One that
    is missing or wrong is named in the report and not drawn; every track, alert and state digest is still compared, and the
    frame, pixel and control digests are not from that record until a later file is shown, from which frame on they are again.
    A spare rebuilt from the log does the same and names each missing file in its result (`weather_missing`).
    For this the state digest of a run that draws weather
    leaves out what the draw measured of the picture; a run without weather digests its state as before.
  - **The window** is the bounds of the positions under the edge of the display's map area, by the display's own projection,
    and follows the range and centre.
  - **Source.** None. The interface is ours.
  - **Our own choice.** A directory and not a fetcher (the program opens no connection), one file a cutoff, the bounds above.
  - **Hazard.** `HZ-WEATHER-001`. **Residual risk.** A fetcher that stops leaves the layer to go stale, which is shown. The
    store holds 1,041 files of the sample's size, 34 hours at one every two minutes, so a replay of a longer session names the
    older files as not in the store and has no picture until the first that is; its tracks, alerts and states are still
    compared. After an incident the store has to be copied with the log. Files an earlier run left in the
    directory count against the 2 GiB and are not removed. A file missing from the store cannot be read for its valid time: if
    the data of the next one in the log are older although its name states a later time, the session passed that one over and
    the replay shows it, and reports a difference. Cutting the blocks to the window takes time on the engine's thread at a new file and at a change of view.
  - **Tests.** `the_session_shows_the_sample_ages_it_keeps_it_past_a_refusal_and_drops_it_when_stale`,
    `without_weather_a_session_publishes_no_weather_record_and_takes_no_file`,
    `the_weather_records_come_back_from_the_log_as_they_went_and_hold_no_bytes`,
    `a_trouble_of_the_input_is_on_the_scope_at_once_and_goes_when_it_ends`,
    `the_sessions_window_holds_the_corners_and_edge_midpoints_of_its_map`,
    `a_training_session_takes_no_weather_from_its_log_either`,
    `the_memory_weather_takes_is_named_and_a_session_without_it_takes_none`,
    `a_view_over_the_antimeridian_or_a_pole_takes_every_longitude`,
    `the_weather_work_is_on_the_list_and_runs_after_tracking_and_the_alerts`, `a_mode_without_a_directory_is_refused`
    (`tools/oa-regional-session/src/weather_tests.rs`), `the_time_in_a_file_name_is_read_exactly`,
    `the_watch_takes_the_newest_due_file_by_the_time_in_its_name_once`, `a_directory_of_many_names_still_gives_the_newest`,
    `a_file_still_being_written_is_looked_at_until_it_is_whole_or_has_settled`,
    `a_fixed_name_is_read_again_when_it_changes_and_an_older_time_is_not`,
    `a_file_older_than_the_newest_taken_is_not_given_when_it_comes_late`,
    `a_file_over_the_bound_does_not_cost_the_good_one_before_it`,
    `a_fixed_name_beside_a_good_file_is_read_and_not_taken_for_read`, `a_store_file_that_cannot_be_removed_is_tried_again`,
    `a_directory_or_a_file_that_cannot_be_read_is_stated_at_once_and_once`,
    `a_file_longer_than_the_bound_is_named_by_its_length_alone`,
    `the_store_holds_each_file_once_by_digest_checks_it_and_is_bounded`,
    `the_store_keeps_every_file_until_its_room_is_needed_and_then_drops_its_oldest`,
    `a_part_file_the_store_did_not_write_stays_as_it_was`,
    `a_file_the_store_cannot_take_is_shown_and_marked_not_stored`,
    `a_live_watch_never_waits_and_says_when_its_thread_has_ended`
    (`tools/oa-regional-session/src/weather_watch_tests.rs`), `the_weather_flags_are_taken_once_and_only_by_a_command_that_runs`
    (`tools/oa-regional-session/src/main.rs`), `a_session_with_weather_replays_from_its_log_with_the_directory_gone`,
    `a_file_that_comes_due_in_the_middle_of_a_run_is_shown_and_replays`,
    `the_pictures_are_compared_again_from_the_next_file_after_a_missing_one`,
    `a_training_session_given_weather_refuses_it_with_why_and_starts_nothing`,
    `the_console_takes_the_weather_flags_and_an_operated_session_replays_with_its_weather`
    (`tools/oa-regional-session/tests/weather_session.rs`), `a_file_that_could_not_be_had_is_lost_until_a_later_one_is_held`
    (`crates/oa-wx/src/tests.rs`).
