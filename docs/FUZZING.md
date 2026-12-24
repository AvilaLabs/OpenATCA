# Fuzzing

Coverage-guided fuzzing (libFuzzer, through `cargo-fuzz`) of the byte-level decoders searches
for inputs the hand-written tests did not anticipate. OA-GEN-004 requires that no parser panics on
any input. Fuzzing searches for a counter-example to that requirement without relying on anyone
having imagined it.

## The dependency exception

The project has zero external crates (RULESET F6, OA-GEN-002). Fuzzing needs a libFuzzer entry
point, and writing one ourselves is not sensible (it is the C++ LLVM runtime plus its glue). The
one exception, decided by the project owner:

- The only helper crate is `libfuzzer-sys`, and it lives only in `fuzz/`.
- `fuzz/` is its own Cargo workspace (`[workspace]` in `fuzz/Cargo.toml`) and is listed in the root
  workspace's `exclude`. `cargo build`, `cargo test` and `cargo clippy` at the root never see it.
- No shipped crate depends on it. The fuzz crate depends on ours (by path), never the reverse.
- `fuzz/Cargo.lock` is committed, so the exact versions are pinned and reviewable.

Everything in `fuzz/Cargo.lock` that is not one of our crates (10 packages; `libfuzzer-sys` pulls
the rest in, `arbitrary` is a non-optional dependency of it):

| Package | Version | Why it is there |
|---|---|---|
| libfuzzer-sys | 0.4.13 | the harness, builds the bundled libFuzzer |
| arbitrary | 1.5.0 | required by libfuzzer-sys; our targets take raw bytes and do not use it |
| cc | 1.11.2 | libfuzzer-sys build script (compiles libFuzzer) |
| find-msvc-tools | 0.1.15 | build dependency of `cc` |
| shlex | 2.0.1 | build dependency of `cc` |
| jobserver | 0.1.35 | build dependency of `cc` |
| libc | 0.2.191 | `jobserver` |
| getrandom | 0.4.3 | `jobserver` |
| cfg-if | 1.0.5 | `getrandom` |
| r-efi | 6.0.0 | `getrandom` (UEFI targets only, not built on Linux) |

The fuzz binaries are test tools. They are never built into a release artifact.

## Layout

```
fuzz/Cargo.toml          own [workspace]; path dependencies on the oa-* crates
fuzz/Cargo.lock          committed
fuzz/fuzz_targets/*.rs   one target per decoder entry point
fuzz/seeds/<target>/     small synthetic seeds, safe to commit
fuzz/make_corpora.py     builds the local corpora from the raw data (stays out of the repo)
```

Corpora and crash artifacts live outside the repository, because the real samples are not ours to
redistribute (the ASTERIX captures are GPL-2.0, adsb.lol is ODbL, the rest has its own terms) and
the repository carries only code under its own licences:

```
$OPENATCA_DATA/fuzz/<target>/corpus/       grows as libFuzzer finds new coverage
$OPENATCA_DATA/fuzz/<target>/artifacts/    crashes, timeouts, OOMs, slow units
$OPENATCA_DATA/fuzz/<target>/fuzz-0-<secs>.log   the libFuzzer log of the last run
```

## Running

Needs `cargo-fuzz` and a nightly toolchain (the sanitizer flags are nightly only). The first build
compiles libFuzzer; later ones are incremental.

```
cd fuzz
export OPENATCA_DATA=/path/to/openatca-data
python3 -I make_corpora.py                       # once, to fill the corpora
T=asterix                                        # one of the targets below
mkdir -p $OPENATCA_DATA/fuzz/$T/artifacts
CARGO_BUILD_JOBS=1 cargo +nightly fuzz run $T $OPENATCA_DATA/fuzz/$T/corpus -- \
  -artifact_prefix=$OPENATCA_DATA/fuzz/$T/artifacts/ \
  -rss_limit_mb=2048 -max_total_time=900 -jobs=1 -workers=1
```

