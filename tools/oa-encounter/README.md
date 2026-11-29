# Encounter evaluator library

The retained shell package `oa-encounter-run` exposes the `oa_encounter_run` library.
Its `run`, `join`, `qualification` and `report` modules support a caller-supplied offline
encounter evaluation. The geometric encounter classifier is the separate
[`oa-encounter` core library](../../crates/oa-encounter/src/lib.rs).

This release has no `oa-encounter` executable. A library test is not a runnable report command.
An embedding caller must supply the input selection, guarded paths and output handling;
no current command is promised to produce `encounters.csv` or `summary.txt`.

Historical source only: the removed
[historical tools/oa-encounter/src/main.rs](https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/source/64c44e7/manifest.json#L461)
is retrievable at the pinned public source manifest. That historical entry carries no
current-release executable or measurement credit.
