# Local extensions

Choose **View → Manage Extensions** and **Choose folder…**. Try the repository's
[examples/extensions](../examples/extensions) folder. The panel lists the
contributions and any invalid files. Choose **Enable** beside Python teaching
tools, open a file ending in `.lesson`, then open the command palette and
run **Define a lesson**. The caret lands inside the new function declaration.
Undo removes the entire snippet. Select text in a Python file to try **Print
selected value**.

Only the folder you select is read. Each window starts with no extensions.
**Reload** reads the selected folder again and disables its packages. Choose
**Disable** to turn off an individual package. Changing extension settings
disconnects custom language servers and invalidates running transforms. Opening
a project does not load its manifests or start its tools.

## Manifest version 1

Each top-level JSON file defines one package. The [example](../examples/extensions/teaching.json)
is a working manifest. Use a unique lowercase `id`, a display `name` and
`"schema": 1`. Include at least one contribution list.

- A `languages` entry maps a new language `id` and list of filename
  `extensions` without dots to an existing `grammar`. Supported grammar IDs
  are `c`, `cpp`, `rust`, `python`, `javascript`, `javascriptreact`,
  `typescript`, `typescriptreact`, `go` and `json`. The grammar supplies
  syntax highlighting, line comments and the default formatting behavior.
  Built-in suffixes and IDs are reserved.
- A `snippets` entry needs a `title`, a `scope` and a `body`. Use a
  built-in language ID, a language ID declared by this package, or `*` for
  all text buffers. Each body may use `${selection}` and `$0` once each.
  These insert selected text and place the final caret. Use `\n` for a
  newline. The host preserves the document's line ending and adds up to
  128 leading spaces or tabs from each insertion line. A snippet expands
  independently at every selection. Undo restores all original selections
  together. Input documents are limited to 1 MiB and the combined expansion
  to 16 MiB. Prefix a palette search with `snippet` to narrow the results.
- A `transforms` entry needs a unique `title`, a `scope` as for snippets and
  a `module` filename. Use a regular `.wasm` file in the same folder as
  the manifest. Use lowercase ASCII letters, digits, hyphens, underscores
  and single dots. The loader rejects leading dots, paths and symlinks.
  The editor keeps the module bytes it read until you explicitly reload.

The loader accepts up to 64 regular JSON files of up to 64 KiB each in sorted
order. It skips invalid packages and displays the reason. The first valid
package claiming a suffix or ID reserves it. A package can provide up to
16 languages with 16 suffixes each, 64 snippets of at most 8192 bytes each
and 16 transforms. The registry holds up to 256 snippets and transforms
combined. Unknown fields, relative executables and duplicate identities
are rejected.

## WebAssembly text transforms

Choose [examples/wasm](../examples/wasm), enable **Text tools**, select
`Hello 🦀` in an editor and run **Transform Uppercase ASCII** from the command
palette. The result is `HELLO 🦀`. Undo restores the previous selection and text.
See the [manifest](../examples/wasm/transform.json) and
[WebAssembly source](../examples/wasm/uppercase.wat). A test verifies that
the checked-in binary matches the source.

A transform receives one nonempty selection. Export linear memory named
`memory` with at least one page and a function `transform(i32) -> i32`.
The editor writes UTF-8 to address zero and calls the function with the byte
count. Return the number of bytes to read from address zero. An empty result
deletes the selection. The module, input and output are each limited to
64 KiB. Output must be UTF-8 and may contain tabs, CR and LF but no other
control characters.

Each invocation uses a fresh Wasmi instance on a background thread. Imports,
WASI, start functions, access to files, network and clocks are unavailable.
The limits are 2,000,000 fuel units, 1 MiB of linear memory, a 64 KiB stack,
64 call levels and one table of up to 1024 elements. One transform can run
per window at a time. Traps and invalid results leave the document unchanged.
The editor also discards stale output after a reload, edit, selection change
or package change.

## Custom language servers

To connect a custom stdio language server, replace `"server": null` on
a language with a server object using a trusted local executable and arguments.

```json
{"executable": "/opt/tools/lesson-lsp", "args": ["--stdio"]}
```

Choose **Language → Start server**. Review the executable, arguments and
workspace before approving. The server receives the language ID, text and
unsaved edits of every matching open file in that workspace. It can read
other files inside the approved directory, including ignored files. Choose
a narrow project directory that excludes unrelated private data.

- Linux requires `/usr/bin/bwrap` from bubblewrap, with user namespaces
  available. The project, system runtime and selected executable are mounted
  read-only. The child has a private temporary directory and network namespace.
- macOS requires `/usr/bin/sandbox-exec`. The profile restricts access to the
  project, executable and system resources and denies networking.
- Windows and systems without the required isolation refuse to launch custom
  native servers. File types, snippets and WebAssembly transforms remain
  available.

The editor clears the inherited environment. Tools that depend on a writable
cache, home directory or adjacent runtime files may fail. There is no fallback
to an unrestricted launch. Use a trusted server even with isolation. The
editor processes its replies, and the server can inspect project contents.
[Built-in language servers and debug adapters](ide.md) and
[formatters](scratch-editor.md#format-document) use separate trusted host
processes outside this extension sandbox.
