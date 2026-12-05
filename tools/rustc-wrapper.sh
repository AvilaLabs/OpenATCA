#!/usr/bin/env bash
# Cargo's `build.rustc-wrapper` (.cargo/config.toml). rustc writes a source file's absolute path
# into a binary for code inlined or monomorphised across crates (a panic location read from the
# defining crate's metadata), so a build made without path remapping carries the checkout directory.
# This maps the directory cargo runs rustc in (the workspace root) to nothing, which makes those
# locations the same workspace-relative `crates/x/src/y.rs` form every other location has.
# It is bash, not sh: dash drops environment variables whose names are not shell identifiers, and
# cargo sets CARGO_BIN_EXE_regional-scale-load for the tests of a binary with a hyphen in its name.
# Flags set by a caller (RUSTFLAGS) come later on the command line and take precedence.
# `cargo clippy` chains its driver in front: the wrapper then gets `clippy-driver rustc args...`,
# and the flags must go after the rustc path that follows the driver.
tool="$1"
shift
lead=()
case "$tool" in
  *clippy-driver*)
    lead=("$1")
    shift
    ;;
esac
here="$(pwd -P)"
flags=("--remap-path-prefix=$here=")
if [ "$here" != "$PWD" ]; then
  flags+=("--remap-path-prefix=$PWD=")
fi
exec "$tool" "${lead[@]}" "${flags[@]}" "$@"
