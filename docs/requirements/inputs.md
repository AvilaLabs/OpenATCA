# Inputs

## M1 — SWIM input adapters

### XML (oa-xml)

- **OA-XML-001** Accepts the XML declaration with version 1.0 and encoding UTF-8 (any case) or
  none, and an optional standalone pseudo-attribute and UTF-8 byte order mark; rejects any other
  version, any other encoding, and a malformed declaration, each with its own error.
- **OA-XML-002** Accepts elements, attributes in either quote style, namespace declarations,
  comments, CDATA sections and whitespace, and produces a flat struct-of-arrays document in which
  every name, value and text is a span into the input; whitespace-only text between markup is
  not stored. `Parser::new` returns a `Result` (OA-XML-027).
- **OA-XML-003** Accepts character references (decimal and hexadecimal, with any number of digits
  including leading zeros: the body is scanned to its `;`, bounded only by the input) and the
  five predefined entities, and flags the attribute values and text that contain them. A value
  above U+10FFFF is `BadChar` however it is written.
- **OA-XML-004** Rejects any DOCTYPE, wherever it appears, with a dedicated error, so that
  entity-expansion (billion laughs) and external-entity (XXE) documents are refused.
- **OA-XML-005** Rejects processing instructions other than the XML declaration.
- **OA-XML-006** Rejects undefined entities and malformed or out-of-range references, with the
  offset of the reference.
- **OA-XML-007** Rejects input that is not valid UTF-8, with the offset of the first bad byte.
- **OA-XML-008** Rejects characters outside the XML 1.0 `Char` production, whether raw (in text,
  attribute values, comments, CDATA and names) or written as a character reference; U+FFFE
  and U+FFFF are `BadChar` everywhere.
- **OA-XML-009** Rejects mismatched end tags, unclosed elements, input that ends inside markup,
  and malformed tags, names and attributes. Every truncation of a valid message is reported
  at the end offset: `UnexpectedEof` when the input stops inside markup (a tag, attribute, end
  tag, comment, CDATA section, reference, the XML declaration or the opening of one),
  `Unclosed` when it stops between complete markup with elements open, `NoRoot` before any
  root, `Utf8` inside a multi-byte character.
- **OA-XML-010** Rejects duplicate attributes on one element, by qualified name and by expanded
  name (namespace URI and local name, Namespaces in XML 1.0 section 6.3: `a:x` and `b:x`
  bound to one URI are duplicates, wherever on the element the declarations sit). The cost
  per element is O(a^2) in its attributes, `a` at most `max_attrs_per_elem` (64 by default).
- **OA-XML-011** Rejects text, elements and other markup before or after the root element;
  whitespace and comments are allowed there.
- **OA-XML-012** Rejects an undeclared namespace prefix on an element or attribute, honouring
  declaration scope; `xml` is predefined.
- **OA-XML-013** Resolves an element's or attribute's prefix to its namespace URI span through
  the in-scope declarations, with a free function, including default namespaces, `xmlns=""` and
  unprefixed attributes. Each element carries the head of a chain of its in-scope
  declarations, so a call follows at most `max_ns_bindings` links (OA-XML-022).
- **OA-XML-014** Decodes a span's references into a caller-supplied buffer and fails, without
  writing past it, when the buffer is too small. All or nothing: on any error (too small, bad
  reference, span out of range) the buffer is unchanged. It validates and measures in a first
  pass and writes in a second, because restoring would need a saved copy of the buffer, which
  cannot be had without allocating.
- **OA-XML-015** Compares a span to a string, decoding references on the fly without allocating,
  and returns the error `decode_into` would return for the same span: it does not stop at the
  first mismatch, so the rest of the span is validated either way.
- **OA-XML-016** Enforces every limit (input bytes, depth, elements, attributes, attributes per
  element, name length, text nodes, namespace bindings in scope): a message at the limit parses and one unit over is refused
  with an error naming the limit and the byte offset.
- **OA-XML-017** Never panics: every truncation, every single-byte replacement, deletion and
  duplication of valid messages, and arbitrary byte strings, give a document or an error.
- **OA-XML-018** Every error carries the byte offset of the problem and a readable message.
- **OA-XML-019** A parser is reusable: tables keep their construction-time capacity across
  parses (no allocation after initialisation), and no state leaks from one message to the next,
  including after a failed parse.
- **OA-XML-021** The element table is a consistent tree: parents, first children and next
  siblings agree, and a walk from the root visits every element once.
- **OA-XML-022** The namespace bindings in scope at any point (the sum of the declarations over
  the open elements) are limited by `max_ns_bindings`, default 64, and the binding table has
  exactly that capacity, so every prefix lookup, while parsing and in `resolve_elem_ns` and
  `resolve_attr_ns`, is at most that many comparisons. The real corpus (19,025 messages)
  peaks at 15 bindings in scope; 64 is 4x that, rounded up to a power of two. In the worst
  case the default admits (64 live, the prefix found last) parsing costs under 10x the
  time per byte of the same message without the prefix.
- **OA-XML-023** Names follow the XML 1.0 fifth-edition `NameStartChar` and `NameChar`
  productions exactly, decoding UTF-8 code points, with an ASCII fast path; a colon only
  separates one prefix from a local name, and neither part may be empty.
- **OA-XML-024** Rejects the reserved namespace bindings: `xmlns:xml` bound to anything but the
  XML namespace, any other prefix or the default namespace bound to the XML namespace, and
  any binding of `http://www.w3.org/2000/xmlns/`.
- **OA-XML-025** Normalises on decode, not in the spans: `decode_into` and `span_eq_str` take a
  `SpanKind`. Text: `\r\n` and a lone `\r` become `\n` (XML 1.0 section 2.11). Attribute
  value: a literal tab, `\n`, `\r` or `\r\n` each become one space (section 3.3.3, CDATA
  type); character references are never normalised. A value that needs decoding for either
  reason is flagged; the fast path allocates nothing. CDATA sections are not flagged and
  keep their line ends raw (a recorded deviation).
- **OA-XML-026** A span that does not lie inside the input is `SpanOutOfRange` in every public
  function that takes a span, never an empty value.
- **OA-XML-027** `Parser::new` returns a `Result`. Every limit has a hard ceiling
  (`Limits::CEILING`: input bytes `i32::MAX`; elements, attributes and text nodes 16,777,216;
  depth and name length 65,536; attributes per element and namespace bindings 1,024), and
  input bytes, depth, elements and name length must be at least 1; a violation is
  `LimitsInvalid` naming the limit. Tables are reserved with `try_reserve_exact`, so a limit
  too large to allocate is `LimitsInvalid` too, never an abort.
- **OA-XML-028** The pieces of an element's text that a comment or CDATA section splits are several
  text nodes of one owner, and `decode_text_run` joins them as XML 1.0 defines the element's
  character data (`12<!--x-->34` and `<![CDATA[12]]>34` are `1234`), decoding each as text and
  bounded by the output buffer (`OutputTooSmall` past it). Whitespace-only text is still layout
  and not stored, except next to text or a CDATA section of the same element (`a<!--c--> <!--d-->b`),
  where it is data.
- **OA-XML-029** A namespace declaration's value is an attribute value: references (and attribute
  normalisation) are expanded before it is stored, into a buffer reserved in `Parser::new`
  (2,048 bytes per binding slot; overflow is `Limit` on namespace bindings). Every namespace
  comparison uses the expanded URI: duplicate expanded attribute names, the reserved `xml` and
  `xmlns` bindings, and what `resolve_*_ns` returns, which a decoder reads with `ns_uri_bytes`.
- **OA-XML-030** Whether a whitespace-only run is layout or data is decided in linear time: the walk over the
  comments and whitespace that follow it stops at the next markup or text, and every later run that ends
  inside that walk takes its answer, so each input byte is walked over at most once and a message of
  `max_input_bytes` of ` <!---->` repeated costs the same per byte as any other. The work is counted in tests,
  not timed.

### SCDS feed frames (oa-feed)

Format: `docs/FEED_FRAMES.md`. The bridge itself (`adapters/scds-bridge`, Java) is outside code
under RULESET F6 and is verified by its live run, not by the cargo tests.

- **OA-FEED-001** A frame of any kind round-trips every field exactly (kind, flags, seq, receive
  time, JMS timestamp, payload, raw bytes, stream offset), including empty and 300-byte payloads
  and extreme integer values.
- **OA-FEED-002** The reader decodes the golden vector produced by the bridge's Java encoder,
  and the Rust encoder produces the same bytes.
- **OA-FEED-003** Frames are identical however the stream is chunked: every two-way split point
  at the start and end of a mixed stream, and chunk sizes from 1 byte up.
- **OA-FEED-004** A CRC mismatch is reported as a CRC error at the frame's byte offset; the
  reader resynchronises to the next good frame and counts the skipped bytes exactly, at every
  chunk split.
- **OA-FEED-005** Bytes that are not a magic are reported as a bad-magic error at their offset
  and skipped exactly up to the next frame.
- **OA-FEED-006** A length above 4 MiB is refused as an oversize error as soon as the header is
  present, without waiting for the payload, and the reader resynchronises.
- **OA-FEED-007** An unknown kind (including 0) is refused with its own error and the frame is
  skipped.
- **OA-FEED-008** A stream that ends inside a frame gives a truncated-tail error with the bytes
  present; leftover bytes during resynchronisation are counted as skipped and not reported
  twice.
- **OA-FEED-009** Never panics: every byte flip, truncation, insertion and deletion of a valid
  stream, and 200 000 bytes of seeded noise in several chunkings, give frames and errors; every
  input byte is either in a delivered frame or counted as skipped.
- **OA-FEED-010** The reader runs in a fixed caller-supplied buffer of one maximum frame, refuses
  a smaller one, accepts a frame with a 4 MiB payload, takes only what fits on a push and never
  stalls; a payload above 4 MiB cannot be encoded.
- **OA-FEED-011** Health counts frames, messages, payload bytes, minimum and maximum payload size,
  the payload-size histogram, redelivered messages and rejects.
- **OA-FEED-012** Health reports message rates over the last complete second and the last 60
  seconds, from fixed ring buffers, with injected times; a stale ring reads as empty.
- **OA-FEED-013** Health counts sequence gaps (and the frames missing), duplicates and
  regressions.
- **OA-FEED-014** Health puts latency (receive time minus JMS timestamp) in a fixed-bin
  histogram, counts negative values as clock skew apart from the histogram, counts messages with
  no timestamp, and reports p50 and p95 (bin upper edge, ms) and the exact maximum.
- **OA-FEED-015** STATUS frames set the connected or disconnected state and count reconnect
  attempts with their announced delay.
- **OA-FEED-016** Time since the last frame is computed from the injected clock and never
  negative.
- **OA-FEED-017** The hot structs (frame view, rate slot, health record) keep their budgeted
  sizes with no hidden padding (RULESET A7).
- **OA-FEED-018** Replaying recorded files gives an identical health record and summary every
  time, equal to reading the same bytes as one stream, from frame fields only (never the clock).
- **OA-FEED-019** Recording rotates at the size limit on frame boundaries, names files
  `<feed>-<UTC start>-<NNNN>.oaf` (raw; `.oaf.gz` when compressed, OA-FEED-026) with a
  zero-padded counter from 0001 within one naming second. If the local clock steps back while
  recording, each new file keeps the latest naming second and advances its counter so name order
  remains creation order. These rotations are counted. Recording counts existing files toward
  the total cap and stops once with a warning at the cap. Default recording never deletes files;
  explicit measured-retention mode may remove only expired segments with its exact ownership marker
  (OA-FEED-192 to OA-FEED-195).
- **OA-FEED-020** UTC file names and timestamps are correct calendar times, including leap days
  and times before 1970.
- **OA-FEED-021** Every frame error carries and prints the byte offset of the problem.
- **OA-FEED-022** The command line accepts the documented forms and refuses missing or malformed
  arguments, exclusive options and unknown flags.
- **OA-FEED-023** The `oa-feed` binary in `--stdin` mode reads frames, prints a health line,
  records the input byte for byte (`--record-raw`), and `oa-feed replay` of the recording prints the same figures
  on every run.
- **OA-FEED-024** The latency histogram has 10 ms bins to 100 ms, 100 ms bins to 1 s, 1 s bins to
  60 s, 10 s bins to 600 s and one overflow bin; each bin's upper edge is the next bin's start,
  and a p50, p95 or maximum in the overflow bin prints as `>=600000`.
- **OA-FEED-025** Latencies of 7 to 10.5 s (as measured on the live TBFM feed) fall in distinct
  1 s bins, and p50, p95 and the maximum come out as numbers in that range; a printed quantile never exceeds the maximum.
- **OA-FEED-026** `--record` writes `<feed>-<UTC start>.oaf.gz` (gzip, level 6) and
  `--record-raw` keeps the plain `.oaf`; the two are exclusive; the recorded frames are the input
  frames exactly.
- **OA-FEED-027** A compressed recording is sync-flushed when the local whole second changes in
  either direction, on a write or an idle flush. It is also flushed on rotation and exit (each
  file is finished with its trailer): a file read while recording, or after a crash, holds every
  frame up to the last flush.
- **OA-FEED-028** Rotation and the total cap count the compressed bytes on disk, including
  existing `.oaf` and `.oaf.gz` files, rotate on frame boundaries, and stop once at the cap. Default
  mode never deletes a file; opt-in measured retention follows OA-FEED-192 to OA-FEED-195.
- **OA-FEED-029** Replay chooses gzip or raw from the file's first bytes, not its name, even when
  the source returns one byte per read.
- **OA-FEED-030** Replaying a compressed recording gives a health record, summary and byte count
  identical to replaying the same frames uncompressed; a file cut by a crash replays every frame
  up to the cut and is reported truncated with the bytes recovered; damaged gzip data is
  reported and the frames before it still replay.
- **OA-FEED-031** The `oa-feed` binary in `--stdin` mode records a compressed file that
  `gzip -t` accepts and that decodes to the input, and `oa-feed replay` of it prints exactly what
  replay of the raw recording prints.
- **OA-FEED-032** The real SCDS recordings under `OPENATCA_SCDS_REC` (`*.oaf`) converted to
  `.oaf.gz` replay to identical summaries; the test reports the compressed sizes and ratios.
  Verified by a data run, not in CI.
- **OA-FEED-033** Flush timing and recording file names follow the local clock, not frame
  stamps: a frame stamped far in the future does not stop later flushes or name the file, and frames
  whose stamp is over an hour from local time are counted and reported.
- **OA-FEED-034** The sequence-gap total saturates instead of overflowing when sequence numbers
  jump by more than the counter can hold.
- **OA-FEED-050** A frame whose reserved header bytes (offsets 6 and 7) are not zero is refused
  with its own error kind (`Reserved`) even when its CRC matches, counted by `oa-feed` health and by
  `oa-replay`, and the reader resynchronises after it; `docs/FEED_FRAMES.md` states the rule, and
  every frame the encoder or the bridge writes has zero there (the real recordings replay without
  one).
- **OA-FEED-051** A recording that fails while writing (a write, an idle flush or the final
  finish) is a persistent failed state of the recorder: the failure is kept with its first error,
  every later frame is counted as lost rather than silently dropped, the final summary prints the
  failure and the lost count, and `oa-feed` exits non-zero when a requested recording failed
  (feed consumption may continue, and the log says so). Tested with a writer that fails on demand. A
  recording file whose name was removed (its directory removed under the recorder) is found within a
  second of the next frame and fails the recording the same way; a file size limit and a directory that
  cannot be written are drilled on the real `oa-feed` process (`crates/oa-feed/tests/os_faults.rs`).
- **OA-FEED-100** (proof) For every sequence number and every reachable health counter, `observe_seq` never
  panics or overflows; a forward jump adds exactly one gap event and the saturated number of missing frames,
  a late frame inside the last gap takes exactly one off `missing` and counts as reordered, and no other frame
  changes `gaps` or `missing`; the open gap stays inside `missing`, and `missing` never exceeds the sum of the
  gap lengths added.
- **OA-FEED-150** Every refused frame (each error kind) adds one to the health `frame_errors`
  figure and moves nothing else; the skipped-byte figure is set from the reader's running total;
  both show as `errors=` and `skipped=` in the summary line.
- **OA-FEED-151** Every latency bin edge is exact: the first value of each bin, one above it and
  one below it (the previous bin) land where documented, negatives land in bin 0 and anything from
  600000 ms in the overflow bin.
- **OA-FEED-152** A frame repeating the last `seq` is a duplicate (including when the expectation
  has saturated at `u64::MAX`) and leaves the expectation unchanged; the expected `seq` is never a gap; one ahead
  is one gap of one missing frame; one below the last is a regression unless it fills the
  most recent open gap (OA-FEED-172).
- **OA-FEED-153** Latency is the receive time in whole milliseconds minus the JMS time: exact
  values land in the maximum and the histogram, equal times are zero (not skew), a stamp ahead by
  one millisecond is skew.
- **OA-FEED-154** The latency quantile is `None` without samples, with a zero denominator, for a
  fraction above one, or in the overflow bin. For other fractions it returns the upper edge of
  the bin holding the rank, without overflowing for any histogram counts or fraction inputs.
- **OA-FEED-155** The summary prints `state=disconnected` after a disconnect STATUS, and
  `lat_p50_ms`, `lat_p95_ms` and `lat_max_ms` all as `-` while there are no latency samples
  (none yet, no JMS stamp, or only clock skew).
