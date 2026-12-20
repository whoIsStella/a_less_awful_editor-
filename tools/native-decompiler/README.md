# Optional native decompiler

The IDE can call a separately built, pinned Ghidra C++ worker. This route uses no
Java, shell command evaluation, target execution, account or network service.
The worker is trusted executable code selected by the user; process limits are
not a security sandbox. The default editor works without it.

Use a Linux x86-64 machine with Python 3.9 or newer, a C/C++ compiler,
make, binutils and zlib development files. On Debian or Ubuntu, run

```sh
sudo apt-get install build-essential binutils zlib1g-dev python3
```

### Build the worker

Run these commands from the project folder. Use a private cache outside the
repository and keep it available at the configured path.

```sh
cache="${XDG_CACHE_HOME:-$HOME/.cache}/ale-native-decompiler"
python3 tools/native-decompiler/build.py --work-dir "$cache"
python3 tools/native-decompiler/test_worker.py --worker "$cache/ale-native-decompiler"
ALE_DECOMPILER="$cache/ale-native-decompiler" cargo run --locked -p a-less-awful-editor
```

The first build downloads the native and x86 language sources from GitHub.
It verifies the pinned file set and the Git blob hash of each source before
compilation. The upstream revision is
`c4273522017788fb67c30058ffd5bbdf291fcc40` (Apache-2.0). Subsequent builds
can reuse the verified sources and compiled tools. The worker build relinks
the backend if its checksum, executable mode or build stamp fails validation.
Only reuse a cache you trust. A writable cache also contains the compiler
outputs and local build stamps.

### Verify the complete round trip

On a machine set up for the [editor build](../../README.md#linux-setup),
run the same acceptance check as Linux CI.

```sh
bash scripts/check-native-worker.sh "${XDG_CACHE_HOME:-$HOME/.cache}/ale-native-decompiler"
```

This runs the Python protocol and cache tests, builds or reuses the pinned
worker, checks its output against binutils, then runs the gated Rust test
through the editor adapter. The Rust test builds a temporary arithmetic
fixture, edits its recovered expression, exports a new file and checks the
behavior of both copies on several inputs. It also checks that the original
bytes are unchanged. Only the test's own disposable programs run. Set
`ALE_NATIVE_JOBS` to 1 through 8 to adjust the default of two compiler jobs.
Use a fresh empty cache to force a clean build.

### Configure the editor

The repository's `scripts/native-worker` adapter uses the absolute cache
directory in `ALE_NATIVE_CACHE`. If unset, it uses `ale-native-decompiler` under
`XDG_CACHE_HOME`, or under `~/.cache` when `XDG_CACHE_HOME` is unset. Build the
worker with `--work-dir` pointing to the same directory before using the adapter.

Open a binary with Inspect, choose a recovered function, select Pseudocode, then
Decompile. Mapped tokens select the same file location as Assembly and Bytes.
Copy code copies the complete result. Pseudocode is recovered, with inferred
names/types; it is not the original source. Worker diagnostics remain visible.

## Supported inputs and limits

- Linux process integration; ELF64 little-endian x86-64 System V/Linux executable
  or shared object. Headers cannot establish function-specific ABI overrides.
- At most 256 unambiguous file-backed regions and 16 MiB mapped bytes. Read-only
  comes from ELF flags. BSS is not invented, relocations/import resolution are not
  applied, and other formats/architectures report unsupported input.
- Requests time out after 20 seconds. Diagnostic messages explain failed or unsupported requests.
- Cancel, closing the binary, patching, or selecting another function clears the previous result. You can run Decompile again for the new selection.
- The worker runs with resource limits, but remains a trusted executable. Only configure a worker you trust.
- Pseudocode is limited to 1 MiB and 65,536 tokens. Native XML and complete
  adapter response frames are limited to 8 MiB; the editor limits worker stderr
  to 64 KiB. Display pages contain up to 32 rows of at most 256 UTF-8
  bytes each. Continuation markers identify wrapped lines; Copy code retains
  the original text and line breaks.
