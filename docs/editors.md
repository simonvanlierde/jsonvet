# Editors

Set up jsonvet in VS Code, Neovim, Helix, Zed or another editor to see problems as you type and
apply fixes. The language server (`jsonvet lsp`) speaks the Language Server Protocol on standard
input and output.

- **Problems** in each open file, checked as `jsonvet FILE` would check it. The dialect, rules and
  schema come from the nearest `jsonvet.toml` and the file's own `$schema`
  ([configuration](usage.md#configuration-file)), but the config search stops at the workspace
  folder (below). A config file or schema that cannot be used is one error at the start of the
  file.
- **Schema completion and hover** in JSON, JSONC, JWCC and JSON5. Completion suggests property
  names and enum values as you type. Hover over a property name to see its schema's title and
  description. Both use the same schema as diagnostics, with `jsonvet.toml` taking
  precedence over the file's `$schema`. They work offline and do not fetch schemas or references,
  unless your own config file lists [`remote-schemas`](schemas.md#remote-schemas) prefixes. Then
  the server downloads a `$schema` URL under them in the background and checks the open files
  again when the download ends.
- **Quick fixes** for the problems that have a safe fix, as `--fix` makes it
  ([fixing](usage.md#fixing)), and one action that applies them all, of the kind
  `source.fixAll.jsonvet`. Duplicate keys get no fix: dropping one changes what the file means.
  Clients that support code-action resolution receive edits when they request an action.
  Other clients receive the edits with the full action list.
- **Formatting** of the whole file, as `jsonvet fmt` does, with the same settings
  ([formatting](format.md#settings)), [`sort-keys`](format.md#sort-keys) included. The editor's
  own tab size is not used, so `jsonvet fmt --check` agrees with the editor.
- **Range formatting**: only the edits inside the selection, so the rest of the file stays byte
  for byte as it was. An edit that would break the file without one outside the selection, such as
  a comma the formatter moves to the other side of a comment, is left out. Range formatting never
  sorts keys.

Suggestions follow named properties, array items, local `$ref`s, and `allOf`, `anyOf` and
`oneOf` branches. They also follow `additionalProperties` in maps without `patternProperties`.
Enum suggestions combine explicit enum constraints on the value being edited and on its
containing object. If some but not all values fit the complete scalar members near the edit,
those values come first and the server marks the first match as preferred. The other values
stay in the list, marked "Doesn't match the other members". The server pools candidates across
alternatives and does not validate the whole document for each suggestion.

The server checks documents with a `file:` URI so it can pick settings by path. This includes a
new file that has a path before its first save. A file with a syntax error is not formatted.
Positions count UTF-16 code units by default or bytes when the editor offers UTF-8. `jsonvet lsp`
accepts `--help`, `--version` and `--stdio`. A file named `lsp` needs `./lsp`, as `fmt` does.

The search for `jsonvet.toml` stops at the workspace folder that holds the file, unless a nearer
`.git` entry stops it first. The server takes the folders from the editor's `initialize` request
(`workspaceFolders`, else `rootUri`) and follows the folders the editor adds and removes later.
For a file outside those folders, including when no folder is open, the search stops at the
file's own folder.

When the editor can watch files for the server, the server asks it to watch `jsonvet.toml`,
`pyproject.toml`, the user's own config file and the local schemas used by open files. It
checks every open file again when one changes. Schema watches follow the files as they open,
change schemas and close. Other clients can send `workspace/didChangeWatchedFiles` for those
files themselves. Between edits the server keeps the compiled local schemas of open files, and
reads one again once the schema file or the config file that applies to it changes, watched or
not.

The server checks the whole file on each change without waiting for typing to stop. Changes that
arrive while a check runs are checked once, at the latest text.

To limit how many diagnostics arrive per file, send a positive integer `maxProblems` in the
`initialize` request's `initializationOptions`. The server sends syntax and rule findings first,
then schema findings, stopping at the limit. A missing or invalid value, or `0`, sends all
diagnostics. Checking and quick fixes still use the whole file.

## VS Code

The extension in [editors/vscode](../editors/vscode/README.md) is a thin client for `jsonvet lsp`,
and comes with its own jsonvet on Windows, macOS and Linux. Its README says how it shares JSON and
JSONC files with VS Code's own JSON validation.

Install it from the VS Code Marketplace or Open VSX:

```bash
code --install-extension simonvanlierde.jsonvet
```

In VSCodium and other editors that use Open VSX:

```bash
codium --install-extension simonvanlierde.jsonvet
```

To build it yourself, run `just vsix` from the repository root, then install the file. That
package runs `jsonvet` from your `PATH`, which needs to be 3.4.0 or later, and 4.2.0 or later for
schema completion and hover:

```bash
code --install-extension editors/vscode/jsonvet-<version>.vsix
```

## Neovim

With Neovim 0.11 or later, in `init.lua`:

```lua
vim.lsp.config("jsonvet", {
  cmd = { "jsonvet", "lsp" },
  filetypes = { "json", "jsonc", "json5", "jsonl" },
  root_markers = { "jsonvet.toml", ".git" },
})
vim.lsp.enable("jsonvet")
```

`vim.lsp.buf.format()` formats the file, or the selection in visual mode.

## Helix

In `languages.toml`:

```toml
[language-server.jsonvet]
command = "jsonvet"
args = ["lsp"]

[[language]]
name = "json"
language-servers = ["jsonvet"]

[[language]]
name = "jsonc"
language-servers = ["jsonvet"]

[[language]]
name = "json5"
language-servers = ["jsonvet"]
```

Listing jsonvet alone replaces Helix's default JSON server, so problems do not show twice. Helix
treats `.jsonl` files as `json`, so they are covered. It has no JWCC language.

## Zed

Zed starts only the language servers that it or an extension registers, so keep the name
`json-language-server`, its built-in server for JSON and JSONC, and point it at jsonvet in
`settings.json`:

```json
{
  "lsp": {
    "json-language-server": {
      "binary": { "path": "jsonvet", "arguments": ["lsp"] }
    }
  },
  "languages": {
    "JSON": { "formatter": "language_server" },
    "JSONC": { "formatter": "language_server" }
  }
}
```

This replaces Zed's JSON server, so problems do not show twice. Schema completion and hover
come from jsonvet's local schemas. The `formatter` lines make Format Document use `jsonvet fmt`
instead of Prettier. If Zed cannot find `jsonvet`, give the full path. JSON5 and JSON Lines files are not
covered, as only the JSON and JSONC languages use that server.

## Other editors

Run `jsonvet lsp` as the server command for JSON, JSONC, JSON5 and JSON Lines files, over
standard input and output.
