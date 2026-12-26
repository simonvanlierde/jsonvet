# jsonvet for VS Code

Shows jsonvet's problems in JSON, JSONC, JWCC, JSON5 and JSON Lines files as you type, offers the
safe fixes as quick fixes, and formats a file or a selection as `jsonvet fmt` does. It is a thin
client for `jsonvet lsp`, the language server in the jsonvet command. The extension comes with
the jsonvet of its own release for Windows, macOS and Linux (x64 and arm64, Alpine included), so
there is nothing else to install. On other platforms, such as linux-armhf, install it from Open
VSX or the `.vsix` on the GitHub release; the VS Code Marketplace has no package for them. That
package runs `jsonvet` from your `PATH`, which needs jsonvet 3.4 or later, and 4.2 or later for
schema completion and hover:

```bash
uv tool install jsonvet     # or: pipx install jsonvet, cargo binstall jsonvet-cli
```

The `jsonvet.path` setting names another program to run instead. The extension checks each file with the dialect, rules and schema a `jsonvet` run would use for that path, from
the nearest `jsonvet.toml` ([configuration](https://github.com/simonvanlierde/jsonvet#configuration)).
The extension checks documents with a file path, including unsaved edits. An untitled buffer
needs a path before jsonvet can check it. VS Code knows no JSON5 or JWCC language, so the extension
adds them for `.json5`, `.jwcc` and `.hujson` files, without syntax highlighting.

Complete property names and enum values, or hover over a property name for its title and
description, in JSON, JSONC, JWCC and JSON5. These features use the same schemas as jsonvet's
diagnostics, and work offline unless your own config file lists
[`remote-schemas`](https://github.com/simonvanlierde/jsonvet/blob/main/docs/usage.md#remote-schemas).

A change to a `jsonvet.toml` or `pyproject.toml` checks every open file again.

## VS Code's own JSON validation

VS Code's own JSON validation also reports syntax errors and duplicate keys in JSON and JSONC
files. While it is on (`json.validate.enable`, on by default), the extension leaves those two to
it and shows jsonvet's other problems beside it, so none shows twice. VS Code also checks the JSON
Schemas it knows, such as those it downloads from SchemaStore for `package.json` and
`tsconfig.json`; jsonvet checks the local schemas a file's `$schema` or `jsonvet.toml` names, and
downloads a `$schema` URL only when your own config file lists it under
[`remote-schemas`](https://github.com/simonvanlierde/jsonvet/blob/main/docs/usage.md#remote-schemas). JSON5 and JSON Lines files get all of jsonvet's problems.

Completion and hover are not split this way. In a JSON or JSONC file whose `$schema` names a local
schema, VS Code completes and hovers from it too, so a suggestion or a description can show twice.
`json.validate.enable` does not turn those off. To keep only jsonvet's, disable the built-in
JSON Language Features extension (search `@builtin json` in the Extensions view). That also turns
off VS Code's JSON validation, schema checks and formatter, and jsonvet then shows its own syntax
errors and duplicate keys, whatever `json.validate.enable` says.

The two do not agree on trailing commas in JSONC. jsonvet's `jsonc` rejects them, VS Code only
warns, and it allows them without a warning in files whose schema permits them, such as
`*.code-workspace`. There, `jsonvet` on the command line fails where the editor shows nothing.
Check such files as `jwcc` (a `[[dialects]]` entry in `jsonvet.toml`), or turn VS Code's
validation off.

To see jsonvet's syntax errors and duplicate keys instead, turn VS Code's validation off, which
also turns off its schema checks:

```json
{ "json.validate.enable": false }
```

The first time the extension starts in a workspace folder, it offers to set that in
`.vscode/settings.json`, and asks again next time if you close the message without a choice. The
change restarts the server to refresh diagnostics.

## Formatting

VS Code also has a JSON formatter. To format with jsonvet, pick it as the default:

```json
{
  "[json]": { "editor.defaultFormatter": "simonvanlierde.jsonvet" },
  "[jsonc]": { "editor.defaultFormatter": "simonvanlierde.jsonvet" }
}
```

Format Document formats the whole file and Format Selection changes only the text you selected:
the rest of the file stays byte for byte as it was. The layout comes from `jsonvet.toml` and
`.editorconfig`, as for `jsonvet fmt`, not from the editor's tab size, so `jsonvet fmt --check`
agrees with the editor.

Auto Fix (`Shift+Alt+.`) applies the quick fix at the cursor. To apply every safe fix when you
save:

```json
{ "editor.codeActionsOnSave": { "source.fixAll.jsonvet": "explicit" } }
```

## Settings

- `jsonvet.path`: the `jsonvet` program to run. Empty runs the jsonvet that comes with the
  extension, or `jsonvet` from `PATH` on a platform without one. A user setting
  only, so a folder you open cannot point it at a program of its own. Reload the window after you
  change it.
- `jsonvet.maxProblems`: the most diagnostics jsonvet sends per file, before the extension filters
  them. Use a positive whole number, such as `1000`, if a file with many findings slows the
  editor. The default `0` sends all diagnostics. Changing this setting restarts the server.
  This setting requires a server with diagnostic-limit support, which the jsonvet that comes with
  the extension has. With `jsonvet.path` set, use a `jsonvet` from the same release.

The extension does not run in Restricted Mode: where it runs `jsonvet` from `PATH`, that could be
one that the folder you opened holds.

## Installing

Install it from the VS Code Marketplace, or from Open VSX in editors that use it:

```bash
code --install-extension simonvanlierde.jsonvet
```

In VSCodium and other editors that use Open VSX:

```bash
codium --install-extension simonvanlierde.jsonvet
```

To build it from the repository root instead:

```bash
just vsix    # writes editors/vscode/jsonvet-<version>.vsix, which runs jsonvet from PATH
code --install-extension editors/vscode/jsonvet-<version>.vsix
```
