# Editor responsiveness

The [benchmark](../crates/editor-core/benches/responsiveness.rs) measures the
Rust editor core. It excludes window rendering, input events, disk access,
language server response time and startup. Timing starts after fixture setup.
Each operation runs three warmups and 51 measured samples. Each sample
checks the result. The median and 95th percentile are the 26th and 49th
sorted times. Timings go to stderr and raw nanoseconds go to stdout.

```bash
ALE_ENFORCE_PERF=1 cargo bench --locked -p ale-editor-core --bench responsiveness > timings.csv
```

The [desktop and portable workflow](../.github/workflows/portable.yml)
runs this command on Ubuntu, Windows and macOS. It fails the job if any
p95 exceeds its budget and keeps the per-platform `timings.csv` files as
Actions artifacts for 14 days. Budgets guard against large regressions on
shared runners. Repeat measurements on the same machine to evaluate smaller
changes. Omit `ALE_ENFORCE_PERF` to record a slower baseline.

## Five-trial comparison on Linux

The [comparison script](../scripts/compare-responsiveness.sh) exports a trusted
Git revision to a temporary directory, adds the same benchmark to it, and
alternates the order of baseline and working tree runs. It leaves the current
checkout in place. Both revisions must support the buffer APIs in the benchmark.

```bash
bash scripts/compare-responsiveness.sh 6aea81f > comparison.csv
```

These results compare [6aea81f](https://github.com/whoIsStella/a_less_awful_editor-/commit/6aea81f)
with [2f67cb8](https://github.com/whoIsStella/a_less_awful_editor-/commit/2f67cb8)
on a shared Debian 13 x86-64 machine with an Intel Xeon Platinum 8573C, four
CPUs of quota and Rust 1.100.1. Each cell gives the median of the five p95
values, in **microseconds**. See [all trial p50 and p95 values in nanoseconds](benchmarks/core-2f67cb8.csv).

| Operation | Before (µs) | After (µs) | CI budget (µs) |
| --- | ---: | ---: | ---: |
| Left then right at the end of a 1 MiB ASCII line | 86757.08 | 1.48 | 2000 |
| Type then backspace on that line | 20226.60 | 5.30 | 2000 |
| Left then right at the end of a 1 MiB Unicode line | 39787.32 | 1.57 | 2000 |
| Type then backspace on that line | 13494.01 | 2.67 | 2000 |
| Insert and undo at 128 carets | 36.45 | 27.32 | 2000 |
| Select the next nearby occurrence in 8 MiB | 754.23 | 2.67 | 2000 |
| Find the only occurrence at the end of 8 MiB | 2346.47 | 761.62 | 25000 |
| Snapshot and round-trip the final UTF-16 position in 8 MiB | 1.65 | 1.67 | 1000 |

The Unicode fixture mixes combining marks, an emoji sequence and CJK text.
Cursor movement now asks for the rope chunks needed to find a grapheme
boundary. The long-line tests expose the former cost of traversing an entire
line. Pathological sequences can still require extra context.

Find scans the document in windows of about 32 KiB for short queries and
uses larger windows for queries exceeding 16 KiB. It keeps enough bytes to
find matches spanning windows. Find still counts all matches, while Ctrl+D
can stop at the first available occurrence. The snapshot timings are effectively
unchanged at this resolution. The measurements are specific to these workloads.

## Hosted platform checks

[GitHub Actions run 49152858261](https://github.com/whoIsStella/a_less_awful_editor-/actions/runs/49152858261)
exercised the same code at commit `2f67cb8` in one trial per platform.
The table gives p95 in microseconds. Each runner has different hardware
and scheduling, so these numbers should only be compared with the budgets.

| Benchmark | Ubuntu (µs) | macOS (µs) | Windows (µs) |
| --- | ---: | ---: | ---: |
| move_pair_1mib_ascii | 1.10 | 1.00 | 1.50 |
| type_backspace_1mib_ascii | 8.54 | 23.04 | 6.20 |
| move_pair_1mib_unicode | 1.17 | 3.38 | 1.60 |
| type_backspace_1mib_unicode | 2.58 | 8.75 | 5.20 |
| insert_undo_128_carets | 25.28 | 31.42 | 55.70 |
| select_next_8mib | 1.83 | 10.88 | 3.40 |
| find_last_8mib | 457.20 | 1833.79 | 1323.30 |
| snapshot_utf16_8mib | 2.24 | 3.04 | 3.50 |
