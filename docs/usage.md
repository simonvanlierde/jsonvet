
# jsonvet reference

Look up command options, file types, rules, configuration, and report formats.
To get started, see [how to install jsonvet](../README.md#quick-start).

## Options

- `--dialect DIALECT[:GLOB]` checks files matching the glob as the given dialect. Without a glob,
  it applies to every file. Use `auto` to detect the dialect by file name and any supported
  [JSONC modeline](#dialects). The last match wins.
- `--error RULE`, `--warn RULE` and `--ignore RULE` set a [rule's severity](#rules-and-severities).
  `--max-warnings N` fails when warnings exceed that count.
- `--fix` applies safe fixes in place and reports what is left. Add `--unsafe-fixes` to allow
  dropping duplicate keys. `--diff` [shows those fixes as a diff](#preview-fixes) and writes
  nothing.
- `--format text|sarif|json|jsonl|gitlab` writes text lines by default, or a SARIF 2.1.0, JSON,
  [JSON Lines](#json-lines) or [GitLab Code Quality](#gitlab-code-quality) report.
  `--color auto|always|never` controls color in text output. See [Output](#output).
- `--schema FILE` checks against that JSON Schema in place of schemas from settings or a file's
  `$schema`. `--schema-catalog` enables HTTPS SchemaStore lookup by file name as a fallback.
  [`remote-schemas`](#remote-schemas) in your own config file allows `$schema` URL downloads.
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

jsonvet writes a temporary file in the same folder, gives it the file's permissions, and renames
it over the file, so a crash leaves the old text or the new one. A symlink is followed and stays
a link. A file you cannot write is not changed and fails the run with an error, even where its
group or others may write it. The new file keeps the mode of the old one, and its owner and group
where the process may set them: root keeps both, and another member of the file's group keeps
the group. Extended attributes are lost. The rename replaces the file, so other hard links to it
keep the old content.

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
`--diff` relative paths inside the directory you run `patch` in.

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

In a pre-commit or prek hook, add `args: [--fix]`. The hook changes the files and fails that
run, so you review the change and commit again. In an existing config, add the repository entry
under `repos` or update the hook you already use.

```yaml
repos:
  - repo: https://github.com/simonvanlierde/jsonvet
    rev: v4.1.1
    hooks:
      - id: jsonvet
        args: [--fix]
```

## Folders

A folder on the command line stands for the files under it with an extension or name from the
README's [dialect table](../README.md#dialects), so `jsonvet .` does not check `README.md`. The
walk works as ripgrep's does:

- It skips hidden files and folders, and what `.gitignore` (inside a git repository), `.ignore`
  and git's global and `info/exclude` files name.
- It skips what the `exclude` setting names, and everything under a folder it names.
- It does not follow symlinks.
- It stops with a usage error at a `.gitignore`, `.ignore` or `info/exclude` that is not a
  regular file or holds more than 16 MB.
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
|    2 | a usage error, such as an unknown option or an unusable `--schema` file, or the output cannot be written |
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

RFC 8259 says programs must not add a byte order mark (U+FEFF) to JSON they send over a network.
It lets parsers ignore one, but many fail on it, and JSON Lines does not allow one. Save the file
as UTF-8 without a BOM. `--fix` removes it. An error in `jsonl`, a warning in `json` and
`i-json`, off otherwise.

```text
Bad:  <U+FEFF>{"a": 1}
Good: {"a": 1}
```

### missing-final-newline

JSON Lines strongly recommends a newline after the last value, but does not require it. Without
one, the next record appended joins the last line and breaks it. `--fix` adds it. A warning in
`jsonl`, off otherwise.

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

```text
Schema: {"properties": {"port": {"type": "number"}}}
Bad:    {"port": "8080"}
Good:   {"port": 8080}
```

See [Remote schemas](#remote-schemas) to allow document `$schema` downloads.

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
  ([JSON Schema limits](#json-schema-limits)).
- `per-file-format` overrides formatting settings for files matching a glob, in entry order
  ([format settings](format.md#settings)).
- `format` is a table of `indent`, `width`, `normalize-json5`, `bracket-spacing`,
  `fill-numbers` and `sort-keys` for `jsonvet fmt` ([formatting](format.md#settings)).
- `remote-schemas` lists the HTTPS URL prefixes a file's `$schema` may be downloaded from
  ([remote schemas](#remote-schemas)). Only your own config file or one named with `--config`
  may hold it.

## GitHub Action

All inputs are optional:

| Input     | What it does                                                                                |
| --------- | ------------------------------------------------------------------------------------------- |
| `files`   | paths or globs to check, separated by spaces; by default every tracked file the hook checks |
| `args`    | extra options, separated by spaces, such as `--dialect json:package.json`                         |
| `sarif`   | also write a SARIF file to this path, besides the usual log and annotations                 |
| `version` | the jsonvet version to install: `X.Y.Z` (also with a suffix such as `rc1` or `.post1`), `X.*`, `X.Y.*` or `latest` |
| `verify`  | `true` (the default) checks the wheel's attestation before installing it; `false` skips that |

In `files`, `**` matches folders at any depth on every runner, and a glob matches files only. A
glob skips files git ignores, such as `node_modules`; name one in full to check it. The Action
skips symlinks, and by default submodules. With the default `files`, run `actions/checkout` first. With no JSON files, the step passes with a warning. Windows limits a command line to 32,767
characters, so with thousands of JSON files on a Windows runner, narrow `files`.

Do not pass `--fix` in `args`. The fixes stay on the runner and are not committed. The step can
pass, and its log and the SARIF file report the files after fixing.

When you set `sarif`, the report file uses SARIF. Use `--format` in `args` to set the log
format. The log uses text by default.

By default the Action installs the release that matches its own tag. `@v4` gets the newest 4.x on
PyPI, and `@v4.0.0` gets 4.0.0. Pinned to a commit or a branch, it installs the release named in
that commit's `Cargo.toml`, not the code in it. Before it installs the wheel, it checks that the
wheel came from jsonvet's `release.yml`, run for a release tag
([how](../SECURITY.md#verifying-a-release)). On a runner without `gh`, or for a `version` that
only releases before 3.1.0 match (`3.0.0`, `3.0.*`), it installs the wheel unchecked, with a
notice. Set `verify: false` on GitHub Enterprise Server.

## Check only changed files in CI

Use this recipe to start checking new changes when your repository already has lint errors.
It checks each selected file in full. A new key can make jsonvet report a duplicate on an
unchanged line.

Save the script as `check-changed.sh`. With jsonvet on `PATH`, run
`bash check-changed.sh "$BASE_REF"` from the root of a clean CI checkout. Set `BASE_REF` to the
target branch or its commit SHA. Fetch enough Git history to find its merge base with `HEAD`.

```bash
#!/usr/bin/env bash
set -eo pipefail

base=$(git merge-base -- "${1:?pass the target branch or commit}" HEAD)
changed=$(mktemp)
trap 'rm -f "$changed"' EXIT
git diff --name-only -z --no-renames "$base" HEAD -- >"$changed"

files=()
while IFS= read -r -d '' path; do
  case "/$path" in
    */jsonvet.toml | */pyproject.toml | */.gitattributes | */.gitignore | */.ignore | \
      /schemas/* | *.schema.json)
      jsonvet .
      exit
      ;;
  esac
  case "/$path" in
    *.json | *.jsonc | *.json5 | *.jsonl | *.ndjson | *.geojson | *.jsonld | \
      *.hujson | *.jwcc | *.code-workspace | *.code-snippets | *.webmanifest | */.babelrc)
      if [[ -f "$path" && ! -L "$path" ]]; then
        files+=("$path")
      fi
      ;;
  esac
done <"$changed"

if ((${#files[@]})); then
  printf '%s\0' "${files[@]}" | xargs -0 jsonvet --
fi
```

The first pattern list triggers a full scan even if the change removed a settings file or schema.
A change to `.gitattributes` can alter the checked-out bytes of paths Git does not list as changed.
Add any other settings, schema paths and local schema dependencies your checks use to that list.
The second list selects candidates by name. Skip any paths you would normally exclude before
adding them to `files`. Explicit paths bypass the [folder walk's ignore rules](#folders).
`xargs -0` batches the paths to fit system command-line limits. A failed batch still fails the job.

## Trunk Code Quality

Trunk can run jsonvet as a custom linter. Add this example to your existing
`.trunk/trunk.yaml`. If you already have a Python runtime enabled, keep that entry.

```yaml
runtimes:
  enabled:
    - python@3.14.4
lint:
  enabled:
    - jsonvet@4.1.1
  definitions:
    - name: jsonvet
      runtime: python
      package: jsonvet
      files: [json]
      commands:
        - name: lint
          run: jsonvet -- ${target}
          output: pass_fail
          success_codes: [0, 1]
```

Run `trunk check --filter=jsonvet --all` to check files Trunk classifies as JSON.
Trunk installs the pinned PyPI package and reports one pass or fail per file.
Exit code 1 is a lint failure. Exit code 2 means jsonvet could not run the check.

The example follows [Trunk's custom linter format](https://github.com/trunk-io/docs/blob/main/code-quality/overview/linters/custom-linters.md)
and the [community jsonvet definition in use at 3ware](https://github.com/3ware/trunk-code-quality-plugins/blob/7f030452217c8721f2e2b7770d80024b3c02d01f/linters/jsonvet/plugin.yaml).

## SARIF

`--format sarif` prints one SARIF 2.1.0 document instead of text lines:

```bash
jsonvet --format sarif -- package.json 'settings copy.json' > jsonvet.sarif
```

- Each problem is a result with its rule, severity, message and position. The position ends
  (`endColumn`, and `endLine` when needed) just past the problem's text. A problem between two
  characters, such as a missing `,`, has no end, and nor has a schema error. A file jsonvet cannot
  read is a result under the rule `unreadable`.
- Each rule includes its help text and a link to its section above.
- Runtime notices, such as a stale catalog cache, appear in tool notifications. With `--fix -`,
  notices stay inside the report on stderr.
- GitHub keeps only 5,000 results of a run with more than 25,000. So jsonvet writes the first
  25,000, and counts the rest in a tool notification and on stderr.

The exit status and `--max-warnings` work as with text, and no annotations are printed. On exit 2
or 101 the document may be cut off, so do not upload it.

### Code scanning

To upload to GitHub code scanning, run the CLI directly so the workflow can distinguish findings
from a failed report. This workflow checks JSON files under the checkout.

```yaml
name: Check JSON with jsonvet
on: push

jobs:
  jsonvet:
    runs-on: ubuntu-latest
    permissions:
      contents: read
      security-events: write
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - uses: astral-sh/setup-uv@07a047e608db84b3d8c06cd9a7c7dcc9c355c18e # v10.3.2
      - name: Run jsonvet and write SARIF
        id: report
        env:
          SARIF: ${{ runner.temp }}/jsonvet.sarif
        run: |
          status=0
          uvx --from 'jsonvet==4.*' jsonvet --format sarif . > "$SARIF" || status=$?
          if [ "$status" -le 1 ] && [ -s "$SARIF" ]; then
            echo 'ready=true' >> "$GITHUB_OUTPUT"
          fi
          exit "$status"
      - uses: github/codeql-action/upload-sarif@24c54180a607b1449ed407dd24f251e4e9147c8d # v4.38.3
        if: ${{ !cancelled() && steps.report.outputs.ready == 'true' }}
        with:
          sarif_file: ${{ runner.temp }}/jsonvet.sarif
```

The check still fails when it finds problems. The upload runs only when jsonvet completes
the report, with exit 0 or 1.

## GitLab Code Quality

`--format gitlab` writes a [GitLab Code Quality report](https://docs.gitlab.com/ci/testing/code_quality/#code-quality-report-format).
If your CI job already has jsonvet installed, add this job to `.gitlab-ci.yml`.
The hidden directory keeps the report out of the file walk.

```yaml
jsonvet:
  script:
    - |
      mkdir -p .jsonvet-report
      jsonvet_status=0
      jsonvet --format gitlab . > .jsonvet-report/gl-code-quality-report.json || jsonvet_status=$?
      if [ "$jsonvet_status" -gt 1 ]; then
        rm .jsonvet-report/gl-code-quality-report.json
      fi
      exit "$jsonvet_status"
  artifacts:
    when: always
    reports:
      codequality: .jsonvet-report/gl-code-quality-report.json
```

The report is a JSON array. Errors have severity `major` and warnings have severity `minor`.
Files must have UTF-8 paths inside the checkout, or inside the working directory when you run
outside Git. Use `--stdin-filename` to give standard input a path GitLab can match to a file.
Unchanged findings keep their fingerprint when their line numbers or severities change. The
fingerprint uses the path, rule, message and occurrence number within the file.

A completed check exits 0 or 1 and writes the full array. Usage errors are written to standard
error as text and can leave an empty or incomplete report. When fixing standard input, the
report goes to standard error and the fixed text goes to standard output. In that mode, runtime
notices such as a missing local schema or a stale catalog cache are omitted. Use `--format json`
or `sarif` to keep those notices.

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

## SchemaStore catalog

`jsonvet --schema-catalog bower.json` enables HTTPS downloads from SchemaStore. The language
server does not use this catalog. Checks without the flag and the language server stay offline
unless you opt into [document `$schema` downloads](#remote-schemas).

`--schema` takes precedence, then a matching `schemas` entry in the configuration, then a
document's local `$schema` declaration. The catalog is the fallback. A local declaration
keeps precedence even if its file is missing, and so does a `$schema` URL under a
[`remote-schemas`](#remote-schemas) prefix. Other document `$schema` URLs are never fetched.
Catalog patterns are read as SchemaStore writes them (minimatch style): without `/` they match
file names at any depth, others match the normalized path. `*` and `?` stop at `/`, `**/` matches
any number of directories including none, and `{a,b}` and `[a-z]` work. Matching is
case-sensitive. `--stdin-filename` supplies the path for standard input.
For JSON Lines, a matching schema checks each document separately.

The first matching entry wins. Downloads and redirects support only `https://schemastore.org`,
`https://www.schemastore.org` and `https://json.schemastore.org`. A matched entry on another
origin cannot be used. External `$ref` files and URLs remain unsupported, including in
downloaded schemas. A matched schema that cannot be used does not stop the run. That file is
checked without a schema, and a note names the reason: on stderr in text output, and in
`notes` in JSON output. Each such schema gets one note, which names the first file it matched.
Other files are checked as usual. The note leaves the exit code alone: 0, or 1 if other files
have errors. A schema from `--schema` or the configuration that cannot be used stops the run
(exit 2), and so does a catalog schema that takes the run past its 1,000 patterns (see
[JSON Schema limits](#json-schema-limits)). A local `$schema` file that cannot be used is a
schema error (exit 1).
For example, the current `package.json` schema references `prettierrc.json` and cannot be used
through the catalog. Supply a self-contained schema with `--schema` for such files.
No document text or local paths are sent to SchemaStore.

Catalogs and schemas stay fresh for seven days. If a refresh fails or returns unusable data,
jsonvet uses a usable stale copy and warns on stderr. Without a usable copy of the
catalog, the run stops with a usage error (exit 2). Without a usable copy of a schema, that
schema cannot be used, as above. A download that cannot be written to the cache is still used,
with a warning. Downloads allow three redirects and take at most 30 seconds each. After a
timeout, an unknown host or a connection error, jsonvet stops trying SchemaStore downloads for
the rest of the run. It uses cached copies and warns that it did not try to download them.
The catalog is limited to 4 MiB, 10,000 entries and 100,000 patterns; a schema is limited to
8 MiB. All schema validation limits below still apply.

The cache is under `$XDG_CACHE_HOME/jsonvet/schemastore` when `XDG_CACHE_HOME` is absolute.
Otherwise it uses `~/.cache/jsonvet/schemastore` on Linux, `~/Library/Caches/jsonvet/schemastore`
on macOS, or `%LOCALAPPDATA%/jsonvet/schemastore` on Windows. Each cache entry stores its URL,
download time and body; the URL must match before reuse. Writes replace entries atomically
after validation. Each write also deletes entries in that folder that were neither downloaded nor
used as a stale copy for four weeks.
Delete this directory to clear the cache.

## Remote schemas

To check files against the schema their `$schema` URL names, list the URL prefixes you trust in
your own config file (see [Configuration file](#configuration-file) for where it is):

```toml
remote-schemas = ["https://schemas.example.com/", "https://example.org/app.schema.json"]
```

A prefix ending in `/` allows every URL below it. Any other prefix allows only that URL. Each
prefix must be an HTTPS URL with no user name, query or fragment. Dot segments, also escaped or
with a `;` parameter such as `..;`, escaped path separators, `%25` and `%00` are not allowed. A
URL must use the same host and port, so `https://schemas.example.com.other.test/` does not match
the first prefix; `:443` is the same as no port. Every redirect must stay under a prefix too. A
redirect to a path-relative location, such as `v2.json`, is not followed.

A file named with `--config` may hold `remote-schemas` as well. A project's `jsonvet.toml` or
`pyproject.toml` may not: that is a usage error (exit 2), so a cloned repository cannot make
jsonvet contact a host. The prefixes hold for the whole run, also for files that take a project's
config file. `--no-config` disables document `$schema` downloads. To disable SchemaStore
downloads too, omit `--schema-catalog`.

A file's top-level `$schema` URL under a prefix is checked like a local `$schema` path. It comes
after `--schema` and the config file's `schemas`, and before the SchemaStore catalog. The fragment
is dropped. A `$schema` inside a JSON Lines record does not select a schema. External `$ref`s
are not supported. If jsonvet cannot use the schema, it reports a note and checks the file without
it. As with a local `$schema` path, diagnostics do not quote the selected schema's contents.

Downloads have the same limits, stale-copy fallback and seven-day cache as the catalog, in a
`remote` folder beside the `schemastore` one. Without an absolute cache home, jsonvet checks
the file without its remote schema and reports a note. In a CLI check, a connection error,
timeout or unknown host stops further document `$schema` requests to that HTTPS origin for the
rest of the run. It does not affect other origins or SchemaStore lookups. jsonvet sends the
schema URL, not the rest of the document or any local paths.
A run downloads at most 32 remote schemas. Cached copies do not count. Past that, a file whose
schema has no usable cached copy is checked without it, with a note, as for any unusable schema.
Notes, reports and logs show a schema URL without its user name, query or fragment, which may
hold a token. `--inspect` shows it the same way and does not download it.

The language server checks against the cached copy, if it can use it, without waiting for a
download. It refreshes missing, stale or unusable copies one at a time, with up to eight URLs
waiting.
If the queue is full, the server retries when the next download finishes, as long as an open
file still needs the schema. It checks its current allowlist before each download and logs
failures. It tries a URL again a week after its last try, or after a settings file, a local schema
or a workspace folder changes, but not before. It downloads at most 32 schemas per session, not
counting failed downloads, and logs once when it reaches that limit.
After a successful download, it rechecks only open files that select that URL.

## JSON Schema limits

These limits apply to every schema: from `--schema`, a config file, a file's `$schema` or the catalog. Why each one
exists is in [design.md](design.md#--schema).

- **Which schema.** `--schema` applies to every file. Without it, a file takes the schema of the
  last matching `schemas` entry in its config file. Without one, jsonvet looks for `$schema` in
  the file's top-level object. A local path is relative to the file's folder. A URL must match a
  [`remote-schemas`](#remote-schemas) prefix. A fragment, as in `s.json#`, is dropped. A
  `$schema` in JSON Lines or a `$schema` path to a missing file is skipped. For a missing file,
  a note on stderr names the path once, however many files name it, and the exit code is
  unchanged. A schema under `node_modules` may not be installed in CI. With
  `--require-schema-files`, each such file has a schema error at the `$schema` value instead,
  so a typo fails the run (exit 1). A `$schema` file that exists but cannot be read or used is
  a schema error at the `$schema` value. A schema named by `--schema` or a config file that is
  missing or cannot be used is a usage error (exit 2).
- **Inside the project.** A local schema named by `$schema` or by a config file the search finds must
  be inside the checked file's own project: the folder where the [config
  search](#configuration-file) stops. jsonvet refuses any path that is absolute, has a drive or network prefix such as
  `C:\x` or `\\host\share`, climbs out with `..`, or leads out through a symlink. This holds on
  every OS and whether or not the file exists. Here `\` separates folders on every OS, so
  `sub\..\..\x.json` is refused on Linux and macOS too. For a `$schema`, that is a schema error at its value.
  For a config file entry, it is a usage error at the entry.

  Errors from such a schema quote nothing from it, since the file may not be yours to show. They
  name the keyword and, where jsonvet can tell, its place, as in
  `value fails "enum" (the schema s.json:3:11)`, with the schema's path from the working
  directory. That hides `const` and `enum` values, patterns,
  the property names `required` and `dependentRequired` ask for, the limits of `minimum`,
  `maxLength` and the like, and the schema under `not`. The checked
  file's own keys and values, type names and format names may still show.

  `--schema`, `--config FILE` and your own config file may name a schema anywhere, and their
  errors quote it. So on pull requests, do not pass `--config` a file the pull request can change:
  it could name any file on the runner, and parts of it could show in the log
  ([0012](decisions/0012-schema-paths-stay-in-the-project.md)).
- **Severity.** Schema errors are always errors. `--error`, `--warn`, `--ignore` and the config
  file do not take `schema` (exit 2).
- **Errors.** A document lists at most 100 schema errors: the first 100 jsonschema finds, printed
  in file order. If there are more, a line `... and more schema errors in this document` follows
  at the document's start, with no count. SARIF and JSON leave that line out.
  `additionalProperties` gives one error per key it does not allow.
- **Messages.** Each message ends with the value's JSONPath, and is cut at 200 bytes. The wording
  comes from the jsonschema crate and may change between releases. The rule id and the position
  are stable.
- **Depth.** With a schema, a file nested deeper than 512 levels is a syntax error. A file with a
  syntax error gets no schema errors.
- **Values.** Each line of a JSON Lines file is checked on its own. `NaN`, `Infinity` and numbers
  past a double's range have no JSON Schema value, so a document that holds one is reported once
  and not checked. So is an object with two keys that differ only in lone surrogates, since both
  become U+FFFD.
- **Memory.** jsonvet holds one document's values at a time: 2 to 16 times its size, the most for
  a file of small numbers. A JSON Lines file holds one line's values, or one per thread, and each line
  with errors adds about 700 bytes. When only `items` checks a top-level array's elements, or only
  `properties`, `patternProperties` and `additionalProperties` check a top-level object's members,
  jsonvet checks one element or member at a time. Otherwise jsonschema holds every error in the
  document at once: about 420 bytes each, and more for one that holds part of the schema, such as
  an `anyOf` error. A file checked against its own `$schema` counts the same as one checked with
  `--schema`. It may also be held while the other threads read their files, one file per thread.
- **Document size.** A single JSON or JSON5 document more than 4 GiB long is reported as not
  checked, since the values keep their places in 32 bits counted from the document's start. It
  would also take tens of gigabytes to check. A JSON Lines file can be any size: each line counts
  from its own start.
- **Regexes.** A pattern with a back-reference or lookaround may backtrack 5,000 times per string.
  A string or key that needs more, where the pattern decides the result, is an error saying the
  pattern could not be checked. A document that also has an error either way reports only that
  one. A schema with more than 1,000 different patterns, or a pattern that takes more than 2 MB
  compiled, cannot be used. The schemas one run reads may also hold no more than 1,000 patterns
  between them, each schema's different patterns counted on their own. The schema that goes past
  that is a usage error (exit 2) wherever it was named, and the run stops. The largest pattern in
  SchemaStore takes 715 KB, its schema has 457 patterns, and SchemaStore's 43 schemas with the
  most patterns hold 994 between them.
- **The schema file.** It may be in any dialect. Its `$schema` picks the draft, from draft 4 to
  2020-12. If jsonvet cannot read or use the schema, the [source of the schema](#json-schema-limits)
  determines how jsonvet reports the error. A schema is unusable in these cases:
  - a `$ref` to another file, or to nothing in the file, even one nothing uses. A `$ref` resolves
    as jsonschema resolves it, against the base the `$id`s above it set;
  - nesting deeper than 128 levels, where each `$ref` followed counts as a level;
  - more than 5,000,000 objects and arrays with each `$ref` replaced by what it points at, every
    time it is followed, and every value in each `enum` and `const`. Beside
    `unevaluatedProperties` or `unevaluatedItems`, the schemas that apply to the same value
    (`allOf`, `anyOf`, `oneOf`, `if`, `then`, `else`, `dependentSchemas` and `$ref`s) count
    twice. SchemaStore's 1.6 MB `azure-pipelines.json` comes to about 3,210,000.

  A `$ref` back to a schema it is inside, as in `{"items": {"$ref": "#"}}`, is recursion and is
  fine.

## Coming from check-json5

Install and run `jsonvet` in 4.0. Existing `check-json5` releases stay on PyPI.

- In pre-commit or prek, use the repository and revision from the
  [hook quick start](../README.md#pre-commit-or-prek-hook). Change `id: check-json5` to `id: jsonvet`.
- Replace `--strict GLOB` with `--dialect json:GLOB`. For example, use
  `args: [--dialect, 'json:package.json']` in a hook.
- Replace `--strict '!GLOB'` with `--dialect 'auto:GLOB'`. For example, use
  `args: [--dialect, 'auto:fixtures/*.json']` to restore automatic detection for those files.

See [the contract with 1.4](design.md#the-contract-with-14) for differences in diagnostics and
file detection.
