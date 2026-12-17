#!/usr/bin/env bash
# Run every gate (agents/gates.md) in order; stop at the first failure.
#
#   scripts/check.sh          all gates
#   scripts/check.sh --fast   skip the integration tests (unit tests still run)
#
# Needs: the pinned toolchain (rust-toolchain.toml), cargo-deny, cargo-machete.
set -euo pipefail
cd "$(dirname "$0")/.."

fast=false
[[ "${1:-}" == "--fast" ]] && fast=true

need() {
    if ! command -v "$1" >/dev/null 2>&1; then
        echo "missing tool: $1 (install: cargo install --locked $1)" >&2
        exit 1
    fi
}
need cargo-deny
need cargo-machete

step() { printf '\n== %s\n' "$*"; }

step "fmt";     cargo fmt --all --check
step "clippy";  cargo clippy --workspace --all-targets --locked -- -D warnings
step "doc";     RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked --quiet
step "machete (unused dependencies)"; cargo machete
step "deny (advisories, licenses, bans, sources)"; cargo deny --log-level error check
if $fast; then
    step "test (unit only)"; cargo test --workspace --locked --lib
else
    step "test";    cargo test --workspace --locked
fi
printf '\nall gates passed\n'
