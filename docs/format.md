# Formatting

Use `jsonvet fmt` to format files in all six dialects and keep their comments. Use
`jsonvet fmt --check` in CI to list files that would change. See [design.md](design.md) for why it
works this way.

```bash
jsonvet fmt config/ package.json   # rewrite the files in place
jsonvet fmt --check .              # list the files that would change; exit 1 if any
jsonvet fmt --diff .               # show the changes as a unified diff; exit 1 if any
jsonvet fmt - < in.json            # standard input to standard output
```

A file literally named `fmt` needs `./fmt`, because `fmt` as the first argument is the
subcommand. Plain `jsonvet FILE...` still checks.

The pre-commit hook is `jsonvet-format`. In an existing config, add it to the repository's
`hooks` list, or add the repository entry to `repos`.

```yaml
repos:
  - repo: https://github.com/simonvanlierde/jsonvet
    rev: v4.1.1
    hooks:
      - id: jsonvet-format
```

## What it does

- A container goes on one line if it fits in the line width. If not, each member gets its own
  line. An empty container is `{}` or `[]`. A one-line object has a space inside its braces,
  `{ "a": [1, 2] }`, and a one-line array has none. The spaces count toward the width. With
  [`fill-numbers`](#fill-numbers) on, an array of numbers fills its lines instead.
- An object stays expanded if you put a line break between its `{` and its first key, even when
  it would fit on one line, and so do the containers around it. Arrays follow the width only.
  JSON Lines records are always one line.
- A comment inside a container puts that container, and the ones around it, on separate lines.
- A line comment stays at the end of its line. A block comment stays where it was next to its
  tokens. A comment on its own line stays on its own line.
- Blank lines between members stay, but at most one. Blank lines at the start and end of a
  container go.
- A block comment over several lines moves its later lines by as many columns as the comment
  itself moved. A line follows only if it has no indent or its indent starts with the formatter's
  indent character (a space, or a tab with `indent = "tab"`), and the move is a whole number of them.
  A line that cannot follow, a blank line, and a move that is not a whole number of tabs leave the
  lines as written. Line comments and one-line block comments are not touched.
- Strings and numbers keep their spelling, apart from line endings. No escape is added or removed.
- The file ends with exactly one newline. Line endings follow the first line ending in the file:
  `\r\n`, `\n` or a lone `\r`, as the [mixed-line-endings](usage.md#mixed-line-endings) rule sees
  it. JWCC uses `\n` in place of a lone `\r`, because a JWCC line comment ends only at `\n`.
  Line endings inside block comments and JSON5 line continuations follow the same one. A byte
  order mark stays.
- A second run changes nothing.

By dialect:

- JSON and I-JSON: the layout above, and no trailing commas.
- JSONC and JWCC: comments stay. jsonvet adds no trailing comma. In JWCC, a trailing comma stays
  where the container has several lines, and goes where it fits on one.
- JSON5: written as it was (quotes, unquoted keys, hex, `+1`, `.5`, `Infinity`, `NaN`), unless
  `normalize-json5` is on. A trailing comma stays where the container has several lines, and goes
  where it fits on one.
- JSON Lines: each record on one line as `{"a": 1, "b": [1, 2]}`, with no space inside the
  braces. The width does not apply.

A comment between a key and its colon stays there if it is a block comment. A line comment
there moves to after the colon.

A file with a syntax error is left as it is. jsonvet prints only the first syntax error, even with
`--check`, and exits 1.

Formatting also leaves a file unchanged and exits 1 if reflowing it would change which problems an
[inline suppression](usage.md#unused-suppression) hides. This keeps formatting from hiding or
exposing lint problems. A suppression that hides nothing can end up on another line.

## Settings

The defaults are 2 spaces, 80 columns and spaces inside braces. Each setting comes from the first
of these that sets it:

1. The project's `jsonvet.toml` (or `[tool.jsonvet]` in `pyproject.toml`), or the file `--config`
   names: `[format]` first, then each matching `per-file-format` entry in order.
2. `.editorconfig`.
3. Your own `jsonvet/jsonvet.toml`, with the same tables, which jsonvet reads only when the
   search finds no project config file.
4. The default.

Commit a `jsonvet.toml` or `[tool.jsonvet]` configuration for the files you check in CI so personal
settings cannot change the result.

```toml
[format]
indent = 4              # spaces from 0 to 16, or "tab"
width = 100             # columns, 1 or more
normalize-json5 = true  # JSON5 files only
bracket-spacing = false # {"a": 1} instead of { "a": 1 }
fill-numbers = true     # as many numbers on a line as fit
sort-keys = true        # keys in code point order, comments kept with them

[[per-file-format]]
files = "generated/*.json"
indent = 2
width = 80
```

Each `per-file-format` entry needs a `files` glob and accepts any `[format]` keys.
Globs are relative to the config file's folder. Each matching entry overrides only the keys it
sets, so later entries win for those keys. In `pyproject.toml`, use
`[[tool.jsonvet.per-file-format]]`. In your own config, globs are relative to the working directory.
The same overrides apply in the editor and with `--stdin-filename`.

`.editorconfig` is read in part: `indent_style`, `indent_size` (and `tab_width` for
`indent_size = tab`), `max_line_length` and `root = true`. Section globs follow the EditorConfig
spec, paths included: `[src/**.json]` applies to the JSON files below `src` next to that
`.editorconfig`. A tab counts as four columns when jsonvet measures a line.

Each kind of file is looked up on its own:

- `jsonvet.toml` is found as for a check: the nearest one in the file's folder or a parent,
  up to the repository root. It replaces any further up, and nothing is merged.
- `.editorconfig` files are merged, nearer ones over farther ones, up to the repository root or
  a file with `root = true`.

So a `jsonvet.toml` setting wins over `.editorconfig` even when the `.editorconfig` is nearer.
A setting the nearest `jsonvet.toml` leaves out falls back to `.editorconfig`, then the default.
Your own config applies only when there is no project config.

The dialect of a file is picked as for a check, by `--dialect`, `dialects` in `jsonvet.toml`,
or the extension. A `.json` file is JSON5 by default, so `normalize-json5` also applies to it.
To keep `.json` files as strict JSON, set their dialect:

```toml
dialects = [{ files = "*.json", dialect = "json" }]
```

## normalize-json5

With `normalize-json5 = true`, a JSON5 file gets:

- double quotes on strings, with `\'` written as `'` and a bare `"` written as `\"`;
- keys quoted only where an identifier will not do: `{'a': 1, "b-c": 2}` becomes
  `{a: 1, "b-c": 2}`. Keys with an escape stay quoted;
- a trailing comma in each container that has several lines, and none in one-line containers.

Number forms stay as written. The setting does nothing for the other dialects.

## fill-numbers

Added in 3.5.0. Version 3.4.0 rejects the key.

With `fill-numbers = true`, an array that holds only numbers and does not fit on one line gets as
many numbers on each line as fit in the width, and the rest wrap:

```json
{
  "matrix": [
    [
      0.12, 0.98, 0.33, 0.47, 0.51, 0.06, 0.74, 0.29, 0.88, 0.15, 0.62, 0.41,
      0.93, 0.37
    ],
    [0, 1]
  ]
}
```

- Every JSON5 number form counts: `+1`, `.5`, `0x1F`, `Infinity` and `NaN`. A string, `true`,
  `false`, `null` or a nested container stops the fill.
- A comment in the array, or a blank line between two numbers, keeps one number per line, as
  without the setting. A blank line before the first number or before the `]` is dropped, and
  the fill goes on.
- The width counts the indent and the comma after each number, and a tab counts as four columns.
  A number wider than the width gets a line of its own.
- An array of arrays keeps one inner array per line, and each inner array fills.

It is off by default, so existing files keep their layout.

## sort-keys

Added in 4.2.0. Earlier versions reject the key.

With `sort-keys = true`, the keys of every object, at every depth, are sorted by Unicode code
point, as `pretty-format-json` and Python's `sorted` do. Quotes and escapes do not count: `"b"`,
`'b'`, `b` and `"\u0062"` are the same key. The sort is stable, so duplicate keys keep their order.

```jsonc
{
  // build settings
  "watch": false,
  // where the output goes
  "out": "dist", // relative to this file
  "clean": true
  // more to come
}
```

becomes

```jsonc
{
  // build settings
  "clean": true,
  // where the output goes
  "out": "dist", // relative to this file
  "watch": false
  // more to come
}
```

- A comment on the lines just above a key, before it on its line, or at the end of its line moves
  with the key. A blank line moves with what follows it.
- The comments between the `{` and the first key stay at the top of the object, the comments after
  the last key stay at the bottom, and the comments in an empty object stay in it. They belong to
  no key.
- `--fix` and range formatting in the language server never sort. Formatting the whole file in the
  language server follows the setting.
- An object keeps its key order if it holds a suppression that hides a problem, or the hidden
  problem, and sorting it could move one away from the other. A suppression and its problem in
  the same member move together, so the objects around that member still sort. The rest of the
  file is formatted and sorted as usual, and `jsonvet fmt` names each object it left in order.
  The file is still left unchanged when sorting would move a suppression that hides nothing in
  front of a problem, such as one at the end of a member's line, which covers the next line.

It is off by default.

## Options

`jsonvet fmt` takes `--check`, `--diff`, `--dialect`, `--config`, `--no-config` and
`--stdin-filename`. `--no-config` skips the project and personal jsonvet settings. The formatter
still reads `.editorconfig`. The check options `--format`, `--color`, `--schema`,
`--schema-catalog`, `--require-schema-files`, `--max-warnings`, `--error`, `--warn`,
`--ignore`, `--fix` and `--unsafe-fixes` are usage errors under `fmt`. So is
[`--inspect`](usage.md#inspect-a-file), which reports a file's check policy.
With no files, `jsonvet fmt` does nothing, as a bare `jsonvet` does. With `--check` nothing is
written. Each file that would change is printed, and the exit status is 1 if there is one.
Standard input goes to standard output; with `--check` it prints only its name.

`--diff` is `--check` with a unified diff of each change in place of the name, which
`patch -p0` applies to give the bytes `jsonvet fmt` writes. `--check --diff` is the same. A file
that is formatted prints nothing, and standard input prints its diff. Standard error gets the
problems that stop a file, a count such as `would reformat 2 files`, and a note for each removed
byte order mark or changed line ending, which a diff prints but no one can see. `patch` refuses
absolute paths, `..` and symbolic links, which `fmt` writes through: give `--diff` relative paths.
`patch` fails on a path that starts with a double quote, or that holds a tab, a line break or
another [character jsonvet escapes](design.md#output). It drops a space at the start or end of a
path, so it fails or can change another file, the one named without the space. Use `jsonvet fmt`
without `--diff` for such files.

Exit status: 0 when every file is formatted or was rewritten, 1 when a file has a syntax error,
cannot be read or written, or with `--check` or `--diff` would change, and 2 for a usage error or
a folder that cannot be opened.

A file is replaced through a temporary file in its folder and a rename. Ctrl-C or a crash can leave
hidden temporary files named `.NAME.jsonvet-PID-N`, which are safe to delete once jsonvet has
stopped. A symlink stays a symlink, and the file keeps its permissions. The rename replaces the
file, so another hard link to it keeps the old content. A file you cannot write is not written,
even where its group or others may write it: jsonvet says "the file is read-only" and exits 1.

## Size limits

jsonvet keeps a tree of the file while it lays it out, which takes a few bytes of memory for each
byte of the file, plus the text and the output. A file of 88 MB takes about 300 MB.

Deep nesting makes the output much larger than the file, because each level adds its indentation
to every line below it. If the output would pass 16 times the size of the file, or 64 MiB if that
is more, jsonvet works out its size without building it, prints
`not formatted: the output would be 4.0 GB`, leaves the file as it is, and exits 1. A file over
512 MiB is refused the same way.

## Not done yet

- Range formatting from the command line. The language server formats a range
  ([editors](editors.md)).
