# `oa-web-demo`

The browser build of the controller web demo (row w6-11, `docs/design/WEB_DEMO.md`). It is a scalar-only
wasm shell over `oa_demo_engine::web`: the page asks for a choice (free play, or one of the three scenarios),
steps the session one second at a time, types keys into the entry line, clicks, and reads back the scope as
RGBA pixels. No pointer enters the ABI. The traffic cut (`validation/demo-cut`) is embedded in the module and
the engine refuses any bytes but the pinned ones. The exported names are the `ws_*` functions of `src/abi.rs`,
the only file allowed to carry them (`OA-TRC-270`). `ws_hover` marks the aircraft under the pointer (page state, never logged). `ws_drill`, `ws_drills`, `ws_entry_len` and `ws_guide` serve
the failure drills, the problem report and the guide layer (`OA-DEMO-015` to `OA-DEMO-017`).

Static files, in `web/`: `index.html`, `demo.js` (the page), `api.js` (the wasm calls), `slides.js` (the opening
slides), `demo.css` and `fonts/` (B612 and B612 Mono as woff2, SIL OFL; sources and hashes in `fonts/FONTS.md`). The
page fetches `demo.wasm` once and then makes no network call and loads nothing from outside. Its one stored value is
the flag that the opening slides were shown (`OA-DEMO-011`). `ci/test_slides.mjs` tests the slides' state.

The built site names each file but `index.html` and the fonts by a hash of its content (`demo.3f2a91c0.wasm`), rewrites
every reference to them, and lists the names in `manifest.json` (`OA-DEMO-027`); a page always loads its own set, so
no old file need be served after an update. While the module downloads the scope area counts the kilobytes, and a
failure to start says what failed and what to do (`OA-DEMO-025`, `OA-DEMO-026`). The panel is a narrow column that folds to a rail (button or backslash), a Full screen button puts the scope and its entry line over the screen, and the entry line and the last answer are drawn by the page in an entry area of their own (`OA-DEMO-028` to `OA-DEMO-030`, `ci/test_layout.mjs`). Two buttons beside Full screen set the scope's text size in five steps from 100 to 200 percent through `ws_set_text_percent` and `ws_text_percent` (page state, never logged); until one is pressed the page picks the smallest step at which a data block reads at 9 CSS px, on load and on entering or leaving full screen (`OA-DEMO-031`). Entry by pointing (row w2-71): a click on a block's altitude or fourth line opens a flyout through the existing `ws_click`, and Escape, Insert and End go through `ws_key` (`OA-DEMO-032`, `ci/test_pointing.mjs`). The Ctrl chords and the page's own cursor and insert label (row w2-70): `ws_key` takes a Ctrl flag, Ctrl+R recalls the last line entered and Ctrl with the left and right arrows moves the cursor, and `ws_text` kinds 7 to 9 give the insert mode, the cursor and the open flyout, which the page draws on its own entry line (`OA-DEMO-033`; `src/abi.rs` and its A0 snapshot changed together). The toolbar (row w2-70, `OA-UI-039` to `OA-UI-045`): the engine draws a band under the header with the range, the map and its filters, a brightness for each group, the vector length and the show or hide of each list and view, and the page opens it at each start through `ws_set_toolbar` (page state, never logged); a click on a control reaches the engine through `ws_click` and is entered as the line a keyboard would type, so it is in the log. The positions of the controls are in the guide's marks (`ws_guide`, kinds `toolbar` and `control`). `ci/test_toolbar.mjs` tests the toolbar and the chords in Chrome at 1920 by 1000 and 1366 by 650.
`ci/test_startup.mjs` runs the loader in
Node and the page in Chrome over its DevTools protocol (`OA_WEB_SITE` adds the real module; `OA_SHOTS` saves screenshots).

Build the site: `python3 tools/build_web_demo.py --out DIR` (release wasm with a 4 MiB stack, custom sections
stripped, page files copied). CI runs `tools/check_web_demo_parity.py` (the native session of `crates/oa-demo-engine/tests/web_replay.rs` and the wasm module give the
same reference logs and frame digests, `check_parity.mjs`) and `tools/check_web_demo_budgets.py` (gzip sizes, and
memory, tick, frame and input times in the runner's headless Chrome through `ci/measure.js`, against the limits of
section (g) of the design, `OA-DEMO-010`).
