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
disconnects the custom language server. Opening a project does not load its
manifests or start its tools.

## Manifest version 1

Each top-level JSON file defines one package. The [example](../examples/extensions/teaching.json)
is a working manifest. Use a unique lowercase `id`, a display `name` and
`"schema": 1`. Include one or both contribution lists.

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
- To connect a custom stdio language server, replace `"server": null` on
  the language with a server object such as the following, using a trusted
  local executable and arguments suited to that tool.

```json
{"executable": "/opt/tools/lesson-lsp", "args": ["--stdio"]}
```

Choose **Language → Start server** to review the executable, arguments and
folder before starting it. The server receives the custom language ID, file
contents and unsaved changes. It runs with your permissions and may execute
project code. An extension cannot register arbitrary editor scripts or shell
commands. There is no sandbox around a server you approve.

The loader reads at most 64 regular JSON files of up to 64 KiB each in sorted
order. An invalid package is skipped with an error. The first valid package
claiming a suffix or ID reserves it. A package can provide up to 16 languages
with 16 suffixes each and 64 snippets of at most 8192 bytes. The registry
holds up to 256 snippets. Unknown fields, relative executables and duplicate
identities are rejected.
