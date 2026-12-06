# oa-sha256-ni

SHA-256 over the x86-64 SHA extensions, for the hot frame digests (OA-SHA-005). The digest is
byte-identical to `oa-sha256`'s; the extensions are used only when the CPU reports them, and
`force_scalar` turns them off. The unsafe code is `src/shani.rs` alone. `oa-sha256` stays safe
code, and takes this path through its `BlockCompressor` hook.
