# A Less Awful Editor

A native editor and binary workbench. Source, recovered C, assembly and bytes
belong in the same workspace. Moving between them should not lose your work.

Built in Rust with GPUI 0.3. Local files, local tools, no account.

The direction is Ghidra’s depth, Zed’s speed and Emacs’s reach: a compact IDE for
ordinary code, large refactors, hardware logic, firmware and systems work.
QEMU/KVM management and hardware design tools are still ahead.

## What works now

Open C, C++, Rust, Python, Go, JavaScript, JSX, TypeScript, TSX or JSON files
for incremental Tree-sitter highlighting. Use **Ctrl+Shift+P** to search
commands, **Ctrl+D** or Alt-click to edit multiple locations and **Alt+Shift+F**
to [format the document](docs/scratch-editor.md#format-document).

The **Language** panel connects to local servers for completion, diagnostics,
navigation and cross-file rename previews. **Git** shows history and stages
changes by file or hunk. **Debug** launches native programs through LLDB and
Python scripts through debugpy. Set a conditional breakpoint, select a thread
and expand a variable to inspect nested values. See the
[IDE guide](docs/ide.md) for installation, controls and safety limits.

Use **View → Manage Extensions** to try the
[example package](examples/extensions/teaching.json) or add your own
[file types, language servers, snippets and WebAssembly transforms](docs/extensions.md).

Binary inspection does not execute the input. Patches stay in memory until you
export a separate copy. Recovered code is an approximation, not original source.

## Run

Install stable Rust and the native libraries for your platform. Run the
following command from the project folder.

```bash
cargo run --locked -p a-less-awful-editor
```

You can also open text files, a compiler location, a binary or a folder directly.

```bash
cargo run --locked -p a-less-awful-editor -- src/main.c "src/input parser.c"
cargo run --locked -p a-less-awful-editor -- --line 12 --column 4 src/main.c
cargo run --locked -p a-less-awful-editor -- --binary build/firmware.elf
cargo run --locked -p a-less-awful-editor -- --folder .
```

Line and column numbers start at 1. Columns count Unicode scalar values.
On Unix, pass `--reuse-window` first to send text paths to a running editor on
the same display. This requires a private `XDG_RUNTIME_DIR`. For example,
`a-less-awful-editor --reuse-window --line 12 --column 4 src/main.c` navigates
in the open tab and preserves unsaved edits. A text launch accepts up to 32 paths.
A plain path opens text. Use `--binary` for executable files or raw bytes,
and `--folder` for the Files sidebar. Relative paths use the launch directory;
quote paths containing spaces. Use `-- --name.c` for a text filename beginning
with `-`.

Run with `--help` for usage without a graphical session. Invalid arguments
exit with status 2. Missing files, unsupported inputs, and read failures appear
in the window. New files start from the empty buffer and **Save As**.

### macOS and Windows setup

On macOS, install Xcode and its command line tools. If the Metal compiler
is unavailable, use `cargo run --locked -p a-less-awful-editor --features gpui_platform/runtime_shaders`.
Use Command for application shortcuts on macOS.

On Windows, install the Rust MSVC toolchain, Visual Studio Build Tools
with Desktop development with C++ and a Windows SDK. Run Cargo in a
Developer PowerShell session.

### Linux setup

On Debian/Ubuntu-derived systems:

```bash
sudo apt-get install build-essential clang cmake libasound2-dev \
  libfontconfig-dev libfreetype-dev libglib2.0-dev libssl-dev libvulkan1 \
  libwayland-dev libx11-xcb-dev libxkbcommon-dev libxkbcommon-x11-dev \
  xdg-desktop-portal xdg-desktop-portal-gtk bubblewrap
```

Use the portal backend appropriate to your desktop. Launch from a graphical
session with D-Bus and a Vulkan-capable driver. Run Cargo as your normal user.
If the file picker fails, check that your desktop portal is running.

Instruction assembly also requires `/usr/bin/nasm` (`sudo apt-get install nasm`).
Inspection and byte patching work without it.

## Controls

| Task | Control |
| --- | --- |
| Select next occurrence / add caret | Ctrl+D / Alt-click |
| Complete / hover | Ctrl+Space / Ctrl+Shift+H |
| Signature help / implementations | Ctrl+Shift+Space / Ctrl+F12 |
| Preview symbol rename | F2 |
| Definition / references / outline | F12 / Shift+F12 / Ctrl+Alt+O |
| Review staged and working changes | View → Git Changes |
| Toggle breakpoint / launch or continue | F9 / F5 |
| Condition / hit count / logpoint | Debug → Edit Breakpoint Rule… |
| Step over / in / out | F6 / F11 / Shift+F11 |
| Pause / stop debugging | F7 / Shift+F5 |
| Command palette | Ctrl+Shift+P or F1 |
| Move / duplicate lines | Alt+↑ or ↓ / Alt+Shift+↑ or ↓ |
| Indent / outdent lines | Ctrl+] / Ctrl+[ |
| Toggle line comment | Ctrl+/ |
| Format document | Alt+Shift+F |
| Open menus | F10, arrows, Enter; Escape closes |
| New / open text | Ctrl+N / Ctrl+O |
| Save / Save As | Ctrl+S / Ctrl+Shift+S |
| Close current document / quit | Ctrl+W / Ctrl+Q |
| Next text tab | Ctrl+Tab |
| Find / next / previous | Ctrl+F / F3 / Shift+F3 |
| Find a file by partial path | Ctrl+P |
| Search open folder | Ctrl+Shift+F |
| Go to line or line:column | Ctrl+G |
| Move / select by word | Ctrl+Left/Right / Ctrl+Shift+Left/Right |
| Build saved CMake project | Ctrl+Shift+B |
| Next compiler diagnostic | F8 |
| Run all or one CTest case | Build → Run All Tests or Build panel → Tests |
| Focus editor / terminal | Ctrl+Alt+E / Ctrl+Alt+T |
| Inspect binary | Ctrl+Shift+O |
| Text / overview / assembly / bytes | Ctrl+1 / Ctrl+2 / Ctrl+3 / Ctrl+4 |
| Browse a folder | File → Open Folder |
| Export patches | Binary → Export Copy |

Application shortcuts use Command on macOS. Text editing uses the bindings in
[the editing guide](docs/scratch-editor.md). In the terminal, control keys go to
the shell; Ctrl+Alt+E returns focus to the editor. Ctrl+C interrupts and
Ctrl+Shift+V pastes. Restart and Stop live in the Terminal menu.

Opening a folder does not run anything. For a trusted CMake project, save
the source files you changed and choose **Build → Build Project**. Click a
diagnostic to open its location. Pick one test in the **Build** panel to
rebuild and run it alone. See the [project workflow](docs/project-workflow.md)
for prerequisites and a two-file example.

## Current limits

Up to 32 text documents per window, 16 MiB per input text file and 64 MiB per
binary. Text must be regular UTF-8. Symlink paths are rejected. Existing-file saves
support ordinary Linux and macOS files and local Windows NTFS files with
compatible permissions. Use Save As to a new file when metadata cannot be
preserved. See the [save safeguards](docs/scratch-editor.md#existing-files).
Unsaved documents are checked when closing or quitting. On Linux, reopen the same folder to restore its text tabs and recover unsaved drafts. Tab switching pauses during file operations so a save stays attached
to its document.

Find is literal and case-sensitive in the active text buffer. It scans a snapshot
in the background and wraps through every match. Workspace Search honors ignore rules for disk files and open buffers.
It searches open unsaved buffers in place of disk contents. Case, whole-word and regex
options and comma-separated include/exclude globs are available. Results identify
incomplete scans. Search stops at 50,000 files and retains up to 10,000 matches. Files larger
than 16 MiB, binary files, `target` and `node_modules` are excluded. A named buffer remains searchable after its file is removed from disk.

To replace text, open Workspace Search, choose the search scope, enter search and
replacement text, and run the search. Deselect any matches to keep. Choose Preview
to review the edits, then Apply. Changed files appear as unsaved tabs. Save each
tab to write it to disk. Undo all restores the tabs that still contain the applied
revision. Files changed externally since preview are reported and skipped. If
the preview reaches its 32 MiB limit, narrow the search or deselect matches.

Quick Open indexes up to 50,000 filenames beneath the open folder using the workspace ignore rules.
Type part of a relative path and press Enter or click a result. While the picker is open,
it rescans two seconds after each scan completes. Escape closes it.

The folder tree loads on demand and uses explicit Refresh. It bounds listings,
cached folders, depth and visible rows. The terminal has resize and bounded
scrollback; output is monochrome, with no mouse text selection or full IME support.
Changing folders does not move an existing shell. Restart uses the selected
folder. Stop sends hangup to the shell and foreground group; detached daemons
are outside cleanup.

Up to eight language servers per window synchronize matching open files
within their approved roots, including unsaved changes up to 1 MiB per file.
Git integration uses disk contents. Debugging requires a trusted local target and adapter.
Ordinary byte patches do not repair relocations, signatures or
checksums. Function replacement has explicit format and relocation limits.

See the [text editing guide](docs/scratch-editor.md),
[binary workbench guide](docs/systems-workbench.md),
[native round-trip guide](docs/native-roundtrip.md) and
[decompiler setup](tools/native-decompiler/README.md).

## Check the build

```bash
scripts/check-editor.sh
```

This runs formatting, GPUI dependency checks, workspace tests, Clippy and
application linking. The [verification guide](docs/verification.md) covers
the live tools, native desktop tests, dependency audit, performance checks
and pinned native decompiler suite.

GitHub Actions launches native windows on Linux, Windows and macOS.
The [portable workflow](.github/workflows/portable.yml) measures [editor core latency](docs/performance.md).
The [Linux workflow](.github/workflows/ci.yml) also exercises the full IDE
suite and an edit, recompile and export round trip with a disposable fixture.
