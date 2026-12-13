#!/usr/bin/env bash
# Live integration checks use temporary projects and build and run only fixtures.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ -z "${ALE_RUST_ANALYZER:-}" ]] && command -v rustup >/dev/null; then
    if analyzer=$(rustup which rust-analyzer 2>/dev/null); then
        export ALE_RUST_ANALYZER="$analyzer"
    fi
fi
if [[ -z "${ALE_RUSTFMT:-}" ]] && command -v rustup >/dev/null; then
    if formatter=$(rustup which rustfmt 2>/dev/null); then
        export ALE_RUSTFMT="$formatter"
    fi
fi
cargo test --locked -p ale-ui --lib -- --include-ignored ide:: \
    commands::formatting::tests::configured_formatters_preserve_bom_and_newlines
