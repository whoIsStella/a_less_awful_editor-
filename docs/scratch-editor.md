# Text editor

The editor starts with an empty **Untitled** buffer and retains up to 32 text
buffers in tabs. Each keeps its own edits, selection and undo history. A dot in
the tab and a `*` in the native title mark unsaved changes. Save or Save As
writes the source file. Reopening an open path selects its existing buffer. Open the same workspace folder to recover its text tabs and drafts.

Use Open to choose a file. The Output panel displays recoverable file errors.
Use **Open Folder** to select a root and **Files** to show or hide its tree.
Click a folder's row or disclosure arrow to expand or collapse its children.
Parent folders and siblings remain visible. Open a text file by selecting its
row; the current file is highlighted. Opening another file retains your unsaved text in its tab.
**Refresh** reloads open branches without collapsing them. Expansion is retained
while browsing in this session, but is not saved across restarts.

The tree reads directories in the background as you expand them. Loading,
empty-folder and read-error messages appear below the affected folder.
Symbolic links are skipped. Limits are 500 entries per directory, 128 cached
folders, 32 levels of nesting and 2,500 visible rows. Collapse folders and refresh
to free the folder cache when its limit is reached.

## Recover workspace drafts

On Linux, open a folder to enable session recovery. The editor checkpoints its
text tabs in the background. After a crash, open the same folder in a fresh
editor window. The last completed checkpoint restores the tab order, active
text tab, selections and panel visibility. Edits made after that checkpoint
can be lost. The terminal panel can regain focus without starting a shell.
Terminal processes, binary patches, and undo history are outside the text checkpoint.
When you browse a different folder with tabs open, this window keeps saving
drafts to the original session. Reopen the original folder to recover them.
Use a fresh window to start an independent session for another folder.

Clean files keep one fallback copy in case they disappear. Dirty files also
keep the version they were edited against. The editor compresses large sessions
in the background. Older versions cannot read compressed sessions. Checkpoints
have a 1 GiB disk limit. A failed write before replacement leaves the previous
checkpoint in place. If you cancel a quit after a write error, the editor
checkpoints the retained drafts again and asks for fresh discard decisions.

When a draft and its file have both changed, select **Review** beside the
filename. Compare **Original** (the file before editing), **Disk** (the file
now), and **Recovered** (the draft). Close the review to edit the draft.
Use **Save As** to keep both versions. Restoring a session never writes to the
source files.

Recovery files contain source text. They are stored under
`$XDG_STATE_HOME/a-less-awful-editor/sessions`, or under
`~/.local/state/a-less-awful-editor/sessions` when the state directory is
unset. One editor window at a time can checkpoint a given folder.
If another window holds the session lock, use that window to recover the drafts.

The Terminal panel provides a Linux PTY shell with interrupt, paste, resize,
stop and restart. Open Folder only browses files: run your build command
explicitly in the terminal. See the [IDE guide](ide.md) for multiple cursors,
completion, diagnostics, Git staging and local debugging.
Selecting a different folder leaves the current shell in its existing working
directory. Restart shell starts a new shell in the selected folder.
While the terminal has focus, control keys go to the terminal. Use Ctrl+Alt+E to focus the editor before using Ctrl+S or Ctrl+Q for the document.
Ctrl+Alt+T focuses the terminal.

## Controls

- Ctrl+Shift+P or F1 opens the command palette. Type a name, an abbreviation
  like `dplblw`, or words like `code below`. Use the arrow keys or Page Up and
  Page Down to choose a result. Enter runs it. Escape restores the original focus.
- F10 opens the menu bar. Arrow keys navigate; Enter activates; Escape returns focus.
- Ctrl+N creates a text buffer; Ctrl+O opens a file; Ctrl+Tab cycles text tabs.
- Ctrl+F opens literal, case-sensitive Find in the active buffer. Enter/F3 finds the next
  match; Shift+F3 finds the previous one. Escape closes the input; F3 retains the query.
  Searches use a background snapshot; stale results cannot select another document.
  Both directions wrap through every match, including matches beyond 10,000.
- Ctrl+G accepts a line number or `line:column`, for example `42:7`. Both
  start at one. Columns count Unicode scalar values and clamp at the line end.
  Enter jumps and Escape cancels.
