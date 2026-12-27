
# jsonvet reference

Look up command options, file types, rules, configuration, and text and JSON output.
[CI](ci.md) has the GitHub Action, SARIF and GitLab reports, and [JSON Schema](schemas.md) has
the schema sources and limits. To get started, see
[how to install jsonvet](../README.md#quick-start).

## Options

- `--dialect DIALECT[:GLOB]` checks files matching the glob as the given dialect. Without a glob,
  it applies to every file. Use `auto` to detect the dialect by file name and any supported
  [JSONC modeline](#dialects). The last match wins.
- `--error RULE`, `--warn RULE` and `--ignore RULE` set a [rule's severity](#rules-and-severities).
  `--max-warnings N` fails when warnings exceed that count.
- `--fix` applies safe fixes in place and reports what is left. Add `--unsafe-fixes` to allow
  dropping duplicate keys. `--diff` [shows those fixes as a diff](#preview-fixes) and writes
  nothing.
- `--format text|sarif|json|jsonl|gitlab` writes text lines by default, or a
  [SARIF 2.1.0](ci.md#sarif), JSON, [JSON Lines](#json-lines) or
  [GitLab Code Quality](ci.md#gitlab-code-quality) report. A tool that reads each file's result and
  the exit code should parse [`jsonl`](#json-lines). For code scanning, use `sarif`.
  `--color auto|always|never` controls color in text output. See [Output](#output).
- `--schema FILE` checks against that JSON Schema in place of schemas from settings or a file's
  `$schema`. `--schema-catalog` enables HTTPS SchemaStore lookup by file name as a fallback.
  [`remote-schemas`](schemas.md#remote-schemas) in your own config file allows `$schema` URL downloads.
  `--require-schema-files` makes a local `$schema` that names no file a schema error.
- `--stdin-filename PATH` supplies the name for [standard input](#standard-input).
- `--config FILE` selects a [configuration file](#configuration-file). `--no-config` skips all
  configuration files.
- `--list-rules` lists the rules and their default severities. `--explain RULE` explains a rule
  and gives an example. Both print text only, so `--format` other than `text` is a usage error.
  With both, `--list-rules` wins, but an unknown rule is still a usage error.
- `--inspect FILE` [shows the file policy](#inspect-a-file) without checking or changing the file.
- `jsonvet fmt FILE...` [formats files](format.md). `jsonvet lsp` runs the
  [language server for editors](editors.md).

`jsonvet --help` prints the same list with more detail. `jsonvet fmt` also takes `--check`, which
lists the files that would change and writes nothing, and `--diff`, which shows the changes
([formatting](format.md)).

## Inspect a file

Run `jsonvet --inspect path/to/file.json` to see whether `jsonvet .` would discover
the file and whether naming it directly bypasses an exclusion. The report shows
the selected dialect and schema source. If an option matches the two path spellings
differently, the report shows both policies. If a file is named `--inspect`, use
`--inspect=FILE` for inspection. The bare `--inspect` still names that file for a check.

Pass the same `--config`, `--no-config`, `--dialect`, `--schema`,
`--schema-catalog` or `--require-schema-files` options you would use for a check. Inspection takes one existing
file. It reads the file to pick up a JSONC modeline or `$schema` declaration, but does not
validate it against a schema. It writes no files and makes no network requests.
With SchemaStore enabled, only a fresh cached catalog index can identify a match.

Inspection prints text and exits 0 when it can report the policy, even for an
excluded file. An invalid invocation or an unreadable file or config exits 2.
Use `--explain RULE` for rule help.

## Fixing

`--fix` rewrites each file with the fixes that are safe, then checks the result and reports what
is left. The exit status comes from those problems, so a run that fixes everything exits 0. When
it fixed something, it prints a count to standard error, such as `fixed 3 problems in 2 files`.
With standard input and `--format json`, `jsonl`, `sarif` or `gitlab`, the report goes to standard error
and the count is left out.

| Problem                                                           | Fix                          | Safe |
| ----------------------------------------------------------------- | ---------------------------- | ---- |
| [byte-order-mark](#byte-order-mark)                               | remove the mark              | yes  |
| a trailing comma where the dialect forbids it ([syntax](#syntax)) | remove the comma             | yes  |
| [missing-final-newline](#missing-final-newline)                   | add the newline              | yes  |
| [mixed-line-endings](#mixed-line-endings)                         | use the first line ending    | yes  |
| [duplicate-key](#duplicate-key)                                   | keep the last, drop the rest | no   |

Rules:

- A fix applies only for a rule that is on, so `--ignore byte-order-mark` keeps the mark.
- jsonvet leaves a file as it is when it has a syntax error that no fix removes, such as a
  missing comma.
- A trailing comma goes alone: the comments and white space around it stay.
- `--unsafe-fixes` also fixes duplicate keys. Readers disagree on which copy a repeated key
  keeps, so jsonvet keeps the last, as `JSON.parse` and Python do, and drops each earlier member
  with its comma. Comments stay. It needs `--fix`.
- The fixes of one run do not overlap: when a duplicate member is dropped, the fixes inside it go
  with it.
- A large JSON Lines file is fixed whole on one thread, not split across cores as a check is.

jsonvet writes a temporary file in the same folder, gives it the file's permissions, and renames it
over the file, so a crash leaves the old text or the new one. Ctrl-C or a crash can leave hidden
temporary files named `.NAME.jsonvet-PID-N`, which are safe to delete once jsonvet has stopped. A
symlink is followed and stays a link. A file you cannot write is not changed and fails the run with
an error, even where its group or others may write it. The new file keeps the mode of the old one,
and its owner and group where the process may set them: root keeps both, and another member of the
file's group keeps the group. Extended attributes are lost. The rename replaces the file, so other
hard links to it keep the old content.

With standard input, `--fix` prints the fixed text to standard output and the problems left to
standard error, so `jsonvet --fix --stdin-filename x.json < x.json > fixed.json` works. A text it
cannot fix comes back as it was.

### Preview fixes

`--diff` prints what `--fix` would change as a unified diff on standard output, and writes
nothing. It needs no `--fix`, and takes `--unsafe-fixes`. The diff comes from the same fixes
`--fix` writes, so `patch -p0` makes the same bytes:

```bash
jsonvet --diff config/ > fixes.diff
patch -p0 < fixes.diff
```

`patch` refuses absolute paths, `..` and symbolic links, which `--fix` writes through: give
`--diff` relative paths inside the directory you run `patch` in. `patch` fails on a path that
starts with a double quote, or that holds a tab, a line break or another [character jsonvet
escapes](design.md#output). It drops a space at the start or end of a path, so it fails or can
change another file, the one named without the space. Use `--fix` for such files.

- Each file that would change gets `--- name` and `+++ name` lines and its hunks, with three
  lines of context. A file with nothing to fix prints nothing, as does a file jsonvet leaves as it
  is, such as one with a missing comma.
- With `-`, the diff takes the place of the fixed text.
- Standard error gets one line for each file that cannot be read, a count such as
  `would fix 3 problems in 2 files`, and a note for each removed byte order mark or changed line
  ending, which a diff prints but no one can see.
- The problems left are not reported: run without `--diff` for them.
- Exit status: 0 when no file would change, 1 when one would or cannot be read, and 2 for a
  usage error. `--format` other than `text`, `--max-warnings` and `--inspect` are usage errors
  with `--diff`.

In a pre-commit or prek hook, add `args: [--fix]` under
[`- id: jsonvet`](../README.md#pre-commit-or-prek-hook). The hook changes the files and fails that
run, so you review the change and commit again.

## Folders

A folder on the command line stands for the files under it with an extension or name from the
[dialect table](#dialects), so `jsonvet .` does not check `README.md`. The
walk works as ripgrep's does:

- It skips hidden files and folders, and what `.gitignore` (inside a git repository), `.ignore`
  and git's global and `info/exclude` files name.
- It skips what the `exclude` setting names, and everything under a folder it names.
- It does not follow symlinks.
- It stops with a usage error at a `.gitignore`, `.ignore` or `info/exclude` that is not a
  regular file or holds more than 16 MB.
- It stops with exit status 2 at a folder it cannot open, and then no file is checked. To skip
  that folder, add it to `exclude`.
- It lists each folder's files in sorted order.

A file or folder you name is always checked, even when an ignore file or `exclude` names it. So
`exclude` has no effect on the hook or the Action, which name each file: use the hook's own
`exclude:` and the Action's `files` input there.

The arguments can reach a file more than once: as a repeated name, as a folder and a file in it, or as a symlink. jsonvet checks it once, under the name it was first given by.

## Output

Each problem is one line: `file:line:col: severity[rule] message`. On a terminal, each problem shows
as a code frame instead, with its line of the file and any related place marked, and a last line
counts them. After 1,000 frames in a run, a line says so and the other problems show one line each.
pre-commit runs hooks under a terminal when its color is on, so a commit made from a terminal shows
frames. CI, pre-commit.ci and pipes get one line per problem, and `| cat` forces lines.

Frames are in color unless you pass `--color never`, `NO_COLOR` is set, `CLICOLOR=0` is set or
`TERM` is `dumb`. `--color always`, `FORCE_COLOR` or `CLICOLOR_FORCE` also color the severity and
rule of piped lines. `FORCE_COLOR=0` or `false` turns color off, even on a terminal, while
`CLICOLOR_FORCE=0` only does not force it. The first of these decides: `--color`, then `NO_COLOR`,
then `FORCE_COLOR`, then `CLICOLOR_FORCE`, then `CLICOLOR=0` and `TERM=dumb`. Empty variables count
as unset.

Text output is in the language `LC_ALL`, `LC_MESSAGES` or `LANG` asks for, the first one set, when
jsonvet has a translation for it, and in English otherwise. English is the only language so far.
`LANGUAGE` and the Windows language setting are not read. `LC_ALL=C` gives English, and so do
`--format json`, `jsonl`, `sarif` and `gitlab`, whose documents never change with the locale. Rule ids,
severities, JSONPaths and exit codes are never translated.

- Lines and columns count from 1, and columns count Unicode code points. A byte order mark is
  column 1.
- A duplicate key gets its JSONPath and the position of the first copy: `$` is the root,
  `$.tags[1]` an array element, `$[""]` the empty key.
- A code frame ends with `= help: <url>`, the link to the rule's section on this page, as SARIF's
  `helpUri` and JSON's `url` do. Lines have no link.
- A file jsonvet cannot read gets a line with no position and no rule, such as
  `gone.json: error: no such file`. It always fails the run.
- A syntax error about two places names the second: `(started at 1:10)` for an unterminated
  string or comment, `(opened at 1:1)` for an object or array still open at the end.
- Some syntax errors end with a hint after a `;`, as in
  `comments are not allowed in json; the jsonc dialect allows this`.
- A UTF-16 or UTF-32 file fails with `file is UTF-16 (LE); jsonvet reads UTF-8`. Any other file
  that is not UTF-8 fails with `not valid UTF-8 (byte N)`.
- In GitHub Actions, each problem is also an annotation. GitHub shows only the first 10 of each
  type for a step, so when a run finds problems, its last line is a `notice` annotation with the
  summary, such as `3 errors and 1 warning in 2 of 5 files`. Notices have a limit of their own, so
  this one always shows.

jsonvet escapes control, bidirectional and invisible characters in file names and messages, so no
output line can drive a terminal or pass for a GitHub workflow command
([the exact forms](design.md#output)). A file name that is not UTF-8 shows with U+FFFD in text,
JSON and annotations, and exactly in SARIF.

## Exit status and files

| Exit | When |
| ---: | --- |
|    0 | all files passed, or there were no files |
|    1 | a file has an error, a file cannot be read, or warnings exceed `--max-warnings` |
|    2 | a usage error, such as an unknown option or an unusable `--schema` file, a folder that cannot be opened, or the output cannot be written |
|  101 | a bug in jsonvet: it panicked |

On a panic, jsonvet prints the message and where it happened to standard error, with a link to
the [issue tracker](https://github.com/simonvanlierde/jsonvet/issues), and exits 101. Output not
yet written is lost, and the verdict for the files checked so far is not given.

On exit 2 or 101 the run may stop part way, so a structured report on standard output may be cut
off. Do not upload it. `--format json` can print an [`errors` document](#json) instead, and
`--format jsonl` ends with a [summary record](#json-lines).

jsonvet reads regular files, and follows a symlink to one. A device, FIFO or socket prints
`error: not a regular file`. When the output pipe closes early, as in `jsonvet … | head -1`,
jsonvet stops quietly, with the verdict for the files it has checked. Any other failed write to
standard output or standard error, such as a full disk, ends the run with exit 2.

## Standard input

`-` reads standard input, named `-` and checked as JSON5. `--stdin-filename PATH` names it `PATH`
instead, in the output and for picking its dialect and settings, and makes the `-` optional. Empty
input is a syntax error. To check a file named `-`, pass `./-`. jsonvet reads standard input only
when asked, so `echo '{}' | jsonvet` checks nothing and exits 0. Use
`jsonvet --fix - < in.json > fixed.json` to write the fixed text to standard output. Any remaining
problems go to standard error ([Fixing](#fixing)).

## File names that look like options

pre-commit passes file names with no `--` before them. So an unknown `-x` or `--name`, or a known
option with a value such as `--dialect=json`, is read as a file name when a file of exactly that
name exists. To be sure, put `--` before the file names: `jsonvet -- --x.json`.

## Dialects

| Dialect  | Adds to JSON                                                                 | Default for                                                          |
| -------- | ---------------------------------------------------------------------------- | -------------------------------------------------------------------- |
| `json`   | nothing ([RFC 8259](https://www.rfc-editor.org/rfc/rfc8259))                  | none; choose it with `--dialect json`                                |
| `i-json` | stricter content ([RFC 7493](https://www.rfc-editor.org/rfc/rfc7493))         | none                                                                 |
| `jsonc`  | `//` and `/* */` comments                                                    | `.jsonc`, `.code-workspace`, `.code-snippets`                        |
| `jwcc`   | comments and trailing commas ([HuJSON](https://github.com/tailscale/hujson)) | `.hujson`, `.jwcc`                                                   |
| `json5`  | the [JSON5 1.0.0](https://spec.json5.org/) grammar                            | `.json`, `.json5`, `.geojson`, `.jsonld`, `.webmanifest`, `.babelrc` |
| `jsonl`  | one JSON value per line ([JSON Lines](https://jsonlines.org/))               | `.jsonl`, `.ndjson`                                                  |

Any other extension is checked as JSON5. `.json` defaults to JSON5 because most `.json` files that
fail as JSON are config files with comments. A first-line [JSONC modeline](#jsonc-modelines)
selects JSONC. To check a file as strict JSON, use `--dialect json:package.json`.

- Extensions match in lower case only, so `DATA.JSONL` is checked as JSON5.
- `--dialect` and the config file also take `ijson`, `hujson` (for `jwcc`), and `ndjson` and
  `json-lines` (for `jsonl`). Dialect names are case-sensitive.
- JSONC rejects trailing commas, as the [JSONC spec](https://jsonc.org/) and Microsoft's
  reference parser do by default. For `tsconfig.json`, VS Code's `settings.json` and other files
  that use them, select `jwcc`.
- JSONC, JWCC and JSON5 each add syntax to the one before, except where a `//` comment ends. JWCC
  ends it at LF only, JSONC also at a lone CR, and JSON5 also at U+2028 and U+2029.

### JSONC modelines

Automatic detection checks a `.json` file as JSONC if its first line is either of these
[JSONC modelines](https://jsonc.org/#filename-extension).

```text
// -*- jsonc -*-
// -*- mode: jsonc -*-
```

The line may start with a byte order mark. Spaces and tabs may surround the comment. An explicit
dialect from `--dialect` or the config file takes precedence. For standard input, pass a `.json`
name with `--stdin-filename` to enable detection.

## Rules and severities

A severity is `error`, `warning` (or `warn`), or `ignore` (or `off`). An ignored rule is not
checked at all. Warnings fail a run only when there are more than `--max-warnings N`.
pre-commit and prek split the files into batches and run each in its own process, so with a hook
`--max-warnings N` above 0 limits each batch, not all files.
`syntax`, `unreadable` and `schema` stay errors whatever a setting says.

`jsonvet --list-rules` lists the rules and `jsonvet --explain RULE` prints one of the sections
below. SARIF output links each rule to its section here.

### syntax

The file is not valid in its dialect: a missing or extra comma, a comment in strict JSON, an
unclosed string. jsonvet reports up to 100 syntax errors per file. After the first, it looks only
for more syntax errors and can stop early if it cannot reliably continue. If trailing commas are
the only syntax errors, `--fix` can remove them. Always an error.

```text
Bad (json):  {"a": 1,}
Good (json): {"a": 1}
```

jsonvet looks for more syntax errors only when at most 64 KiB of the file follows the first one.
When more follows, it reports the first syntax error alone.

### duplicate-key

Most parsers keep the last copy of a repeated key and drop the others without a word, so a value
is lost; RFC 8259 leaves the result undefined. The message gives the key's JSONPath and where its
first copy is. `--fix --unsafe-fixes` keeps the last copy and drops the others. An error in every
dialect.

```text
Bad:  {"port": 80, "port": 8080}
Good: {"port": 8080}
```

### invalid-number

I-JSON (RFC 7493) asks for numbers a double can hold, and for integers within 2^53 - 1 either
side of zero, so that every parser reads them the same. jsonvet reports an overflow, and an
integer written as digits alone past that limit. An error in `i-json`, off otherwise.

```text
Bad (i-json):  {"id": 9007199254740993}
Good (i-json): {"id": "9007199254740993"}
```

### invalid-code-point

I-JSON (RFC 7493) forbids lone surrogates and noncharacters in strings: many decoders reject them
or replace them with U+FFFD. An error in `i-json`, off otherwise.

```text
Bad (i-json):  {"a": "\ud800"}
Good (i-json): {"a": "\ud83d\ude00"}
```

### byte-order-mark

RFC 8259 says JSON text must not start with a byte order mark (U+FEFF), and many parsers fail on
one. Save the file as UTF-8 without a BOM. `--fix` removes it. An error in `jsonl`, a warning in
`json` and `i-json`, off otherwise.

```text
Bad:  <U+FEFF>{"a": 1}
Good: {"a": 1}
```

### missing-final-newline

JSON Lines ends every record with a newline. Without one, the next record appended joins the last
line and breaks it. `--fix` adds it. A warning in `jsonl`, off otherwise.

```text
Bad (jsonl):  {"a": 1}<end of file>
Good (jsonl): {"a": 1}<newline>
```

### mixed-line-endings

A file that uses more than one kind of line ending (LF, CRLF or a lone CR) shows whole files as
changed in a diff, and tools split its lines differently. jsonvet reports the first ending that
differs from the file's first one. `--fix` rewrites every ending to the first one. A warning in
every dialect.

```text
Bad:  {"a": 1,<CRLF>"b": 2,<LF>"c": 3}
Good: {"a": 1,<CRLF>"b": 2,<CRLF>"c": 3}
```

What counts as a line ending:

- A line break between tokens, in a comment, or after a backslash inside a JSON5 string (a line
  continuation). JSON5 follows ES5 here: the continuation is a line terminator, and it adds
  nothing to the string, so rewriting it is safe.
- In `jsonl`, only LF and CRLF. A lone CR is white space there.
- In `jwcc`, a CR inside a `//` comment is part of the comment, because the comment ends only at
  LF. A lone CR elsewhere counts, and `--fix` turns it into LF, as `jsonvet fmt` does.
- A CR or LF inside an ordinary string is a syntax error, not a line ending. U+2028 and U+2029 in
  JSON5 are not counted.

### unused-suppression

In `jsonc`, `jwcc` and `json5`, a comment `jsonvet-ignore RULE` turns RULE off for the next line
that starts with a token. Name more rules with commas, and give a reason after `--`. This rule
reports a name in such a comment that hides nothing, is no rule, or repeats a rule that an
earlier name already gives for the same line. It also reports a name for a rule that is always an
error (`syntax`, `unreadable` or `schema`) and a name for a rule about the whole file
(`byte-order-mark`, `mixed-line-endings` or `missing-final-newline`). A name whose rule is off
for the file is not reported. A suppression that names `unused-suppression` hides nothing, so it
is reported too. A warning in `jsonc`, `jwcc` and `json5`, off otherwise.

```text
Bad:  {"a": 1, // jsonvet-ignore duplicate-key<newline>"b": 2}
Good: {"a": 1,<newline>"b": 2}
```

How a suppression works:

- It is a `//` or `/* */` comment whose text is `jsonvet-ignore` and one or more rule ids, with
  commas between them: `// jsonvet-ignore duplicate-key, invalid-number`. A comment that names
  no rule is reported, and so is a rule named twice for the same line, in one comment or two.
- Text after a ` -- ` is a reason and is ignored, as in ESLint:
  `// jsonvet-ignore duplicate-key -- kept for the old client`.
- It hides the problems of those rules that start on the next line: the first line after the
  comment's own line whose first character, past white space and comments, starts a token. White
  space and comments are the dialect's own, so JSON5's non-ASCII spaces count, and a JWCC `//`
  comment runs to the LF. A comment that spans lines is skipped whole, so the line it ends on can
  be the next line. Tokens on the comment's own line never are.
- A string that spans lines, with a JSON5 line continuation, is one token, so a line that holds
  its start holds all of it, problems inside it included. A token after the string ends, such as
  a duplicate key, is on that later line, and a suppression above the string does not reach it.
- `byte-order-mark`, `mixed-line-endings` and `missing-final-newline` have one problem for the
  whole file, so a suppression cannot hide them: set them in `per-file-rules`.
- It is the last step after `rules`, `per-file-rules` and the command line, and hides a problem
  of any severity. With `--fix --unsafe-fixes`, a duplicate key keeps all its copies when one of
  them is suppressed, or when dropping one would change a line a suppression applies to.
- Formatting refuses a change that would change which problems a suppression hides. Put the
  affected members on separate lines before formatting.
- JSON, I-JSON and JSON Lines have no comments: use `per-file-rules` there.
- When a syntax error stops the check before the line, the suppression is not reported.
- `--fix` does not remove a suppression that hides nothing.

### unreadable

jsonvet could not check the file at all: it does not exist, is a device, FIFO or socket, could
not be read, or is not UTF-8. It always fails the run, and no option changes that.
Text output shows no rule for it; SARIF and JSON output file it under `unreadable`.

### schema

A value the file's JSON Schema rejects, such as a missing required key or a string where the
schema wants a number. The schema comes from `--schema`, a `schemas` entry or the file's
`$schema` (a local path or an allowed URL). With `--schema-catalog`,
SchemaStore is the fallback. If a SchemaStore schema or a schema at an allowed URL cannot be
used, a note explains why the file was checked without it.
Always an error: `--error`, `--warn`, `--ignore` and settings files do not take this rule.

See [Remote schemas](schemas.md#remote-schemas) to allow document `$schema` downloads.

## Globs

- A glob without `/` matches the file name at any depth. A glob with `/` matches the whole path,
  and `*` also matches `/`.
- A glob compares exact code points. A `\` in a path or a glob is read as `/`.
- A glob is normalized as a path is. `./gen` and `gen/` both match the folder `gen` at the top
  only, as globs with `/`.
- On the command line, a glob is relative to the working directory. pre-commit runs from the
  repository root.
- In a config file, a glob is relative to the folder that holds the file. With `--config`, a file
  outside that folder matches none of its globs.

## Configuration file

jsonvet reads `jsonvet.toml`, or a `[tool.jsonvet]` table in `pyproject.toml`. Each file takes the
nearest one in its folder or a parent, which replaces any further up: nothing is merged. The
search stops at the first folder with a `.git` entry, or without one at the working directory. A
file outside the working directory takes only its own folder's. Standard input is looked up by
its `--stdin-filename`, or from the working directory.

When the search finds nothing, jsonvet reads your own `jsonvet/jsonvet.toml` in
`$XDG_CONFIG_HOME` (or `~/.config`) on Linux and macOS, or `%APPDATA%` on Windows, with globs
relative to the working directory. `--config FILE` reads that file for every file instead, and
`--no-config` reads none. Options on the command line win.

Checks and `--inspect` also read your own config for `remote-schemas` when a project config
applies. An error in your config stops the run, even with a schema override.

A config file that is not a regular file is skipped, and one may hold at most 16 MB. An error in
a symlinked config file names its line and column, but not the key or value. An unknown key is a
usage error that names the closest known one. With `--fix` and `jsonvet fmt`, every config file
is read before any file is written, so an error in one leaves every file as it was.

```toml
[rules]
byte-order-mark = "error"

[[per-file-rules]]
files = "legacy/*.json"
duplicate-key = "ignore"

[[dialects]]
files = ".vscode/*.json"
dialect = "jwcc"
```

- `rules` sets a severity per rule.
- `per-file-rules` sets severities for the files a glob matches, in every dialect, including JSON
  and JSON Lines, which have no comments: `per-file-rules = [{ files = "legacy/*.json",
  duplicate-key = "ignore" }]`. Each entry holds a `files` glob and any rule ids from `rules`. A
  rule takes the severity from `rules` first, then from each matching entry in order, so a later
  entry wins, then from the command line.
- `dialects` picks a dialect per glob. The last matching entry wins. Set `auto` to detect the
  dialect from the file name and a [JSONC modeline](#jsonc-modelines).
- `exclude` lists globs for a folder walk to skip. A walk uses each folder's nearest config file.
- `schemas` checks the files a glob matches against a schema on disk, as `--schema` does:
  `schemas = [{ files = "config/*.json5", schema = "schemas/server.schema.json" }]`. The schema
  path is relative to the config file's folder, and the last matching entry wins. `--schema`
  replaces them all. A schema here that jsonvet cannot read or use is a usage error, even when no
  file matches its glob. In a config file the search finds, the schema must be inside the project
  ([JSON Schema limits](schemas.md#json-schema-limits)).
- `per-file-format` overrides formatting settings for files matching a glob, in entry order
  ([format settings](format.md#settings)).
- `format` is a table of `indent`, `width`, `normalize-json5`, `bracket-spacing`,
  `fill-numbers` and `sort-keys` for `jsonvet fmt` ([formatting](format.md#settings)).
- `remote-schemas` lists the HTTPS URL prefixes a file's `$schema` may be downloaded from
  ([remote schemas](schemas.md#remote-schemas)). Only your own config file or one named with `--config`
  may hold it.

## JSON

`--format json` prints one JSON document instead of text lines, for scripts and editors:

```bash
jsonvet --format json config.json5 | jq -r '.diagnostics[] | "\(.file):\(.line) \(.rule)"'
```

```json
{"schema_version":2,"diagnostics":[
{"file":"dup.json","rule":"duplicate-key","url":"https://simonvanlierde.com/jsonvet/docs/usage.html#duplicate-key","severity":"error","message":"duplicate key $.a (first at 2:3)","line":3,"column":3,"offset":14,"related":[{"message":"first copy","line":2,"column":3,"offset":4}]},
{"file":"gone.json","rule":"unreadable","url":"https://simonvanlierde.com/jsonvet/docs/usage.html#unreadable","severity":"error","message":"no such file","line":null,"column":null,"offset":null,"related":[]}
]}
```

- `schema_version` is the version of this layout, now `2`. A new field may come without a new
  version; a field that changes meaning or goes away gets one. Ignore fields you do not know. To
  pin the layout, stop when `schema_version` is not the number you wrote your code for.
- A script upgrading from 3.5.1 changes its version check from `.version == 1` to
  `.schema_version == 2`. A script that reads both layouts can use this `jq` filter:
  `(.schema_version == 2) or (.schema_version == null and .version == 1)`.
- `errors` is there only when the run stopped on a usage error, such as an unknown option, or on
  a schema that cannot be read or used, before any diagnostic was printed. It is a complete
  document, in English, instead of a message on standard error: on standard output, or on
  standard error when `--fix` reads standard input, where standard output holds the fixed text.
  `diagnostics` is then empty, the exit status is 2, and each entry has a `message` and a `help`
  for the next step. An error after the first diagnostic still goes to standard error as text.
- Optional `notes` holds runtime notices, such as a missing schema, an unusable catalog schema or a stale catalog cache.
  Each also goes to standard error, unless the report itself goes there.
  These do not change the exit status or count toward `--max-warnings`.
- `diagnostics` holds one object per problem, in the order text output prints them. Each has:

  | Field      | What it holds                                                                     |
  | ---------- | --------------------------------------------------------------------------------- |
  | `file`     | the file name as given, or the `--stdin-filename`; bytes that are not UTF-8 show as U+FFFD |
  | `rule`     | the rule id, such as `duplicate-key`, or `schema` or `unreadable`                 |
  | `url`      | a link to the rule's section in this page, the same as SARIF's `helpUri`          |
  | `severity` | `error` or `warning`                                                              |
  | `message`  | the message as text output prints it in English, with its `(first at 2:3)` part   |
  | `path`     | optional [RFC 9535 normalized JSONPath](https://www.rfc-editor.org/rfc/rfc9535.html#section-2.7) for a schema diagnostic, such as `$['items'][0]` |
  | `line`     | the line, from 1; `null` for a file jsonvet could not read                        |
  | `column`   | the column, from 1, in code points as in text output; `null` with no line         |
  | `offset`   | the byte offset in the file, from 0; `null` with no line                          |
  | `related`  | other places the problem names, each with `message`, `line`, `column` and `offset`: a duplicate key's first copy (`first copy`), the bracket an unclosed value opened at (`opened here`), or where an unterminated comment or string starts (`starts here`). Often empty |

- A schema path starts at `$`. For JSON Lines, use `line` to choose the record before applying
  `path`. A missing required property points to its containing object. The field requires a
  validation finding with a unique path of at most 256 UTF-8 bytes.
- [json-output.schema.json](json-output.schema.json) is a JSON Schema for the document. A test
  checks real output against it.
- Strings are escaped as in SARIF, so a JSON reader gets the name and message back unchanged.
- Each diagnostic is on a line of its own, written as files are checked. The exit status and
  `--max-warnings` work as with text. The report has no annotations or separate count. If
  `--fix` edits files on disk, it prints the fix count on standard error.

## JSON Lines

`--format jsonl` prints one JSON object per line, for a reader that wants each file's result as
it comes, or what a run had reported when it was stopped:

```bash
jsonvet --format jsonl . | jq -c 'select(.type == "file" and .error_count > 0) | .file'
```

```json
{"type":"diagnostic","schema_version":2,"file":"dup.json","rule":"duplicate-key","url":"https://simonvanlierde.com/jsonvet/docs/usage.html#duplicate-key","severity":"error","message":"duplicate key $.a (first at 1:2)","line":1,"column":8,"offset":7,"related":[{"message":"first copy","line":1,"column":2,"offset":1}]}
{"type":"file","schema_version":2,"file":"dup.json","error_count":1,"warning_count":0}
{"type":"file","schema_version":2,"file":"ok.json","error_count":0,"warning_count":0}
{"type":"summary","schema_version":2,"files":2,"files_with_problems":1,"error_count":1,"warning_count":0,"exit_code":1}
```

- Every record has a `type` and the `schema_version` of [JSON](#json), which both formats share.
- A `diagnostic` record is a JSON diagnostic, with the same fields, plus `type` and
  `schema_version`. A file jsonvet cannot read gets one under the rule `unreadable`.
- A `file` record follows each file's diagnostics, clean files included, in the order given,
  with its `error_count` and `warning_count`.
- The last line is the one `summary` record: `files` checked, `files_with_problems` (with an
  error or a warning, or that could not be read), `error_count`, `warning_count`, the
  `exit_code`, which is always jsonvet's exit status, and optional `notes`, as in JSON.
- A usage error, a schema that cannot be read or used, or another error that ends the run, also
  after other records, gives a `summary` record with `exit_code` 2 and `errors`, as in JSON, and
  no counts. A failed write to standard output can leave the summary out.
- jsonvet flushes the records after each file. A run that is killed keeps the records of the
  files it finished, with no summary; a reader drops a last line that does not end in a newline.
- [json-output.schema.json](json-output.schema.json) describes a record under `$defs/record`. A
  test checks real output against it.

## Coming from check-json5

From 4.0 the package, command and hook ID are `jsonvet`. Existing `check-json5` releases stay on
PyPI. In pre-commit or prek, change this hook:

```yaml
repos:
  - repo: https://github.com/simonvanlierde/check-json5
    rev: v1.4.1 # the old hook
    hooks:
      - id: check-json5
        args: [--strict, package.json]
```

to this:

```yaml
repos:
  - repo: https://github.com/simonvanlierde/jsonvet
    rev: v4.1.1
    hooks:
      - id: jsonvet
        args: [--dialect, 'json:package.json']
```

- `--strict GLOB` is now `--dialect json:GLOB`. `--strict '!GLOB'` is now `--dialect 'auto:GLOB'`,
  which restores automatic detection (JSON5 for `.json`). Keep the order: the last match wins.
- Keep your `files:` line if you have one. Without it, the hook checks the names in the
  [dialect table](#dialects), which now include `.jsonl` and `.ndjson`.

jsonvet gives the same pass or fail as 1.4.1, apart from a few
[edge cases](design.md#known-differences-from-14) and stricter rules for these files, which can
fail a file that passed:

- `.jsonc`, `.code-workspace` and `.code-snippets` files are now checked as JSONC. Trailing commas,
  single quotes and unquoted keys are rejected there. The same goes for a `.json` file whose first
  line is a [JSONC modeline](#jsonc-modelines).
- `.hujson` and `.jwcc` files are now checked as JWCC, which allows trailing commas but not single
  quotes or unquoted keys.

To check `.jsonc` files as JSON5 again, pass the dialect in the hook's arguments:

```yaml
- id: jsonvet
  args: [--dialect, 'json5:*.jsonc']
```

See [the contract with 1.4](design.md#the-contract-with-14) for differences in diagnostics and
file detection.

## GitHub Action

Moved to [CI](ci.md#github-action).

## Check only changed files in CI

Moved to [CI](ci.md#check-only-changed-files-in-ci).

## Trunk Code Quality

Moved to [CI](ci.md#trunk-code-quality).

## SARIF

Moved to [CI](ci.md#sarif).

### Code scanning

Moved to [CI](ci.md#code-scanning).

## GitLab Code Quality

Moved to [CI](ci.md#gitlab-code-quality).

## SchemaStore catalog

Moved to [JSON Schema](schemas.md#schemastore-catalog).

## Remote schemas

Moved to [JSON Schema](schemas.md#remote-schemas).

## JSON Schema limits

Moved to [JSON Schema](schemas.md#json-schema-limits).
