#!/usr/bin/env bash
# Compare a trusted revision with the working tree using the same benchmark.
# Output raw rows to stdout, retaining Cargo output and summaries on stderr.
set -euo pipefail
cd "$(dirname "$0")/.."
base=$(git rev-parse --verify --end-of-options "${1:?Pass a trusted baseline commit}^{commit}")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
git archive "$base" | tar -x -C "$tmp"
core=crates/editor-core
mkdir -p "$tmp/$core/benches"
cp "$core/benches/responsiveness.rs" "$tmp/$core/benches/"
if ! grep -q '^name = "responsiveness"$' "$tmp/$core/Cargo.toml"; then
    printf '\n[[bench]]\nname = "responsiveness"\nharness = false\n' >> "$tmp/$core/Cargo.toml"
fi
unset ALE_ENFORCE_PERF
echo "Baseline $base" >&2
echo 'version,trial,case,sample,nanoseconds'
measure_revision() {
    local label=$1 tree=$2
    (cd "$tree" && cargo bench --locked -p ale-editor-core --bench responsiveness) |
        awk -v label="$label" -v trial="$trial" 'NR>1 { print label "," trial "," $0 }'
}
for trial in 1 2 3 4 5; do
    # Alternate the order to reduce bias from a warmed machine.
    if ((trial % 2)); then
        measure_revision baseline "$tmp"
        measure_revision working .
    else
        measure_revision working .
        measure_revision baseline "$tmp"
    fi
done
