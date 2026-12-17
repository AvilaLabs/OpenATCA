# oa-malloc-tune

Fixes glibc's large-block threshold at 128 KiB and its heap-trim threshold at 4 MiB (OA-REG-064).
By default glibc raises the mmap threshold each time it frees a large mapped block, after which
later large blocks come from the heap, where they fragment it and stay resident. A session's
per-update blocks are large, so the session programs call `fix_large_block_threshold` first thing
in `main`. The calls are `mallopt`, declared in `src/glibc.rs`, the only unsafe code; on any target
but Linux with glibc they do nothing.
