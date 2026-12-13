# Verifying a desktop build

The [Linux CI workflow](../.github/workflows/ci.yml) and
[desktop and portable workflow](../.github/workflows/portable.yml) run on
pull requests and on pushes to `development` and `main`. Both support manual
runs. Use a disposable checkout of a trusted revision for live tool tests.

| Check | Linux | macOS | Windows |
| --- | --- | --- | --- |
| Portable libraries, WebAssembly limits, eight core p95 latency budgets | Yes | Yes | Yes |
| Native formatters | All built-in languages | Rust and Go | Rust and Go |
| Custom native extension servers | bubblewrap | sandbox-exec | Launch refused |
| Editor input, undo, extensions and save conflicts | Yes | Yes | Yes |
| Native window | X11 edit, save and reopen | Window and clean exit | Window, title and clean exit |
| Live language servers | All built-ins and isolated fixture | JSON | JSON |
| Git staging and history | Yes | Yes | Yes |
| Live debug adapters | LLDB and debugpy | debugpy | debugpy |
| Native decompiler round trip | x86-64 | — | — |

## Local checks

Use stable Rust with Clippy and rustfmt. On Linux, install the
[desktop dependencies](../README.md#linux-setup). From the checkout root run

```bash
bash scripts/check-editor.sh
cargo audit --deny unsound
ALE_ENFORCE_PERF=1 cargo bench --locked -p ale-editor-core --bench responsiveness > timings.csv
```

The first command checks formatting, GPUI dependency boundaries, the workspace
test suite, Clippy and application linking. The second requires
`cargo install cargo-audit --locked` and access to the RustSec advisory
database. Unmaintained dependencies remain visible as warnings. The
[responsiveness benchmark](performance.md) checks results and measures
editor operations after warmup. It excludes window rendering and startup.

### Live tools on Linux

Install the [language and debug tools](ide.md#install-local-tools),
[formatters](scratch-editor.md#format-document), Git, Python 3, bubblewrap
and a C compiler. The sandbox tests require working user namespaces and the
LLDB tests need permission to debug child processes. Run

```bash
ALE_REQUIRE_FORMATTERS=1 bash scripts/check-ide.sh
bash scripts/check-native-worker.sh "$HOME/.cache/ale-native-verification"
```

The second command requires Linux x86-64, a dedicated cache directory
outside the repository and the [worker build dependencies](../tools/native-decompiler/README.md).
It verifies pinned sources, checks instruction mappings, then compiles and
executes a generated test fixture. It never runs a binary from the open
workspace.

### Window tests

Build the application first. The Linux script requires Xvfb, xauth, Openbox,
xdotool, x11-utils, dbus-x11 and a Vulkan driver such as Mesa lavapipe.
It starts a separate virtual display and temporary home. It checks the saved
bytes after a multi-cursor edit and a second edit after reopening the file.

```bash
bash scripts/check-linux-desktop.sh
```

On macOS use `swift scripts/check-macos-desktop.swift`. On Windows use
`pwsh -File scripts/check-windows-desktop.ps1`. Both require a graphical
desktop, launch the built app on a temporary Unicode filename, check for
a native window and verify that closing it preserves the file. The GPUI
input tests run separately.

## Before a release

Check the exact build on physical machines. Exercise input methods, clipboard
and keyboard layouts, accessibility, high-DPI scaling, suspend and resume,
multiple monitors and GPU drivers. On Linux include both Wayland and X11.
Review installation and signing on each platform. The automated suite does
not establish release readiness for every device or environment.
