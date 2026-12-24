#!/usr/bin/env bash
# The check of the coverage analysis (docs/verification/COVERAGE_ANALYSIS.md), run on GitHub only: the instrumented
# tests of the reviewed safety crates, their line and branch listing, and `coverage_analysis.py check` on it. The
# listing is left in $RUNNER_TEMP/show-nightly-branch.txt. Used by measure.yml (coverage=check) and after-land.yml.
set -euo pipefail
toolchain=nightly-2026-08-21
export RUSTFLAGS="-C instrument-coverage -Z coverage-options=branch"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
rustup toolchain install "$toolchain" --profile minimal --component llvm-tools
bin="$(rustc "+$toolchain" --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin"
mapfile -t packages < <(python3 .github/scripts/coverage_analysis.py packages)
cargo "+$toolchain" test "${packages[@]}" --no-run --locked --message-format=json > "$RUNNER_TEMP/build.json"
# Sorted: cargo names the programs as their builds end, and where two have a different build of one small function the
# listing shows the first one's, so in cargo's order the regions would differ from run to run.
python3 .github/scripts/coverage_report.py objects "$RUNNER_TEMP/build.json" | LC_ALL=C sort > "$RUNNER_TEMP/objects.txt"
mkdir -p "$RUNNER_TEMP/prof"
LLVM_PROFILE_FILE="$RUNNER_TEMP/prof/%p-%m.profraw" cargo "+$toolchain" test "${packages[@]}" --no-fail-fast --locked
"$bin/llvm-profdata" merge -sparse "$RUNNER_TEMP"/prof/*.profraw -o "$RUNNER_TEMP/cov.profdata"
objects=()
while IFS= read -r exe; do objects+=(-object "$exe"); done < <(tail -n +2 "$RUNNER_TEMP/objects.txt")
mapfile -t sources < <(python3 .github/scripts/coverage_analysis.py sources)
"$bin/llvm-cov" show --use-color=false --show-branches=count -instr-profile "$RUNNER_TEMP/cov.profdata" \
  "$(head -n 1 "$RUNNER_TEMP/objects.txt")" "${objects[@]}" "${sources[@]}" > "$RUNNER_TEMP/show-nightly-branch.txt"
python3 .github/scripts/coverage_analysis.py check "$RUNNER_TEMP/show-nightly-branch.txt" docs/verification \
  | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