- **OA-FEED-156** `push` takes exactly what fits (a full buffer, then one byte over takes 0), an
  emptied buffer takes a full buffer again, and when consumed bytes at the front are in the way it
  compacts so all that then fits is taken and no byte is lost.
- **OA-FEED-157** A frame is delivered exactly when all its bytes are present: one byte short
  waits, exactly one frame and one frame plus one byte or the next magic deliver it; four magic
  bytes and a full header are judged, one byte fewer waits.
- **OA-FEED-158** `offset` is the absolute stream position of the next unconsumed byte after
  several frames, after a resync over garbage (including garbage alone), after a compaction and
  after a truncated end.
- **OA-FEED-159** The recording defaults are a 2 GiB total cap and 256 MiB rotation size, kept
  when only the other option is given.
- **OA-FEED-170** When a flush or the finish of a compressed recording fails, the frames written since the last
  successful flush, which the compressor still held, are counted as lost with the frame that hit the error
  (`lost_frames`); a raw recording holds none back. In opt-in closed-segment sync mode, generic write/flush/finish
  failures also count accepted active-segment frames not classified as lost as persistence-unconfirmed; the write
  that triggers the failure remains counted as lost. Tested with a writer that fails on demand.
- **OA-FEED-171** A recording that stopped at its size cap makes the run exit non-zero with the reason printed
  (`Recorder::exit_reason`; a failure takes precedence over the cap); a healthy recording has no reason. Tested on
  the mapping function.
- **OA-FEED-172** A frame whose `seq` is below the next expected but inside the most recent open gap is counted
  as reordered (`reordered`) and takes one off that gap's missing count, without moving the expectation: 3, 5, 4
  gives missing 0, reordered 1 and regressions 0, and 3, 6, 4 gives missing 1. Only the last gap is kept (start
  and length, fixed size). Any other lower value is still a regression and forgets the gap.
- **OA-FEED-173** Reading a whole stream (`read_frames`, the loop the ADS-B clip loaders share) ends with
  `FrameReader::finish`: the frames before a partial frame at the end are all delivered, and the partial frame,
  whether it stops inside the header or inside the body, is counted once with the damaged frames.

### Compression (oa-deflate)

- **OA-FEED-174** A frame below the next expected `seq` but not below where the last gap began (as opened,
  before any late frame shrank it), and outside the part of that gap still open, is a repeat of a late frame or
  a late frame of a part the gap record no longer covers: it counts as a duplicate and moves neither the
  expectation nor `missing`, so a redelivered late frame (3, 5, 4, 4, 6) makes no false gap. A frame below that
  point is a regression as before.
- **OA-FEED-175** An `OAF2` frame (magic `OAF2`, a u64 `mono_ns` between `jms_timestamp_ms` and
  `payload_len`) round-trips every field exactly, `Frame::mono_ns` gives the monotonic time, and an `OAF1`
  frame in the same stream gives `None`.
- **OA-FEED-176** `OAF2` frames decode identically however the stream is chunked, damage in one is a
  CRC error at its offset with resynchronisation on to the next frame of either version, and every byte
  is delivered or counted skipped.
- **OA-FEED-177** `oa-feed --record` and `--record-raw` store each frame as an `OAF2` frame with the
  recorder's monotonic time since start (not going back), taken when the chunk of input that completed the
  frame was read, before it is queued; a frame that already has one keeps it; the
  other fields and the payload are the input's; a gzip recording of such frames replays.
- **OA-FEED-178** `--duration` is refused above 10 years (`MAX_DURATION_SECS`, 315 360 000 s) and
  `--summary-every` above one day (`MAX_SUMMARY_SECS`, 86 400 s), including `u64::MAX`, at parse time; at the
  limits a run does not panic. Every `Instant` offset in the binary is checked.
- **OA-FEED-179** A feed label is one safe filename component: 1 to 64 ASCII letters, digits, `-`, `_` and `.`,
  not starting with `.`. `--feed` and a label derived from the env file name are refused at parse time, and
  `Recorder::open` refuses one again before touching the directory.
- **OA-FEED-180** `utc_stamp` and `utc_iso` accept Unix times from 0001-01-01T00:00:00Z to
  9999-12-31T23:59:59Z and return `None` outside them; a recording is not named from a clock outside that range.
- **OA-FEED-181** A CRC-work refusal leaves a complete frame buffered at the same offset with no CRC
  bytes charged; retry with sufficient allowance returns that frame and charges exactly the CRC input bytes.
- **OA-FEED-182** A copy-work refusal leaves the reader unchanged and charges no copied bytes; retry copies
  the complete offered input exactly once. A copy allowance equal to the bytes taken passes and one byte less
  is refused; likewise a compaction allowance equal to the buffered bytes that must move passes and one byte
  less is refused with nothing moved.
- **OA-FEED-183** A maximum-size frame with a damaged CRC is refused when its exact CRC byte allowance is one
  short, then reported as a CRC error after retry with the full allowance and charges exactly those bytes.
- **OA-FEED-184** After the first bad-magic byte is reported, a resynchronisation scan refused with zero
  candidate-position allowance retains the unexamined suffix at its current offset; retry finds the next frame,
  counts each examined start position and records every skipped prefix byte. The scan is charged the buffered
  bytes minus three: that allowance passes and one position less is refused.
- **OA-FEED-185** A shared remaining allowance across overlapping corrupt maximum-size frames stops CRC work
  at its exact cap, retains the next candidate on refusal, and after budget renewal yields the valid tail frame.
- **OA-FEED-186** A work refusal is renewable only when its kind-specific required amount fits a fresh profile;
  cumulative counter overflow and amounts above the fresh allowance require explicit stream cancellation. The live
  loop decides each turn by pure functions: it stops only when stopping, the stop condition holds and no input
  or drain is owed; it services when input or a drain is owed, else it receives. A retryable push refusal
  defers with no drain pending, a retryable drain refusal defers with a drain pending, and a refusal a fresh
  allowance cannot satisfy, a counter overflow, or a push that takes no bytes cancels the stream with an error
  naming the refusal, the reader-buffer bytes, the unpushed input bytes and the deferral count.
- **OA-FEED-187** Work cancellation leaves complete buffered frames unclassified as malformed and retains them
  for explicit disposition; only normal end-of-stream finalization reports a truncated tail.
- **OA-FEED-188** The release binary `oa-feed-work-check` reports the maximum service-turn wall time and exits
  nonzero above 1 s; the `ci` workflow runs it in release. It separately labels valid-capacity and malformed-input safety
  cases, accounts CRC refusals/skips as rejection rather than valid-frame loss, and checks defer/resume and
  compaction ownership exactly; its `#[test]` asserts only these deterministic checks, not wall time.
- **OA-FEED-189** Recorder startup inspects at most 16,384 directory entries when summing existing recording
  bytes; unrelated and zero-byte entries count toward the cap, and an excess entry returns an explicit error.
  `Recorder::open` accepts a directory of exactly 16,384 entries and refuses one of 16,385.
- **OA-FEED-190** The compatibility `FrameReader::push` and `next` use a work allowance sized to the reader's own
  buffer, so a large buffer never stalls silently: an 8 MiB buffer takes 6 MiB offered in one `push`, decodes it
  with `next`, and reports no work refusal.
- **OA-FEED-191** The live loop prints a stderr warning (not recorded output) once each time the work-deferral
  count reaches a power of two of 1,024 or more, and not at any other count.
- **OA-FEED-192** Opt-in measured retention requires at least 45 days, a nonzero operator-supplied measured peak
  byte rate per hour and a nonempty measurement source path/provenance string supplied with
  `--peak-rate-source`. Its checked storage cap is derived from the supplied rate and rounded-up retention hours;
  the CLI records the supplied value but does not itself verify that a measurement file exists or validate its
  measurement. No default measurement or guessed storage capacity is supplied. Legacy mode
  retains its existing fixed cap and never deletes recordings.
- **OA-FEED-193** Retention cleanup runs before the storage-cap decision and removes only canonical expired feed
  segments with a V2 owner marker bound to the segment device/inode and a matching closed receipt. The path and
  opened regular-file descriptor identities are checked before deletion; a replacement inode, unmarked file,
  malformed marker, non-regular file or symlink is preserved. The cleanup is bounded by the recorder's
  directory-entry limit. These sidecars are not cryptographic authentication: retention assumes the recording
  directory is not concurrently modified by an untrusted writer, and path-based unlink retains a narrow TOCTOU
  window against a concurrent same-directory replacement.
- **OA-FEED-194** The technician `recordings` query accepts a nonempty half-open UTC Unix-second range and lists
  regular requested-feed segments whose known closed interval overlaps the range, in path order. Open, unowned, or
  malformed-interval segments with a start before the range end remain visible as candidates with an unknown end;
  no end is fabricated. The query reports segment intervals, not per-frame coverage; replay remains a separate command.
- **OA-FEED-195** Measured-retention configuration refuses a window below 45 days, absent/zero measurement, empty
  source, arithmetic overflow, and conflicting explicit cap; its summary reports the exact configured retention,
  supplied rate, derived cap and source. On Linux, combining retention with `--sync-closed-segments` preserves
  file-then-directory sync ordering; a closed receipt is created only after both sync stages succeed.
- **OA-FEED-196** `oa-feed measure-rate` accepts at most 256 guarded regular raw-OAF files, with per-file and
  aggregate byte caps, and uses the production frame reader/sealed-window gate to aggregate only validated frame
  byte counts by receive-time UTC hour. It refuses gzip, damaged/truncated/unframed input and sealed-window drops,
  emits aggregate counts and first/last frame times without payloads or IDs, and discloses that edge buckets may be
  partial and capture continuity is unverified. Its observed sample peak is operator-supplied measurement input;
  it does not establish a future traffic maximum or continuous hourly coverage.
- **OA-FEED-197** In opt-in `--stop-on-recording-failure` mode, a cap, write, flush, or finalization failure latches the recording failure, stops further draining, and exits nonzero; the cap-triggering frame is included in lost-frame counts. The observer wrapper records the failure marker and prevents automatic reconnect after exit 75. A pipe ACK may precede local durable recording, so this does not claim exactly-once delivery, no data loss, or continuous capture completeness.
- **OA-FEED-198** `oa-feed slice` copies the frames of a recording received in a half-open window
  `[from, to)`, byte for byte, to a new file. It refuses an inverted window, a damaged or
  truncated frame, an existing output file and a window that overlaps a sealed window, and leaves
  no output on failure.
- **OA-FEED-199** `oa-feed replay` keeps the first 1,000 refused frames (`MAX_KEPT_FILE_ERRORS`) across all the
  files of a run and prints them; every refusal past that is counted in `Report::errors_unlisted` and in the
  health record's frame error count, and the run says how many were not listed and exits non-zero, so a
  recording of nothing but bad frames cannot grow the report and no refusal goes uncounted.
- **OA-DEF-001** Compresses to a raw RFC 1951 DEFLATE stream that the oa-zip inflater decodes to
  exactly the input, at levels 1 to 9 (others are clamped), for empty input, one byte, all-same
  bytes, random bytes and data at 32 KiB, 64 KiB and buffer-slide boundaries (each +-1).
- **OA-DEF-002** Uses maximum-length (258) matches and the maximum distance (32768); data that
  repeats a 32 KiB block compresses to about one copy, and a repeat just outside the window is
  still decoded correctly.
- **OA-DEF-003** The gzip writer emits an RFC 1952 member (no timestamp, no name) whose CRC-32
  and ISIZE are correct, writes the header even for empty input, and is reusable for further
  members with identical output.
- **OA-DEF-004** The system `gzip -t` and `gzip -dc` accept our output, including concatenated
  members, for all levels and for chunked writes.
- **OA-DEF-005** The oa-zip inflater decodes the system `gzip` output (levels 1, 6, 9) of the same
  inputs. The test requires the system `gzip`.
- **OA-DEF-006** Huffman codes are complete prefix codes of at most 15 bits (7 for the
  code-length code) for any frequencies, including those whose unlimited tree is deeper, and for
  zero or one used symbol.
- **OA-DEF-007** Incompressible input falls back to stored blocks, so output exceeds input by
  framing only (about 5 bytes per 64 KiB).
- **OA-DEF-008** Sync flush ends on a byte boundary with an empty stored block; the output cut
  there, closed with an empty final block, decodes (also in system `gzip`) to exactly the data
  written before the flush. A flush with no new input emits nothing.
- **OA-DEF-009** Every feed directory of the real SWIM sample (`OPENATCA_SCDS`, `*.msg`
  concatenated) round-trips at levels 1, 6 and 9; the test reports ratio and MB/s per level against
  `gzip -6` and `xz -6`, requires level 6 to be within 10% of `gzip -6` (release builds), reports
  level 6 speed against a 30 MB/s target with a warning below it. Verified by a data run, not in CI.
- **OA-DEF-010** Never panics and always round-trips for chunk sizes from 1 byte upward
  (1, 7, 258, 4097, ...), irregular chunking and interspersed flushes, empty writes, and finish
  or flush with nothing written.
- **OA-DEF-011** Output is a pure function of input, level and write boundaries (no clock, no
  randomness); a compressor is reusable after `finish` or `reset` with identical output, and
  allocates only in `new`.
- **OA-DEF-012** An error returned by the output closure is returned unchanged by `write`,
  `flush` and `finish`; the compressor works again after `reset`.

### SFDPS flight messages (oa-fixm)

- **OA-FIXM-001** Decodes a FIXM 3.0 + FAA NAS 3.0 `MessageCollection` of flight messages into one
  row per `message`, in document order, with source, centre, message time (Unix ms), GUFI,
  callsign, computer id, flight plan id, departure and arrival points, status, flight type,
  assigned and reported altitude, position and position time, ground speed, track velocity,
  aircraft type, route text, operator, beacon code, controlling and handoff units, runway
  times and sequence numbers; verified on hand-written messages of source types TH, HZ, FH, AH,
  OH, DH, CL, BA and LH.
- **OA-FIXM-002** Parses timestamps as strict ISO-8601 UTC (`Z` only, real calendar dates, no
  leap second, 1970 to 9999) to Unix milliseconds, GUFIs as strict UUIDs and decimals without
  rounding surprises; anything else is refused.
- **OA-FIXM-003** A field that is present but malformed is a counted field error: the row is kept,
  the field is absent and its bit is set in the row's error word, nothing is defaulted.
- **OA-FIXM-004** Altitudes are range-checked (-2,000 to 100,000 ft) and converted from their
  `uom`; an unknown or missing `uom` is a field error.
- **OA-FIXM-005** Positions are range-checked (latitude +-90, longitude +-180) and read as
  EPSG:4326 latitude then longitude only; any other reference system is a field error.
- **OA-FIXM-006** Ground speed and track velocity are converted from their `uom` to 0.1 knot and
  range-checked; the ground track is derived from the velocity components by a free function.
- **OA-FIXM-007** A message with a missing or invalid GUFI, a missing or invalid timestamp, a
  type other than `FlightMessageType`, or a second `flight` element is refused whole, counted
  by reason, and appends no row; neighbouring messages are unaffected.
- **OA-FIXM-008** `Events` has a stated row capacity and string-table capacity; a document that
  does not fit is refused with the rows and string table exactly as before, never partly
  appended (IF-R1).
- **OA-FIXM-009** Elements and attributes outside the structure seen in real data are counted per
  path in a bounded table (overflow is counted too); they are never errors, and only the
  topmost unknown element of a subtree is counted.
- **OA-FIXM-010** A document whose root is not a `MessageCollection` in the FAA NAS 3.0 namespace,
  one over the element limit, or an input that is not the parsed bytes, is refused with an
  error.
- **OA-FIXM-011** A single-valued field given twice in one message is a field error, not a silent
  first-wins.
- **OA-FIXM-012** The decoder never panics: every deletion, duplication, truncation and
  replacement of a byte of valid fixtures, and random multi-byte damage, give rows or an error,
  with every present column inside its model range.
- **OA-FIXM-013** A decoder is reusable: tables keep their construction-time capacity, no state
  leaks from one document to the next, including after a failed decode.
- **OA-FIXM-014** Every real SFDPS message in the local sample (`OPENATCA_SCDS`) decodes; the test
  reports messages, rows, rejections with reasons, field errors by field, top unknown paths,
  distinct GUFIs and callsigns, rows with a position and throughput (at least 20,000 messages/s in a
  release build). Verified by a data run, not in CI.
- **OA-FIXM-015** Route text is kept in the bounded string table, entity-decoded; a route longer
  than the limit, or empty, is a field error and takes no table space.
- **OA-FIXM-016** Field names, bits and display tables agree, and short codes read back as text.
- **OA-FIXM-017** A document with several messages gives one row per message, in order, and
  counts each message.
- **OA-FIXM-018** A decimal too large for the scaler (twelve integer digits at 1e-7, or a sum past `i64`) is
  refused, not wrapped: the position is a field error, counted, and a following message still decodes.
- **OA-FIXM-019** A message's `xsi:type` is read as a QName: its prefix is resolved with the namespaces
  in scope and the (namespace, local name) pair must be the NAS namespace and `FlightMessageType`
  (an undeclared prefix, or a foreign namespace, is `NotFlightMessage`). Namespace URIs compare
  by their expanded text, so an escaped spelling of a FIXM, NAS or XSI URI decodes like the plain one.
- **OA-FIXM-020** The row capacity needed and the undecoded total count only the children of the
  root that the decoder recognises as `message` elements; a foreign sibling counts for neither.