To replay one input (a crash from `artifacts/`) under the sanitizers:
`cargo +nightly fuzz run $T path/to/input`. To shrink it: `cargo +nightly fuzz tmin $T path/to/input`.
To reduce a corpus that has grown large:
`fuzz/target/x86_64-unknown-linux-gnu/release/$T -merge=1 new_dir corpus_dir`.

The fuzz profile keeps `overflow-checks = true` (as the workspace release profile does) and
cargo-fuzz adds debug assertions and AddressSanitizer, so an arithmetic overflow, a slice index out
of range or an assertion is a finding, as is a timeout, an out-of-memory (2 GiB RSS limit) or a
memory error.

## In CI

The `fuzz-smoke` job in [after-land.yml](../.github/workflows/after-land.yml) runs every target for 60 seconds
from the committed seeds, in five shards, with a 2 GiB RSS limit
(`.github/scripts/run_fuzz_shard.py`). A smoke
run shows that each target builds and runs. It is not a campaign.

The job is switched off at this stage (24 Dec 2026, `if: false`): no fuzzing runs until the open rows are
done. When it is on, it runs on every push to main and nightly.

## Targets

Every target takes raw bytes into the public decoder and must never panic. A refusal with a typed
error is the correct outcome for bad input and is not a finding. Where a decoder keeps state
(the XML parser tables, the row tables) it is built once per process and reused, as in production.

| Target | Entry points | Notes |
|---|---|---|
| `asterix` | `oa_asterix::decode_block`, `decode_stream`, then `encode_block` of every decoded block | categories 21, 48, 62 and the generic block walker |
| `adsb-payload` | `oa_adsb::decode_payload_lenient`, `decode_payload`, then `reports_row` | the OAF1 history payload |
| `adsb-trace` | `oa_adsb::decode_trace` (readsb / adsb.lol trace JSON), with the ZAU box and with a keep-everything filter | this is the bytes-to-row entry for readsb rows; there is no separate row decoder |
| `feed-frame` | `oa_feed::FrameReader` push/next/finish | whole input and 7-byte chunks, so the resynchronising path and partial frames are both exercised |
| `grib2` | `decode_stream`, `inspect_stream`, `decode_message` | decode_stream runs template 5.40 through `oa-j2k` as well |
| `j2k` | `oa_j2k::decode` | JPEG 2000 codestreams |
| `tiff` | `oa_tiff::read_geotiff` | classic TIFF / GeoTIFF; there is no separate `open` |
| `xml` | `oa_xml::Parser::parse`, then namespace resolution of every element | default limits |
| `sha256-paths` | `oa_sha256_ni::sha256` and `oa_sha256_ni::hasher` (the SHA extensions where the CPU has them) against `oa_sha256::Sha256::new` (always the portable rounds), whole and split at a byte of the input; with `OA_REQUIRE_SHA_NI=1` it fails on a CPU that lists `sha_ni` and is not on the extensions path | one seed (`abc`) |
| `tbfm` | `oa_tbfm::decode_bytes` and `decode_doc_prefix`, then `row_at` | |
| `tfms` | `oa_tfms::decode_bytes` and `decode_doc_prefix`, then `flight_at` | |
| `radar-cat048` | `oa_track::cat048::cat048_to_plots` | four header bytes (the one site's SAC and SIC, a window choice, the clock's hour), then raw CAT048 bytes; every record must be a plot or counted under one refusal, and every plot must pass the tracker's own check |
| `fixm` | `oa_fixm::Decoder::decode` and `decode_prefix` | SFDPS messages |
| `stdds` | `oa_stdds::parse_message` with no window and with the sealed window | TAIS and ASDE-X messages |
| `tar` | `oa_tar::TarReader` `next_entry` / `read_entry_to_vec` | |
| `zip` | `oa_zip::Archive::parse_with_limits` (default and tight limits), `extract_entry`, `is_safe_path` | |
| `gzip` | `oa_zip::GzipReader`, `oa_zip::Inflater`, `oa_zip::inflate` | gzip members and raw DEFLATE, 64 MiB output cap |
| `awc` | `oa_awc::parse_metar` over the whole input, then `finalize_metar` | METAR is the only AWC product the product reads |
| `json` | `oa_json::parse`, then every node accessor | the parser under `oa-awc` and `oa-adsb` |
| `csv` | `oa_csv::Reader` (header, every record, every accessor), once with a `BufReader` capacity of 1-64 bytes taken from the first input byte and once with the default capacity | asserts the two give the same header, records and error, so BOM and record handling cannot depend on buffering |
| `arinc424` | `oa_arinc424::parse_bytes` and `parse_reader` (7-byte buffer), the file accessors on the result, `parse_record` and `record_meta` on each line (as is and padded to 132 bytes), `parse_lat`, `parse_lon`, `parse_path_terminator`, `parse_cycle` | |
| `nasr` | first byte selects a parser: airports, runway ends, fixes, navaids, airway bases and segments, airways, ARB base and boundaries, class airspace, STAR/DP bases, airports and procedures, `parse_schemas`, `validate`; the rest is the CSV (form feed between files for the multi-file parsers) | every parser takes a `BufRead`, so the byte entry is the public one |
| `notam` | `oa_notam::decode_bytes`, then every row accessor, plus the `scalar` field parsers on the raw bytes | |
| `nam` | `oa_nam::frame::read_header`, `unframe`, `parse`, `parse_tolerant`, then `encode` of every accepted message (byte-exact for `parse`, re-parse for `parse_tolerant`) | NAM ACC-to-ACC messages; seeds are the ICD examples |
| `mva` | `oa_mva::load_message`, then the model accessors and every query (`sectors_containing`, `min_altitude_at`, `min_altitude_with_sub`, `sector_distance_nm`, `sectors_within_radius`) at a vertex of the chart | |

