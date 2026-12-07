# Facility bundle and portability drill

Row w4-12. Requirements OA-REG-091 to OA-REG-095 in `docs/requirements/regional-session.md`.

## What it is for

A session recorded on one machine has to be checked on another, for a reviewer, for a second facility and for
the day a facility changes hardware. The input log (OA-REG-076) already rebuilds a session from its records, and
the recovery drill (OA-REG-079) already times that on one machine. The bundle packs what a stranger needs to do it
elsewhere and the drill shows that the answer is the same bits on a different CPU.

## The bundle

One directory, six files.

| File | Holds |
| --- | --- |
| `adaptation.snapshot` | the adaptation the log was written for; the log's header holds its SHA-256 |
| `input.oalog` | the hash-chained input log |
| `input.oalog.evidence` | the evidence lines the live run wrote, one per record |
| `settings.txt` | the session settings (today the synthetic scale load, with or without the scope) |
| `build-id.txt` | the commit of the program that wrote the log |
| `MANIFEST` | the SHA-256 and length of each file above, the record count, and the state and pixel digests of the last frame |

`regional-bundle export RUN_DIR OUT_DIR` writes it and prints a receipt. The receipt carries the SHA-256 of the
`MANIFEST`, and that one number is what travels by a different way than the bundle (a message, a ticket). The log's
chain cannot see a log that was cut at a record boundary, since a prefix of a log is a valid log. The manifest can,
because it names the whole file by hash and counts its records, and the receipt can, because it names the manifest.

`regional-bundle verify BUNDLE` applies no record. It refuses links, checks the file set and the manifest, reads the
adaptation, settings and build id once into memory and checks them against the manifest, then reads the log once
through a hashing reader and walks its chain against the adaptation in the bundle, checks the record count, and
reads the evidence once the same way: one line to a record, no stop mark, and a last frame whose digests are the
manifest's. No file is opened twice by name, so the file that was hashed is the file that was read. `regional-bundle replay BUNDLE` verifies, builds a runtime from the snapshot alone, applies the log with the
session's own replay, and compares each record's evidence line and the final digests, with the log and the
evidence hashed as the replay streams them and refused if the digest is not the manifest's at the end. Both use the readers and the
replay of `input_log.rs` and `input_log_file.rs`; nothing here decodes a record. The refusals and their exact texts
are in OA-REG-092 and OA-REG-093, and each has a test. Both print `manifest_pinned yes|no` and
`build_policy own|allow-build`; the drill accepts only `yes` and `own`. Without the receipt's number the manifest is
checked against nothing outside the bundle.

## Trust boundary

Importing a bundle reads files that someone else made. The checks above run before any record is applied, and the
files are read through the sealed-path guard, each up to its bound (an 8 MiB record, a 4 GiB log, OA-REG-094) and
no further. The bundle is not signed, so the receipt proves that the files are the exported ones and not who
exported them. Hazard-log entry HZ-EVIDENCE-001 covers OA-REG-091 to OA-REG-093; the unsigned bundle is open item
PORTABILITY-UNSIGNED-BUNDLE.

## The build id

The build id is the commit `oa-build-info` gives the program. A bundle from another build is refused unless the
caller says `--allow-build`, because the replay of a log by different code is a comparison of two programs and not a
check that the log is intact. The id is one line, `commit` and 40 hex digits and optionally ` (tracked files
modified)`. It names a commit and does not hash the program or its source, so it does not bind a bundle to an
executable (PORTABILITY-BUILD-ID). The drill builds every runner from the same commit.

## The drill

Jobs `portability-export` and `portability-replay` in `.github/workflows/ci.yml`. The synthetic scale load (500
aircraft, 70 cutoffs, scope drawn) is run and exported on ubuntu-24.04 x86-64 and replayed there; the bundle goes to
an aarch64 runner and to an ubuntu-22.04 x86-64 runner, which build the bundle program themselves and verify and
replay it. `check_portability.py` compares record count, state digest and pixel digest with the receipt. The job is
in `ci.yml` because it is a pass or fail check on every push; `measure.yml` is for numbers. It runs on every train
branch, including the `train/<name>-check` copies work branches use, unlike the `arm` job, since the code it guards
(the log, the replay, the display) changes often and a break should show before landing. Only the repository's synthetic load is used. A last job, `portability`, names the three runners
and fails unless both jobs passed, so a runner that does not run cannot pass the drill; the checker also requires 70
records and a non-zero pixel digest. The receipt's number that the other runners pin comes from the same artifact as
the bundle, so the drill shows reproducibility across CPUs and not authenticity. A bundle of a run without the scope has
the zero pixel digest, so its pixel match is vacuous, and every output says `pixels not rendered` for it.

The drill covers floating point in the tracker, conflict alert and the scope for the paths that load reaches. It
does not run the real recorded hour. That is open item PORTABILITY-DRILL-SCOPE.

## Not done

* A real session's settings (holds, sectors, code bank, special use areas, sign-in, the console profile) are not in
  the bundle. PORTABILITY-SESSION-KINDS.
* No signature. PORTABILITY-UNSIGNED-BUNDLE.
* No authenticity: the bundle is not signed, so the receipt's number proves what was exported and not by whom.
* The build id is not bound to source or to an executable. PORTABILITY-BUILD-ID.
* No checkpoint or partial replay; a replay is from record 0.