- Ctrl+S saves; an untitled document asks for a destination.
- Ctrl+Shift+S saves under another path. Existing destinations require explicit
  confirmation, even if the platform picker already asked.
- Ctrl+W closes the current text or binary document. Ctrl+Q, File → Quit and the
  native close button check every unsaved text buffer and pending binary patches.
  Saving rechecks edits that arrived during the save. Cancelling a quit retains
  every open buffer, including ones already approved for discard.
- On macOS the application shortcuts use Command.

Click to position the caret, drag or Shift-click to select. Arrows,
Shift+arrows, Ctrl+Left/Right (word movement), Ctrl+Shift+Left/Right (word selection), Home/End, Ctrl+Home/End, Enter, Tab, Backspace/Delete, and
Ctrl+A/C/X/V work in the editor. Ctrl+Z undoes; Ctrl+Shift+Z or Ctrl+Y redoes.
The caret is steady. Wheel scrolling and caret reveal have no 200-line cutoff.

Linux confirmations use a small GPUI dialog with wrapping, scrollable detail,
and keyboard support. Escape cancels. Tab/Shift+Tab or Up/Down choose a button;
Enter activates it. Cancel is selected initially. Native file pickers require
a functioning desktop portal (see [Linux setup](../README.md#linux-setup)).

## Code editing

Focus the text editor to use the **Code** menu or search for these commands.
Line commands act on the caret line or every selected line. A selection ending
at the start of a line excludes that line. Each change takes one Undo.

- Ctrl+L selects the line. Ctrl+Shift+K deletes the selected lines.
- Alt+↑/↓ moves lines. Alt+Shift+↑/↓ duplicates them above or below.
- Enter carries forward leading spaces and tabs up to the insertion point.
  Tab inserts a tab at the caret or indents selected lines. Ctrl+] indents
  by one tab. Shift+Tab or Ctrl+[ removes one leading tab or up to four spaces.
- Ctrl+/ toggles line comments after indentation on nonblank lines. Python
  uses `#`, JSON leaves the text unchanged and other built-in languages
  use `//`. The command handles multiple cursors on the same line once.
- **Surround** commands wrap the selection in parentheses, brackets or braces.
  With an empty selection the caret lands inside the pair.

Tree-sitter uses file extensions for C, C++, Rust, Python, Go, JavaScript,
JSX, TypeScript, TSX and JSON. [Extensions](extensions.md) can associate
additional suffixes with a built-in grammar. Headers ending
in `.h` use C. Recovered C also uses the C grammar. Highlighting runs in the
background and falls back to plain text above 512 KiB, on a parse timeout or
when the highlight budget of 50,000 spans is exhausted.

### Format Document

Alt+Shift+F runs a trusted native formatter on the current buffer on Linux,
macOS and Windows. This includes unsaved edits. The formatter receives the
text through standard input. It runs in a temporary directory with a minimal
environment and a ten-second timeout. It receives no project or document
path. Use trusted binaries because they run with your permissions.

| Source | Executable | Override |
| --- | --- | --- |
| C and C++ (LLVM style) | `clang-format` | `ALE_CLANG_FORMAT` |
| Rust (2024 edition) | `rustfmt` | `ALE_RUSTFMT` |
| Python | `ruff` | `ALE_RUFF` |
| Go | `gofmt` | `ALE_GOFMT` |
| JavaScript, JSX, TypeScript, TSX and JSON | `biome` | `ALE_BIOME` |

Set an override in the environment that launches the editor. Use an absolute
path to the binary, with no arguments. Choose the native Biome binary because
its npm launcher may require Node outside the formatter's environment.
The editor looks in standard installation directories when no override is set.

- Linux uses `/usr/bin`.
- macOS checks `/opt/homebrew/bin`, `/usr/local/bin`, `/usr/local/go/bin`
  and `/usr/bin` in order.
- Windows looks under `%ProgramFiles%` in the `bin` directory of `LLVM`,
  `Rust`, `Ruff`, `Go` or `Biome`. Windows requires a native `.exe` file.

For rustup, first run `rustup component add rustfmt`. In Bash or Zsh run
`export ALE_RUSTFMT="$(rustup which rustfmt)"`. In PowerShell run
`$env:ALE_RUSTFMT = (rustup which rustfmt)`. Launch the editor from that
shell. See the [IDE guide](ide.md#install-local-tools) for other tools.

The input limit is 512 KiB. The editor rejects output at or above 2 MiB.
It preserves UTF-8 BOMs, LF or CRLF style and the presence of a final newline.
Mixed endings and CR-only documents are skipped. A failed tool, timeout,
language change or stale result leaves the buffer alone. Successful changes
stay in memory until Save and can be undone with one command.

## Saving while editing

You can continue editing during a save. Edits made after saving begins remain
unsaved and keep the dirty indicator. Tab switching is blocked until the file operation finishes. Undoing back to the saved version clears it.
Retyping the same content can still leave the document marked as changed.

## File safety and limits

Only regular strict UTF-8 text up to **16 MiB** is supported. Invalid UTF-8,
NUL and control characters other than Tab/CR/LF are rejected with an error.
UTF-8 BOMs, Unicode, existing LF/CRLF/CR, and mixed endings round-trip unchanged.
Enter uses the first existing line-ending style (LF for a new buffer); pasted
text keeps its supplied endings. Encoding conversion is not implemented.

A failed or cancelled Open leaves the existing document intact. A failed or
cancelled Save leaves its buffer, path, and saved revision intact. Errors are
shown in the status bar and the scrollable Output panel.

Saving writes a uniquely named temporary file in the destination directory.
The editor flushes and syncs it, checks the staged bytes and file identity,
then checks the destination again. New files use create-only persistence.
On Unix, the editor syncs the directory after installation. If that fails,
the status message warns that the file changed and power-loss durability is
uncertain. The buffer stays dirty.

Conflict detection compares bytes, modification time, file identity and
permission metadata with the version read or last saved. External changes,
replacement, deletion or a Save As collision require an explicit Overwrite
choice. The choice applies only to the observed version. Cancel leaves the
external file untouched.

### Existing files

Use Save As to a new file if the editor cannot preserve metadata. The editor
refuses symbolic links, including parent directories, and refuses to replace
read-only or multiply linked files.

- On Linux and macOS, replacement retains ordinary Unix permissions and
  requires matching ownership and group. Special mode bits, extended
  attributes, ACLs and unreadable metadata prevent replacement. macOS also
  rejects BSD flags. New files use restrictive permissions.
- On Windows, choose a fixed local drive. The editor rejects device paths,
  network shares, reparse points and alternate stream paths. Replacement
  requires NTFS, ordinary attributes, no extra streams or extended attributes,
  and matching owner, group, access permissions and integrity label. The
  editor retains a temporary hard link to the original in a sibling
  `.ale-recovery-*` folder. It installs the new file with a same-volume
  rename and checks the contents, identity and access rules. If the editor
  reports a retained copy, keep it until you have checked both versions.
- On other platforms, choose a new destination.

### Concurrency and durability

For an existing Linux or macOS file, the editor exchanges the saved copy and
the destination in one filesystem operation. It checks the displaced file
against the version you approved before removing it. If another writer won
that race, check the recovery path in the error message. The new content
may already be at the destination. Keep both copies until you review them.
Use **Save As** to a new file on filesystems without atomic exchange.

The editor checks the installed bytes after directory sync before reporting
success. It assumes a trusted directory. Files can still change after a check,
and writers with an open handle can keep writing to a displaced file. A reader may see a mixture
of writes if another process changes the file in place and restores its
metadata. Atomicity and power-loss recovery depend on the filesystem and
storage device.

The editor checks for unsaved work on Quit and window close. Forced process
termination and desktop session shutdown can bypass those prompts. On Linux,
[workspace recovery](#recover-workspace-drafts) can restore the most recent
completed checkpoint.

## Editing limits

No soft wrapping, selection
autoscroll outside the pane, or accessibility adapter. Tab stops count scalars,
not full Unicode display-cell widths. Selection in mixed right-to-left and left-to-right text may be inaccurate. Very long lines are shaped/scanned in full; very long lines can slow down editing. The history limit bounds entries, not retained bytes.
