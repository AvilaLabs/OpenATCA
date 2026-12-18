# oa-dis-adapter

Presents the dissimilar backup's picture on the display interface when the main engine is lost (row w5-18,
LS-005, OA-DIF-041).

The adapter reads the backup's `DIS2` stream, as text and by `dissimilar/FORMAT.md` alone, and writes
presentation frames from its tracks and conflict alert pairs, with a status of kind 23 that says whose
picture it is. It reads nothing of the backup's source or of the engine's, and links neither.

```
oa-dis-adapter --socket PATH [FILE]
```

Without `FILE` the stream is read from standard input. Each block that arrives whole is encoded and published
on the local stream (`docs/interface/STREAM.md`); the process ends at the stream's `Z` line or its end.

What the backup cannot give is marked not provided and never filled (`docs/design/DEGRADED_STATES.md`,
state 7). The drills are in `tests/drill.rs`; the selector that starts the adapter when the main engine is
lost is a later increment of row w5-01.
