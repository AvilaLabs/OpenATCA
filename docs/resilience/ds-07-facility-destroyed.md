# DS-07 A facility is destroyed

**Status:** Not run.

## Scenario

A facility is lost without warning: fire, flood, sabotage. Its airspace must be controlled from
elsewhere.

## Why it matters

Chicago Center fire, 26 September 2014: the neighbouring centres had to change their site software
before they could take its airspace (DOT OIG AV-2015-112).

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- A neighbouring facility continues the lost airspace with its current surveillance and flight data
  and no change to its configuration.
- Flight data missing or wrong at takeover is listed for controllers, never guessed.
- Time to a working picture is measured and published.

## Test

The unannounced takeover experiment in docs/NODE_NETWORK.md section 11: cut a facility's node in a
replay of real traffic.

## Existing coverage

Needs the node network, which is designed (docs/NODE_NETWORK.md) and not built.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |
