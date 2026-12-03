# Session frame allocation check

This standalone validation binary counts the global allocator calls of the regional session's
frame loop (OA-REG-081, RULESET C1, C3 and C5). It links the local `oa-regional-session` and
`oa-sha256` paths only; it adds no external crate and no product code. It is excluded from the
product workspace like `oa-alloc-check`.

## What it measures

It builds the synthetic scale load (`scale_load`, continental variant, seed 20261201) and the
12,288-track analysis profile, runs `regional_step` once per simulated second, and arms a counting
allocator around each step after the warm-up. Building the load's batch and dropping the frame are
outside the window. The counter holds every `alloc`, `alloc_zeroed` and `realloc` with its
requested size, and a fixed table of those sizes, so a report can name the structures by size
(`--sizes`). The hook uses atomics only and never allocates; the same module rules as
`oa-alloc-check/src/allocator.rs` apply (one module, one `unsafe impl`, each call forwarded
unchanged).

A positive control runs first: a known 4,099-byte allocation must be counted with that size. Without
it the check fails (`FAIL_CONTROL`), so a missing hook cannot read as zero.

Every frame's digest and its tracks and flags are folded into one SHA-256, printed as `digest`:
the same value before and after a change is the evidence that the frames are the same.

## Run

```sh
cargo +1.89.0 run --release --locked --manifest-path validation/oa-session-alloc-check/Cargo.toml \
  --target-dir /path/outside/the/checkout -- --aircraft 500 --warmup 40 --frames 10 \
  --max-calls 14 --max-bytes 8600000 [--sizes]
```

The exit code is 0 for `PASS`, 1 for `FAIL_ALLOCATIONS`, `FAIL_CONTROL` or `FAIL_NO_WINDOW`, and 2
for a bad argument or a refused run. CI runs the line above in the allocation job.

## The numbers, and what they are not

At 500 aircraft, after 40 warm-up seconds, every measured frame makes exactly **10** allocator calls
(the scene is deterministic, so the limit is the measured value with no margin) and 156,040 to
157,680 requested bytes. The byte ceiling, 158,500, is the largest measured value rounded up by 0.5 %;
the bytes differ by about 1.6 KB between frames (display text sizes). At 5,000 aircraft the count is
18 (17 in one frame) and the bytes about 1.6 MB. Before the buffers were held between frames the
counts were 188 (500 aircraft) and 1,622 (5,000), and the bytes 9.18 MB and 10.8 MB.

This is not a C1 pass: the frame loop is shell and still allocates. The 10 calls, traced to lines with a
backtrace, are the vectors the frame hands to its caller or keeps as its result, each sized to the rows
of the frame: `tracks` and `flags` (surveillance.rs, prepare_current_frame_rows), the traffic policies
(run_frame_products), the flight evidence rows (runtime.rs, `flights`), the controller views copy in the
frame (`runtime.views.clone()`), and a few small, varying display and product vectors. The check holds
the count where it is and fails when it rises.
