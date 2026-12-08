#!/usr/bin/env nu
# effector's gate: the workspace, then the carriers the workspace leaves out.
#
# Why this file exists: `cargo test --workspace` runs with the DEFAULT features, and the default is
# `steel` alone. The python carrier's tests import `carrier::python`, which does not exist without
# the feature — they are `#![cfg(feature = "python")]`, so a workspace-wide run neither runs them
# nor fails on them. That is the trap this file closes: a gate that is green on a repo whose whole
# python half never compiled. Skipping was the old behavior by accident; here the second pass is a
# named gate, and a machine that cannot run it says so.
#
# Usage:  nu scripts/gate.nu        (stops at the first failing gate, exit 1)
#
# The python pass needs libpython on the linker's path. Nix and most distros do not put it there,
# so the LIBDIR comes from python3 itself rather than from a hard-coded store path.

$env.NO_PROXY = "*"

print $"(ansi green_bold)-- gate 1: the workspace, default features = steel(ansi reset)"
^cargo test --workspace
if $env.LAST_EXIT_CODE != 0 {
    error make {msg: "the workspace gate failed"}
}

print $"(ansi green_bold)-- gate 2: the python carrier's tests(ansi reset)"
let libdir = (^python3 -c "import sysconfig; print(sysconfig.get_config_var('LIBDIR'))" | str trim)
if ($libdir | is-empty) {
    error make {msg: "python3 did not report a LIBDIR, so the python gate cannot link"}
}
# RUSTFLAGS is set for this pass only: the environment is part of cargo's fingerprint, so the
# python build lands in its own cache line rather than rebuilding the whole workspace.
with-env { RUSTFLAGS: $"-L native=($libdir)" } {
    ^cargo test -p effector-runtime --features python
    if $env.LAST_EXIT_CODE != 0 {
        error make {msg: "the python gate failed"}
    }
}

print $"(ansi green_bold)-- gate 3: clippy, warnings are errors(ansi reset)"
^cargo clippy --workspace --all-targets -- -D warnings
if $env.LAST_EXIT_CODE != 0 {
    error make {msg: "the clippy gate failed"}
}

print $"(ansi green_bold)-- gate 4: clippy on the python carrier(ansi reset)"
with-env { RUSTFLAGS: $"-L native=($libdir)" } {
    ^cargo clippy -p effector-runtime --all-targets --features python -- -D warnings
    if $env.LAST_EXIT_CODE != 0 {
        error make {msg: "the python clippy gate failed"}
    }
}

print $"(ansi green_bold)-- all gates passed(ansi reset)"