# oa-relief

The sign-in, sign-out and relief of a controller at a position, and the relief briefing (OA-FLT-066, OA-FLT-067),
taken out of the operated console (`oa-regional-session`) so that the web demo (`oa-demo-engine`, OA-DEMO-013) runs the
same code and says the same words. A split crate (`docs/RULESET.md` class system); it builds for wasm32.

- `core::signin` is the pure state: the controller registry, a session's holders, the plan of every entry (`SIGNIN`,
  `SIGNOUT`, `RELIEF`, `BRIEF`, `ACCEPT RELIEF`, `CANCEL RELIEF`), the 300 s life of an offered relief, the receipts and
  the refusals with their reasons. The number of positions is a value: two for the console, up to four for the demo.
- `core::brief` is the briefing of JO 7210.3EE 2-2-4c.1 built from the facts the host gives it: ASCII only, each line
  held to 512 bytes and the whole to 8 KiB, with a visible cut marker.
- `core::text` is the cleaning and the eight-byte names.
- `shell::registry` reads a registry file's bytes.

The console keeps what is not pure: its audit chain (an entry is on the chain before a plan takes effect), the files,
and the clock. The browser has no audit chain, and its lines end `ENTRY n` where the console's end `AUDIT n`.
