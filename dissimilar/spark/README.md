# dissimilar/spark

The SPARK (Ada) backup of the dissimilar thread (row w5-01, stage 2). It does the work of
`../dis-thread` from the same requirements and writes the same `DIS2` stream
(`../FORMAT.md`), so the comparator and the takeover drill take it unchanged. It is a third
opinion by a third method (a different language, compiler and proof path), written by the same
team; it is not an independently developed or certified system, and agreement with the other two
is descriptive, not truth.

## Rules this crate is written under

- **Written from the spec, not ported.** The code was written from `../SPEC.md`, `../FORMAT.md`,
  `../vectors/` and `docs/requirements`. The Rust thread's source and tests (`../dis-thread/src`,
  `../dis-thread/tests`) and the main engine's source were not opened. The Rust thread was run as a
  black box to compare outputs. Where the spec leaves a choice, `SPEC-NOTES.md` states the reading
  taken; four values were changed after the first comparison, each because the spec text decides
  it (listed there).
- **Isolation.** No Ada library beyond the compiler's runtime (`Ada.*`, `Interfaces`, `System`); the
  Alire manifest depends only on the compiler, the prover and the builder. No Rust file here, and
  nothing of the Rust thread names this crate. `.github/scripts/check_dissimilar_isolation.py` and
  `tools/oa-dis-compare/tests/isolation.rs` check it.
- **No floating point.** Positions are in 1e-7 degree, velocities in mm/s, altitudes in thousandths
  of a foot, times in ms; the sine table is built by an integer Taylor series. The unit tests use
  `Long_Float` to check the table, and that is the only place.
- **Data.** Nothing here reads FAA data. The tests and CI use the frozen synthetic vectors only.

## Toolchain (pinned)

Installed with Alire 2.1.1 (`alr-2.1.1-bin-x86_64-linux.zip`, SHA-256
`09c66bcd8c35dd4b97b72c3d9b76e44caa6964a2db35aba069f396f00f1f64c7`; aarch64:
`d76c93ad3dc631826144e10bdabc6b3bf98783805bebfd5e4a0e852dd524d812`), and pinned in `alire.toml` and
`alire/alire.lock`. The lock file records the x86-64 archives; on arm64 CI sets it aside and the same
exact versions resolve to the arm64 archives, whose hashes the index carries:

| crate | version | provides |
|---|---|---|
| `gnat_native` | 16.1.0 | GNAT FSF 16.1.0 (GCC 16.1.0 build 1) |
| `gnatprove` | 16.1.0 | SPARK FSF 16.1.0, with Why3 1.8.2, Alt-Ergo 2.6.1, CVC5 1.3.2, Z3 4.15.4 |
| `gprbuild` | 26.0.1 | GPRbuild 26.0.0 |

The toolchain is downloaded from the Alire community index into `~/.local/share/alire` (2.6 GB, of
which most is the prover) and `~/.config/alire` (21 MB); Alire itself is 39 MB. The archives are
checked by the SHA-256 hashes in the index, which the compiler, prover and builder manifests carry
for both x86-64 and aarch64 Linux.

## Build, prove, test

```
cd dissimilar/spark
alr -n build                                   # bin/dis_spark
alr -n exec -- gnatprove -P dis_spark.gpr -j4 --report=all --checks-as-errors=on
python3 ../../.github/scripts/check_spark_proof.py --min-checks 900 obj/gnatprove/gnatprove.out
alr -n exec -- gprbuild -q -P dis_tests.gpr && ./bin/dis_tests     # the Ada unit tests, assertions on
```

The 30 frozen vectors, from the repository root (`dis-vectors` writes their inputs):

```
cargo +1.89.0 run --release --manifest-path dissimilar/dis-thread/Cargo.toml --bin dis-vectors -- write dissimilar/vectors/VECTORS.txt /tmp/vec
python3 dissimilar/spark/tests/test_vectors.py dissimilar/spark/bin/dis_spark dissimilar/vectors/VECTORS.txt /tmp/vec /tmp/vec-out
```

`bin/dis_spark --input FILE --out FILE [--min-h-m N] [--min-v-ft N] [--max-cycles N]` reads standard
input and writes standard output without `--input` and `--out`, as the drill needs. With the default
minima (5 NM, 1,000 ft) level aircraft held 1,000 ft apart alert (`../SPEC.md` DIS-30c).

## What is proved

The whole project is analysed with `gnatprove --level=2` (CVC5, Z3, Alt-Ergo, 20 s per check):

- **971 checks, 0 unproved, 0 justified, no `pragma Annotate`, no `pragma Assume`.** 493 run-time
  checks, 54 assertions (loop invariants and lemmas), 260 contract checks, 89 initialisation checks,
  71 termination checks, flow dependencies, and the non-aliasing checks. That is Silver (no
  run-time error, all data flow initialised) over all of the SPARK code.
- **Gold contracts** (the functional properties asked for, stated as postconditions and proved):
  - `Dis_Conflict`: `Test_Pair`'s result is in conflict exactly when some 2 s segment's position
    interval comes strictly inside the horizontal minimum and, when both altitudes are known,
    strictly inside the vertical one (`Minima_Ok`, `Gap`, `Horizontal_Conflict`,
    `Vertical_Conflict`, with `Lemma_Gap_Is_Nearest` and `Lemma_Horizontal_Is_Exact`: the interval's
    nearest point is exact and exactly the minimum is not a loss); `First_Seg` is the first such
    segment.
  - `Dis_Rules`: an alert is shown while `0 <= cycle - last < 3000` and held while
    `cycle - last <= 120000` (`Is_Shown`, `Is_Expired`, `Lemma_Shown_Is_Held`,
    `Lemma_Not_Shown_After_Hold`); a code counts for 36 s inclusive (`Code_Counts`); a pair of two
    codes 1200 raises no alert (`Raises_No_Alert`).
- **What is not proved.** The horizon pre-skip (a box over the whole 120 s that skips pairs before
  the segment test) is a sound shortcut checked by the unit tests over 20,000 random pairs, not
  proved. The grid's completeness is tested, not proved. Which pairs the thread offers to
  `Test_Pair`, the tracker's association and the quality tables are proved free of run-time error,
  not proved correct against the spec; the vectors, the unit tests and the real-hour comparison
  are the evidence for them.
- **Outside SPARK.** The body of `Dis_IO` (read, write, poll and clock calls of the operating system,
  by `Interfaces.C`) and the main subprogram `dis_spark.adb`. Both hold no logic of the thread.

## Timing (a recorded hole)

The SPARK thread ran the real hour (3,600 cycles, 493,852 records) in about 14 s on the development
laptop. Worst-case execution time on the ARM64 server with ECC memory that the design names is not
measured: the CI job reports the wall time of the vectors on the arm64 runner, which is not a
worst-case time and not that hardware. This is recorded in `docs/design/DISSIMILAR_THREAD.md` as an
open hole, not attempted.

## Tuning disclosure

No parameter of this thread was tuned against the Rust thread's output or the session's. The values
that changed after a comparison are listed in `SPEC-NOTES.md`.