- **OA-FIXM-021** The calendar helper refuses years outside 1970 to 9999, months outside 1 to 12 and days that do not exist in the
  month; hour 24 is refused.
- **OA-FIXM-022** The assigned altitude is decoded with its form as a state: `simple` and `vfrPlus` (the
  value in `assigned_ft`), `vfr` (no number and no `AssignedAlt` field), `block` (limits `above` to `below`; that `above` is the lower limit is read from the recording and is
  unconfirmed) and `altFixAlt` (altitude before and after a named fix; the meaning of the two is unconfirmed); the
  form is its own field and no number stands for VFR.
- **OA-FIXM-023** A doubled assigned-altitude form, a block with a limit missing or with `above` over `below`, and
  an altitude at a fix with the fix or a value missing or unreadable, are a counted field error on the form; the
  row is kept.
- **OA-FIXM-024** The interim altitude is a value, or `xsi:nil` (flag `FLAG_INTERIM_NIL`: ERAM states there is
  none); an absent element is neither, and an empty element without nil, a nil that is not a boolean and a doubled
  element are a field error.
- **OA-FIXM-025** The requested altitude is decoded as `simple`, `vfrPlus` or `vfr`, in its own columns, and a
  doubled or unreadable form is a field error; the `vfr` form is a known path.
- **OA-FIXM-026** The handoff `event` (initiation, acceptance, update, retraction, failure, take control) and the
  accepting unit are decoded; a handoff with no event has none; an event outside the six is a field error and
  the rest of the row is kept.
- **OA-FIXM-027** The ADS-B (Mode S) address of `aircraftDescription@aircraftAddress` is decoded as exactly six
  hexadecimal digits, not all zero; any other value is a field error.

### IWXXM METAR/SPECI initial subset (oa-iwxxm)

- **OA-IWXXM-001** The bounded shell decoder accepts the explicitly supported IWXXM 2025-2 METAR/SPECI
  fragment only under exact IWXXM 2025-2, AIXM 5.1.1 and GML 3.2 expanded names, preserving kind,
  status, permissible usage, station designator, automated-station flag,
  issue and observation times, exact supported temperature/QNH quantities, and a required but
  nillable `surfaceWind` property. Within a non-nil wind object, mean speed is required but nillable;
  mean direction is optional, as are variability and gust, with supported units/operators/nil reasons.
- **OA-IWXXM-002** An unsupported observation construct is refused visibly with a stable element
  context; unsupported wind variability extremes, supplementary hazards, and extensions are never
  silently omitted.
- **OA-IWXXM-003** Inputs exceeding the document/table/work/scalar bounds are refused, and malformed XML,
  timestamp, quantity units and decimal forms do not produce a normalized report. Inline property
  wrappers have exact child cardinality/order; selected element-only parents reject hidden text.
- **OA-IWXXM-004** Nil values and their reason strings remain distinct from numeric measurements, and a
  schema-permitted absent observation stays distinct from a nil observation. This subset supports the
  IWXXM/GML `nilReason` attribute form and refuses `xsi:nil` as unsupported. Temperatures outside
  -90 to +60 °C, a dewpoint above the air temperature, QNH outside 850 to 1100 hPa, negative wind speeds/gusts, and directions outside 0..360 degrees
  are refused. Timestamps use a declared positive-four-digit-year UTC-Z subset, converted to Unix
  milliseconds without fractional rounding; offsets, year zero, 24:00, leap-second `:60`, and
  sub-millisecond precision are refused. Only NORMAL, AMENDMENT and CORRECTION statuses are
  accepted. This limited decoder is not an XSD/Schematron validator and does not claim full edition
  conformance.

- **OA-IWXXM-005** The bounded METAR/SPECI projection retains supported prevailing and minimum
  visibility, runway visual range, present/recent-weather code URIs, cloud layers, wind-shear
  runway designators, and trend groups as typed values. The bounded TAF projection retains its
  valid period, base group, and BECOMING, TEMPORARY_FLUCTUATIONS, FROM, and PROBABILITY_30/40
  change groups as typed forecast values; the IWXXM FROM group carries the documented TAC FM
  interval semantics. One base and at most five change groups are accepted. Cancellation reports
  and unsupported forecast elements refuse with stable element context. Every file in the official
  WMO IWXXM v2025-2 `IWXXM/examples/` listing is byte-pinned and has a tested outcome: supported
  METAR/SPECI/TAF values decode, while collection wrappers, translation-failed reports, and the
  cancellation report refuse with named context. Probability-group and wind-shear examples are
  schema-derived synthetic fixtures, not separate official examples. See the source manifest for
  URLs, byte lengths, SHA-256 values, and outcomes. This is a partial profile, not general IWXXM
  conformance.

- **OA-IWXXM-006** The encoder emits deterministic, XML-escaped, size-bounded IWXXM 2025-2
  METAR/SPECI documents from the supported normalized report model. Encoding followed by this
  decoder preserves every represented value; unsupported report kinds and model states that
  cannot be represented are refused rather than defaulted or omitted; in particular, trend
  `FROM` is refused because it is absent from the pinned encoder change-indicator enumeration.
  Tests check the finite emitted profile against pinned WMO v2025-2, AIXM 5.1.1, and GML 3.2 XSD bytes:
  expanded namespace URIs, declared elements, emitted child ordering/cardinality, required
  attributes, generated-ID uniqueness, station/runway designator restrictions, and supported
  measured-unit checks. Product-level physical-domain bounds are enforced separately from the XSD
  simple-type checks. This is not a general XSD validator, full imported-type validation, or
  Schematron validation; see the schema source manifest for the exact schema closure and limits.
- **OA-IWXXM-007** QNH outside 850 to 1100 hPa, a temperature outside -90 to +60 °C, and a dewpoint
  above the air temperature are refused as invalid values, by the decoder and by the encoder's
  validation alike. A nil value is not compared.

### TBFM metering publication (oa-tbfm)

Built on the survey in `docs/TBFM_SURVEY.md` (12,760 real messages, 20 centres).

- **OA-TBFM-001** Times are parsed from strict ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SS`, an optional
  fraction of one to three digits, `Z`) to exact Unix milliseconds, including leap days, the
  century rules and the year range 1970 to 9999.
- **OA-TBFM-002** A timestamp that is not exactly that form is refused with its own error:
  wrong shape (offsets, lower case, spaces, date only, compact form, trailing bytes), a
  non-digit, a fraction of more than three digits, or a value out of range (month, day of
  month, hour, minute, second `:60`, year before 1970).
- **OA-TBFM-003** The output is a caller-owned struct-of-arrays with a stated capacity, one
  `Vec` per column sharing an index, reserved once; rows round-trip through the columns, a push
  at capacity writes nothing and says so, and the staged row keeps its budgeted size
  (RULESET A3, A7, C2).
- **OA-TBFM-004** A `flt` section becomes one row with the flight identity (`aid`, `apt`,
  `dap`, `gufi`, `cid`, `tmaId`), the envelope and message fields, and the flight-plan fields
  (status, type, engine, beacon code, speed, altitudes, runways, coordination fix and times);
  the repeats of `aid`, `apt` and `dap` inside `flt` must agree with the `air` attributes or
  fill an attribute `air` lacks, and a disagreement is refused. The route and crossing text
  fields are known and not stored.
- **OA-TBFM-005** An `mrp` section becomes one row with its own `mrpType` and the meter route
  names: TRACON, meter fix, delay and scheduling fixes, the four arcs, gate, runway,
  configuration, category and scenario.
- **OA-TBFM-006** Each `eta` and `sta` section becomes one row, and each time is filed under its
  place (delay fix, scheduling fix, meter fix, the four arcs, runway) in the `eta_ms` or
  `sta_ms` column for that place; several `eta` or `mrp` sections in one `air` are several
  rows.
- **OA-TBFM-007** The `sch` flags (`man`, `rfz`, `sfz`, `sus`) are stored as two bits each:
  absent, `NO`, `YES`; any other word is refused.
- **OA-TBFM-008** Every message is classified: `air` (flight data), adaptation, control, other,
  empty, and the `mis` heartbeat and sync markers; non-flight kinds produce no rows and are
  counted, and the centre and envelope time are reported for all of them.
- **OA-TBFM-009** A flight (see OA-TBFM-019) is accepted whole or not at all; a wrong root or
  namespace, an XML error or a capacity overrun leaves the caller's rows exactly as they were,
  and a refused field carries the byte offset of its element or attribute value.
- **OA-TBFM-010** Every field has its own refusal: a missing required attribute (`envSrce`,
  `envTime`, `msgTime`, `msgId`, `tmaId`, `aid`, `airType`), a name longer than its column, a
  character outside printable ASCII, a malformed number, transponder code, centre or time, a
  word outside the vocabulary, a field twice in one element, a value element with children or
  with text in several nodes; each is reported with the field and the reason. An element sent
  empty is not an error: it is recorded in the row's `cleared` mask.
- **OA-TBFM-011** Reaching the row capacity is the reject reason `capacity`, never a
  reallocation or a partial message, and rows already held count against it.
- **OA-TBFM-012** Unknown elements (a whole subtree counts once), unknown attributes and
  elements outside the TBFM namespace are counted and do not affect the rows or the decision to
  accept; namespace declarations and `targetNamespace` are not counted; known elements that
  are deliberately not stored are counted separately; statistics add both up over accepted
  messages and count rejects by reason and by field.
- **OA-TBFM-013** The decoder never panics: every truncation, deletion, insertion and
  replacement of each byte of a message with every section kind, and seeded random
  corruption, give either rows or an error, and a refused message leaves every column the same
  length as before.
- **OA-TBFM-014** Character references and CDATA are decoded before a value is validated, an
  attribute value is normalised as XML requires, and a decoded value longer than the 64-byte
  working buffer is refused as too long.
- **OA-TBFM-015** After construction decoding does not grow any column or any parser table,
  across accepted messages, refused messages and capacity overruns.
- **OA-TBFM-016** Every message of the real TBFM sample (`OPENATCA_SCDS`, directories named `tbfm*`)
  decodes with no reject and no unknown path; the test reports messages, rows and rejects by reason,
  field errors by field, distinct flights, GUFIs, airports and meter fixes, and throughput, which
  must be at least 20,000 messages per second (parse and decode, one thread, release builds).
  Verified by a data run, not in CI.
- **OA-TBFM-019** A flight is decoded all or nothing, not the message: an `air` with a refused field
  is rolled back (rows and counters) and counted with its field and reason (`rejected`,
  `first_reject`, per field and per reason), its sibling flights are kept, and a `tma` with bad
  attributes goes the same way; a bad envelope, a wrong root, an XML error and a capacity overrun
  still refuse the whole message. An `air` with no section is refused as a missing `airType`.
  Statistics and the replay pipeline count the refused flights.
- **OA-TBFM-020** `spd` carries its unit with the value (`spd_unit`: none, knots, Mach, unknown), read
  from the value's form because the feed has no marker: `ddd.d` is knots, `d.dd` is Mach (all
  jets in the recorded sample), any other form is stored with the unknown unit and counted
  (`unknown_units`); units are never mixed in a column without it.
- **OA-TBFM-021** A schedule flag with a word other than `YES` or `NO` keeps the flight, stores the flag
  as unknown and is counted (`unknown_words`); an unknown change type still refuses the flight.
  `msgId` (ten digits) is stored as `u64`.
- **OA-TBFM-022** Values are trimmed of outer whitespace; the site-adapted labels (`gat`, `cfg`, `scn`,
  `cat`) may hold interior spaces (printable ASCII), identifiers and fixes may not. The TBFM schema
  is not in the repository, so that labels allow spaces is a decision, not a confirmed rule.
- **OA-TBFM-023** Text split by a comment or CDATA section is joined before validation, and the 64-byte
  working bound applies to the total.
- **OA-TBFM-024** A namespace URI written with a character reference compares as its expanded text, so the message is
  not refused as foreign.
- **OA-TBFM-025** The calendar helper refuses years outside 1970 to 9999, months outside 1 to 12 and days that do not exist in the
  month; hour 24 is refused.
- **OA-TBFM-026** Metering state is held per meter fix, up to four fixes per flight: fix, ETA, STA,
  the message time of each, runway and the frozen flag. A section without a fix name applies to no
  fix and is counted as `metering_fix_unknown`; a fifth fix is counted as `metering_overflow` and
  overwrites nothing. The replay hash writes the fixes in name order.
- **OA-TBFM-027** A TBFM row whose callsign contradicts the held flight's applies none of its metering
  and is counted as a conflict and in `conflict_refused`; a row carrying identity only applies as before.
- **OA-TBFM-028** An unknown frozen word sets the fix's frozen-unknown bit and clears its frozen bit
  until a later `YES` or `NO`. An empty ETA or STA element clears that fix's value and its message
  time, counted as `metering_cleared`.

### TFMS data service (oa-tfms)

Built on the survey in `docs/TFMS_SURVEY.md` (4,237 real documents, flight data, flow
information and feed status). Decision: the decoder follows the oa-fixm and oa-tbfm pattern; flow
messages are a separate row type; the TFMS `gufi` is linked to the SFDPS plan identifier, not to
the SFDPS `gufi` (they are different kinds of value, survey).

- **OA-TFMS-001** Times are parsed from strict ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SS`, an optional
  fraction of one to nine digits, `Z`) into Unix milliseconds (`i64`); any other shape, digit,
  fraction or range is refused with its own error.
- **OA-TFMS-002** Scalar fields have strict parsers: names (bounded, upper-case letters, digits
  and a few separators), unsigned integers, altitudes (hundreds of feet with an optional letter),
  decimal and degrees-minutes-seconds angles to 1e-7 degree, booleans, vocabularies and whole
  words; each refuses anything else.
- **OA-TFMS-003** Rows are caller-owned structs of arrays with a stated capacity and exact size
  guards; every value has an explicit absent form (`NO_TIME`, `NO_NUM`, `NO_COORD`, `NO_STR`, a
  zero code or a zero name).
- **OA-TFMS-004** Every flight message becomes one row whose identity (message kind, trigger,
  aircraft identification, flight reference, GUFI, departure and arrival, source facility and
  time, computer id, categories) comes from the message attributes and the qualified aircraft
  identifier, which must agree; an unknown message type is a row of kind `other`.
- **OA-TFMS-005** Positions (degrees-minutes-seconds and decimal), time at position, altitudes
  in feet, speeds and the next position are stored as fixed point in 1e-7 degree, feet and knots.
- **OA-TFMS-006** Estimated, actual, scheduled, proposed and metered times with their types,
  fixes with times, coordination, boundary crossing, departure and arrival, the airline's
  out/off/on/in, runway and gate times and the original times are stored as Unix ms.
- **OA-TFMS-007** Route text is kept in the bounded string table, entity-decoded, with the legacy
  format preferred over the element text in either order, and with remarks and the departure and
  arrival procedure names.
- **OA-TFMS-008** A traffic management initiative flight list becomes one flight row per entry,
  with the entry's status, update type and time, FCA identifier and the number of `fxaFlight`
  elements; the message's own time and facility go to every entry.
- **OA-TFMS-009** Restrictions, advisories, FCA/FEA definitions and airport configurations become
  flow rows with program type, scope, element, start, end, rates, identifiers and text; the
  program of an advisory is read from whole words of its title and a cancellation is flagged.
- **OA-TFMS-010** The identity attributes of a message and the identity in its body must agree
  (refused as inconsistent otherwise); the aircraft identification, flight reference, source
  time and message type are required.
- **OA-TFMS-011** Every field has its own refusal naming the field and the kind (missing, too
  long, bad character, format, time, vocabulary, range, duplicate, inconsistent, not a leaf,
  text), with the offset of the value.
- **OA-TFMS-012** A message is accepted whole or not at all (OA-TFMS-023); a capacity
  overrun or a text-table overrun leaves the caller's rows and text table exactly
  as they were before the document.
- **OA-TFMS-013** A document that is not well-formed, whose root is not `tfmDataService` in the
  service namespace, or whose content is refused is rejected with a reason; status documents,
  empty documents and mixed documents are classified.
- **OA-TFMS-014** Capacity of flight rows, flow rows and text bytes is stated and never exceeded;
  reaching it is a reject reason, never a growth; after construction no column or table grows.
- **OA-TFMS-015** Unknown elements (a whole subtree counts once), unknown attributes and unknown
  namespaces are counted, not errors, and elements are matched by namespace and local name
  whatever the prefix; known elements that are deliberately not stored are counted separately.
- **OA-TFMS-016** The decoder never panics: every truncation, byte replacement, deletion and
  insertion of flight and flow documents is decoded or refused, and the columns stay
  consistent.
- **OA-TFMS-017** Every message of the real TFMS sample (`OPENATCA_SCDS`, directories named `tfms*`)
  decodes with no reject and no unknown path; the test reports messages, rows by type, rejects by
  reason, field errors by field, distinct flights and throughput, which must be at least 20,000
  messages per second (parse and decode, one thread, release builds). Verified by a data run, not in
  CI.
- **OA-TFMS-019** Counters over many documents (accepted, messages, rows by kind, rejects by
  reason, field errors by field, unknown and ignored paths) are folded by a free function.
- **OA-TFMS-022** The default capacities and the vocabulary tables agree with the codes.
- **OA-TFMS-023** A refused field refuses its message, not the document: the message (or TMI flight list
  entry) is rolled back with the text table and counters, counted with its field and reason, and
  its siblings are kept; only an unreadable document or a capacity overrun is refused whole.
