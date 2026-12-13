# Language tools, multiple cursors, Git and debugging

The bottom panel has **Language**, **Git** and **Debug** tabs. Ctrl+B shows or
hides it. Ctrl+Shift+P searches commands. Ctrl+Alt+E returns keyboard focus to
the editor. On macOS use Command for application shortcuts. The live tools
described here have been tested on Linux.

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
| Local debugging | `lldb-dap` | `ALE_LLDB_DAP` |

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

## Completion, diagnostics and navigation

1. Open a source file in a trusted folder. Choose **Language → Start server**
   in the bottom panel or **Navigate → Start Language Server** in the menu.
   Check the folder in the confirmation dialog. Servers may run project build
   scripts or macros. Opening a folder alone never starts a language server.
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
4. Use **Restart** to change server language or recover a failed connection.
   **Stop** disconnects the server. Switching workspace folders stops the
   language server and debugger and clears their temporary state.

One server runs per window. It synchronizes the active matching file up to
1 MiB under its root. Switching files closes the previous document on the
server. Save edits in other tabs before requesting cross-file results.
Source navigation uses the server's index, which can be incomplete while it
loads. The client displays up to 100 diagnostics, 80 suggestions, 150 locations
or 250 outline entries. It accepts plain-text completions at a single caret
and skips snippets and items requiring additional edits such as imports.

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

Build a trusted program with debug information first. For C, a typical command
is `cc -g -O0 main.c helper.c -o demo`. The debugger runs the binary you choose.
Unsaved source or a stale build can make line numbers misleading.

1. Put the caret on an executable source line and press F9. A dot marks the
   requested breakpoint. The **Debug** panel shows verification and the actual
   line returned by the adapter. Click × to remove a breakpoint.
2. In **Debug**, choose **Arguments…** to enter program arguments. Quote
   values with spaces, for example `--input "sample data.txt" --count 4`.
   Press Enter to keep them or clear the field and press Enter to reset.
   **Stop on entry** pauses at the first instruction, which can be in the
   platform loader. Press F5 to continue to your source breakpoint.
3. Press F5, choose the executable and confirm the launch. It runs with your
   permissions in the executable's directory. No build step runs automatically.
4. At a stop, select a frame to open its source and inspect locals. The
   gutter arrow marks the selected frame when its source is open. Select a
   simple variable name in the editor and choose **Watch selection** to add or
   remove a watch. Click × to remove a watch. Up to 12 names are retained.
5. F6 steps over, F11 steps into, Shift+F11 steps out, F7 pauses and F5
   continues. Shift+F5 stops the session. F10 remains the menu shortcut.

This launch workflow uses LLDB's Debug Adapter Protocol over stdio. It supports
a single local program, up to 64 source breakpoints, 50 frames and a bounded
output log. Arguments use shell-style quoting and pass directly to LLDB with
shell expansion disabled. The limit is 128 arguments and 4096 input bytes.
Launch options stay in memory until the workspace changes or the window
closes. Arguments appear in the launch prompt and may be visible to other
processes. Keep secrets out of them. It does not attach to existing processes,
provide interactive program input or persist debug sessions. A host policy
that forbids debugging a child process can prevent launch.

## Verification

Run `bash scripts/check-editor.sh` for the ordinary workspace suite. Use
`bash scripts/check-ide.sh` to include the live integration tests with the
tools above, Git, a C compiler at `/usr/bin/cc` and permission to debug a
child process. The tests use disposable repositories and source fixtures.
They exercise completion and rename, stage and unstage changes, stop in a second C
source file, inspect the caller and a watched argument, step, pause and exit.
A separate fixture checks stop on entry and literal argument passing.
