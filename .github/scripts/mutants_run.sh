#!/usr/bin/env bash
# Builds the changed-source diff and runs cargo-mutants on it. One definition of the diff and the
# package list serves both the planning job (`list`) and every shard (`shard K N`), so the
# planned count is exactly the set the shards test.
#   mutants_run.sh list            prints one mutant per line, no build
#   mutants_run.sh shard K N       tests shard K of N, results under $RUNNER_TEMP
# MUTANTS_SET picks the packages. `blocking` (the default) is the code that tracks aircraft, decides
# alerts, judges routes and runways, reads inputs and draws the scope; a survivor there stops a
# landing. `follow-up` is the session crate and the replay tool; they are mutated after landing by
# mutants-follow-up.yml, and a survivor there is listed and fixed as its own work
# (docs/assurance/SOFTWARE_VERIFICATION_PLAN.md, section 4). `demo` is the browser demo's engine and
# wasm shell, run by hand from mutants-lane.yml on a demo branch; no landing or after-land job runs it.
set -euo pipefail
mode="${1:?mode: list | shard K N}"
if [[ -z "${BASE_OVERRIDE:-}" ]]; then
  if [[ "$EVENT" == pull_request ]]; then
    base="$PR_BASE"
  elif [[ "$EVENT" == push ]]; then
    if [[ "$PUSH_REF" == refs/heads/main && ! "$PUSH_BEFORE" =~ ^0+$ ]]; then
      base="$PUSH_BEFORE"
    else
      base="$(git merge-base "$HEAD_SHA" origin/main)"
    fi
  else
    echo 'unsupported workflow event' >&2
    exit 1
  fi
else
  base="$BASE_OVERRIDE"
fi
[[ "$base" =~ ^[0-9a-f]{40}$ ]]
out="${RUNNER_TEMP:?}"
git diff --binary "$base" HEAD -- '*.rs' > "$out/safety-source.diff"
git diff "$base" HEAD -- .cargo/mutants.toml >&2
case "${MUTANTS_SET:-blocking}" in
  blocking)
    packages=(
      --package oa-asterix
      --package oa-ca
      --package oa-display
      --package oa-feed
      --package oa-migration-switch
      --package oa-msaw
      --package oa-nam
      --package oa-regional-input
      --package oa-runway
      --package oa-net-state
      --package oa-safety
      --package oa-sealed
      --package oa-track
      --package oa-track-core
      --package oa-adapt
      --package oa-airspace
      --package oa-flight
      --package oa-mva
      --package oa-audit-log
      --package oa-hold
      --package oa-sector-plan
      --package oa-sector-check
      --package oa-adsb-check
      --package oa-terminal-aids
      --package oa-route-conform
      --package oa-pilot-sim
      --package oa-relief
    )
    ;;
  follow-up)
    packages=(--package oa-regional-session --package oa-scope-replay)
    ;;
  demo)
    packages=(--package oa-demo-engine --package oa-web-demo)
    ;;
  *)
    echo "unknown MUTANTS_SET: $MUTANTS_SET" >&2
    exit 1
    ;;
esac
case "$mode" in
  list)
    cargo mutants "${packages[@]}" --in-diff "$out/safety-source.diff" --list
    ;;
  shard)
    # A mutant that allocates without end aborts (and is caught) at 12 GB of address space per
    # process instead of taking the 16 GB runner down with the whole shard's results. Two runs of
    # one shard lost their runner after about 80 minutes (ci 47043704419); the cause was not seen,
    # because a lost runner keeps no log.
    ulimit -v $((12 * 1024 * 1024))
    # Round-robin, not the default consecutive ranges: the session crate's mutants take minutes
    # each and sit together in the list, so ranges gave 19 shards of 2 to 16 minutes and 21 of 45
    # to 120, and one was killed at the job's two-hour limit (ci 47067156246). Every mutant is
    # still tested exactly once.
    # --copy-vcs keeps the copied tree a git checkout: the build id of oa-build-info and the bundle
    # tests that read it fail in an unmutated tree without one (main 9d9a061, run 47722471161).
    cargo mutants "${packages[@]}" --in-diff "$out/safety-source.diff" --sharding round-robin \
      --copy-vcs true --shard "${2:?shard index}/${3:?shard count}" --output "$out"
    ;;
  *)
    echo "unknown mode: $mode" >&2
    exit 1
    ;;
esac