- **OA-TFMS-024** A word outside a vocabulary (trigger, status, categories, time types, program, scope,
  true/false flags) keeps the message with the column marked unknown (`UNKNOWN_WORD`,
  `flag::UNKNOWN`) and counted; the direction of a position still refuses the message.
- **OA-TFMS-025** Ten-digit identifiers (`flightRef`, restriction id, reference id, number) are `u64`; eleven
  digits are refused. The replay tables key on them and hash ordinary values as before.
- **OA-TFMS-026** Text split by a comment or CDATA section is joined, for values and for the text table,
  with the size bounds applied to the total.
- **OA-TFMS-027** A speed is stored in thousandths with its unit (`speed_unit`, `tas_unit`: none, knots, Mach,
  unknown): a whole number, `ddd.d` and `Nddddd` are knots, `d.dd` and `Mddd` are Mach; any other shape of
  digits, `.`, `M` and `N` is kept with unit unknown (the value when it reads as a number) and counted
  (`unknown_units`), and the message is kept; a byte that is none of those refuses the message as before.
- **OA-TFMS-029** A namespace URI written with a character reference compares as its expanded text, so the message is
  not refused as foreign.
- **OA-TFMS-030** The calendar helper refuses years outside 1970 to 9999, months outside 1 to 12 and days that do not exist in the
  month; hour 24 is refused.
- **OA-TFMS-031** A link made by acid, departure and arrival is re-checked on every row once the TFMS
  flight holds a GUFI: a GUFI naming the linked flight makes it an identifier link; one naming another
  flight, or a linked flight holding a different plan identifier, drops it, counted as
  `link_text_disagree`. The report prints links by identifier and by text.
- **OA-TFMS-032** A row that replaces an estimated or actual time sets that time's type and estimate
  flag from the row, or clears them when the row carries none.
- **OA-TFMS-033** A TFMS or TBFM row whose source time is more than 300 s after the replay frame is
  refused before any flight is touched and counted as `source_time_future`; 300 s is accepted.
- **OA-TFMS-034** Unknown words, units and paths from the TFMS and TBFM decoders are counted with the
  replay errors and printed on the errors line. Ignored paths are printed there too but do not make a
  run partial.

## M1 — ADS-B history input

### JSON (oa-json)

- **OA-JSON-001** Parses exactly RFC 8259: every JSONTestSuite `y_` case is accepted and every
  `n_` case refused (gated on `OPENATCA_DATA/raw/jsontestsuite`, 95 and 188 cases), and a
  hand-written set of valid and invalid texts (leading zeros, `+`, `NaN`, trailing commas,
  single quotes, comments, vertical tab as whitespace, unterminated values) agrees.
- **OA-JSON-002** Every bound is a constant in `Limits` and exceeding it is a typed error with the
  byte offset: input bytes, nesting depth, string bytes (counted on the raw text between the quotes, escapes
  as written, the same on the plain and the escaped path),
  and node count (values plus object keys); a text exactly at a bound is accepted.
- **OA-JSON-003** Numbers are kept as their source text; `as_f64` returns `None` when the value is
  not finite, and `as_i64` returns `None` for a fraction, an exponent or a value outside `i64`
  (`i64::MIN` and `i64::MAX` are accepted).
- **OA-JSON-004** Strings decode the eight short escapes and `\u` including surrogate pairs; a lone
  or mis-ordered surrogate, a bad escape and an unescaped control character are refused with
  their own errors.
- **OA-JSON-005** Invalid UTF-8 anywhere in the input, a byte-order mark, and any non-whitespace
  after the top-level value are refused, the last with the offset of the first extra byte.
- **OA-JSON-006** Duplicate object keys are accepted and all kept in document order; `get`
  returns the last.
- **OA-JSON-007** Nothing recurses: a million nested arrays parse (with the depth limit raised)
  and are walked without overflowing the stack, and the default depth limit refuses them.
- **OA-JSON-009** The document is a flat arena in document order; `elements`, `members`, `get`,
  `skip` and the kind accessors give the right nodes for nested arrays and objects, and queries
  of the wrong kind or an out-of-range index return empty or `None`.
- **OA-JSON-010** No input panics: every prefix of a sample and 20 000 seeded random byte
  mutations give a document or an error.

### Tar archives (oa-tar)

- **OA-TAR-001** Reads ustar entries with prefix names, directories, empty files and data padded
  to 512-byte blocks, and finds the end-of-archive marker.
- **OA-TAR-002** A sequence of readers is one stream: splitting the archive at every byte offset
  into two parts, and into parts of one byte and zero bytes, gives the same entries.
- **OA-TAR-003** If the stream ends early, at any byte offset, the reader returns a typed
  `Truncated` (offset, stage, entry, declared size, data present) after the complete entries,
  never an error and never a panic; a stream ending between entries without the end marker, or
  inside the marker, is also `Truncated`; the reader stays finished.
- **OA-TAR-004** GNU long names (type `L`), PAX `path` overrides and ignored keys, skipped PAX
  global headers, and GNU base-256 sizes are read.
- **OA-TAR-005** A size over the entry limit, a name over the name limit, a long-name or PAX record
  over the metadata limit, a bad checksum, a non-octal size, a non-UTF-8 name, a negative
  base-256 size and data after a lone zero block are each refused with a typed error carrying
  the offset, and the reader then refuses further calls.
- **OA-TAR-006** Entry data the caller did not read is skipped; link, device and directory entries
  carry no data whatever the size field says.
- **OA-TAR-007** A reader error is reported with the stream offset and an interrupted read is
  retried.
- **OA-TAR-008** Seeded random byte damage and garbage of several lengths never panic.
- **OA-TAR-058** One `next_entry` call consumes at most `max_meta_records` long-name, long-link
  and PAX header records (zero-length ones included) and `max_meta_total_bytes` of their
  content; a chain longer than either is refused with a typed `TooManyMeta` error carrying the
  offset and the reader then refuses further calls, so a caller never waits on an unbounded run
  of extension headers. The default ceilings are 64 records and 1 MiB.
- **OA-TAR-059** A pending PAX `size` override applies only to the next header that is not an extension
  record: a long-name, long-link or PAX record that follows keeps the size in its own header.

### ADS-B history (oa-adsb)

- **OA-ADSB-001** A trace row with every column and an aircraft object decodes to the right time
  (base plus offset, to the millisecond), position (1e-7 degree), barometric and geometric
  altitude, ground speed (0.1 kt), track (0.1 degree), vertical rate, source type, callsign,
  squawk, category, `nic`, `nac_p`, `nac_v`, `sil`, `sil_type`, `version`, `gva` and `sda`;
  a row without an object has those fields absent.
- **OA-ADSB-002** Each flag bit (stale, new leg, rate is geometric, altitude is geometric) is read
  as readsb writes it; a geometric altitude is reported as geometric and not as barometric;
  `"ground"` sets the ground flag; null altitude, speed, track and rate are absent.
- **OA-ADSB-003** All 14 readsb source types are recognised by name in readsb's order; rows from
  files before 2022 (7 to 9 columns) decode with the source absent; extra columns are ignored.
- **OA-ADSB-004** Aircraft-object fields are range checked (bit-field widths) and trailing spaces
  are removed from callsigns; unknown keys are ignored; duplicate keys keep the last; a malformed
  or null known field is left absent and counted (OA-ADSB-025), the row is kept.
- **OA-ADSB-005** Only the rules the position's meaning needs (position range, flags, row shape,
  time) refuse a row, alone, counted under their own reason; the other rows of the trace are kept.
- **OA-ADSB-006** The box (edges inclusive) and the time window (`[from, to)`) are applied while
  decoding; rows outside are counted separately and not delivered.
- **OA-ADSB-007** A structural error (not an object, missing or malformed `icao`, `timestamp` or
  `trace`, an out-of-range timestamp, a JSON error) refuses the whole trace and leaves the output
  and the counts untouched; a `~` address sets the non-ICAO bit.
- **OA-ADSB-008** A trace over the row limit is refused whole; a row over the column limit and an
  object over the member limit are refused alone.
- **OA-ADSB-009** No trace input panics: every prefix of a sample and 5 000 seeded random byte
  mutations give reports or an error, and every kept report is in range.
- **OA-ADSB-010** The OAF1 payload (`docs/ADSB_PAYLOAD.md`) round-trips and has the documented
  layout: header, 80-byte little-endian records (`ADS3`: the last byte NIC_baro plus one, 0 absent; `ADS2`: that byte reserved).
- **OA-ADSB-011** A payload with a wrong length, magic, record length, reserved field, count or a
  record value out of range is refused and appends nothing; the encoder refuses an empty or
  out-of-range row range and more than the per-frame maximum.
- **OA-ADSB-012** The summary counts distinct aircraft, reports with `nac_p`, and those with
  `nac_p` of 8 or more, and finds position jumps (a pair the speed rule of OA-ADSB-028 calls
  impossible and at least 0.5 NM apart) between consecutive reports of one aircraft in time order,
  exempting a report
  that starts a new leg and counting closer pairs separately as noise; input order does not
  matter.
- **OA-ADSB-013** Scanning a day archive decodes gzip and plain trace files, skips other entries,
  counts and names a corrupt gzip and a JSON error without stopping, delivers one batch per
  trace with reports, and applies the time window.
- **OA-ADSB-014** An archive split into parts gives the same result as the whole; the first part
  alone ends in a typed truncation after delivering every complete trace before the cut; a sink
  error stops the scan.
- **OA-ADSB-015** `oa-adsb-clip` writes OAF1 MESSAGE frames sorted by time whose receive time is
  the first report's time, honours `--box`, `--from` and `--to` (Unix seconds or ISO UTC),
  reports truncation and exits 3 unless `--allow-truncated`, writes only frames to standard
  output with `--out -`, and exits 2 on bad arguments and 1 on an unreadable part.
- **OA-ADSB-016** On the real first part of an adsb.lol day archive (`OPENATCA_DATA/raw/adsblol`;
  the first 8 MiB, or all of it with `OPENATCA_ADSB_FULL`) no trace is refused and no row is
  rejected, reports are kept in a box around Chicago center, and under 0.1 % of consecutive pairs are position
  jumps; the test prints the counts. Verified by a data run, not in CI.
- **OA-ADSB-017** `oa-adsb-clip` starts a new frame when the next report is at least
  `--frame-ms` (default 1000) after the frame's first report, stamps each frame with its first
  report's time, and writes every report exactly once and in time order whatever the span.
- **OA-ADSB-018** `--frame-ms` outside 1 to 60000, or not a whole number, is refused with exit 2
  and the usage line; 1 and 60000 are accepted.
- **OA-ADSB-019** The frame splitter ends a frame at the span (a report exactly one span later
  starts the next) or at 60 000 reports, clamps the span to 1 to 60000 ms, and its ranges are
  contiguous, non-empty, in order and cover every report once.
- **OA-ADSB-020** A clip frames reports with any grouping, including the earlier one of up to
  60 000 reports per frame, and `decode_payload` gives the same reports in the same order.
- **OA-ADSB-021** The `ADS2` payload carries the measurements (wind speed and direction, true and
  indicated airspeed, Mach, magnetic and true heading, outer and total air temperature, roll, track
  rate) in 80-byte records at the documented offsets, round-trips them, and refuses a record whose
  direction, heading or roll is out of range.
- **OA-ADSB-022** An `ADS1` payload as the first clips wrote it still decodes, with the measurements
  absent and its own rules (64-byte records, zero bytes after offset 57, up to 60 000 records).
