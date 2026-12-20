# Language tools, multiple cursors, Git and debugging

The bottom panel has **Language**, **Git**, **Debug** and
[**Extensions**](extensions.md) tabs. Ctrl+B shows or hides it. Ctrl+Shift+P searches commands. Ctrl+Alt+E returns keyboard focus to
the editor. On macOS use Command for application shortcuts. See the [verification guide](verification.md) for platform coverage.

## Multiple cursors

- Alt-click to add or remove a caret. Ctrl+Alt+↑ and Ctrl+Alt+↓ extend the
  selection set vertically, clamping to short lines.
- Ctrl+D selects the identifier at the caret. Press again to add the next
  literal occurrence, wrapping at the end. Start with a selection to choose
  other text. Escape keeps the latest caret or selection.
- Type, paste, move, extend selections, delete or press Enter at all carets.
  Each Enter copies indentation from its own line. Undo restores the original
  selection set in one step. Redo restores the result.
- Copy joins selections in document order with newlines. Paste distributes
  one line to each selection when the counts match. Otherwise it inserts the
  entire clipboard at each caret.
- Surround commands act on every selection. Line commands coalesce selections
  on the same line. Moving or deleting adjacent selected lines treats them as
  a block.

The limit is 512 carets and 16 MiB of combined text per multi-caret insertion.
The native input method exposes one primary selection. Marked composition,
explicit navigation to a location and recovery after restart use one selection.
The status bar shows the cursor count.

## Install local tools

Git support uses libgit2. No separate Git executable is needed for the editor.
The integration tests use the Git CLI to check the resulting index.

| Feature | Executable | Optional absolute path override |
| --- | --- | --- |
| C and C++ | `clangd` | `ALE_CLANGD` |
| Rust | `rust-analyzer` | `ALE_RUST_ANALYZER` |
| Python | `pyright-langserver` | `ALE_PYRIGHT` |
| Go | `gopls` | `ALE_GOPLS` |
| JavaScript, JSX, TypeScript and TSX | `typescript-language-server` | `ALE_TYPESCRIPT_SERVER` |
| JSON | `vscode-json-language-server` | `ALE_JSON_SERVER` |
| Native debugging | `lldb-dap` | `ALE_LLDB_DAP` |
| Python debugging | `debugpy-adapter` | `ALE_DEBUGPY` |

The editor checks absolute PATH entries and versioned LLVM bin directories in
`/usr/lib`. Set overrides in the environment that starts the editor. Use a
trusted installation. For example, with LLVM 19 on Debian and a Rust toolchain
managed by rustup, run the following from the project root.

```bash
sudo apt-get install clangd-19 lldb-19
rustup component add rust-analyzer rust-src
export ALE_RUST_ANALYZER="$(rustup which rust-analyzer)"
export ALE_CLANGD=/usr/bin/clangd-19
export ALE_LLDB_DAP=/usr/bin/lldb-dap-19
cargo run --locked -p a-less-awful-editor -- --folder .
```

An installed rustup proxy alone does not establish that the server component
is available. Use the actual binary returned by `rustup which rust-analyzer`.
For C and C++, put a compilation database named `compile_commands.json` where
clangd can discover it, typically the project root. For example, a CMake
project can generate it with `-DCMAKE_EXPORT_COMPILE_COMMANDS=ON`. clangd
indexes the project in the background and may write an index cache.

Install the tools you plan to use. The following Linux x86-64 example uses
Node 24, npm, Go 1.25 and Python with venv. It keeps tool dependencies outside
the project. Use the debugpy adapter from the virtual environment containing
your Python project's dependencies to run that project.

```bash
tools="$HOME/.local/share/ale-tools"
mkdir -p "$tools"
npm install --prefix "$tools" --ignore-scripts pyright@1.1.414 typescript@5.9.3 \
  typescript-language-server@6.1.0 vscode-langservers-extracted@4.10.0 \
  @biomejs/cli-linux-x64@2.6.11
python3 -m venv "$tools/venv"
"$tools/venv/bin/python" -m pip install debugpy==1.8.22 ruff==0.17.7
GOBIN="$tools/bin" go install golang.org/x/tools/gopls@v0.20.0
export PATH="$tools/bin:$tools/node_modules/.bin:$PATH"
export ALE_DEBUGPY="$tools/venv/bin/debugpy-adapter"
export ALE_RUFF="$tools/venv/bin/ruff"
export ALE_BIOME="$tools/node_modules/@biomejs/cli-linux-x64/biome"
export ALE_GOFMT="$(command -v gofmt)"
```

