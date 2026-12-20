#!/usr/bin/env bash
# Install atelier's binaries (ledger, issues, gates, atelier, atelier-view)
# from this checkout into cargo's bin directory, then run `atelier setup`
# for the rest (docs/atelier-spec.md, "setup").
#
#   scripts/install.sh               install, then `atelier setup`
#   scripts/install.sh -- <args>     pass <args> to `atelier setup`
#                                    (e.g. -- --machine-id desk --harness claude-code-default)
#
# Needs: the pinned toolchain (rust-toolchain.toml) and a C compiler
# (SQLite is bundled; on Windows, the MSVC build tools). Works in Git Bash.
set -euo pipefail
cd "$(dirname "$0")/.."

setup_args=()
if [[ "${1:-}" == "--" ]]; then
    shift
    setup_args=("$@")
fi

for crate in ledger issues gates atelier viewer; do
    printf '== cargo install %s\n' "$crate"
    cargo install --locked --quiet --path "crates/$crate"
done

if ! command -v atelier >/dev/null 2>&1; then
    echo "installed, but \`atelier\` isn't on PATH: add cargo's bin directory (~/.cargo/bin) to PATH, then run \`atelier setup\`" >&2
    exit 1
fi
printf '\n== atelier setup %s\n' "${setup_args[*]:-}"
exec atelier setup --format human "${setup_args[@]}"
