# DS-04 The line carrying remote surveillance fails

**Status:** Partly covered.

## Scenario

The telecom line that carries surveillance from a distant site fails or slows, and the facility
loses its picture.

## Why it matters

Philadelphia TRACON (Newark sectors), 28 April 2025 (LS-004): radar and radio lost for about 90
seconds; the remote radar feed ran on one telecom path, and its backup line had failed.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Feed latency and silence are measured per source; a feed that stops or lags is shown on the scope
  within one frame.
- Aircraft carried only by the lost feed are marked stale, then coasting, then lost, each visibly.
- Each facility can run on surveillance that does not travel over the shared backbone.

## Test

Cut and slow one feed in a replay of real traffic; record when each affected aircraft changes state
on the scope.

## Existing coverage

`a_stale_picture_feed_and_net_are_all_announced_then_clear_on_recovery`
(`crates/oa-display/tests/safety.rs`). Independent surveillance per facility needs the node network
(docs/NODE_NETWORK.md), not built.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
