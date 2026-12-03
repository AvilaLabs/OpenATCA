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

At 500 aircraft, after 40 warm-up seconds, every measured frame makes exactly **14** allocator calls
(the scene is deterministic, so the limit is the measured value with no margin). The bytes of a frame
differ by about 1.6 KB between frames (display text sizes), so the byte ceiling, 8,600,000, is the
largest measured value (8,544,672) rounded up by 0.6 %. At 5,000 aircraft the count is 22.

This is not a C1 pass: the frame loop is shell and still allocates. The 14 calls are the frame's
returned `tracks` and `flags` (the caller owns them), the runtime's per-frame `views`,
current-flight-view, observed-track and traffic-policy vectors (each sized to the profile's 12,288
tracks or flights, which is almost all of the bytes), and a few small display and product vectors.
The check holds the count where it is and fails when it rises; removing the rest is later work.
