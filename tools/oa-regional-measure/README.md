# oa-regional-measure

The measurement harness of the regional session: the scale load, the whole-NAS replay at one-times pace, the input-response and nuisance measurements and the memory series. It depends on `oa-regional-session` (with its `measure` feature); the session never depends on it, and `.github/scripts/check_product_dependencies.py` fails CI if a product program's tree holds it.

Open: `src/whole_nas.rs` and `src/scale_clip.rs` each hold a `Stepper`. Merging them into one is the next step of row w2-68, as its own change.

Also for the row w2-68 cleanup: `max_cycles` of the MSAW service (`msaw_bridge.rs`) is only the ring length now and stops nothing; removing the parameter touches about 20 call sites (row w2-66).