The sealed-window oracles (OA-SEAL-014): the `fixm`, `notam`, `tbfm`, `tfms` and `stdds` targets decode each
input twice, with the window empty (`DropWindow::empty_for_tests_and_fuzz`) and with the sealed window
(`DropWindow::sealed`), `decode` and `decode_prefix` where the decoder has both. They assert that no row the
sealed decoder keeps has an observation time in the window, and that a document the sealed decoder did not drop
decodes exactly as with no window (same result, same rows). `fuzz/seal_times.dict` holds the time names and the
window edges (`-dict=fuzz/seal_times.dict`), and the `seal` seeds of each of the five targets carry in-window and
edge times of the widened window (the listed one less and plus 15 minutes), fractions of 4 to 9 digits, long padding and
actual-event times (made-up values, from the tests' own fixtures). The oracles also cover the actual-event times of the
rows (fixm `dep_actual_ms`; TFMS out, off, on, in, runway, gate and boundary times).

Not fuzzed: `oa-dof`, `oa-airspace`, `oa-replay`, `oa-iwxxm`, and the crates that decode no
external input.

## Seed corpora

| Target | Seeds (local corpus only unless noted) |
|---|---|
| nam | The Rev G example messages, bare and framed, and one with the printed spacing (committed, `fuzz/seeds/nam`) |
| asterix | committed (`fuzz/seeds/asterix`): 23 valid blocks and streams and 23 refused ones. The valid ones are the hand-built CAT021, CAT048 and CAT062 records of the `oa-asterix` tests (byte derivations in `tests/handbuilt.rs`), the untyped-item and typed-item records of `tests/common`, FSPEC variants, reserved-expansion and special-purpose items, and a three-category stream; the refused ones are the refusal cases of `tests/refusal.rs` and `tests/findings.rs` (block length, FSPEC, unknown slots, compound items, truncation). Locally, the GPL-2.0 captures in `raw/asterix-samples`, split into packets and blocks, never committed. |
| adsb-payload | synthetic payloads (committed) |
| adsb-trace | committed (`fuzz/seeds/adsb-trace`): 17 accepted traces, 3 accepted with refused rows (`rowbad-`) and 12 refused whole (`bad-`), all built from the `oa-adsb` decode tests: every row flag, altitude form and source type, old 7 to 9 column rows, the aircraft object at its limits and with malformed minor fields, box edges, non-ICAO and reserved addresses, and the structural errors. No adsb.lol data is committed (ODbL). Locally, 232 real adsb.lol trace files (ODbL), from the first part of the 2026-11-13 archive. |
| feed-frame | real frames and five-frame runs from the SWIM recordings, plus one synthetic stream (committed) |
| grib2 | the ecCodes and NCEP files in `raw/grib2-testdata`, whole and split into messages |
| j2k | committed (`fuzz/seeds/j2k`): 20 codestreams that decode (the two frozen streams of the `oa-j2k` tests, and others made with the test encoder: sizes from 1x1 to 64x64, 1 to 16 bit, signed, image origin, layers, small and wide code blocks, constant and extreme images, an informative marker, Psot of zero) and 35 refused ones (unsupported markers, COD, SIZ, SOT and quantization fields set outside the profile, truncation, trailing bytes, damaged packets). Locally, the JPEG 2000 section-7 bodies cut out of the template 5.40 messages above. |
| tiff | synthetic GeoTIFFs (committed): little and big endian, raw and deflate |
| xml | SWIM messages of each kind (TBFM, TFMS, SFDPS, FNS) and five synthetic documents (committed) |
| tbfm | committed (`fuzz/seeds/tbfm`): messages that decode (each section kind, all five in one flight, every message class, `air` change types, comment and CDATA split text, unknown elements) and refused ones (namespace, root, XML, field and consistency errors, truncation); built from the made-up fixtures of the `oa-tbfm` tests |
| tfms | committed (`fuzz/seeds/tfms`): documents that decode (every flight message type and every flow message type, mixed documents, status and empty documents) and refused ones (root, namespace, XML, field errors, DOCTYPE, truncation); built from the made-up fixtures of the `oa-tfms` tests |
| fixm | committed (`fuzz/seeds/fixm`): SFDPS documents that decode (message sources TH, HZ, FH, AH, OH, DH, CL, BA and LH, several messages, an empty collection) and refused ones (whole-message rejections, field errors, other roots, non-XML, truncation); built from the made-up fixtures of the `oa-fixm` tests |
| tbfm, tfms, fixm (local) | real messages from the SWIM recordings, never committed |
| tar, zip, gzip | synthetic archives from Python's standard library (committed) |
| awc | committed (`fuzz/seeds/awc`): 9 METAR files: 4 accepted fixtures from the `oa-awc` tests, one excerpt of three reports from the public-domain AWC file of 2026-11-14 (`metar-real-*`, accepted), and 4 refused (empty file, wrong top level, mixed records, truncation). Locally, the METAR files in `raw/awc`. |
| json | committed (`fuzz/seeds/json`): 32 documents that parse and 46 refused, written from the RFC 8259 grammar and examples (escapes, surrogate pairs, number forms, depth 64 and 65, duplicate keys, a trace-shaped object) and not copied from any suite. Locally, the JSONTestSuite files, adsb.lol traces and AWC files. |
| csv | synthetic files (committed; the first byte is the buffer capacity); locally, four chunks (header plus up to eight rows) of each NASR CSV file with a random capacity |
| arinc424 | synthetic files (committed): the crate's fixture record layouts with the airport identifiers and names replaced, in files with a matching header count; locally, 400 chunks of 1-30 consecutive records of the real CIFP under its real header with the count patched |
| nasr | synthetic files (committed): a structure file, a structure plus data file, fixes (valid and hostile), STAR base, and the STAR and DP families as three files; locally, chunks of every parsed NASR file (header plus 1-40 rows), the STAR and DP triples, the airway pairs, every structure file and structure-plus-data pairs |
| notam | synthetic messages (committed), built from the made-up fixture of the `oa-notam` tests, and `seal-*` ones with the issue and cancel times at the window edges; there is no local real NOTAM corpus |
| stdds | synthetic TAIS and ASDE-X messages (committed, `fuzz/seeds/stdds`), built from the made-up fixtures of the `oa-stdds` tests with record and report times at the window edges |
| radar-cat048 | synthetic blocks (committed, `fuzz/seeds/radar-cat048`), built by hand from the CAT048 layout: every item the adapter reads, garbled and not-validated codes, the altitude limits, the midnight wrap in both directions, and each refusal at its edge (unknown source, window, range, altitude, time of day past a day, missing time, missing position, truncated and short blocks); no local real corpus |
| mva | synthetic charts (committed): two squares, one with a hole; a FUS5 chart; a sub-area chart; an unclosed ring; locally, the FAA chart files in `raw/mva` and `raw/mva-zjx` |

The committed seeds of `asterix`, `adsb-trace`, `awc`, `radar-cat048` (also `refused-*`: records read, none made a plot), `fixm`, `j2k`, `json`, `tbfm` and `tfms`
are named `ok-*` (must be accepted), `bad-*` (must be refused with an error; `awc` prefixes both
with `metar-`) and,
for `adsb-trace`, `rowbad-*` (the trace is accepted, at least one row is refused and counted); each
is under 64 KiB. They come from the tests' own fixtures and from the decoders' grammars; none is a
recording, apart from the one short AWC excerpt, and no real flight, aircraft or adsb.lol data was
copied (no LADD list is available to filter it against). Each decoding crate checks its folder with
`tests/fuzz_seeds.rs` (FIXM with `crates/oa-replay/tests/fixm_fuzz_seeds.rs`), which runs the same entry points as the fuzz target and asserts the prefix
of every file, so a decoder change that flips a seed fails `cargo test` instead of silently
shrinking the corpus. That test is not a fuzz run; it needs no nightly toolchain.

A local corpus that grows large is reduced with `-merge=1`.

## Results

Local campaigns of 15 to 45 minutes per target found no defect in a decoder. They found one
defect in the `arinc424` harness itself: `String::truncate(132)` split a two-byte UTF-8 character.
It is fixed, and the input is kept as `fuzz/seeds/arinc424/utf8-record-cutoff.bin`. The TIFF
overflow input found earlier is covered by OA-TIFF-095. Campaign logs, corpora and limits are kept
outside the repository with the data.

## What fuzzing does not show

- Absence of bugs. A run of minutes per target on one core is a sample. Most targets were still
  finding new coverage at the end of their campaigns. `grib2` and `j2k` execute only a few inputs
  per second, because their inputs carry large bounded work.
- Correctness. The targets check that decoding does not panic, overflow or run away. They do not
  check that a successful decode is right; that is what the tests against the public reference
  files, the round trips and the formal proofs are for. The `asterix` target does feed every
  decoded block back through `encode_block`, but only to look for panics.
- Anything the targets do not call: only the entry points listed above, with default or stated
  limits. The limits themselves (a 1 MiB XML document, a 32 MiB JSON file) bound the work, so a
  failure that needs a larger input than the fuzzer's `-max_len` (4 KiB, raised to the largest
  seed) is not reachable here.
- Resource behaviour of the full system, I/O errors, or timing. Each target is a pure function of
  one buffer.
- State across calls beyond what each target reuses (parser tables, row tables). A sequence of
  calls that corrupts shared state is not searched for.
- Real-time behaviour: the 2 GiB RSS limit catches runaway memory, and libFuzzer's 20-minute
  per-input timeout catches a hang, but a decode that takes seconds instead of milliseconds is
  not flagged.
