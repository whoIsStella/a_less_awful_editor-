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
cargo test --locked -p ale-ui --lib -- --include-ignored ide::
# An incorrect exact filter normally exits successfully with zero tests.
case_name=workspace_search_ui::workflow_test::project_edit_build_diagnose_and_rerun
report=$(mktemp)
trap 'rm -f "$report"' EXIT
cargo test --locked -p ale-ui --lib -- --include-ignored --exact "$case_name" | tee "$report"
grep -Fxq "test $case_name ... ok" "$report" || {
    echo "Project workflow acceptance did not complete." >&2
    exit 1
}
cargo test --locked -p ale-host-tools -- --include-ignored