The editor passes `--stdio` to the Python, web and JSON servers. Overrides
are absolute paths without arguments. Windows looks for native `.exe` tools.
For npm servers, point the override directly to the Node entry point, avoiding
`.cmd` or PowerShell wrappers. For example, after installing
`vscode-langservers-extracted` under `C:\tools`, use PowerShell to set

```powershell
$env:ALE_NODE = (Get-Command node.exe).Source
$env:ALE_JSON_SERVER = 'C:\tools\node_modules\vscode-langservers-extracted\bin\vscode-json-language-server'
```

The editor starts Node with the selected script. It supports `.js`, `.mjs`
and `.cjs` scripts and extensionless entry points on Windows or with an
explicit `ALE_NODE`. See the [formatter table](scratch-editor.md#format-document)
for platform settings. To add a custom language ID, filename suffix and server
arguments, use a [local extension](extensions.md).

## Completion, diagnostics and navigation

1. Open a source file in a trusted folder. Choose **Language → Start server**
   in the bottom panel or **Navigate → Start Language Server** in the menu.
   Check the program, arguments and workspace in the confirmation dialog.
   Servers may run project build scripts or macros. Opening a folder alone
   never starts a language server.
2. Type two identifier characters or a member access operator such as `.`,
   `->` or `::` and pause briefly. Ctrl+Space also requests suggestions.
   Use ↑/↓ and Tab or Enter to accept. Escape dismisses suggestions.
   When the server is unavailable, Ctrl+Space offers words in the active buffer.
3. Click a diagnostic to select the affected range. Red underlines mark reported
   ranges. Ctrl+Shift+H shows hover information. F12 requests definitions,
   Ctrl+F12 finds implementations, Shift+F12 requests references and Ctrl+Alt+O
   lists document symbols. Inside a call, press Ctrl+Shift+Space for the
   signature, active parameter and its documentation when available.
   Click a location to open it. The editor converts UTF-16 columns, including
   positions after emoji, to its own character offsets.
4. To use several languages together, switch to another source file and
   choose **Start server** again. The editor routes commands to the server
   for the current file. **Restart** replaces only that server. **Stop**
   disconnects one server. **Stop all** disconnects every server in the
   window. Switching workspace folders stops all servers and the debugger.

Up to eight approved servers can run in one window. JavaScript, JSX,
TypeScript and TSX share one TypeScript server. C and C++ share clangd.
Each server receives all matching open tabs under its approved workspace
root, including unsaved edits, up to 1 MiB per file. Outside the workspace
the editor uses the file's parent folder as a separate root. Opening a tab
alone never launches a new process. Closing a tab, changing its file type
or exceeding the size limit stops synchronization of that document.

Switching tabs preserves per-file diagnostics and unsaved changes on each
server. Only the current file can show completions and navigation results.
An inactive server that disconnects leaves the other servers running.
Extension servers require sandbox support and never fall back to a regular
host process. See [extension isolation](extensions.md) before granting access.

Source navigation uses the server's index, which can be incomplete while it
loads. The client displays up to 100 diagnostics, 80 suggestions, 150 locations
or 250 outline entries. It accepts plain-text completions at a single caret
and skips server snippets and items requiring additional edits such as imports.
[Extension snippets](extensions.md) run separately through the command palette
and can expand at multiple cursors.

## Rename a symbol across files

Save edits in all tabs. Put one caret on an identifier and press F2 or choose
**Navigate → Rename Symbol**. Type a new name and press Enter. Review the
files, line numbers and source excerpts before selecting **Apply rename**.
The editor opens the changes in unsaved tabs. **Undo all** reverses the
changes in tabs that have stayed open and unedited. Save each file when ready.

Rename depends on the language server's project index. Check that the preview
includes the expected references, especially during initial indexing. The
editor accepts only replacements of the exact identifier within the server's
root. It rejects file operations, unrelated edits and stale versions. If any
target changes between preview and Apply, the editor cancels the whole rename.
Limits are 128 bytes per name, 10,000 edits, 6 MiB of source and 32 open tabs
including the targets.

## Review Git changes

Open the repository root and choose **Git**. Pick a **Worktree** or **Staged**
row to review its diff. A path can appear in both groups. **Side by side**
aligns removed and added lines. **Unified** returns to a single column.
**Open** opens the working file.

Choose **History** to inspect the latest 100 first-parent commits on the
current branch. Pick a commit, then a file. Merge diffs use the first parent.
**Open working file** opens today's local copy. **Latest** reloads the log.
**Changes** returns to staging. History review is read-only.

- Save the text first if you want unsaved edits in the diff.
- Choose **Stage hunk** or **Unstage hunk** for a modified text file.
  Use the file button for additions, deletions, exact renames or mode changes.
- Staging updates the index immediately. Editor Undo only affects text.
  Unstage reverses the index change and leaves the working file alone.
- **Refresh** after an external command. The editor checks the reviewed patch
  again before applying it and refuses changes while the index has conflicts.

The panel reads up to 500 change rows and stops collecting patches at a 4 MiB
budget. Large files, binary data, symlinks and conflicts can appear without a
reviewable patch. Submodules are excluded. Use the terminal for commits, remote
operations and conflict resolution.

## Debug a local program

Save the source first. For native code, compile with debug information,
for example `cc -g -O0 main.c helper.c -o demo`. Choose the resulting binary
to launch LLDB. Choose a `.py` or `.pyw` script to launch debugpy with its
Python environment and **Just My Code** enabled. The editor sends source
breakpoints to the matching adapter. It does not compile or save on launch.

1. Put the caret on an executable line and press F9. The gutter shows a dot.
   The **Debug** panel shows the verified line or the adapter's explanation.
   Use F9 again or click × to remove the breakpoint.
2. Optionally choose **Debug → Edit Breakpoint Rule…** at the line, or
   **Edit rule…** in the panel. Press Enter to apply one rule. An empty input
   restores an ordinary breakpoint.

   | Rule | Effect |
   | --- | --- |
   | `if n > 0` | Stop when the adapter evaluates the condition as true. |
   | `hit 3` | Request a positive hit count. Exact counting semantics depend on the adapter. |
   | `log value {n}` | Log a message with an interpolated value and keep running. |

   The editor checks adapter support before launch. A rule can contain up
   to 512 bytes on one line. Conditions and log expressions can run code
   or change program state. Use trusted expressions.
3. Choose **Arguments…** to enter program arguments. Quote values with spaces,
   for example `--input "sample data.txt" --count 4`. Press Enter to accept or
   clear the field and press Enter to reset. **Stop on entry** may pause in
   the platform loader. F5 continues to a source breakpoint.
4. Press F5, choose the program and review the adapter path, program and
   arguments before launching. It runs with your permissions in the
   program's directory. Keep secrets out of command-line arguments.
5. When paused, select a thread and stack frame to see its source and
   locals. The gutter arrow marks the selected frame. Choose **▸** beside
   a local or watch to fetch nested values. Select a simple variable name
   in the editor and choose **Watch selection** to toggle a watch.
6. F6 steps over, F11 steps into, Shift+F11 steps out, F7 pauses and F5
   continues. Shift+F5 stops the session. F10 remains the menu shortcut.

The editor uses the Debug Adapter Protocol over stdio for one local program.
It retains up to 64 breakpoints and 12 watches per window, lists up to 100
threads plus the stopped thread and requests 50 frames per thread. Inspection
is limited to 100 children per request, 64 expanded references per frame,
six levels and 300 rows. Changing frames or resuming drops cached children
and ignores late inspection replies. Output retains the latest 16 KiB.

The editor passes up to 128 arguments from 4096 input bytes without shell
expansion. Launch options live until the workspace changes or the window
closes. Attaching to an existing process, interactive input and persistent
debug sessions are unsupported. Host restrictions on child debugging can
prevent launch.

## Verification

Run `bash scripts/check-editor.sh` for the workspace suite. Use
`bash scripts/check-ide.sh` on Linux with the tools above, Git, bubblewrap, Python 3, a C compiler
at `/usr/bin/cc` and permission to debug a child. Set
`ALE_REQUIRE_FORMATTERS=1` to require every formatter, as Linux CI does.

The tests use disposable projects. They check unsaved edits with each
language server, extension routing, completion, rename, Git staging, native
and Python breakpoints, stepping, watches, thread switching, nested values
and shutdown. The [performance guide](performance.md) covers the portable
platform checks and timing budgets.
