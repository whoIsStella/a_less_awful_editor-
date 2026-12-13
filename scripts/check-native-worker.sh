#!/usr/bin/env bash
# Run the optional, pinned Linux x86-64 acceptance suite on disposable fixtures.
set -euo pipefail
if [[ $# != 1 || -z "$1" ]]; then
    echo 'Usage: scripts/check-native-worker.sh CACHE_DIRECTORY' >&2
    exit 2
fi
if [[ $(uname -sm) != 'Linux x86_64' ]]; then
    echo 'The native worker suite requires a Linux x86-64 host.' >&2
    exit 2
fi
cache=$(realpath -m -- "$1")
cd "$(dirname "$0")/.."

# Isolated Python keeps PYTHONOPTIMIZE from disabling fixture assertions.
python3 -I -B -m unittest discover -s tools/native-decompiler
python3 -I -B tools/native-decompiler/build.py --work-dir "$cache" --jobs "${ALE_NATIVE_JOBS:-2}"
python3 -I -B tools/native-decompiler/test_worker.py --worker "$cache/ale-native-decompiler"

# Exercise the editor's adapter as well as the build-generated launcher.
# A stale test filter normally exits successfully with zero tests run.
export ALE_NATIVE_CACHE="$cache"
export ALE_DECOMPILER_TEST="$PWD/scripts/native-worker"
case_name=recompiler::tests::actual_native_decompile_edit_compile_export_and_execute
report=$(mktemp)
trap 'unlink -- "$report"' EXIT
cargo test --locked -p ale-ui --lib -- --ignored --exact "$case_name" \
    --color never --format pretty --show-output | tee "$report"
if ! grep -Fxq "test $case_name ... ok" "$report"; then
    echo "The requested native acceptance test did not run." >&2
    exit 1
fi