- **OA-ADSB-023** The measurements are read from the aircraft object (and indicated airspeed and roll
  from the row's own columns, the object overriding), are per observation and never carried to a row
  without them.
- **OA-ADSB-024** A malformed or out-of-range measurement is left absent and counted once per row in
  `Stats::bad_measurements`; the row is still kept; 360 degrees wraps to 0.
- **OA-ADSB-025** A row keeps its position when a field other than time, position, shape or flags is
  unknown, malformed, out of range or null: an altitude, speed, track, vertical rate, an object
  field (callsign, squawk, category, NIC, NACp, NACv, SIL, GVA, SDA, version, a non-object or
  oversized object) is left absent, an unknown source type becomes `unknown` and an unknown
  `sil_type` name becomes `unknown`, flag bits above the four readsb defines are cleared. Each
  occurrence is counted per field and per value (`Stats::unknown_fields`, `Stats::unknown_values`
  for the first 32 distinct pairs, the rest in `unknown_overflow`); counts add across traces. Flags
  that are null, not an integer or above 255 still refuse the row, because they say whether the
  position is current and continuous.
- **OA-ADSB-026** Rows of a trace whose address is 0x000000 or 0xFFFFFF (misconfigured
  transponders, shared by unrelated aircraft) are counted in `Stats::reserved_address` and not
  output; the same digits with the non-ICAO mark are an ordinary identifier.
- **OA-ADSB-027** `decode_payload_lenient` keeps the readable records of a payload and counts the
  rest (position or flags out of range dropped; unknown source kept as `unknown`; bad measurement
  kept absent; reserved byte ignored) and a wrong header or length still refuses the whole payload;
  `decode_payload` stays strict and gives the same reports on a clean payload. The `ADS1` and
  `ADS2` layouts are unchanged.
- **OA-ADSB-028** `jump_verdict` decides whether a displacement is possible from the distance, the
  time gap, the emitter category and the reported ground speeds: not over the category's hard cap
  (1,000 kt ordinary and reserved codes, 2,000 kt high-performance, unmanned and no-information,
  4,088 kt space), consistent with a reported ground speed (at most 1.2 times the larger plus 40 kt plus 2 kt
  per second of gap), and under the class ceiling when no ground speed is given. A 900 kt aircraft
  reporting 900 kt is plausible; a 450 kt aircraft that jumps 2,782 kt is not; a displacement
  within the position allowance is always plausible.
- **OA-ADSB-029** The emitter category the jump rule uses comes from `category_observe`: an ordinary
  class is taken at once, a cap-raising one (`A0`, `A6`, `B0`, `B6`, `B7`) only after three
  consecutive printed categories agree, and a reserved code is ignored and never raises the cap above
  the ordinary one. The summary applies it, and a report that is itself a jump does not count.

- **OA-ADSB-150** The hard cap of an emitter category is 2,000 kt for `A0`, `A6`, `B0`, `B6` and no category
  (never below a configured ordinary cap), 4,088 kt for `B7`, and the ordinary cap for every other code, reserved
  codes included; the no-speed ceiling is 600 kt for `A1` and `A7`, 450 kt for `B1` to `B4`, 800 kt for `A2` to
  `A5` and `B6`, 200 kt for `C1` to `C3`, 4,088 kt for `B7` and 2,000 kt for every other code.
- **OA-ADSB-151** A pair beyond the position allowance whose time gap is not a positive number (NaN, zero,
  negative) or whose distance is not a number is a jump of the cap kind; within the allowance it is plausible
  whatever the gap; the allowance widens the cap and the ceiling alike.
- **OA-ADSB-152** With a ground speed on either or both reports, a displacement is plausible up to 1.2 times the
  larger speed plus 40 kt plus 2 kt per second of the gap and not beyond it, whatever the class ceiling; the hard
  cap still applies first, and with no ground speed the class ceiling applies.
- **OA-ADSB-153** `is_jump` is true exactly when `jump_verdict` is not `Plausible`.
- **OA-ADSB-154** Every field of an `ADS2` record (geometric altitude, vertical rate, category, NIC, NACp, NACv,
  SIL, SIL type, version, GVA, SDA and the rest) is encoded at its documented offset and decoded back unchanged.
- **OA-ADSB-155** Every field of an `ADS1` record that the layout has decodes unchanged, the measurements of
  the later layout are absent, and a non-zero reserved byte is counted and ignored.
  The trace's `nic_baro` is read as 0 or 1, and a value outside that, or a null, is counted by field.
- **OA-ADSB-156** A payload of exactly the most records of its layout is accepted and one more is refused; the
  length must be exactly header plus count records; `encode_payload` writes `to - from` records and refuses
  an empty, reversed or past-the-end range and one over the most; `frame_ranges` starts a frame at the first
  report that is a full span after the frame's first, or after the most rows, and clamps the span to 1 to 60000 ms.
- **OA-ADSB-157** A record with an unknown source, a bad measurement and a set reserved byte at once is kept,
  and each of the three counts shows it; any two of them show as two.
- **OA-ADSB-158** Unknown values are counted per field and per value, cut at 24 bytes on a character boundary,
  kept for 32 distinct pairs with the rest in the overflow count; adding two `Stats` sums every count and merges
  their value tables (a pair both have is summed, one the table cannot hold goes to the overflow count).
- **OA-ADSB-159** The archive scan counts trace and other entries (a cut entry is not a trace entry), keeps
  at most 16 refusal messages while counting every refusal, refuses an entry over the trace size limit unread,
  and applies the gzip ratio limit only above 1 MiB of output.
- **OA-ADSB-178** Text that came from an archive (a tar entry name, a refusal reason) reaches the terminal or a
  log only through `printable`: every character outside printable ASCII (0x20 to 0x7e), control characters,
  DEL, C1, bidirectional overrides and all other non-ASCII included, is written as `\u{..}`, so an entry name
  cannot send escape sequences to the operator. The stored refusal messages and the `TRUNCATED` line use it.
- **OA-ADSB-179** The ADS-B emergency status is read once, in `oa_adsb::emergency` (row w2-69). The 56-bit ME field of a
  type code 28 subtype 1 message gives the 3-bit emergency state (0 none, 1 general, 2 lifeguard, 3 minimum fuel, 4 no
  communications, 5 unlawful interference, 6 downed aircraft, 7 reserved) and the Mode A code of its 13-bit identity field
  (RTCA DO-260B 2.2.3.2.7.8.1); a message of another type code or subtype has none. The readsb `emergency` text of an
  archive's aircraft object (`none`, `general`, `lifeguard`, `minfuel`, `nordo`, `unlawful`, `downed`, `reserved`) reads as
  the same state, and any other text as none, never as a guessed state. The vectors are built from the bit layout, not
  recorded off the air, and all 4,096 codes are checked. The status reaches the session as the input event
  `EmergencyStatus` (normalized text row `EMERGENCY`, surveillance source, an address, no flight identity, the state 0
  to 7 as its last column; input log tag 9): a state above 7, no address or one above 24 bits, a flight identity or
  another source is refused at the row, at the staging and at the log decode. It is additive: no earlier row, record
  or tag changes, and a log with none of it is the log it was (OA-TRK-460 holds what the session does with it).
  - **Tests.** `crates/oa-adsb/tests/emergency.rs`;
    `an_emergency_status_row_round_trips_and_a_malformed_one_is_refused` (`tools/oa-regional-input/src/input.rs`); the
    log codec rows of `input_log_codec_tests.rs`;
    `an_emergency_status_and_its_acknowledgment_replay_from_the_log_with_their_entry_chain` (`input_log_tests.rs`).
- **OA-ADSB-160** `parse_iso` reads `YYYY-MM-DDTHH:MM:SSZ` to the exact Unix second and refuses an out-of-range
  month, day, hour, minute or second (a leap second 60 is the next minute) and any other shape.
- **OA-ADSB-173** An `ADS3` payload (the magic the writer uses) carries NIC_baro in byte 79 as NIC_baro plus one (0
  absent, 1 for 0, 2 for 1) and reads it back; a byte above 2 is counted as a reserved byte and NIC_baro is absent. An
  `ADS2` payload (an older clip) reads with NIC_baro absent, and a non-zero byte 79 under `ADS2` or `ADS1` is counted as a
  reserved byte and is never read as NIC_baro. A reader of `ADS1` and `ADS2` only refuses an `ADS3` payload by its magic.
- **OA-ADSB-161** The clip command line reads every flag (`--out`, `--box`, `--from`, `--to`, `--frame-ms`,
  `--allow-truncated`, `--help`, `-h`, parts), with times as Unix seconds or ISO, and refuses a missing value, an
  unknown option, a bad box, a frame span outside 1 to 60000 ms, a missing output or no parts. No box is built in: a command without
  `--box` is refused.

- **OA-ADSB-162** A command-line date is refused unless its day exists in its month (28 or 29 days in
  February by the Gregorian leap rule, 30 in April, June, September and November) and every field is
  plain digits, with no sign.
- **OA-ADSB-170** The supported speed envelope `SPEED_ENVELOPE_KT` is the highest hard cap of any category
  (4,088 kt) and `SPEED_ENVELOPE_MPS` is the same in metres per second.
- **OA-ADSB-171** A payload record whose report time is before 2000-01-01T00:00Z or at or after
  2100-01-01T00:00Z (`TIME_MIN_NS`, `TIME_MAX_NS`) is dropped and counted (`dropped`, `bad_time`); the strict
  decoder refuses the payload.
- **OA-ADSB-172** The trace decoder refuses and counts (`REJ_TIME`) a row whose absolute time (base plus offset) is
  outside `TIME_MIN_NS..TIME_MAX_NS`, so every row it produces is one the payload reader accepts.
- **OA-ADSB-176** A squawk is read once, in `oa-adsb`, as four octal digits: `7700` is code 0o7700. A
  value with a digit 8 or 9 or above 7777 is no code and is counted as `squawk_invalid`; the position
  is kept and tracked without a code. Every reader of a squawk uses this conversion.
- **OA-ADSB-100** (proof) The record decoder, for every `ADS2` record (80 octets) and every `ADS1` record
  (64 octets), never panics or overflows; a record it keeps has a position inside +-90 and +-180 degrees,
  a source type that is absent, known or `unknown`, and anomaly bits among the three that exist.
- **OA-ADSB-101** (proof) For every byte string of up to 176 octets the payload header check never panics, and
  a header it accepts has a length of exactly header plus count records; for a payload with a valid header and 4
  records of either layout (the record decoder and the column append taken as their stated contracts),
  `decode_payload_lenient` and `decode_payload` never panic or overflow, kept plus dropped equals the
  records, each anomaly count is at most the kept records, and the strict decoder reports only a record
  below the count.

## M2 — Weather inputs

### Aviation Weather Center data (oa-awc)

The crate reads AWC METAR files only; other AWC products are not read. It is built on the captured
METAR files in `raw/awc`; fields and null patterns are recorded in that directory's `SOURCE.md`.

- **OA-AWC-001** Timestamps are strict ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`, optional fraction of one
  to three digits, years 2000 to 2099); other forms, impossible dates and `:60` are refused.
  Station and aircraft identifiers are 3 to 4 (aircraft type 2 to 4) upper-case letters or digits.
- **OA-AWC-002** A METAR row carries station, observation time, position, altimeter (tenths of hPa),
  temperature and dew point (tenths of a degree), wind (`VRB` coded), gust, visibility in hundredths
  of a mile with the "or more" flag for `"10+"` (strings and numbers both read), flight category and
  the raw text; absent and null fields give the `NONE` sentinels.
- **OA-AWC-003** The altimeter group is read from `rawOb` (`A3014` as inHg times 100, `Q1021` as hPa,
  nothing after `RMK`) and compared with `altim`; compared, disagreeing (over 0.4 hPa), missing and
  no-group records are counted, and a disagreeing row keeps its fields but has its altimeter withheld.
- **OA-AWC-004** Duplicate METARs (same station, observation time and type, as in overlapping hourly
  files) are removed by `finalize_metar`, keeping the greatest receipt time then text; duplicates and
  keys whose copies differ are counted, and the table is identical whatever the order of the files.
- **OA-AWC-006** `indicated_altitude_ft` converts pressure altitude and a setting in hPa to indicated
  altitude with the ISA relation (identity at 1013.25 hPa; about 270 ft at 1023.1 hPa), and returns
  nothing for a setting or altitude outside its bounds.
- **OA-AWC-007** A METAR record that is not an object, lacks a required field, has a bad identifier,
  time, type or code, or a value out of its bound is refused alone, appends nothing and is counted by
  reason; the other records of the file are kept.
- **OA-AWC-008** A file that is not valid JSON, not an array, or holds more records than the limit is
  refused whole with a typed error and leaves the table and counts unchanged; a file that would
  exceed the table row limit is refused before anything is appended.
- **OA-AWC-015** No input panics: every prefix of a METAR sample and 400 seeded random byte
  mutations of it give a table or a typed error.
- **OA-AWC-024** The ISO timestamp parser's calendar helper refuses years outside 1970 to 9999, months outside 1 to 12 and days that
  do not exist in the month (29 February of a non-leap year, day 31 of a 30-day month); hour 24 is refused.

## Weather aloft (oa-grib2)

GRIB Edition 2 decoder for NOAA RAP and HRRR winds and temperatures aloft, written from the WMO
Manual on Codes (FM 92 GRIB) and NCEP's public GRIB2 documentation. Pure core; not yet wired into
`oa-replay`.

- **OA-GRIB-001** Reads sections 0 to 8 of GRIB Edition 2: several messages back to back in one
  file, several fields in one message (sections 4 to 7 repeated, section 3 optionally omitted so
  the previous grid holds), and the local-use section is skipped.
- **OA-GRIB-002** Every input is bounded and inconsistent input is refused with a typed error:
  message length (`MAX_MESSAGE_BYTES`), grid points (`MAX_GRID_POINTS`, `MAX_MESSAGE_POINTS`),
  fields per message (`MAX_FIELDS_PER_MESSAGE`), section lengths, section order, end marker
  `7777`, truncation, a point count that disagrees with the grid, and group lengths that do not
  add up. Damage to the message framing stops the file walk and is reported without losing the
  messages before it.
- **OA-GRIB-003** Grid template 3.30 (Lambert conformal) is read on a spherical earth. The
  projection maps latitude and longitude to fractional grid indexes and back (round trip under
  1e-6 of a cell, both hemispheres, tangent and secant cones), the first grid point maps to
  index (0, 0), and grid length at LaD is carried to the map plane.
- **OA-GRIB-004** Grid template 3.0 (regular latitude/longitude) is read, with the stated far
  corner checked against Ni, Nj and the increments; longitude wraps on a global grid.
- **OA-GRIB-005** Anything else is refused with its own typed error: scanning modes other than
  0x00 and 0x40, earth shape codes other than the spherical 0, 1, 6 and 8, and grid templates
  other than 3.0 and 3.30.
- **OA-GRIB-006** Product templates 4.0, 4.1, 4.8 and 4.11 give parameter (named for TMP, RH,
  UGRD, VGRD, VVEL, HGT and PRES; the raw discipline, category and number are always kept), fixed
  surface type and scaled value (isobaric in Pa, height above ground in m), reference time and
  forecast lead; other templates are refused.
- **OA-GRIB-007** Data representation template 5.0 (simple packing) decodes exactly
  `(R + X * 2^E) / 10^D` for every bit width from 0 to 32, and a field of zero bits per value is
  constant.
- **OA-GRIB-008** Template 5.2 (complex packing) decodes groups of any width and length from
  the group tables (NG entries in each table, the last length taken from the template), and
  honours missing-value management 1 and 2 for single points and for whole groups.
- **OA-GRIB-009** Template 5.3 (complex packing with spatial differencing) decodes orders 1 and 2
  with descriptors of any width and a negative minimum; with missing-value management the
  differencing runs over the non-missing points only.
- **OA-GRIB-010** Section 6 indicators 0 (bitmap follows), 254 (previous bitmap) and 255 (none)
  are honoured; the number of set bits must equal the number of data values; missing points are
  NaN and counted.
- **OA-GRIB-011** Data representation templates other than 5.0, 5.2, 5.3 and 5.40 (5.41 PNG,
  and the unassigned numbers) are refused with `UnsupportedPacking(template)`; the message is
  recorded as skipped and the next message of the file is still decoded.
- **OA-GRIB-015** No input makes the decoder panic: every truncation of a message and thousands
  of randomly mutated messages produce a value or a typed error.

- **OA-GRIB-020** `inspect_stream` reads sections 1 to 6 of every field, including fields
  whose packing is not supported, and names the packing template number.

- **OA-GRIB-023** Template 5.40 decodes a hand-built message: the codestream's samples are the
  packed integers and are scaled by `(R + X * 2^E) / 10^D`; a bitmap spreads the values over the
  grid; a field of 0 bits per value is constant and has no codestream.
- **OA-GRIB-024** Template 5.40 refuses what does not hold together: a compression type other than
  lossless, a sample depth or point count that differs from the section, a section that is not 23
  octets, and a damaged codestream (typed `Jpeg2000(error)`); the next message of a file is
  still decoded.
- **OA-GRIB-025** The value count of section 5 is checked against the grid's point count (or the
  bitmap's set bits) before anything is unpacked or allocated, for templates 5.0, 5.2, 5.3 and
  5.40, and the unpackers refuse a count beyond `MAX_GRID_POINTS` when called directly; a message
  claiming 4,294,967,295 values with zero bits each, or one group of that length, is refused with
  a typed error and nothing is sized from the claim.
- **OA-GRIB-050** `oa-grib2` refuses a decoded value that is not finite after scaling with a typed error for
  simple and complex packing; only a point the field marks missing comes out as NaN. The retained
  `crates/oa-grib2/src/tests.rs::scaling_that_leaves_the_f32_range_is_refused` test covers this decoder
  behavior.
- **OA-GRIB-051** A complex-packed field's scratch memory (group tables, packed integers and the
  decoded values) is computed exactly and checked against a cap before anything is allocated:
  one length-one group per point with zero-bit tables and no data is refused when it exceeds the
  cap, and the limits are small enough to test with modelled values. The real RAP, HRRR and GEFS
  fields pass.
- **OA-GRIB-052** The cap is `Limits::scratch_bytes`, default 128 MiB, and does not depend on the
  size of the data section. A 16 Mi-point grid of length-one groups needs 448 MiB and is refused;
  a test builds the same construction at 300,000 points under a 1 MiB cap and sees
  `ScratchBudget` with the exact byte counts.
- **OA-GRIB-053** Scratch is 28 bytes per point-and-group (16 per group, 12 per point): the RAP 130
  grid (151,987 points) needs under 5 MB even with a group per point and HRRR CONUS (1,905,141
  points) 53 MB, so an ordinary field, including a constant one, decodes under the default.
- **OA-GRIB-054** A complex field that declares more groups than points is refused with a typed
  error before its tables are read.
- **OA-GRIB-055** A group width is the width reference plus a 32-bit table entry, added in 64 bits and
  refused as `BadPacking` above 32 bits; no header field is added to or shifted before it is checked.
  The descriptor that overflowed 32 bits (reference 32, delta 0xFFFFFFFF) is the committed fuzz seed
  `fuzz/seeds/grib2/width-overflow.grib2`.
- **OA-GRIB-056** A reference time (and the end of a statistical interval) must be on the Gregorian
  calendar: day within the month (leap years by the 4, 100, 400 rule), hour 0 to 23, minute 0 to 59,
  second 0 to 60; 2023-02-29, 1900-02-29, February 30 and 31 and April 31 are refused, 2000-02-29 and
  2024-02-29 are read.
- **OA-GRIB-057** Product templates 4.8 and 4.11 are decoded and their interval is kept: the end of the
  interval, the number of time ranges and the statistical process (`Field::interval`, `None` for
  templates 4.0 and 4.1). The interval starts at the reference time plus the forecast time.
- **OA-GRIB-059** Section and message lengths that would wrap an offset are added with checked arithmetic: a damaged length at the
  top of the address space ends the scan or is refused with a typed error, never a panic.
- **OA-GRIB-060** Decoding is bounded by the input's size: one call of `decode_stream` (all its messages together)
  or `decode_message` may decode `work_budget(input bytes)` grid points, 4 Mi plus 64 per input byte. A field
  that does not fit is refused with `Grib2Error::WorkBudget` before any of it is unpacked, so a message that
  declares 16 Mi points in a few hundred bytes (a constant field, a flat codestream) costs nothing. The densest
  real input has 12.9 points per byte; reading the inventory (`inspect_stream`) is not limited.
- **OA-GRIB-062** A fixed-surface level whose value is missing decodes as absent (`None`), and crosses
  the C ABI as NaN; it is never 0.
- **OA-GRIB-063** A template 5.40 field is refused for its size before any of its samples are decoded: the
  codestream header is read first, and a field whose codestream declares a signed image, another depth than
  the bits per value, or other than exactly its point count (`width * height`, either side of it) is refused
  with `BadPacking`, so the work budget charged for the grid's points is the most the decoder is asked to do.
- **OA-GRIB-064** A bitmap reused by indicator 254 is used only on a grid with the same number of points as the
  grid it was built for (`nx * ny`, so 12 x 1 may reuse the bitmap of 4 x 3); a field on a grid with one point
  more or fewer is refused with `BadBitmap`, so a field never has more values than its grid has points.

## JPEG 2000 decoder (oa-j2k)

JPEG 2000 Part 1 codestream decoder for exactly the profile of NOAA's GRIB2 template 5.40, written
from ITU-T T.800 (08/2002) (`raw/standards/itu-t800`) with no outside code: a raw codestream with
one tile, one component, LRCP, the reversible 5-3 wavelet, no quantization and code-block style 0.
Everything else is refused with a typed error. Pure core.

- **OA-J2K-001** The MQ arithmetic decoder (T.800 Annex C) reproduces the 256-bit test sequence of
  the identical coder in JBIG2 (T.88 H.2) from its published encoding, and decodes what an
  independently written MQ encoder produces over all 19 contexts, with the initial context states
  of Table D.7. Past the end of a segment it is fed 1-bits and never fails.
- **OA-J2K-002** Tag trees (B.10.2) decode a hand-written bit string, and round-trip random trees
  from 1 x 1 to 9 x 9 leaves queried in random order at rising thresholds. Decoding is iterative
  with a bounded depth.
- **OA-J2K-003** Packet headers are read with the bit stuffing of B.10.1: after 0xFF the next byte
  carries seven bits and its top bit must be 0, and a header ending on 0xFF is followed by one
  stuffed byte.
- **OA-J2K-004** The inverse reversible 5-3 transform (Annex F) is integer exact: known vectors
  (including the floor of a negative sum), a single sample of either parity, every length 1 to 40
  at both parities, and 2-D reconstruction with odd sizes and odd image origins over up to 4
  levels, horizontal then vertical as F.3.2 requires.
- **OA-J2K-005** The EBCOT block decoder (Annex D) reproduces what an independently written block
  encoder codes, for all four sub-band orientations (zero-coding contexts of Table D.1), blocks of
  1 x 1 to 64 x 64 and sparse, dense and signed data; more coding passes than bit-planes allow are
  refused.
- **OA-J2K-006** Whole codestreams round-trip exactly: 1 x 1 to 451 x 33 images of 1 to 16 bits
  with 0 to 6 levels, code blocks of 4 x 4 to 1024 x 4, signed samples, odd image offsets,
  one to eleven quality layers, constant and extreme images.
- **OA-J2K-007** Two frozen byte-for-byte codestreams decode to their known samples, and the test
  encoder still produces the first of them.
- **OA-J2K-008** Everything outside the profile is refused with its own typed error: a missing SOC,
  the markers POC, PPM, PPT and RGN (informative TLM, PLM, PLT, CRG and COM are skipped), other
  progression orders, a multiple component transform, code-block styles other than 0, the 9-7
  wavelet, precincts, SOP and EPH markers, quantization other than none, subsampling, several
  components, tiles or tile-parts, bit depth above 16, a missing EOC or bytes after it, and a
  Psot beyond the stream.
- **OA-J2K-009** Packet damage is refused: a packet running past the data, bytes after the last
  packet, and exponents that leave a band no magnitude bit-planes.
- **OA-J2K-010** No input makes the decoder panic: every truncation of a codestream, four thousand
  randomly mutated ones and garbage after valid headers produce an image or a typed error (release
  builds check overflow as well, RULESET E3).
- **OA-J2K-011** Bounds are enforced before allocation: image sides (`MAX_DIM`), samples
  (`MAX_SAMPLES`), code blocks (`MAX_CODE_BLOCKS`), levels, layers and coding passes.
- **OA-J2K-012** COC and QCC override COD and QCD for component 0 in either order; a COC, QCC or
  second COD that names another component or repeats is refused.
- **OA-J2K-013** Tier-1 work (samples visited over all coding passes of all included blocks) is
  counted from the packet headers and refused with `WorkBudget` before any block is decoded when
  it exceeds `work_budget`: at most `3 * (bits + 8)` visits per sample and at most `WORK_FLOOR`
  plus `WORK_PER_BYTE` per byte of tile body, which every real RAP, HRRR and GEFS field passes with
  margin.
- **OA-J2K-050** Magnitude bit-planes are bounded by the SIZ precision at header parse (each
  quantization exponent is at most the sample bits plus the sub-band gain: 0 for LL, 1 for HL and
  LH, 2 for HH), and the inverse lifting uses checked arithmetic, so no coefficient can overflow
  32 bits: an inconsistent stream or an overflowing line is refused with a typed error.
- **OA-J2K-051** A code-block size or a resolution rectangle that would overflow `w * h`, the flag-array size or a row offset, or that
  runs backwards, is refused with a typed error; a coefficient array too short for a row is an error, not a silent stop.
- **OA-J2K-014** The codeword segments a stream could create (code blocks times layers, known from the
  headers) are capped at `MAX_SEGMENTS` (65,536) and the working tables at `MAX_SCRATCH_BYTES` (72 MiB),
  refused before any table is built. Largest real input over 6,068 template 5.40 messages: 58 blocks, 1
  layer, 58 segments, 151,987 samples, 57,485 body bytes. A 32768 x 512 claim with 8 x 8 blocks and 64
  layers is refused as `TooManySegments`.

## SWIM STDDS terminal data (oa-stdds)

- **OA-STD-001** Classifies a message by its root element and namespace into a product kind: TAIS
  `TATrackAndFlightPlan`, SMES/ASDE-X `asdexMsg` by its first report child (Cat11 `positionReport`,
  Cat10 `adsbReport`, Cat10 `mlatReport`), the other STDDS terminal-entities namespaces (APDS, ISMC,
  RVR, TDES, any other), and the FIXM-mediated `MessageCollection` by `metadata@messageType`. Element
  names and structure follow the FAA's public FIXM-Mediated STDDS Data Overview v2 (mapping tables,
  sections 2.3.1 to 2.3.4) and the STDDS R6P2 release notes (sections 4.2 to 4.5); no real STDDS message
  was available, so every unit and name marked ASSUMED in the crate docs awaits confirmation on real data.
- **OA-STD-002** A message of no known kind is counted by kind and its root name and namespace are kept
  in a bounded table; it is never an error.
- **OA-STD-003** A TAIS message parses into typed records with `src` and, per `record`, every track field
  (`trackNum`, `mrtTime`, `lat`, `lon`, `reportedAltitude`, `vx`, `vy`, `vVert`, `reportedBeaconCode`,
  `acAddress`, `status`) and flight-plan field (`acid`, `acType`, both beacon codes, both altitudes,
  `airport`, `runway`, both flight-rule fields, `ECID`, `sfpn`, `ptdTime`, entry and exit fix, `type`,
  `status`, `delete`, `suspended`) in fixed integer units named in the field (1e-7 degree, Unix ms, feet,
  hundredths of a knot, feet per minute); no floating point is used.
- **OA-STD-004** A field absent from a record clears only its own presence bit and is no error; a
  position or velocity half without a readable partner is refused as an incomplete pair.
- **OA-STD-005** A field that is present but malformed (syntax, range, empty, too long) is a counted
  error naming the field and the byte offset of its element; the record is kept, the field is absent and
  its bit is set in the record's error word, the other fields are intact, and nothing is defaulted.
- **OA-STD-006** A field given twice in one record is a duplicate error at the second element and keeps
  neither value.
- **OA-STD-007** A latitude without a readable longitude, or the reverse (a delta-encoded message), is refused
  as an incomplete position pair in both TAIS and SMES, and so is a vx without vy or the reverse; neither
  half is kept, and the other fields of the record are kept.
- **OA-STD-008** Values are checked exactly: beacon codes are four octal digits, Mode S addresses exactly 6
  hex digits, decimals take no sign, exponent or spaces and round half away from zero, and each range
  (latitude +-90, longitude +-180, altitude -2,000 to 100,000 ft, velocity +-3,000 m/s, vertical rate
  +-30,000 ft/min) accepts its edge and refuses one past it.
- **OA-STD-009** Timestamps are strict ISO-8601 UTC (`Z` or `+00:00` only, real calendar dates, no leap
  second, years 1970 to 9999) read to Unix milliseconds; anything else is refused.
- **OA-STD-010** A field the sender marks `r="1"` is absent and counted as invalidated, not an error.
- **OA-STD-011** The records per message are limited (`Limits::max_records`); a message over it is refused
  whole with the offset of the first record over, and nothing from it is kept. Field errors past
  `Limits::max_errors` are counted as dropped, while each record's error word keeps every bit.
- **OA-STD-012** Input the XML reader refuses (truncated, DOCTYPE, bad bytes) is refused whole with the
  reader's byte offset and counted; every truncation and every single-byte deletion of every fixture
  returns a result without panicking.
- **OA-STD-013** Elements outside the known structure are counted per path in a bounded table (overflow
  counted too), only the topmost element of an unknown subtree is counted, and they are never errors;
  known elements that are deliberately not read are not counted as unknown.
- **OA-STD-014** An ASDE-X Cat11 `positionReport` parses into a typed report with `airport`, time,
  position, altitude, heading, speed, velocity, vertical rate, sequence and track numbers, Mode S address,
  Mode 3/A code, callsign, aircraft type, runway and target type; the Cat10 `mlatReport` and `adsbReport`,
  the FIXM-mediated forms and the other STDDS products are classified only.
- **OA-STD-015** A message of a classified-only kind returns its kind and is counted, with no record.
- **OA-STD-016** The statistics count messages per kind, refusals per reason, field errors per kind,
  records, records with errors, empty records, and per-field presence and refusal counts for TAIS and
  SMES; they hold counts only, never a message value.
- **OA-STD-017** A typed parser called on a message of another kind returns `WrongKind` with that kind and
  counts it, with no byte offset.
- **OA-STD-018** Parsing is deterministic: the same bytes give the same records whatever was parsed in
  between, and a parser and a statistics accumulator are reusable.
- **OA-STD-019** A `record` with no known field is kept with no bits set and counted as empty.
- **OA-STD-020** Element text is trimmed and its character references and CDATA are decoded before it is
  parsed.
- **OA-STD-021** The calendar helper refuses years outside 1970 to 9999, months outside 1 to 12 and days
  that do not exist (the table shared with the other crates' calendar helpers).
- **OA-STD-022** The namespace version (`vN-M`) is never compared, so a version change does not break
  classification, but the shape of the namespace (`...:terminal:entities:vN-M:service:name`) is.
- **OA-STD-023** Message frames of a recorded feed parse to the same counts as the same bytes parsed
  directly; the summary example reads such a feed (raw or gzip) and prints counts and schema names only,
  never a position, identity or time.
- **OA-STD-025** Forms the real feed uses are accepted: a decimal with up to 24 fraction digits (a heading
  printed as a binary double, still range checked), a callsign with an inner space, a runway with `*` or `+`,
  a flight plan status word up to 16 characters (`terminated`), and the sender's no-value words
  (`unavailable` for the vertical rate, `unassigned` for an entry or exit fix) as an absent field counted
  as present-empty, not an error. Encoding-damaged text (U+FFFD) and any other word stay refused.
- **OA-STD-026** An element with no text is a counted `present_empty` field, not a field error, for
  `flightPlan/rawFlightRules` (the real feed prints it empty as its normal absent form); every other field
  keeps an empty element as a refused field. A record with only present-empty fields is not an empty record.
- **OA-STD-027** The TAIS `track/pseudo`, `track/frozen`, `track/new` and `track/adsb` decode as booleans
  (`true`, `false`, `1`, `0`); the stats keep a `[false, true]` count per flag, which the summary prints (the
  flags are not identifying). `track/adsb` is the candidate radar-only marker.
- **OA-STD-043** The TAIS `track/coast` decodes as a boolean like the other track flags (`true`, `false`,
  `1`, `0`; an element is no longer skipped): absent stays absent, a present but unreadable value is a counted
  field error and the field is absent, and the stats keep its presence count and a `[false, true]` count
  (fifth flag), which the summary prints.
- **OA-STD-044** A numeric field, identifier or track flag absent from a TAIS or SMES record decodes
  as absent, never as 0 or false; beacon code 0000 and address 000000 are values, not absence.
- **OA-STD-045** A latitude/longitude or vx/vy pair with one half absent or unreadable keeps neither
  half and is counted as an incomplete pair.
- **OA-STD-046** SMES `nic`, `sil` and `NACp` decode in range (NIC and NACp 0 to 11, SIL 0 to 3; out of
  range is a field error), TAIS flight-plan `delete` and `suspended` decode as booleans, and every other
  skipped path is counted per path.
- **OA-STD-047** A Mode S address is exactly six hex digits; any other length is a counted field error.
- **OA-STD-048** The units of the TAIS track fields were checked against the same aircraft's ADS-B (matched by
  Mode S address, on a recorded day) and are: `lat` and `lon` WGS-84 degrees, `mrtTime` ISO-8601 UTC,
  `acAddress` the 24-bit Mode S address in hexadecimal (`000000` for none), `reportedAltitude` feet (whole
  hundreds), `vx` and `vy` knots east and north (not metres per second), `vVert` feet per minute. The parser
  keeps `vx` and `vy` in hundredths of a knot (`vx_kt_e2`, `vy_kt_e2`). `vxRaw`, `vyRaw` and `vVertRaw` are
  not read and their unit is unknown. The comparison numbers come from FAA data and are not in the
  repository (crates/oa-stdds/README.md).
- **OA-STD-028** The TAIS record header decodes: `recType`, `recSrc`, `recSTARSSrcID` as codes,
  `recSTARSTimestamp` as milliseconds since midnight (ASSUMED from the observed digits; range 0 to 24 h) and
  `recSAFAReceiptTime` as ISO-8601. The stats count the latency (receipt time of day minus STARS time of
  day, wrapped into a day and folded into -12 h to 12 h, so a skew is negative and a midnight crossing small) in ms buckets, the records lacking a time, and the distinct `recSTARSSrcID` values,
  never printing a time or an identifier.
- **OA-STD-029** The five service-status roots in the `...:vN-M:status` namespace (`AirportDataServiceStatus`,
  `TerminalAutomationInformationServiceStatus`, `TowerDepartureEventServiceStatus`,
  `SurfaceMovementEventServiceStatus`, `STDDSStatus`) classify as kind `stdds-status`; the service name and
  state are decoded (the root's `serviceStatus` text, or the top-level `p@k` ending in `Status` or `State` with
  its `v` for `STDDSStatus`) and counted as a value histogram. Any other root of that namespace is unknown.
- **OA-STD-030** An `AssetMessage` in the `https://mmixm.aero/base/` namespace classifies as kind `mmixm-asset`
  and is counted, not decoded.
- **OA-STD-031** ASDE-X `status/*` sub-elements other than `vertRate`, `nic`, `sil` and `NACp` are skipped and
  counted per path.
- **OA-STD-032** A refused field is diagnosed by its text's shape (length and the first 12 character classes
  with runs collapsed), kept per field and error kind in the stats and printed by the summary; no value is
  kept or printed.
- **OA-STD-033** A message is counted once: `messages == sum(kinds) + errors[xml]` after every refusal path;
  a refusal after classification adds to `errors` only; a direct `parse_tais`, `parse_smes` or
  `parse_status` call counts its records and refusals but never a message. The records read before a
  too-many-records or too-deep refusal are counted.
- **OA-STD-034** The message-level `src` (TAIS) and `airport` (SMES) follow the field rules: `r="1"` marks
  them absent and counted, a duplicate keeps neither and is a counted field error, a bad value is a counted
  field error.
- **OA-STD-035** The latency (receipt time of day minus STARS time of day) is folded into -12 h to 12 h:
  a true midnight crossing is a small positive latency and a skew of seconds counts in `<0`.
- **OA-STD-036** Integer fields (TAIS altitudes, `vVert`, `recSTARSTimestamp`, SMES `vertRate`) take whole
  numbers only: no fraction, no `+`, no `-0`, no leading zero beyond a single `0`; the counters (`trackNum`,
  `sfpn`, `seqNum`, `track`) take no leading zero. More than 12 digits is out of range. The SMES altitude is
  a decimal in the real feed and keeps rounding to feet.
- **OA-STD-037** A bound is compared with the exact decimal before rounding (so 90.00000004 degrees is out
  of range though it rounds to 90); a heading is at least 0 and below 360 (a value that rounds up to
  360.00 is stored as 0).
- **OA-STD-038** A fraction finer than a millisecond is rounded half up on its fourth digit with a carry
  into the second, minute and day (not truncated).
- **OA-STD-039** A status key or value longer than 64 bytes is counted (`status_key_too_long`,
  `status_value_too_long`), an empty one or one past the per-message limit in `status_dropped`, and a state
  past the table of distinct values in `status_table_overflow`; none is silent.
- **OA-STD-040** Only elements with no namespace or in the root's namespace are fields (the real feed's
  children are unqualified); an element in another namespace is unknown, counted, and nothing below it is
  read.
- **OA-STD-041** An `r` attribute other than `"1"` or `"0"` is a counted field error; an unknown element
  path is stored cut to 120 bytes.

## M3 — ASTERIX codecs (oa-asterix)

Encoder and decoder for EUROCONTROL ASTERIX category 021 (ADS-B target reports, Ed 2.7), 048 (monoradar
target reports, Ed 1.32) and 062 (system track data, Ed 1.21), written from the specifications (Part 1
Ed 3.1 for the general structure). A generic core (data block, FSPEC, item kinds, driven by one constant
UAP table per category) and a typed layer for the items the tracker needs; every other item round-trips as
raw bytes. The decisions where the specification leaves room are listed in the `wire` module docs.

- **OA-AST-001** A data block is CAT, a two-octet LEN that counts the header and every record (at most
  65 535), and records that tile the block exactly; several blocks in one buffer decode one after another,
  and a stream whose last block is cut short is refused.
- **OA-AST-002** The FSPEC is read and written bit 8 first with the LSB as FX: FRN 1 to 7 in the first
  octet, 8 to 14 in the second, and so on; the encoder writes the shortest FSPEC and sets FX only between
  octets.
- **OA-AST-003** Every item kind (fixed, extended, repetitive, explicit-length SP and RE, compound with
  extended and repetitive subitems) is walked from its constant table entry, and the untyped items of a
  record come back as exactly the bytes that were put in.
- **OA-AST-004** A block that is shorter than its header, has a LEN below three or past the input, holds no
  record, or is of a category other than 021, 034, 048 and 062 is refused with a typed error naming the
  category and byte offset; an error in the second record names record index 1 and a stream-absolute
  offset.
- **OA-AST-005** An FSPEC that is empty, ends with an all-zero octet that is not the only one, runs past
  the block or past the longest FSPEC the UAP can address, sets the bit of a slot the UAP leaves unused
  (CAT062 FRN 2 and 29 to 33, CAT021 FRN 43 to 47), or omits the data source identifier is refused.
- **OA-AST-006** An item whose FX chain does not end inside the record or within 32 octets, a repetitive
  item with a factor of zero or that runs past the block, an explicit-length field shorter than two octets
  or past the block, a compound item with no subitem, with a subitem the category does not define (naming
  the subitem), with FX on its last defined primary octet or (in an item decoded into fields) with a trailing all-zero
  primary octet, and a fixed item or subitem cut short are refused with the item number and byte offset.
- **OA-AST-007** A bit that the specification fixes to zero (a spare bit) is refused in every fixed and
  extended item and compound subitem whose table entry lists it, at the extension the specification puts it
  in (bits that are assigned in another extension of the same item are accepted); reserved enumeration
  codes are accepted.
- **OA-AST-008** A CAT021 record built by hand from the specification (data source, target report
  descriptor, high-resolution position, target address, quality indicators with an extension, Mode 3/A,
  flight level) decodes to the expected values and encodes to the expected bytes, the bytes derived from
  the LSBs in the test.
- **OA-AST-009** The same for a CAT048 record (time of day, descriptor, polar position, Mode 3/A, flight
  level, plot characteristics, aircraft address and identification, track number, Cartesian position, track
  status).
- **OA-AST-010** The same for a CAT062 record (time, WGS-84 and Cartesian position, velocity, Mode 3/A,
  aircraft derived data with address, identification and selected altitude, track number, track status,
  system track update ages, measured flight level, geometric altitude, rate of climb).
- **OA-AST-011** `encode(decode(bytes))` equals the bytes for every block the decoder accepts, and
  `decode(encode(record))` equals the record, for blocks with every typed item and every untyped item.
- **OA-AST-012** Untyped items, including SP and RE and compound, repetitive and extended items, are
  written back in FRN order to the same bytes whatever order they are given in.
- **OA-AST-013** The unit LSBs are named constants that cite the specification section; positions convert
  between raw counts and 1e-7 degree with at most half an LSB of error and the count survives the round trip
  through e-7 degree exactly; times convert between 1/128 s counts and milliseconds.
- **OA-AST-014** The encoder refuses a value that does not fit its element, a character outside the
  six-bit set, a latitude beyond 90 degrees, an item given twice, a raw item that is not exactly one
  well-formed item or whose slot does not exist, an empty block, too many records and a block over 65 535
  octets, with the record, item and kind.
- **OA-AST-015** Truncating every block of the corpus at every byte never panics: with LEN left alone every
  cut is refused, and with LEN made to match every cut is refused except those on a record boundary, which
  are valid blocks.
- **OA-AST-016** 4000 random mutations of the corpus (and 4000 arbitrary byte strings) never panic, and
  every mutation that is accepted re-encodes to exactly the bytes it was decoded from.
- **OA-AST-017** The bounds are named constants (block length 65 535, records per block, extension chain 32,
  repetitions 255, primary subfield 8) and hold at the edge: a block of exactly 65 535 octets and 255
  repetitions are accepted, one more is not.
- **OA-AST-018** Six-bit characters code A to Z, space and 0 to 9 and nothing else (six octets of zero in an
  identification are the one exception, see OA-AST-026); a latitude of exactly
  +-90 degrees is accepted and one count more is refused.
- **OA-AST-021** A refusal renders as text naming the category, the record, the data item (and subitem) and
  the byte, and leaves out the parts that do not apply.

## NAM ACC-to-ACC interface (oa-nam)
- **OA-NAM-001** The crate models exactly the 25 messages of the NAM Common Coordination ICD
  (NAS-IC-21009205 Rev G, Part II Table 2): FPL CHG EST CNL CPL MOD ABI MIS IRQ IRS TRQ TRS ASM RTI
  RTU RLA RTA POI PLA POA POJ TOC AOC LAM LRM; any other mnemonic is refused with Table A-1 code 60.
- **OA-NAM-002** Whatever `parse` accepts, `encode` reproduces byte for byte, and whatever `encode`
  produces parses back to the same value; where the ICD allows more than one spelling the model
  keeps which one was used. Arbitrary bytes never panic any parser.
- **OA-NAM-003** Every example message printed in Part II (sections 3.1.1 to 3.8.2) parses, encodes
  to its canonical text, and frames and unframes, each with its section and page as the citation.
- **OA-NAM-004** The tolerant parser accepts the typography of the printed examples (en dashes,
  a space beside a hyphen), counts the spaces it dropped, and refuses an example with a real
  defect (POA 3.7.3.3); the strict parser refuses any space beside a hyphen.
- **OA-NAM-005** An input that breaks a field rule is refused, never repaired, with an error that
  names the reason, the field, the offset and the Table A-1 LRM code a receiver would send.
- **OA-NAM-006** A message is 17 to 1800 bytes of printable ASCII between one pair of parentheses;
  shorter, longer, non-ASCII, or with parentheses inside is refused, and no input panics.
- **OA-NAM-007** The transport frame is a four-digit uppercase hexadecimal length followed by the
  message; partial input waits, lowercase or non-hex digits and lengths outside 17 to 1800 are
  refused, and the frame length must match the message.
- **OA-NAM-008** Field 22 amendments are accepted with or without a leading zero in the indicator,
  keep the spelling used, and obey the per-message rules (CHG and MOD change 07(a) alone; ABI
  carries fields 9 and 15).
- **OA-NAM-009** The Field 18 of an LRM is `RMK/` followed by an error code, a field number and
  text separated by oblique strokes; the LRM code tables of Table A-1 and Attachments 2 and 3 are
  data.
- **OA-NAM-010** In INACTIVE, an Activate request sends an IRQ and goes to ACTIVATING; every
  other event is ignored, and a request to send is refused (NAS-IC-82422100 Figure 3-3).
- **OA-NAM-011** In ACTIVATING, an IRS answering one of our IRQs goes to ACTIVE; an IRS timeout
  resends the IRQ; the optional retry limit sends a TRQ and goes to INACTIVE; a received IRQ is
  answered with an IRQ and an IRS; a received TRQ is answered with a TRS; a Deactivate request
  sends a TRQ and goes to INACTIVE; anything else is ignored (3.2.2.4.1.2).
- **OA-NAM-012** In ACTIVE, silence for the idle time sends an ASM; a LAM clears it; no LAM in time
  sends an IRQ and goes to ACTIVATING; a received ASM is answered with a LAM and a received IRQ
  with an IRS; a received TRQ is answered with a TRS and the session re-activates; a Deactivate
  request sends a TRQ and goes to DEACTIVATING (3.2.2.4.1.3).
- **OA-NAM-013** In DEACTIVATING, a TRS or a TRQ or the TRS timeout goes to INACTIVE; responses are
  still processed and sent; pending messages are abandoned and counted when the session ends
  (3.2.2.4.1.4).
- **OA-NAM-014** Message numbers run 000 to 999 and wrap; a received message from or to the wrong
  unit is discarded; received numbers are classified first, in order, duplicate or gap. Entering
  INACTIVE clears the inbound sequence baseline so the next tracked number is classified first.
- **OA-NAM-015** An answered-message table of at most 128 entries matches each LAM, RLA, PLA or LRM
  to the message it answers by kind and number, reports an overdue one (resending first when
  configured), and refuses a new message, numbering nothing, when full. A response-expected send
  whose next number remains pending is refused and counted without advancing the sequence.
- **OA-NAM-016** The session step is a pure function of configuration, state, event and time; it
  returns at most 8 actions, never reads a clock, and reports the next timer deadline.
- **OA-NAM-017** Every LRM code the codec can produce is in the code table, in increasing order,
  with the ICD's field and text.
- **OA-NAM-018** The ICD workload figures (Table 29 per-flight counts, Table 3-IV peak rates, the
  13.2 RTUs per handoff arithmetic, the latency and size bounds) are carried as data and agree
  with each other and with the codec's size limits.

## NAM ACC-to-ACC interface, review corrections (oa-nam)
- **OA-NAM-019** A CHG carries 13(b) and Field 18 (Table 4), except that a change of the ACID
  alone, a Field 22 holding the single amendment `07/`, may omit both (3.1.2.3, the ICD's own
  example); a CHG that changes anything else without them is refused with the missing field.
- **OA-NAM-020** Field 10 is checked for syntax: 10(a) designators valid and not repeated (codes
  71, 73), `N` alone and not `S` with `V`, `O` or `L` (75); 10(b) valid, not repeated, one Mode S
  letter at most, ADS-B `B1 B2 U1 U2 V1 V2` and ADS-C `D1 G1` (65, 66, 72, 74, 76); and, where the
  message carries Field 18, `N` with COM/, NAV/ or DAT/ (64), PBN/ without `R` (86), `R` without
  PBN/, `Z` without COM/, NAV/ or DAT/, `G` without NAV/ (91); more than eight PBN values is 84.
  Checks that need flight-plan state are not made and are listed in the README.
- **OA-NAM-021** Validation runs under a profile, `Core` (Part II) or `EramAttachment2` (the
  default); block altitudes in 14(c), unknown speed and heading in Field 32, and the RTA contact
  data in 31(c) (28 characters, `frequency/name/function`) are accepted only under
  `EramAttachment2`, and Field 31(c) of every other message is 20 alphanumeric characters.
  Supersedes the single 28-character text rule of OA-NAM-003 for those messages.
- **OA-NAM-022** An IRQ received in INACTIVE is reported to the application and nothing is sent
  (Rev G B.1.6); with `inactive_ignores_irq` it is ignored as in the IRD Figure 3-3. Supersedes
  "every other event is ignored" of OA-NAM-010.
- **OA-NAM-023** Messages awaiting a response stay pending across ACTIVE to ACTIVATING, are timed
  out while ACTIVATING, and a late response still matches; they are abandoned only when the
  session goes INACTIVE. Supersedes the abandonment on re-activation implied by OA-NAM-012.
- **OA-NAM-024** A message whose sender or receiver in 03(b) is not the partner or us is counted
  and answered with an LRM action (code 1 or 2, field 3), never dropped silently, except an LRM,
  which is counted and not answered, and in INACTIVE, where it is ignored and counted.
  Supersedes "discarded" in OA-NAM-014.
- **OA-NAM-025** An LRM that answers no message of ours still pending, or answers our ASM, is
  delivered to the application with its reference; other unmatched responses are discarded.
- **OA-NAM-026** A response whose 03(c) names other units is discarded as a foreign reference;
  the received-number sequence counts only messages the session processes; an ASM's LAM is still
  processed in DEACTIVATING.
- **OA-NAM-027** The retry number of a repeated IRQ follows the profile: the same number under
  `Core` (Rev G B.1.6), a new number under `EramAttachment2` (Attachment 2 2.10).
- **OA-NAM-028** The LRM code and field follow the profile: a missing time in 13 or 16 is code 21
  and in 14 is 24; under `EramAttachment2` a bad message number and a bad 03(c) in RTI, RTA, RLA
  and RTU are 57, and codes 17 and 63 to 66 take the field of Attachment 2 Table 2-2.
- **OA-NAM-029** The amendments of an ABI Field 22 may come in any order, each of 8, 9, 10, 15, 18
  at most once. Supersedes the ascending-order rule of the first version.
- **OA-NAM-030** A POA with the SSR of Rev F in 07 parses and encodes back to itself; a POJ with
  one is refused.
- **OA-NAM-031** `Profile::RevE` validates Part II of Rev E (15 April 2016): the ASM carries 03(c),
  the POI does not, the POA carries 07 a, b, c, the POJ is a Field 18 reason, metric altitude is
  allowed in Field 32(e), none of the Attachment 2 additions apply, and a POA or POJ expects no
  response. All other messages and fields are as under `Core`.
- **OA-NAM-032** A message kind with no definition in the schema is an error (`Mnemonic`, code 60),
  never another message's definition: `spec` and `spec_for` return `None`, and `parse_header`,
  `fmt_header` and `encode` refuse.
- **OA-NAM-033** Message-number arithmetic in the session is reduced modulo 1000 before it is
  used, so no `u16` value in `next_number`, `rx_last_number` or a header number can overflow it.
- **OA-NAM-034** The session counts every discard and every refused send under its reason
  (saturating, `discard_count` and `refusal_count`), in addition to returning it as an action.
- **OA-NAM-035** After `new_session`, `session::step` allocates nothing through activation,
  message traffic, retries, a full pending table and deactivation (the `nam_session` route of
  `validation/oa-alloc-check`).

- **OA-NAM-036** Item 15 preserves and validates the ICAO speed/level header, DCT and ATS
  designators, significant-point forms, speed/level changes, IFR/VFR transitions, and cruise
  climbs in FPL and CHG. Missing or malformed groups return a Field 15 refusal. Parsing preserves
  filed point spellings and does not guess coordinates or resolve duplicate names; route
  expansion and semantic refusal remain the responsibility of a caller using the current
  NASR/CIFP model.
- **OA-NAM-037** The field codec parses and round-trips the ICAO Appendix 3 DLA message fields
  3, 7, 13, 16 and 18. A DLA updates departure time and does not create, replace or amend Item 15.
- **OA-NAM-038** Given syntactically parsed ICAO Item 15 route elements and the current NASR/CIFP
  model, resolve named, coordinate and bearing-distance points only to exact model identities;
  preserve full point identity while expanding ATS routes and coded SID/STAR paths; enforce
  available airway MEA values; require explicit source-backed magnetic variation for
  bearing-distance points; and return stable Field 15 refusals for missing, ambiguous,
  disconnected, unsupported, invalid-source or over-capacity cases without inventing a point or
  selecting an arbitrary candidate. Semantic refusals map to correlated LRM replies under the
  active NAM profile. Intake of NAM FPL/CHG/DLA/CNL messages into the regional runtime is a
  separate caller integration.

- **OA-NAM-039** The regional shell applies FPL/CHG/DLA/CNL only from opaque `SessionAcceptedMessage`
  deliveries returned by the active NAM session ingress. A positive full flight key, plan ID,
  facility centre, and capture clock are supplied by verified source context; callsign, header
  number, or route text never creates or joins identity. FPL creates the authoritative `oa-flight`
  plan and an immutable resolved route revision in the existing regional `RouteStore`; CHG replaces
  only the route when Field 15 is present; DLA updates the revised departure time only; CNL cancels
  the plan. Duplicate, gapped, stale, missing-context, malformed semantic, over-capacity, and
  catalogue failures return correlated LRM responses and do not apply flight or route state.
  Accepted deliveries produce a correlated LAM value. Synthetic coverage exercises the ordinary
  framed-session ingress through the regional runtime flight and route stores. This does not
  establish a preferred-route or restriction database, operational network delivery, FAA approval,
  facility qualification, or a source-backed live full-day result.
- **OA-NAM-041** The regional shell applies an admitted CPL or MOD with the same admission, order, history, context
  and capacity refusals as the flight-plan messages of OA-NAM-039, and through the same Item 15 resolver and route
  revision, with no second route parser. A CPL for a plan that is not held, or is cancelled, files it as an FPL does
  (the CPL's Fields 13 and 16 give its airports and Field 15 its route; a CPL has no departure time); a CPL for a
  held plan, and a MOD, amend it as a CHG does. A CPL, MOD or ABI for a held plan must name the plan's own callsign
  (Field 07) and its departure (Field 13) and destination (Field 16) airports, checked in that order. A different
  callsign is `CallsignMismatch` (LRM code 6, Field 07), a different departure `AirportMismatch(Departure)` (code 18,
  Field 13) and a different destination `AirportMismatch(Destination)` (code 19, Field 16), each a correlated LRM that
  changes nothing; a DLA that names other airports than the plan is refused the same way, and its callsign is not
  compared. Table A-1 has no code for a mismatch with the plan held: the choice of these three codes is ours, being
  the codes whose text names the field that differs. The aircraft data of a CPL, MOD or ABI (rules, aircraft type and
  wake category, equipment, other information: Fields 08, 09, 10 and 18) is kept per plan beside the callsign and,
  when it differs from what is held, replaces it field by field (Rev G Part II B.1.1 and B.1.3: a later message
  completely replaces the earlier data), reported as `aircraft_changed`; a difference is not a refusal. The aircraft
  type is not copied to the flight table, which uses it for wake cues. A MOD replaces the route only when its Field 22
  amendments hold one Field 15, and a MOD for a plan that is unknown is `UnknownPlan` and for one that is cancelled
  `CancelledPlan`. A route that does not resolve is refused with the Item 15 LRM for the received kind and is never
  repaired; every refusal is a correlated LRM that changes no flight, route or plan. Accepted deliveries give a
  correlated LAM, and the same messages give the same replies, plans and route revisions. When a CPL or MOD replaces
  the route of a held plan, the plan's boundary estimate (OA-NAM-040) is dropped, because it is then stale; a MOD that
  changes no route keeps it.
  - **Tests.** `tools/oa-regional-session/src/nam_flight/tests/cpl_mod_tests.rs`, `crates/oa-nam/tests/icao_item15.rs`.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entry NAM-CPL-ESTIMATE-NOT-KEPT). The Field 14
    estimate of a CPL is not kept, and a plan identity conflict other than the three above is refused with the
    manual-coordination code.

- **OA-NAM-040** The regional shell applies an admitted EST or ABI the same way as the flight-plan messages of
  OA-NAM-039: only from an opaque session-admitted delivery, only to the held, uncancelled plan that the supplied
  full key and plan ID name (an unknown plan is `UnknownPlan` and a cancelled one `CancelledPlan`, each a correlated
  LRM), with the same session order, history and context refusals. Its Field 14 (the boundary point, the time, the
  cleared level or block and the optional crossing level and condition) is kept as the plan's boundary estimate, with
  the kind and number of the message. A plan has at most one: a later EST or ABI replaces it, and a cancel of the plan
  ends it. A point that is empty or longer than 16 bytes, or a message with no Field 14, is refused as malformed. An
  accepted delivery gives a correlated LAM. An estimate changes no flight, route revision or filed plan, and is copied
  with the runtime at a checkpoint; the same messages give the same estimate and the same replies. A CHG that amends
  Field 15 (the route and its level) or Field 14 drops the plan's estimate, because it is then stale and the next EST
  refreshes it; a CHG that amends neither keeps it. Two plans with different keys and plan IDs keep their own
  estimates, and a replace or a cancel of one leaves the other's as it was.
  - **Tests.** `tools/oa-regional-session/src/nam_flight/tests/estimate_tests.rs`. The estimate's date, its publication
    and the ABI's Field 22 are OA-NAM-043.

- **OA-NAM-043** The estimate of OA-NAM-040 carries a date, the session publishes it, and an ABI is applied to the plan it
  names and refused once control of the flight has begun to pass.
  - **Date.** The estimate carries a calendar date. Field 14 gives only hours and minutes; the date is the UTC day on
    which that time falls nearest the message's receipt time, within twelve hours behind it up to and including twelve
    hours ahead of it, so an estimate of 0005 read at 2358 is the next day's and one of 2358 read at 0005 is the day
    before's. The window is ours: the ICD gives no date rule, and one day holds exactly one occurrence of any time of
    day, so nearest-occurrence is the smallest rule that makes the time unambiguous. The date and the time are kept
    as an instant (`at_ms`) with the receipt time, and are read through `nam_flight_estimate`.
  - **Shown.** The session publishes the estimates on its frame (`flight_estimates`, one entry for each flight row of
    `flight_data`, `None` when the plan has none), so the operator surface and any probe read what the session holds.
    The frame's evidence text does not include them.
  - **ABI.** An ABI applies like an EST and also its Field 22 (Rev G Part II 3.2.3, Table 9): the callsign of Field 07,
    the aircraft data of Fields 08, 09, 10 and 18 and the route of its Field 15 (Table 9 requires it, and an ABI
    without one cannot be encoded) are applied, the route through the one Item 15 pipeline and a route revision as a
    CHG does. An ABI
    is refused as `AbiAfterTransfer` (a correlated LRM, code 62, MESSAGE REJECTED) once a transfer of control of the
    flight has begun in the runtime, whether a radar handoff or a TOC, because Rev G Part II B.1.3 says an amendment
    from the sending centre is typically not accepted once transfer has begun and B.1.8.1 allows an RTA, RTU or MIS
    after an RTI; the refusal changes nothing and is counted (`abi_refused_after_transfer`). Rev G says "an ABI is not
    transmitted after a CPL", which the shell does not enforce.
  - **Tests.** `tools/oa-regional-session/src/nam_flight/tests/estimate_tests.rs`,
    `tools/oa-regional-session/src/nam_flight/tests/abi_tests.rs`.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entry NAM-ABI-TRANSFER-VIA-FEED). A transfer that
    completed through the SFDPS feed alone, not through NAM, leaves no transfer mark once its handoff is closed, so an
    ABI after it is not refused; and the rule that no flight message follows an RTI except RTA, RTU and MIS (Rev G
    B.1.8.1) is applied to the ABI only.

- **OA-NAM-042** The regional shell accepts a session-admitted MIS (Rev G Part II 3.3.1, Table 10), a free-text
  message to a functional position or to the position responsible for a flight, without a plan: only the capture times
  and the response number are checked, since a MIS names no held plan, and the callsign it carries joins nothing. The
  text of its RMK item and the sender, number, receipt time and addressee are kept in a list of the 32 newest notices
  (the cap is ours); when it is full the oldest is overwritten and counted (`notices_overwritten`). A MIS with no text
  is refused as malformed (`MalformedMessage`, LRM code 57). An accepted MIS gives a correlated LAM and changes no
  flight, route or plan. The notices and their overwrite count are published on the session frame (`nam_notices`,
  `nam_notices_overwritten`) and are copied with the runtime at a checkpoint.
  - **Tests.** `tools/oa-regional-session/src/nam_flight/tests/inbox_tests.rs`.

## ACC-to-ACC framed-byte peer fixture (A7)
- **OA-A7-001** Two active facility sessions exchange Rev G RTI, RLA, RTA and LAM messages through
  the canonical encoder, four-digit transport frame, unframe and parser. Message numbers,
  sender/receiver and response references are preserved. Both receiving-center RTA acceptance and
  initiating-center RTA retraction are exercised. RLA is the protocol response to RTI; LAM only
  confirms computer handling of RTA. Neither is treated as proof of the other center's operational
  ownership state.
- **OA-A7-002** A framed LRM matched to an outstanding RTI is surfaced as that RTI's rejection
  (Rev G Part II B.1.8.1 and Table B-1); a subsequent RTI uses a new sequence number. This is a
  fixture-level later attempt, not an automatic retry or a Rev G-defined recoordination algorithm.
- **OA-A7-003** The peer fixture exposes the session's `First`, `InOrder`, `Duplicate`, and `Gap`
  classifications for framed RTI traffic, including a lower number after a gap; messages remain
  visible to the application with their classification (Rev G Part II B.2.1).
- **OA-A7-004** The locally configured response timer for a flight-planning FPL reports an
  unanswered message at its configured 60-second deadline. Rev G Part III §6.1 specifies under
  60 seconds for at least 99% of flight-planning LAM/LRM responses in normal operations; this is
  not an RTI/RTA decision timeout, for which §6.1 states a less-than-six-second interface
  communication maximum. A separate RTI test exercises a 100 ms local response-timer setting only;
  it does not claim Rev G sets that interval or implements the application-level VSP failure rule.
- **OA-A7-005** The framed peer delivers an EST followed by a CHG in sequence (Rev G Part II
  §§3.1.2–3.1.3). It asserts NAM transport ordering and parsing only; applying the amendment to
  `oa-flight` remains a separate caller integration requirement.
- **OA-A7-006** The regional adapter accepts an RTI only with an explicit existing full
  `FlightKey`, exact Field 31 facility/sector mapping, and caller-configured endpoint unit IDs;
  it never synthesizes GUFI or joins by callsign. It applies RTI/RLA/RTA/LRM receipts to that
  same full key and refuses a response whose 03(c) reference or peer facilities differ.
- **OA-A7-007** The adapter keeps NAM semantics distinct in the `oa-flight` operation mapping:
  RLA is an offer routing/update, target-originated RTA is acceptance, initiator-originated RTA
  is retract, and target LRM is failure. RTU is not converted to an ownership operation, and
  missing RTA/RTI timeout is not synthesized by the parser adapter.
- **OA-A7-008** Framed input reaches the handoff mapper only through a message token produced by
  the public `oa-nam::session::step` state machine: ATM handoffs require `Action::Deliver`, and
  RLA/LRM response handling requires `Action::Response` correlated to the outstanding RTI.
  Duplicate deliveries produce no flight operation. Sequence-gap deliveries remain visible to
  the application, are mapped according to their message semantics, and increment an explicit
  ingress gap counter; they are not silently discarded. Wrong-peer, discarded, unmatched-LRM and
  unmatched-response actions produce no flight operation. The adapter keeps no second
  message-number cursor and does not replace NAM timeout or acknowledgement behavior.
- **OA-A7-009** The procedural transfer of control, a TOC and its AOC (Rev G Part II 3.8, Tables 26 and 27), is a
  procedural-environment exchange apart from the radar handoff (the note to Table B-1 says it is not used where radar
  handoffs are). It does not depend on an RTI. A TOC from the origin to the target, from a session-admitted delivery,
  proposes the transfer: it names the flight by Fields 07, 13 and 16 (the aircraft, the departure aerodrome and the
  destination), and its 03(c) reference is the first message sent for that flight, not an RTI. It maps to an offer of
  the handoff to the target's unit. An AOC from the target to the origin that carries the same reference and names the
  same flight is the target's acceptance of procedural control and maps to the take: the target's unit becomes the
  owner. A message out of order, from the wrong peer (sender or receiver), for another reference or another flight, of
  another kind, with a capture time or sequence that any other handoff event would refuse, or after the AOC is
  refused and leaves the state as it was. Field 13 is the departure aerodrome and time, not a time of transfer, and is
  not applied; no timeout is synthesized. The old chain RTI, RTA, TOC and AOC was assumed from the field tables and is
  gone.
  - **Source.** Rev G Part II 3.8 and Tables 26 and 27 (TOC "is sent to propose the transfer of control", AOC "in
    response to a received TOC"), Table B-1 (the application response of TOC is AOC; LAM and LRM within 60 s as for
    flight-planning messages, 6.1).
  - **Tests.** `tools/oa-regional-session/tests/nam_handoff_adapter.rs`.
- **OA-A7-011** The regional runtime calls the handoff adapters. `regional_receive_nam_handoff` takes one framed
  message with the caller's context and unit map, admits it through the same session ingress as every NAM message, and
  applies it to a table of open radar handoffs (RTI, then RLA, RTA, RTU or LRM) and open procedural transfers (TOC,
  then AOC) held in the NAM flight runtime, and the resulting handoff operation to the flight table, through the same
  path as a flight-data message. The table holds at most 64 open transfers (the cap is ours); one more is refused, and
  so is a second open transfer for a flight that has one (`InvalidTransition`). A TOC needs a held, uncancelled plan
  whose callsign (when it has one) and airports its Fields 07, 13 and 16 match, else `IdentityMismatch`. The
  delivery number of a handoff message advances the cursor of the flight-plan messages for an in-order or first
  delivery only, so a flight-plan message after a handoff stays in order. A transfer opened marks the plan, and a retract
  or a failure clears it; an ABI for a marked plan is refused (OA-NAM-040). The reply is a LAM for an accepted RTA, TOC
  or AOC and an LRM (code 62) for a refused RTI, RTA, TOC or AOC; an RLA, LRM or RTU is not answered, and an RTI is
  answered by the controller's RLA, not by the runtime. The messages this centre sends reach the same table through
  `regional_send_nam_handoff`: a TOC, AOC, RLA, RTA, RTU or RTI from the local facility to the peer on an active session is
  taken as sent (it moves no session state and no inbound cursor, and is answered by the peer, not by us), so a transfer
  completes from either side: a TOC the peer sends on our AOC, and a TOC we send on the peer's AOC. Every handoff message,
  received or sent, is a replayable input of the log (record tag 39, with a flag for the direction, its frame, time,
  context and map), and replays to the same plans, transfers and flight table. The input log's NamLocal record carries
  only a session event, not a message body, so it could not carry these.
  - **Tests.** `tools/oa-regional-session/src/nam_flight/tests/transfer_tests.rs`,
    `tools/oa-regional-session/src/input_log_tests.rs`.

- **OA-A7-010** The point-out adapter, beside the handoff adapter, applies the NAM point-out messages to the
  point-out book of OA-FLT-068 to OA-FLT-071 for the exact flight subject and units the caller names; it infers
  nothing from Field 07's SSR code or the callsign. A session-admitted POI whose header facility agrees with its
  Field 31, and whose sector is the one expected, opens a point-out from the origin's unit to the destination's. The
  destination's PLA, which the session correlates to the POI, acknowledges it and changes nothing; its sector must be
  the one the POI named. The destination's POA approves and its POJ refuses, through the book's own transitions. An
  answer for another POI, from or to another facility, of another kind, out of order, after the close, or with a
  capture time or sequence the handoff adapter would refuse is refused, and so is a book refusal (already open, no
  free slot, no such point-out, timed out), each leaving the book and the state as they were. The ICD gives a
  point-out no cancel and no answer time (Rev G Part II 3.7 and B.1.8: point-out procedures are left to bilateral
  agreements and automated negotiation is not supported; the only 60 s in the ICD is the LAM and LRM response time of
  6.1): none is mapped, and the book's 60 s expiry, which is ours, ends an unanswered one. The runtime does not yet
  call the adapter.
  - **Tests.** `tools/oa-regional-session/tests/nam_pointout_adapter.rs`.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entries POINT-OUT-NAM-RUNTIME,
    NAM-POINTOUT-NOT-LOGGED, NAM-POINTOUT-LRM-NOT-MAPPED, NAM-POINTOUT-PLA-NO-RETARGET and NAM-POINTOUT-NO-CANCEL).
    The adapter is a library: it is not in the runtime, the input log or the audit chain, an LRM to a POI and a PLA
    for another sector are not mapped, and there is no cancel.

## M7 per-input quarantine (`oa-quarantine`)

- **OA-QUAR-001** Flight-data, surveillance, and adaptation items carry a source-class partition,
  nonzero source-instance and item identity, and explicit typed refusal-reason bits. Queue identity
  and caller-supplied claims are not authenticated. Each source class has an independent queue so
  one full partition cannot consume another class's capacity.
- **OA-QUAR-002** Each source partition holds at most 128 metadata events. Every reason bit is
  counted, a queued event remains until explicit acknowledgement, and a full partition returns a
  visible `ManualHandlingRequired` event while incrementing its queue-full counter. This queue
  holds no raw source payload; the shell must retain and retrieve the original item by its stable
  identity. It does not itself guarantee durable operator handling or end-to-end fault isolation.
- **OA-QUAR-003** The core never mutates accepted flight, surveillance, or adaptation state. A
  caller may apply an item's state change only after an `Accepted` disposition; a refusal yields
  queued or direct manual handling. Synthetic LA-2014-shaped altitude-block/route and NATS-2023-
  shaped duplicate-waypoint cases exercise the boundary, but are not exact reproductions of either
  historical input or outage.
- **OA-QUAR-004** Every outcome carries a caller-supplied monotonic clock domain, start/completion
  timestamps, elapsed-time limit, work count, and work limit. Clock regression, invalid limits,
  counter overflow, unknown reasons, and invalid identities are explicit errors. Exceeding the
  declared work or elapsed-time limit adds a named refusal reason and is counted; this pure core
  does not measure wall time or verify the caller's work accounting.
- **OA-ADSB-180** The adapter from decoded reports to measurements (`oa_track::adsb`) admits each report or removes it
  under the first rule it fails, and counts it under the kind of source it came from: `rows_in == passed + the sum of
  removed` for each kind (`AdsbStats::by_kind`, `contract_counts`). The reasons are the first eight of oa-truth's
  (`invalid`, `stale_flag`, `source_not_adsb`, `no_quality_in_age`, `nacp`, `nic`, `sil`, `version`), and the counts of
  the kinds sum to the counts the adapter has always kept. The time of applicability is the report's own time.
  - **Tests.** `the_adsb_adapter_in_quality_mode_passes_the_contract`,
    `an_adapter_that_counts_under_the_wrong_kind_or_forgets_a_removal_fails_the_contract`,
    `counts_balance_per_sensor_over_random_reports_in_both_modes` and
    `the_real_five_minutes_balance_per_kind_and_the_conformance_holds_on_real_rows` (`source_contract_adsb.rs`, the
    last on the committed five minutes of real reports).
- **OA-ADSB-181** A report's kind is read once, from the readsb source type (`report_kind_of_source`): `adsb_icao`,
  `adsb_icao_nt`, `adsb_other` and an absent column are direct ADS-B; `adsr_icao` and `adsr_other` ADS-R; `tisb_icao`,
  `tisb_trackfile` and `tisb_other` TIS-B; `mlat` multilateration; any other type or a value past the table is other.
  Each kind is its own sensor to the tracker (OA-TRK-463). The session carries the kind of a position event as the
  optional trailing `KIND` group of a text row (never written for a direct report, so earlier rows are unchanged) and in
  the bits of the accuracy flag byte of the input log (a direct report is the byte it was).
  - **Tests.** `every_readsb_source_type_has_one_kind_and_each_kind_its_own_sensor` (`source_contract_adsb.rs`);
    `a_kind_group_names_a_source_other_than_direct_and_direct_is_never_written` (`input.rs`);
    `the_source_kind_is_the_bits_above_the_low_quality_bit_and_direct_is_the_old_byte` (`input_log_codec_tests.rs`).
- **OA-ADSB-182** In live mode a report of ADS-R, TIS-B or multilateration is tracked as before, with the low-quality
  flag, its own sensor, its own counts and its own feed state. In quality mode (scoring, the scope replay) it is
  removed, under the first rule it fails (`invalid` or `stale_flag` where those apply, else `source_not_adsb`) and
  counted under its kind, so none is lost from the balance. No recorded output of either mode moves.
  - **Tests.** `adsr_tisb_and_mlat_reports_are_tracked_in_live_mode_and_removed_with_their_own_count_in_quality_mode`
    (`source_contract_adsb.rs`); the recorded real five minutes of the scope replay.
- **OA-ADSB-183** Each kind of ADS-B source has a feed state by one rule (`ADSB_FEED_RULE`): lost when nothing of the kind
  has been admitted for 60 s, degraded when more than half of the last 60 s window of at least 10 reports was refused;
  the figures are ours, no standard sets them. The adapter keeps it by `AdsbFeeds`, and the session by kind
  (`surveillance_adsb_kinds`), counting a report the tracker rejected as refused.
  - **Tests.** the feed script of `the_adsb_adapter_in_quality_mode_passes_the_contract` (`source_contract_adsb.rs`);
    `each_kind_of_adsb_source_has_its_own_counts_and_feed_state` (`surveillance.rs`).
- **OA-ADSB-184** A session position event of the multilateration kind is read from a text row that ends `KIND<TAB>wam` and
  is written back the same, and is carried in the input log in the kind bits of the accuracy byte, so a replay gives the
  tracker the same sensor as the live run. The kinds of earlier recordings are the bytes they were (none moves), and a
  kind past the sixth is refused, not read as another.
  - **Tests.** `a_kind_group_names_a_source_other_than_direct_and_direct_is_never_written` (`input.rs`);
    `the_source_kind_is_the_bits_above_the_low_quality_bit_and_direct_is_the_old_byte` (`input_log_codec_tests.rs`).
