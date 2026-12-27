# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this
project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html). Bump the minor
version for a new option or output, the patch version for a fix, and the major version for a
breaking public contract.

## [Unreleased]

### Upgrade notes

- **Changed diagnostic counts.** jsonvet can now report up to 100 syntax errors per file instead
  of one, so text and machine reports can hold more diagnostics ([syntax](docs/usage.md#syntax)).
  The number of diagnostics after the first syntax error is outside the semver contract. The first
  diagnostic, the verdict, the exit code and the JSON `schema_version` stay the same.
- In the Rust library, `check` returns up to 100 `Rule::Syntax` problems. To stop at the first,
  as 4.1 did, set `Config::new(dialect).max_syntax_errors(1)`, which is now public.
- `--list-rules` and `--explain` with a `--format` other than `text` now exit 2. They read the
  flags after them, so a bad value or an unknown flag, such as `--list-rules -q`, exits 2 too.
  Before, they printed text and exited 0. A repeated `--explain` uses the last one. With both
  flags, the rules are listed, unless `--explain` names an unknown rule.

### Added

- `jsonvet --diff` and `jsonvet fmt --diff` print what `--fix` or `fmt` would change as a unified
  diff that `patch -p0` applies, and write nothing. They exit 1 when a file would change
  ([Preview fixes](docs/usage.md#preview-fixes), [formatting](docs/format.md#options), ADR 0024).
- `jsonvet --inspect FILE` shows whether jsonvet discovers or excludes a file, and which
  dialect and schema it would use. It makes no writes or network requests
  ([Inspect a file](docs/usage.md#inspect-a-file)).
- Color follows `CLICOLOR_FORCE` (on unless it is `0`), `CLICOLOR=0` and `TERM=dumb` (off). The
  order is `--color`, `NO_COLOR`, `FORCE_COLOR`, `CLICOLOR_FORCE`, then `CLICOLOR=0` and
  `TERM=dumb` ([Output](docs/usage.md#output)).
- `remote-schemas` in your own config file lists HTTPS URL prefixes a file's `$schema` may be
  downloaded from, for the CLI and the language server. A project's config file cannot set it,
  external `$ref`s stay unsupported, and the language server downloads in the background
  ([Remote schemas](docs/usage.md#remote-schemas), ADR 0023, #374).
- `jsonvet lsp` completes property names and enum values from local schemas as you type. Hover
  over a property name to see its title and description. Both work offline
  ([Editors](docs/editors.md)).
- `jsonvet fmt` sorts object keys with `sort-keys = true` in `[format]` or a `per-file-format`
  entry. Keys at every depth sort by code point. A comment above a key or at the end of its line
  moves with it, and the comments before the first key and after the last stay where they are.
  `--fix` and range formatting do not sort ([sort-keys](docs/format.md#sort-keys)).
- [Editors](docs/editors.md#zed) shows how to set up Zed.

### Changed

- The playground shows every syntax error it finds, not only the first, with a note that after
  the first it looks only for more syntax errors. On large texts it redraws only the rows that
  changed, so a keystroke in a 5,000-line text touches a few nodes instead of about 20,000.
- A folder walk drops the files jsonvet does not check by their name, before it looks up ignore
  rules and settings for them: on a folder of 2,000 other files and 20 JSON files, a run takes a
  fifth of the instructions. `--schema-catalog` matches a file against the SchemaStore patterns
  in a third of the instructions.
- In the language server, quick fixes come with their edits, and only the action that fixes
  everything is resolved on demand. Code actions on the same text reuse the first one's scan, so
  a second request on a large file costs about a quarter less, or almost nothing when the editor
  resolves fixing everything on demand.
- The language server keeps the compiled local schemas of open files until the schema file or
  the config file that applies to it changes, so an edit no longer reads and compiles the
  document's `$schema` again. With an 84 KB SchemaStore schema, each edit costs 0.6 million instructions instead of
  23 million. The first code action on new text reuses the config and problems the diagnostics
  found, and resolving "fix all" reuses that text's fixes.
- I-JSON strings with text past ASCII check faster: the check looks ahead for a raw
  noncharacter instead of stopping at every such byte. CJK text is 55% faster, strings.json 8 to
  9% and twitter.json 11%; other dialects are unchanged.
- A run over many small files is 2.4% faster: the results of the files checked in parallel are put
  in order in place, without a sort.

### Removed

- The Python bindings, which were built from source only and never published. To check text
  from Python, pass it on [standard input](docs/usage.md#standard-input) to
  `jsonvet --format json --dialect json --no-config -` and read its [JSON output](docs/usage.md#json).

### Fixed

- `jsonvet fmt` reads every config file before it writes any file. An error in one config file
  used to stop the run with exit 2 only after the other files had been rewritten, and nothing
  named them ([Configuration file](docs/usage.md#configuration-file)).
- `--fix` and `jsonvet fmt` refuse a file you cannot write, such as mode 0464 owned by you, with
  "the file is read-only". Only a file no one could write was refused; the rename replaced the
  rest ([Options](docs/format.md#options)).
- The unknown-key error for a config file lists `remote-schemas` among the keys it expects.
- Key sorting leaves an object in its order if sorting it could move a suppression away from the
  problem it hides or make it hide a different one. The rest of the file is still formatted and
  sorted, and `jsonvet fmt` and the language server say which object kept its order. A file
  is still left unchanged when sorting would put a suppression that hides nothing in front of a
  problem ([sort-keys](docs/format.md#sort-keys)).
- `jsonvet fmt` and the language server now read `.editorconfig` sections whose glob holds a
  path, such as `[src/**.json]` or `[docs/*.json]`. They were skipped, so their settings did not
  apply. `indent_size = tab` with `indent_style = space` takes `tab_width`
  ([Formatting](docs/format.md)).
- `jsonvet fmt` piped into a reader that closes early, such as `| head`, no longer fails with
  "cannot write output: broken pipe" and exit code 2. It returns the verdict so far, as `check`
  does.
- `--schema-catalog` reads SchemaStore's `fileMatch` patterns as SchemaStore writes them. `*` and
  `?` no longer match `/`, so `**/manifests/?/*/*.yaml` no longer picks a schema for a file
  deeper than the pattern. `{a,b}` alternates, and `**` inside a name, as in `bucket/**.json`,
  means `*`. Patterns without `/` still match the file name at any depth, and the first matching
  entry still wins ([SchemaStore catalog](docs/usage.md#schemastore-catalog)).
- Remote schemas: notes, reports and logs show a schema URL without its query, fragment or user
  name. A run downloads at most 32, the cache drops entries not downloaded for four weeks, `:443`
  matches a prefix without a port, `..;`, `%25` and `%00` never match, and a path-relative
  redirect is refused as such ([Remote schemas](docs/usage.md#remote-schemas)).
- GitHub Action: a glob in `files` that also matches a file in a submodule or outside the
  checkout still skips the files git ignores. One such file turned the check off for the whole
  step, so `node_modules` was checked. When git cannot say what it ignores, the step warns.
- GitHub Action: a job with `container:`, where another user owns the checkout, works. git refused
  the checkout with "detected dubious ownership", so the default `files` failed and a glob matched
  ignored files. The step trusts the workspace folder for its own git calls only. This needs git
  2.38 or later, or Ubuntu 22.04's git; with an older one the step names the reason.
- GitHub Action: the default `files` leaves out the files a sparse checkout did not write. They
  failed the step with "no such file".
- GitHub Action: when git cannot list the files, the step fails with exit code 2. It passed with
  nothing checked.
- GitHub Action: the default `files` needs the workspace to have its own checkout. In a workspace
  that is a folder of a larger repository, the step now fails with exit code 2, and a glob in
  `files` works but no longer skips ignored files.
- GitHub Action: `sarif` creates the folder of its path. A missing one failed with "the sarif input
  needs jsonvet 3.0.0 or later".

### Security

- Before the release is drafted, every file on it must verify against its build provenance from
  `release.yml` for the release tag: archives, wheels, VS Code packages, the SBOM and
  `SHA256SUMS`, and the archives and wheels against their SBOM attestation too. Before, only
  the archives and wheels were checked, against provenance only and not against the tag.
- GitHub Action: on Windows, a glob in `files` no longer runs a `git.exe` at the top of the
  checked-out repository. The step's git calls no longer run the repository's
  `core.fsmonitor` command. In a workspace without a `.git`, such as an unpacked tarball, they no
  longer take files that a pull request lays out like a `.git` folder for the repository.

- The language server marks each quick fix as preferred and names the diagnostics it fixes, so
  VS Code's Auto Fix (`Shift+Alt+.`) applies it ([VS Code](editors/vscode/README.md#formatting)).
- The language server answers a request the editor already cancelled with an error instead of
  computing it, and a request on a document that changed after it with `ContentModified`.
- The language server ignores, and logs, a document change that names a range: it takes whole
  texts only, and took such a fragment for the whole document.
- On Windows, the language server checks, fixes and formats files on a network share
  (`\\server\share`). It skipped them.
- The language server tries a remote schema download again a week after its last try, or after
  a settings file, a local schema or a workspace folder changes. It tried each URL once per session, so a download
  that failed while offline stayed failed until the editor restarted
  ([Remote schemas](docs/usage.md#remote-schemas)).

## [4.1.1] - 2026-12-01

### Fixed

- The VS Code extension names a `jsonvet` older than 3.4.0, which has no language server, and
  says how to upgrade it, instead of restarting it five times with a connection error. This
  happens with the package that has no jsonvet of its own, or with `jsonvet.path`
  ([VS Code](docs/editors.md#vs-code)).
- The VS Code Marketplace serves each platform the extension package with its own jsonvet. For
  4.1.0 it served only the package that runs jsonvet from `PATH`, so the extension said jsonvet
  was not found unless it was installed. The Marketplace no longer gets that package; Open VSX
  and the GitHub release still do.

## [4.1.0] - 2026-11-30

### Added

- `--format jsonl` writes JSON Lines: a record for each problem, in the same shape as a
  `--format json` diagnostic, a record for each file once it is reported, and a last summary
  record with the counts and the exit code. Records are flushed after each file, so a run that
  is stopped keeps what it reported, and an error that ends the run is a summary record too
  ([JSON Lines](docs/usage.md#json-lines), #290).
- `--require-schema-files` reports a `$schema` that names a local file that does not exist as a
  schema error at the `$schema` value, so a typo fails the run. By default it is still a note
  ([JSON Schema limits](docs/usage.md#json-schema-limits)).
- The VS Code extension is published to the VS Code Marketplace and Open VSX with each release,
  as `simonvanlierde.jsonvet`, and has an icon. On Windows, macOS and Linux (x64 and arm64, Alpine
  included) it comes with its own jsonvet, so it works without installing anything; the
  `jsonvet.path` setting still wins. When `jsonvet` is not found, the language client
  still reports that it couldn't create a connection, and the extension then says that jsonvet was
  not found, how to install it, and offers to open the `jsonvet.path` setting.

### Changed

- With `--schema-catalog`, a matched schema that cannot be used no longer stops the run with exit 2:
  that file gets a note and is checked without a schema, and other files carry on. A catalog that
  cannot be loaded still exits 2, and so does a catalog schema that takes the run past 1,000
  patterns. A cached schema less than a week old that loaded before but fails this run's limits is
  not downloaded again, and the note says why its cached copy cannot be used instead of giving a
  download error. A schema that never loads, such as one with an external `$ref`, is not cached,
  so it is still downloaded on every run.
- A file whose `\u` escapes spell no letter of `$schema`, such as text with every accent
  escaped, is no longer read twice to look for one: 22% faster than 4.0 on 48 MB of such text.
- Cached SchemaStore schemas have new file names that stay the same across Rust versions, so
  `--schema-catalog` downloads each one once more after the upgrade, and the first run after it
  needs the network. The old cache files are left behind; delete them to free the space.
- `--error syntax`, `--warn syntax`, `--ignore syntax`, and `syntax = "error"`, `"warn"` or
  `"off"` in a settings file now exit 2 like the other always-an-error rules, instead of being
  accepted and ignored. Remove such a setting: it never had an effect.
- `--format gitlab` refuses standard input without `--stdin-filename` with exit 2, as it refuses
  other paths outside the checkout, instead of reporting a file called `-`. Pass
  `--stdin-filename` with the file's path in the checkout.

### Fixed

- The notes in `--format json` and SARIF no longer start with the stderr label `note:` or
  `warning:`.
- An unusable SchemaStore schema with several unresolvable `$ref`s names the same one on every run.
- `--fix --unsafe-fixes` no longer drops a duplicate key whose removal moves a suppression comment
  onto another line, which a second run then changed again.
- The help for the exit status names a failed write of the output, and says that `fmt -` on a
  syntax error writes nothing to standard output, while `--fix -` copies the input there.
- Language server formatting and fix-all edits no longer start or end between the CR and LF
  of a line ending. Editors moved such a position to the line end, so an edit could delete
  the line break, which turned the next line into part of a comment, or do nothing.
- Two uses of the Action in one job no longer share a download folder, so the second installs
  its own wheel, not the first one's.
- With `sarif` set, a bad `args` input or `jsonvet.toml` (exit 2) now points at those, not at
  the jsonvet version.
- A glob in the `files` input skips files git ignores, such as `node_modules`, as jsonvet does for
  a folder. A file named in full is still checked.
- `--format sarif` names a file outside the working directory by its absolute `file://` URI
  instead of a `../` path under `%SRCROOT%`.
- `--fix` and `jsonvet fmt` keep the file's owner and group when run as root over another user's
  file, and its group when run by another member of that group.
- A JSON5 `$schema` key with an escaped letter that stands for itself, such as `"$schem\a"`,
  picks its schema, as `"$schema"` does.
- A `$schema` path that starts with a quote and then reads like a URL, such as `'https:x.json`, is
  used as a path. Before, the file was checked without its schema and without a note.
- The playground keeps your text and its dialect when you try a sample, refuses a dropped file
  that is not valid UTF-8, waits for a pause before checking large text again, and names the first
  problem on narrow screens.
- Docs search for install, SARIF and GitLab lands on their instructions, and the hook quick start
  and the code-scanning example run as shown.

### Security

- The Action decides from the `version` it asked pip for, not the wheel's file name, whether to
  skip the attestation check. Before, a package index could serve a wheel named
  `jsonvet-3.0.9-*.whl` for `version: latest` or `@v3`, and it was installed unchecked. Only a
  `version` that no release from 3.1.0 on matches, such as `3.0.0` or `3.0.*`, skips the check.
- The Action accepts only an attestation made by `release.yml` for a `v*` tag, not for a branch.

## [4.0.0] - 2026-11-28

Update scripts that read `--format json` to check `schema_version == 2`. See the
[JSON migration example](docs/usage.md#json) for scripts that read both layouts.
Replace the `check-json5` package, command and hook ID with `jsonvet`. Replace
`--strict GLOB` with `--dialect json:GLOB` and `--strict '!GLOB'` with
`--dialect auto:GLOB`. See [the migration guide](docs/usage.md#coming-from-check-json5).

### Changed

- **Breaking, JSON report.** `--format json` reports layout version 2 as `schema_version`
  ([JSON schema](docs/json-output.schema.json)).

### Removed

- **Breaking.** The `check-json5` command, hook ID and `--strict` option are gone.
  New releases go to PyPI as `jsonvet` ([migration](docs/usage.md#coming-from-check-json5)).

### Added

- JSON Schema diagnostics in `--format json` can include a normalized JSONPath to the value
  ([JSON output](docs/usage.md#json)).

- With `--format json`, a usage error or a `--schema` that cannot be read or used prints a JSON
  document with `errors` instead of a message on standard error. The exit status stays 2
  ([JSON](docs/usage.md#json)).
- A first-line JSONC modeline in a `.json` file selects JSONC when dialect detection is automatic
  ([dialects](docs/usage.md#dialects)).
- Use `--format gitlab` to write a GitLab Code Quality report
  ([example](docs/usage.md#gitlab-code-quality)).
- Set `jsonvet.maxProblems` in VS Code to limit diagnostics sent per file. Quick fixes remain
  available for findings above the limit ([editor guide](docs/editors.md)).
- Build the separate [Python bindings](https://github.com/simonvanlierde/jsonvet/blob/v4.0.0/crates/jsonvet-python/README.md) from source to check
  strings in Python with the Rust parser.
- The docs show [where JSON parsers disagree](docs/parser-disagreements.md) and
  [how to run jsonvet in Trunk](docs/usage.md#trunk-code-quality).
- `--help` ends with three example commands.

### Fixed

- JSON usage errors respect option values and file names that look like `--format` options.
- VS Code reads the built-in JSON validation setting at window scope and applies settings
  changes made while the language server starts.
- The playground, docs search, and conformance matrix work better on small screens and
  restore keyboard focus when leaving a dialog or matrix detail.
- With `--fix` on standard input, configuration errors leave standard output for fixed text.
  A failure after diagnostics start no longer appends a second JSON document on standard error.

## [3.5.1] - 2026-11-16

### Added

- The docs pages have a search dialog, which finds a heading or text on any page and jumps to its
  section. Press `/` to open it. It needs script; without it the pages work as before
  ([ADR 0019](docs/decisions/0019-docs-on-starlight.md)).
- Every docs page has Open Graph and Twitter card tags, and the site has a 404 page.

### Changed

- The docs site is built with Starlight and Pagefind, with a sitemap, and the docs pages run under
  a content security policy that lists the hash of each inline script. The playground keeps its
  stricter policy ([ADR 0019](docs/decisions/0019-docs-on-starlight.md)).
- The playground shows its heading, and opens the "Use this check" section by default on screens
  860 px wide and up.
- The playground's words are plainer. The verdict says whether the text parses or a rule found a
  problem, and what the hook and CLI do; each dialect shows its counts in words and where
  checking stops; a byte order mark's note says why only some dialects flag it. A line under the
  heading says it replaces check-json5 and links to the hook snippet, one line names the dialect
  of `tsconfig.json` and `package.json`, and the sample's empty state asks for your file. The
  verdict's position on the right and the second paste hint are gone.
- The playground opens with its heading. The file's name, its line count and "Copy link to this
  text" sit above the editor, the timing sits beside the verdict, and the 2.7 MB file is one of
  two sample buttons. The footer says only that the text is checked in your browser and never
  sent, and the version is in the footer line. Short lines of prose stay on one line on a wide
  screen. The separate line about which dialect common files are is gone, folded into the dialect
  hints, and so are the six-dialect timing and the hook note for JSON5; the notes and verdict
  lines are shorter.
- The conformance matrix page lists what each mark means as a list, and its details stay in view
  beside the table.

### Fixed

- The schema catalog accepts a response of exactly the size limit, where it refused one a byte
  under it, and a response over the limit still reports `catalog.too-large`.
- `CITATION.cff` names one licence, `Apache-2.0`, so Zenodo can read it again. A list or an `OR`
  expression made it fail with "Citation metadata load failed", so 3.4.0 and 3.5.0 have no DOI
  record. The repository stays `MIT OR Apache-2.0`.

## [3.5.0] - 2026-11-15

### Added

- `fill-numbers = true` in `[format]` or `per-file-format` puts as many numbers on each line as
  fit in an array of numbers only, as Prettier does. An array with a comment or a blank line in it
  keeps one number per line. Off by default ([fill-numbers](docs/format.md#fill-numbers)).
- The GitHub release holds its attestations as `jsonvet.intoto.jsonl`, for
  `gh attestation verify --bundle` without fetching them from GitHub. The binaries and the jsonvet
  wheels also get an attestation of the SBOM, `jsonvet.cdx.intoto.jsonl`
  ([verifying a release](SECURITY.md#verifying-a-release)).
- The Linux and macOS binaries, in the wheels and the GitHub release archives, embed their
  dependency list, so `cargo audit bin jsonvet` and other scanners can check an installed binary
  ([verifying a release](SECURITY.md#verifying-a-release)).
- The check-json5 package ships its licence files.
- The docs are published as pages at <https://simonvanlierde.com/jsonvet/docs/>.
- A conformance matrix page on the site shows how each parser treats the same files in five JSON
  dialects, with a detail page per file and per parser.
- The social card is redesigned.

### Fixed

- In the playground, formatting a text nested more than 128 levels deep gives an error instead of
  a stack overflow that traps the page's WebAssembly module.
- `jsonvet --fix -` exits 2 when it cannot write to stderr, instead of aborting.
- In the language server, `codeAction/resolve` returns the same edits as the list of quick fixes,
  also for a fix with several edits, such as mixed line endings.
- A glob that starts with `./` or ends with `/`, such as `files = "./c.json"` or
  `exclude = ["gen/"]`, matches the path it names: globs are normalized as paths are. It matched
  nothing before, so a `dialects` entry with `./c.json` left the file in its default dialect.
- `--fix` and `jsonvet fmt` on Unix create the temporary file with the file's permissions, so the
  new text of a file only its owner may read is never readable by others, even for a moment or in
  a temporary file a killed run leaves behind.
- A folder walk checks a file whose name is not UTF-8, such as `c<0xff>.json`, by its extension.
  It skipped such a file and exited 0. `Dialect::for_path` now matches the name's bytes.
- A folder walk no longer hangs on a FIFO at a nested repository's `.git/info/exclude`, or aborts
  on a link there to `/dev/zero`: it stops with a usage error, as for `.gitignore`. The walk now
  reads `.gitignore`, `.ignore` and `info/exclude` itself, with the type checked on the open file,
  so a file swapped for a FIFO after the check cannot hang it either.

### Changed

- The help link under each diagnostic, the `url` in JSON output, the SARIF `helpUri` and
  `informationUri`, and the package `documentation` field point at the published pages on
  simonvanlierde.com, not at files on GitHub.
- The Linux glibc wheels are built for `manylinux_2_28`, not `manylinux2014`, so they need glibc
  2.28 or newer (Debian 10, Ubuntu 20.04, RHEL 8). RHEL 7, Amazon Linux 2 and Ubuntu 18.04 fall
  back to the source distribution, which needs Rust. The musllinux wheels are unchanged.
- Checking executes 4 to 8% fewer instructions on most files and a quarter fewer on files of
  short numbers.
- `--fix` takes about a quarter less memory on a large file: only `--unsafe-fixes` keeps where
  each object member is. `jsonvet fmt` no longer allocates for each array and object, and
  `--schema` on JSON Lines no longer allocates for each line.
- **Breaking** (library): `fix` and `try_fix_at` are gone. `try_fix` takes a fourth argument,
  `only`: `None` applies every fix, `Some(offsets)` just the fixes at those offsets. For the old
  `fix`, call `try_fix(text, &config, unsafe_fixes, None).ok()`. All three were hidden from the
  docs and outside the semver contract, but crates.io users of 3.4.0 could call them.

## [3.4.0] - 2026-11-11

### Added

- `per-file-format` overrides indent, width, JSON5 normalization and bracket spacing for files
  matching a glob. Matching entries apply after `[format]` in file order, in both `jsonvet fmt`
  and the editor ([format settings](docs/format.md#settings)).
- `--schema-catalog` selects schemas by file name from SchemaStore. It enables HTTPS downloads
  explicitly and caches them for seven days. When a refresh fails, it uses the stale copy and
  warns. After a network failure, the rest of the run downloads nothing.
  Local schema choices still win. Only SchemaStore-hosted, self-contained schemas are supported
  ([catalog](docs/usage.md#schemastore-catalog)).
- In JSONC, JWCC and JSON5, a comment such as `// jsonvet-ignore duplicate-key` turns a rule off
  for the next line that starts with a token. Name more rules with commas, and give a reason after
  ` -- `: `// jsonvet-ignore duplicate-key -- kept for the old client`. The new
  `unused-suppression` rule, a warning in those dialects, reports a suppression that hides nothing,
  names an unknown rule, names a rule that is always an error or is about the whole file, or
  repeats a rule for the same line, so stale ones don't pile up ([unused-suppression](docs/usage.md#unused-suppression)).
  With `--fix --unsafe-fixes`, a duplicate key keeps all its copies when one of them is
  suppressed, or when dropping one would change a line a suppression applies to. `jsonvet fmt`
  leaves a file unchanged when formatting would change which problems a suppression hides
  ([formatting](docs/format.md#what-it-does)).
- `per-file-rules` in `jsonvet.toml` sets rule severities for the files a glob matches, such as
  `per-file-rules = [{ files = "legacy/*.json", duplicate-key = "ignore" }]`. It works in every
  dialect, also JSON, I-JSON and JSON Lines, where no comment can turn a rule off. Matching entries
  apply after `rules` and in order, and the command line still wins
  ([configuration file](docs/usage.md#configuration-file)).

- JSON reports have an optional top-level `notes` array, and SARIF reports list the same notices as
  tool notifications: a missing schema, or a stale or unwritable catalog cache
  ([JSON](docs/usage.md#json), [SARIF](docs/usage.md#sarif)).
- `jsonvet lsp` runs a language server on standard input and output. It shows each open file's
  problems as you type, checked with the settings and schema a `jsonvet` run would use for that
  file, offers the safe fixes as quick fixes and as one `source.fixAll.jsonvet` action, and formats
  a file as `jsonvet fmt` does. Formatting a selection changes only the text inside it. It works in
  any editor with a Language Server Protocol client; [editors](docs/editors.md) shows VS Code,
  Neovim and Helix.
- A VS Code extension in `editors/vscode`, a thin client for `jsonvet lsp`. It runs `jsonvet` from
  `PATH` or the `jsonvet.path` setting. In JSON and JSONC files it leaves syntax errors and
  duplicate keys to VS Code's own JSON validation while that is on, so none shows twice
  ([extension README](editors/vscode/README.md)). It adds the JSON5 and JWCC languages, which VS
  Code lacks. It is not on the Marketplace yet.

### Changed

- `jsonvet lsp` now starts the language server: `lsp` as the first argument is a subcommand, as
  `fmt` is. To check a file named `lsp`, pass `./lsp`.
- The license is now `MIT OR Apache-2.0`, was MIT. This is the Rust convention: Apache-2.0 adds a
  patent grant, and every MIT grant stays. The crates, the wheels and the release archives carry
  both texts as `LICENSE-MIT` and `LICENSE-APACHE`.

### Fixed

- A file swapped for a FIFO between jsonvet's check of its type and the read no longer hangs the
  run: the type is checked on the open file, and on Unix opening a FIFO does not wait for a
  writer. This holds for checked files, `jsonvet.toml` and `--schema` files.
- Catalog selection uses the fixed text, so replacing a duplicate `$schema` with
  `--fix --unsafe-fixes` gives the same result as checking the saved file.
- Runtime notes stay inside JSON and SARIF reports when `--fix -` writes diagnostics to
  standard error, so missing schemas and stale catalog caches cannot corrupt the report.
- The language server checks open documents again when a local schema changes, and updates
  schema watches as documents open, change and close. Missing schemas stay watched through
  deletion and recreation. Config searches and schema paths stay inside each workspace folder;
  a file outside the workspace uses its own folder.
- Editors without lazy code-action resolution list quick fixes without reparsing the document
  for each one. Selecting many playground fixes also avoids repeated searches through the selection.
- Duplicate-key diagnostics with distant first occurrences no longer repeatedly scan the same
  text for UTF-16 positions in the playground and language server.
- The playground's dialect controls and installation snippets fit narrow screens without
  widening the page.
- Rule settings reject `unreadable` with the same explanation as `schema`: both are always errors.
- `--fix --unsafe-fixes` takes the line ending from the text it keeps, not from a dropped duplicate
  member, so it gives the same text as the playground's one-at-a-time fixes.

## [3.3.1] - 2026-11-02

### Fixed

- `--fix` on standard input with `--format json` or `sarif` no longer adds the `fixed N problems`
  line after the report on standard error, so standard error parses as JSON
  ([fixing](docs/usage.md#fixing)).
- The GitHub Action's description is short enough for the GitHub Marketplace again, so the
  release is listed there.

## [3.3.0] - 2026-11-01

Most users need no change. Check this if it applies to you:

1. A new rule, `mixed-line-endings`, is on by default as a warning, so a run with
   `--max-warnings 0` now fails on a file that mixes LF, CRLF and lone CR line endings. Run
   `jsonvet --fix` to make them match, or turn the rule off with `--ignore mixed-line-endings` or
   `rules = { mixed-line-endings = "ignore" }` in `jsonvet.toml`.

### Added

- A `mixed-line-endings` rule warns once per file about the first line ending that differs from
  the file's first one (LF, CRLF or a lone CR), and `--fix` rewrites them all to that one. In
  JWCC a lone CR does not end a `//` comment, so there a file that starts with lone CRs gets LF
  ([mixed-line-endings](docs/usage.md#mixed-line-endings)).
- `--fix` rewrites files with the fixes that are safe: it removes a byte order mark and trailing
  commas where the dialect forbids them, adds a missing final newline to JSON Lines and makes every
  line ending match the first one. It then reports what is left, and the exit status follows it.
  `--unsafe-fixes` also drops duplicate keys, keeping the last. Standard input is fixed to
  standard output, and a pre-commit or prek hook takes `args: [--fix]`
  ([fixing](docs/usage.md#fixing)).
- `jsonvet fmt [--check] [FILE]...` formats JSON, JSONC, JWCC, JSON5 and JSON Lines files and
  keeps their comments. A container stays on one line if it fits in 80 columns, and otherwise
  takes one member per line. An object with a line break after its `{` stays expanded, and when a
  block comment over several lines moves, its later lines move with it. Every line ending,
  including those in block comments and JSON5 line continuations, is written as the one
  `mixed-line-endings` fixes to. Indent, width and the space inside braces (`{ "a": 1 }`) come
  from `.editorconfig` or a `[format]` table in `jsonvet.toml`. There is a `jsonvet-format`
  pre-commit hook ([formatting](docs/format.md)).
- The browser playground has Fix and Format buttons. Fix applies the safe fixes to the text, or
  one correction's fix from its note, and Format sets the text with the indent, width and
  bracket spacing you pick. Each has an options popover that shows the same settings as
  `jsonvet.toml` or CLI flags. Both can be undone with Ctrl+Z, and the "Use this check" snippets show
  `--fix` and `jsonvet fmt`.
- The playground has a light and dark theme toggle in its footer, which it remembers.
- In GitHub Actions, a run that finds problems ends with a notice annotation that counts them,
  since GitHub shows only the first 10 annotations of a type for a step
  ([output](docs/usage.md#output)).
- A JSON Schema describes the `--format json` document, for editors and code generators
  ([JSON](docs/usage.md#json)).
- A crash in jsonvet now prints its message with a link to the issue tracker and exits 101,
  instead of ending with a signal and no message
  ([exit status](docs/usage.md#exit-status-and-files)).
- Each code frame ends with a `help:` line linking the rule's section in the docs, and each
  `--format json` diagnostic has a `url` field with the same link
  ([output](docs/usage.md#output), [JSON](docs/usage.md#json)).
- The playground has a social card, so a link to it shows a preview of the page.
- jsonvet's messages can now be translated. Problem messages, `--help`, `--list-rules`,
  `--explain`, usage and config errors, the reasons a file cannot be read, the schema errors
  jsonvet writes and the summary come from a table of messages, and jsonvet picks a translation
  from `LC_ALL`, `LC_MESSAGES` or `LANG`. English is the only language so far, and it stays the
  fallback for anything a translation leaves out. The JSON and SARIF documents stay in English,
  so tools that read them see no change. Text from other crates stays as they write it:
  jsonschema's validation messages, TOML syntax errors, argument errors and operating system
  errors. A new language is one file: CONTRIBUTING.md says how to add it.

### Changed

- `--schema` now reports a single JSON or JSON5 document over 4 GiB as not checked
  ([limits](docs/usage.md#json-schema-limits)).
- `--schema` takes about a third of the memory and half the time on large files, because it checks
  the file's values where they are instead of copying them first; the errors it reports are the
  same ([limits](docs/usage.md#json-schema-limits)).
- A file that the paths on the command line reach more than once is now checked and reported
  once, instead of once for each time ([folders](docs/usage.md#folders)).
- The playground sets your text as a proof: each problem is marked at its token with the
  correction in the margin, all six dialects give their verdict at once, and the page times each
  check in your browser, with a 2.7 MB file to try. It keeps the text in a share link without
  sending it anywhere, reads a dropped file in the page, and shows the hook, Action and command
  for the chosen dialect.
- Checking a file reads `true`, `false` and `null` with less work: 2-4% fewer instructions on
  typical JSON, JSONC and JSON5 files.
- Each object and array costs less to open and close: 19% fewer instructions on deeply nested
  files, and 1-4% fewer on most others.
- White space between tokens costs less: a single space, or a line break and an indent of spaces,
  is skipped in place. Pretty-printed JSON takes 10-22% fewer instructions, JSONC and JSON5 about
  10% fewer, and minified JSON about 1% more.
- A file whose `$schema` names a path that does not exist is still checked without a schema, but
  jsonvet now says so: one note on stderr per missing schema, such as one under a `node_modules`
  that was never installed. The exit code is unchanged.
- Checking numbers takes less work: 1-2% fewer instructions on files full of numbers.
- Objects and arrays no longer keep their path while they are open: jsonvet builds it only when
  it reports a duplicate key. Key comparisons and the I-JSON number check also skip work. Deeply
  nested files take 13% fewer instructions, many-row JSON and JSON Lines 5% fewer, and the rest up
  to 3% fewer.
- Text in the browser playground is a bit larger, with a 15px text size and 22px line height on
  desktop, and the drafting grid lines up with the 22px row height.
- `--format sarif` writes each result as it is found instead of holding them all until the
  end, so a run at the 25,000-result cap peaks at 7.4 MB instead of 39.4 MB. The `invocations`
  member, which counts results past the cap, now comes after `results` in the run.
- `--schema` compiles a schema's patterns once, not twice, when every document passes. A schema
  that jsonvet checks one member or element at a time used to build that second copy up front; it
  is now built when the first document fails. At the pattern caps, a run whose files pass takes
  3.5 s and 1.4 GB instead of 7.5 s and 2.7 GB. A failing document, or a pattern with a lookahead
  or back-reference, still takes about 2.7 GB.

### Fixed

- A file whose `$schema` key is written with an escape, such as `"\u0024schema"` or JSON5's
  `"\x24schema"`, is now checked against its schema. Before, jsonvet skipped the schema and the
  file passed. A file like that can now fail where it passed before.
- Escaped surrogate pairs (`\uD800..\uDFFF`) in unquoted JSON5 identifiers are decoded into their
  unicode code point, matching the JSON5 specification.

## [3.2.0] - 2026-10-28

Most users need no change. Check these if they apply to you:

1. If a file has a top-level `$schema` that is a path, jsonvet now checks the file against that
   schema. So a run that passed can now fail (exit 1): when the file fails the schema, when the
   schema exists but jsonvet cannot read or use it, and when the path is absolute, has a drive or
   `\\` prefix, or leads out of the project through `..` or a symlink, even if nothing is there.
   Fix the file, make the `$schema` a URL, or pass `--schema`. Action users on `@v3` get this as
   soon as 3.2.0 is on PyPI. pre-commit users get it when they bump `rev`.
2. If a script reads piped text output while `FORCE_COLOR` is set to anything but `0` or `false`,
   the lines now carry color codes. Pass `--color never` to get plain lines.
3. If a schema has more than 1,000 different patterns, or a pattern that takes more than 2 MB
   compiled, jsonvet now refuses it (exit 2). So does a run whose schemas hold more than 1,000
   patterns between them, counting `--schema`, the config file's `schemas` and each `$schema`.
   SchemaStore's largest schema needs 715 KB and 457 patterns, and its 43 with the most patterns
   hold 994 together.

### Added

- A config file can give files a schema: `schemas = [{ files = "config/*.json", schema =
  "server.schema.json" }]` checks the matching files as `--schema` would. A file's own `$schema`
  can also name a schema on disk, relative to the file. A `$schema` URL is skipped: jsonvet still
  fetches nothing. Both kinds of path must stay inside the project, and errors in such a schema
  quote nothing from it, so a pull request cannot make jsonvet read or show a file outside the
  project. usage.md has the details.
- `--color auto|always|never` colors the code frames. `auto`, the default, colors them on a
  terminal unless `NO_COLOR` is set. `--color always`, or `FORCE_COLOR` set to anything but `0` or
  `false`, also colors the severity and rule of piped lines.
- SARIF results and GitHub annotations now have an `endColumn`, so code scanning and pull
  requests mark the whole duplicate key, number or word, not only its first character.
- The library's `Problem::end()` gives the byte offset where the problem's text ends, and
  `Report::text()` gives the text a report is about.
- A playground at <https://simonvanlierde.github.io/jsonvet/> checks text in your browser as you
  type, in any dialect. It runs jsonvet as WebAssembly, so the text never leaves your machine. It
  has no `--schema`.

### Changed

- On a terminal, each problem now shows as a code frame: the message, the line of the file with
  the problem marked under it, and the related place, such as a duplicate key's first copy. CI,
  pre-commit.ci and pipes keep one line per problem. After 1,000 frames in a run, the other
  problems show one line each.
- The `schema` rule's description in `--list-rules`, `--explain` and SARIF now says the schema
  comes from `--schema`, the config file's `schemas` or a local `$schema`.
- `--schema` takes much less memory and time on a JSON Lines file of 1 MB or more: it checks the
  file on several cores, one line at a time. Against 3.1.1, on 12 cores (median of 5), 36 MB of
  small records takes 42 MB and 0.07 s instead of 1.14 GB and 1.02 s, and 80 MB of nested records
  85 MB and 0.14 s instead of 1.85 GB and 1.83 s. The output is unchanged.
- `--schema` takes less memory on other large files, because it builds each document's values as
  it reads them. A 16 MB array of small records takes 336 MB instead of 478 MB in 3.1.1.
- `--schema` uses jsonschema 0.60.1, which shares the values of an `enum` or `const` between errors.
  An `anyOf` around `additionalProperties` with a 200,000-value `enum` took 6.3 GB and 3.2 s in
  3.1.1 on 1,000 failing keys, and now takes 42 MB and 0.06 s. The binary is 135 KB larger.
- `--schema` now checks a string too costly to match against a pattern only where the pattern
  applies, instead of failing it (see Fixed). That is fast for most files. Known limit: one such
  string under an `allOf`, beside many strings that fail the pattern, costs more than the file's
  size explains. SECURITY.md has the numbers.
- Strings check faster: 8% on a 9 MB file of short keys and values, 8 to 9% on 9 MB of
  pretty-printed records (median of 30), and 10 to 25% on files full of escapes or of JSON5
  strings with tabs. The problems reported are unchanged.
- Release tags are signed with the maintainer's key, from this release on. `git verify-tag v3.2.0`
  checks one, and GitHub shows it as verified.
- Clearer wording in `--help` and in one message. A schema refused for its size under an
  `unevaluated*` keyword now ends `counting the schemas beside it twice, as jsonschema checks them
  again for it`, instead of `counting twice the schemas beside it that jsonschema checks again for
  it`.

### Fixed

- `--schema` no longer fails a file because a string in it is too costly to match against a
  pattern the schema never applies there. jsonvet tried every pattern on every string, so any Expo
  `app.json` with a string of 5,000 characters or more failed against SchemaStore's schema.
- The crates on crates.io and the wheels on PyPI now carry the MIT license text, not just its name.

### Security

- Compiling a schema's patterns had no limit, so a 9 KB `--schema` of 200 costly patterns took
  12 s and 2.8 GB before checking anything. Each pattern may now take 2 MB compiled, and a run's
  schemas may hold 1,000 different patterns between them (see the upgrade step above). A schema
  with a lookahead or back-reference no longer compiles its patterns twice. At the caps a run can
  still take about 2.7 GB and 10 s: SECURITY.md lists that as a known limit.

## [3.1.1] - 2026-10-21

### Fixed

- `cargo binstall jsonvet-cli` found the 3.1.0 release binaries but stopped, because each archive held
  only `jsonvet` and not the crate's other binary, `check-json5`. The archives now hold both.

## [3.1.0] - 2026-10-21

3.1 checks the files under a folder, takes the nearest config file for each file, explains its
rules and prints JSON for scripts. Each release now has standalone binaries with build provenance
attestations, and the Action checks the wheel's attestation before it installs it. Runs over many
files or large files are faster, and a crafted schema or repository can no longer hang jsonvet or
fill memory.

To upgrade, set `rev: v3.1.0`; `uses: simonvanlierde/jsonvet@v3` takes it by itself. Most users
need no other change. Check these if they apply to you:

1. If a subfolder has its own `jsonvet.toml` or `[tool.jsonvet]`, its files now follow only that
   file, not the one at the repository root. Copy any root settings they need into it.
2. If you run jsonvet with no `.git` above the files, as after actions/checkout's tarball
   fallback, a `jsonvet.toml` above the working directory no longer applies. Run jsonvet from the
   folder that holds it, or pass `--config`.
3. If a script reads the count in `... and N more schema errors`, change it: the line is now
   `... and more schema errors in this document`, with no count.
4. If your schema has a `$ref` that points at nothing, fix it: jsonvet now refuses the schema
   with exit 2, also when nothing uses that `$ref`. Nested `unevaluatedProperties` or
   `unevaluatedItems`, and the values in `enum` and `const`, now count toward the schema size
   limit, so a schema that passed before can now be too big.
5. On GitHub Enterprise Server, set the Action's `verify` input to `false`.

With `--schema`, a file of 3.2 MB or more is now checked on its own, not beside others. A run over
many large files takes longer and much less memory; see Changed.

### Added

- A folder as an argument checks the files under it with an extension or name jsonvet knows, in
  sorted order. The walk skips hidden files and what `.gitignore` and `.ignore` name, as ripgrep
  does. Files named on the command line are checked as before. Before, jsonvet reported a folder
  as `not a regular file`.
- An `exclude` setting: globs, relative to the config file, for paths a folder walk skips.
- A user config file, as ruff has: `jsonvet/jsonvet.toml` in `$XDG_CONFIG_HOME` (or `~/.config`)
  on Linux and macOS, or in `%APPDATA%` on Windows. It applies only when no project config file
  is found, and its globs are relative to the working directory. `--config` and `--no-config`
  skip it.
- `-` as a file reads standard input, and `--stdin-filename PATH` names it for the output, the
  dialect and the settings. With `--stdin-filename` and no file, jsonvet reads standard input.
- `--list-rules` lists the rules with their default severity in each dialect, and
  `--explain RULE` explains one, with a bad and a good example. A mistyped rule gets a
  suggestion, such as ``(did you mean `duplicate-key`?)``.
- `--format json` prints one JSON document for scripts and editors: a `version` and a list of
  diagnostics. Each has the file, rule, severity, message, line, column and byte offset, and the
  related place where there is one, such as a duplicate key's first copy. Unreadable files and
  `--schema` errors are in the list too. docs/usage.md describes every field.
- SARIF output gives each rule its help text and a link to its section of docs/usage.md, so
  GitHub code scanning shows them on each alert.
- When stdout is a terminal, text output ends with a count, such as `3 errors in 2 of 5 files`.
  Piped output, as in the hook and in CI, is unchanged.
- Clearer syntax errors. Verdicts, exit codes and duplicate-key reports are unchanged:
  - A missing comma says ``missing `,` `` and points just after the value before it, not at the
    next key.
  - An object or array still open at the end of the file says which one and where it opened:
    ``unclosed `{`: expected `,` or `}`, found the end of the file (opened at 1:1)``. SARIF adds
    the opening bracket as a related location.
  - A bad word shows whole, with a hint for other languages' literals:
    ``expected a value, found `True`; did you mean `true`?``.
  - A number such as `01` says `leading zeros are not allowed`.
  - Syntax that a stricter dialect rejects names the dialect that allows it:
    `comments are not allowed in json; the jsonc dialect allows this`, and for a trailing comma
    `the jwcc and json5 dialects allow this`. The hint names a dialect only when that dialect
    reads the syntax in full, so `[NaNx]` or an unclosed `/*` gets none.
- A UTF-16 or UTF-32 file, with or without a byte order mark, says
  `file is UTF-16 (LE); jsonvet reads UTF-8` instead of `not valid UTF-8 (byte 0)` or a syntax
  error at its first zero byte. jsonvet tells the encoding from the zero bytes in the first four,
  so no UTF-8 file that passed before fails now.
- An unknown rule, key, severity or dialect in the config file gets its line and column and the
  closest known name: ``jsonvet.toml:2:1: unknown rule `duplicate-keys` (did you mean
  `duplicate-key`?)``. Unknown values for `--dialect`, `--format`, `--error`, `--warn` and
  `--ignore` get the same hint, also for a wrong case such as `--format SARIF`.
- `jsonvet --help`, the reference and the unknown-dialect error list the dialect aliases
  `ijson`, `hujson`, `ndjson` and `json-lines`, which jsonvet already accepted.
- The Action checks the wheel's build provenance attestation with `gh attestation verify` before
  it installs jsonvet 3.1.0 or later, and stops if the check fails. On a runner without `gh` it
  installs the wheel unchecked, with a notice. A new `verify` input turns the check off, as
  GitHub Enterprise Server needs.
- Each GitHub release has the `jsonvet` binary for eight targets (Linux glibc and musl, macOS and
  Windows, on x86-64 and ARM64) as `jsonvet-<target>.tar.gz` or `.zip`, with a `SHA256SUMS` file
  and a CycloneDX SBOM of its dependencies. `cargo binstall jsonvet-cli` downloads that binary
  instead of compiling it.
- Build provenance attestations for the wheels, the sdist and the release files, which
  `gh attestation verify` checks. `SECURITY.md` shows how.
- `SECURITY.md`: how to report a file that crashes or hangs jsonvet, privately through GitHub.
- Library: `RelatedKind::Opened`, the related location of an unclosed object or array, and
  `Dialect::ALIASES`.

### Changed

- Each file takes the nearest `jsonvet.toml` or `[tool.jsonvet]` above it, in its own folder or a
  parent up to the repository root, so each package in a monorepo can have its own settings.
  Before, jsonvet found one file from the working directory for all files. The nearest file
  replaces any further up; nothing is merged. A folder walk skips what each folder's nearest file
  excludes, and `--schema` reads the schema with the settings nearest to it. `--config` and
  `--no-config` work as before.
- Without a `.git` anywhere above a file, as after actions/checkout's tarball fallback, the config
  search stops at the working directory, or for a file outside it at the file's own folder.
  Before, it climbed to `/`, so a `jsonvet.toml` above the job's folder on a shared runner
  applied.
- A document with more than 100 schema errors now ends with `... and more schema errors in this
  document`, without a count. Counting the rest meant finding every one of them.
- A schema with a `$ref` that points at nothing in the file is a usage error at that `$ref`, also
  when nothing uses it. Before, an unused one passed and a used one was reported at the schema's
  first line.
- Files are checked on every core, so a run over many files is about 4x faster on 12 cores. The
  output is unchanged and in the order the files were given. Memory now covers the files checked
  together: about 64 MB of text, or one file per core when files are larger than that. With
  `--schema`, a file counts 20 times its size, so a file of 3.2 MB or more is checked on its own:
  twelve 10 MB files take 0.30 GB instead of 3.4 GB, in 2.6 s instead of 1.3 s.
- `--schema` checks a top-level array one element at a time when only `items` checks its
  elements. A 10 MB array failing everywhere now takes as much memory as a valid one, 0.37 GB
  instead of 2.0 GB, and checks 2.7x faster. The errors reported are unchanged.
- `--schema` also checks a top-level object one member at a time when only `properties`,
  `patternProperties` and `additionalProperties` check its members. Up to 100 errors, the output
  is unchanged. Past that, the 100 reported are the first by member, in key order, instead of by
  keyword.
- A JSON Lines file of 1 MB or more is split at newlines and checked on the cores its chunk leaves
  free: 78 MB of nested records check 3x faster on 12 cores. The output is unchanged.
- Strings are scanned 16 bytes at a time: files of long strings check up to 1.8x faster.
- Objects with many keys check up to 2.5x faster in a third less memory: one object of 2 million
  keys takes 0.34 s and 158 MB instead of 0.84 s and 246 MB. Files of many small objects check
  about 10% faster.
- The parser skips the space between tokens faster: 88 MB of minified JSON checks 21% faster,
  71 MB of pretty-printed JSON 7% faster, and the 2.7 MB benchmark file 5% faster.
- Thousands of files named on the command line start checking sooner, because jsonvet asks
  which are folders on every core. 10,000 named files check in 50 ms instead of 67 ms.
- `exclude` and `dialects` patterns cost about 60 times less per file. A folder walk over 10,000
  files with 10 `exclude` patterns takes 62 ms instead of 128 ms, and with 1,000 patterns 0.13 s
  instead of 9.9 s.
- The README is shorter and starts with a quick start. The details (globs, exit status, SARIF,
  the Action's inputs, the JSON Schema limits) moved to
  [docs/usage.md](https://github.com/simonvanlierde/jsonvet/blob/main/docs/usage.md).

### Fixed

- `--schema` takes linear time on an object with many keys holding U+FFFD or lone surrogates. It
  was quadratic: 40,000 such keys took over a minute.
- `--dialect jsonl` with `--schema` no longer reads the schema as JSON Lines, which rejected any
  schema written over several lines.
- In JSON5, `{"a": None}` said ``expected `NaN`, found `o` ``. It now says
  ``expected a value, found `None`; did you mean `null`?``.
- `jsonvet --help` no longer says that `--schema` is missing from the PyPI wheels. It has been in
  them since 3.0.0.
- The Action no longer passes when the repository is not checked out: with the default `files`
  input it fails and says to run `actions/checkout`. It warns when it finds no JSON files.
- A `files` glob in the Action that also matched a folder failed that folder as not a regular
  file. Globs now match files only.

### Security

- A `pyproject.toml`, `--schema` file, `.gitignore` or `.ignore` that is a FIFO or a link to a
  device such as `/dev/zero` no longer hangs jsonvet or fills memory. jsonvet skips such a
  `pyproject.toml`, as it already skipped such a `jsonvet.toml`; a schema or ignore file like
  that is a usage error. Config and ignore files may hold up to 16 MB, a schema up to 64 MB.
- An error in a config file that is a symlink names its line and column but no longer quotes the
  key or value, which could be a secret from the file the link leads to.
- The Action runs Python isolated, so a `json.py`, `glob.py` or `venv/` folder in your repository
  never runs in place of Python's own.
- A crafted `--schema` file could make jsonvet run for minutes or take gigabytes of memory, past
  the limits docs/usage.md lists. A schema can sit in the repository a pull request edits, so
  this matters in CI. Fixed:
  - After 100 errors, jsonvet went on asking jsonschema for every other error just to count it:
    a 1 KB schema on a 15 KB file took 57 s. It now stops at the 101st: 1.7 s.
  - Each kept error held what jsonschema stores in it, such as every branch's errors for an
    `anyOf` or a copy of an `enum`'s values: 40 such errors took 3.2 GB. jsonvet now keeps only
    the message and the place.
  - The schema size limit left out the values in `enum` and `const`. It also left out that
    `unevaluatedProperties` and `unevaluatedItems` make jsonschema check the schemas beside them
    a second time: 27 nested levels of these took 22 s on `{"c": 1}`. Both count now.
  - A `$ref` to a relative `$id` was matched to the first `$id` with that text, not resolved
    against its base as jsonschema resolves it, so a small schema elsewhere could be measured in
    place of the real one. jsonvet now resolves `$ref`s with jsonschema's own code.
  - Looking up a `$ref` among the `$id`s was quadratic: 20,000 of them took 24 s, now 0.2 s.

## [3.0.0] - 2026-10-18

3.0 checks files against a JSON Schema, with each error at its line and column, writes SARIF
for GitHub code scanning, and ships as a GitHub Action.

Four changes below are **Breaking**. To upgrade, set `rev: v3.0.0` (or
`uses: simonvanlierde/jsonvet@v3`), then:

1. If you run jsonvet from a directory other than the one holding `jsonvet.toml` (or the
   `pyproject.toml` with `[tool.jsonvet]`), or pass absolute paths, write its `dialects` patterns
   relative to that file's directory.
2. If a script passes an option jsonvet does not know, expect exit 2 instead of exit 1.
3. If a script matches paths in the output, match non-ASCII keys as written, not as `\u`
   escapes.
4. Rust library users: treat `Rule::ALL` and `Dialect::ALL` as slices, add a `_` arm to a `match`
   on `Severity`, build a `Location` from `Location::START` instead of a struct literal, and read
   the text of `UnknownRule` and `UnknownDialect` with `id()` and `name()`.

Hook and command users who do none of the first three need no other change.

### Added

- `--schema FILE` checks each file against one JSON Schema. Each error comes under the rule
  `schema`, at the line and column of its value, in every dialect and output format, and ends
  with the value's JSONPath. Schema errors are always errors. A `$ref` must stay inside the
  schema file: jsonvet fetches nothing. A schema nested deeper than 128 levels, or holding more
  than 5,000,000 objects and arrays, counting each `$ref` followed, is a usage error. The limits
  on depth, size, error count, message length, regex backtracking and memory are in the
  [README](https://github.com/simonvanlierde/jsonvet#json-schema). A key or string whose pattern
  match needs more than 5,000 backtracking steps is an error, so `patternProperties` cannot let
  it pass unchecked. `additionalProperties` gives one error per key it does not allow, at that
  key, also for `"additionalProperties": false` on its own.
- `--schema` is in every build: the PyPI wheels, so the pre-commit hook and the GitHub Action,
  and `cargo install jsonvet-cli`. It grows the binary from about 0.7 MB to about 5 MB on Linux
  x86-64.
- `--format sarif` prints one SARIF 2.1.0 document instead of text lines, for GitHub code
  scanning. A duplicate key also points at its first copy, and a file that cannot be read is a
  result under the rule `unreadable`. Exit codes and `--max-warnings` work as with text. It keeps
  the first 25,000 results, the most GitHub keeps in full, and counts the rest.
- A GitHub Action, `uses: simonvanlierde/jsonvet@v3`. It checks the repository's tracked JSON
  files, apart from symlinks and submodules, or the `files` you give it (`**` matches at any depth
  on every runner). With `sarif:` it also writes a SARIF file for code scanning, and fails with a
  message when the installed jsonvet cannot. It installs jsonvet from PyPI and runs on Linux,
  macOS and Windows runners. Its `version` input takes `X.Y.Z` (with an optional suffix such as
  `rc1` or `.post1`), `X.*`, `X.Y.*` or `latest`. The `v3` tag moves to each new 3.x release once
  its wheels are on PyPI.
- Library: `Rule::description()`, `Problem::related()` with `Related` and `RelatedKind` (what the
  second position points at), `Problem::path()` (a duplicate key's JSONPath),
  `Dialect::EXTENSIONS`, `Dialect::FILE_NAMES` and `Location::START`.
- A `CITATION.cff`, and a Zenodo DOI for each release from this one on, so jsonvet and its
  conformance matrix can be cited.

### Changed

- **Breaking:** `dialects` patterns in `jsonvet.toml` or `[tool.jsonvet]` match the path relative
  to the directory of that file, not the working directory. Running from a subdirectory or with
  absolute paths now picks the same dialect. Patterns given with `--dialect` or `--strict` still
  match the path as typed.
- **Breaking:** non-ASCII keys in paths print as written, not as `\u` escapes:
  `$["日本"]`, not `$["\u65e5\u672c"]`, and an emoji key prints as itself, not as a surrogate
  pair. This covers duplicate-key paths and the `(at ...)` paths of schema errors. Control and
  invisible characters, `…` and lone surrogates such as `\ud800` stay escaped. Update scripts
  that match paths.
- **Breaking:** an unknown option, long such as `--x` or short such as `-x`, that is not an
  existing file is a usage error (exit 2, "unknown option"), not a missing file (exit 1). An
  existing file named like `--x.json`, `-x.json` or `--dialect=json` is still checked as a file:
  an argument is a file whenever a file of exactly that name exists, apart from `-h`, `-V`,
  `--help`, `--version` and a known option without `=`.
- **Breaking** (library): `Rule::ALL` and `Dialect::ALL` are slices, not fixed-size arrays.
  `Severity` and `Location` are `#[non_exhaustive]`, so later minor releases can add rules,
  dialects, severities and position fields. The text inside `UnknownRule` and `UnknownDialect` is
  private; read it with `UnknownRule::id()` and `UnknownDialect::name()`.
- Library: `parse`, `Event`, `EventKind`, `json_path`, `PathStep` and `is_hidden` are public
  only for the `jsonvet-cli` crate. They are hidden from the docs, are not part of the API and
  may change in any release.
- Directories, devices and FIFOs are reported as `not a regular file` under the rule `unreadable`
  (exit 1). A symlink to a regular file is still checked.
- A duplicate-key path longer than 256 bytes keeps as many segments from each end as fit, with
  `…` in place of the rest. A single segment too long to fit is cut. So a path is at most 259
  bytes (256 and the `…`). Shorter paths print as before.
- U+2028 and U+2029 end a line only in JSON5, whose spec counts them as line terminators. In
  JSON, I-JSON, JSONC, JWCC and JSON Lines, lines end at LF, CRLF and a lone CR only, so
  positions after a raw U+2028 in a string no longer move down a line.
- A JSON Lines syntax error at the end of a line says "found the end of the line" instead of
  "found U+000A".
- The `--dialect` help says that files with any other extension are checked as JSON5, and that
  extensions match in lower case only.
- The `check-json5` hook id, the `check-json5` command and `--strict` keep working through 3.x,
  not only until 3.0.
- Unquoted JSON5 keys follow Unicode 17, up from 16, so they may use the letters it added, such as
  the 4,298 ideographs of CJK Extension J.

### Deprecated

- `Problem::related_offset()`: use `related()`, which also says what the second position is.

### Fixed

- A key with a combining mark or a symbol such as U+093E or U+24B6 in its name now goes in
  brackets and quotes in the path, as check-json5 1.4.1 does. 2.0 printed it after a dot.
- In JWCC (HuJSON) files, a `//` comment ends only at a line feed, as the JWCC text says. A lone
  carriage return no longer ends it, so `[1, // c` + CR + `2]` fails as it should.
- A FIFO no longer hangs a run, and a symlink to `/dev/zero` no longer fills memory.
- A deep document full of duplicate keys could print hundreds of megabytes. The output now grows
  only with the number of duplicates.
- Finding a problem's column on a long single line is no longer quadratic, with or without
  non-ASCII text on it. A minified file with many duplicate keys takes milliseconds, not seconds.
- In JSON Lines files with CRLF line endings, an error at the end of a line gets the same column
  as with LF.
- `jsonvet … | head` exits with the verdict instead of printing "Broken pipe" and exiting 2.
- A file name such as `-x=a.json` keeps its `=`: 2.0 opened `-xa.json`. A file name that starts
  with `-` and is not valid UTF-8 is opened as given: 2.0 put U+FFFD in place of the bad bytes
  of some, such as `--x<0xff>.json`, and reported no such file.

### Security

- File names and messages can no longer start a GitHub Actions workflow command or hold the older
  `##[command]` form, which could hide or forge annotations. A name starting with `::` prints as
  `./::…`, and the `[` after `##` is escaped.
- Control characters, Unicode bidi controls, zero-width characters (U+200B to U+200F), the soft
  hyphen, U+180E, U+2060 to U+2064, the line and paragraph separators, the byte order mark and
  the tag characters U+E0000 to U+E007F print as escapes such as `\u001b` and `\u202e`. This
  covers file names, messages, and usage errors that quote a config file, a command-line
  argument or the schema file, and the same characters in SARIF strings. So a file cannot send
  terminal escape sequences, hide part of the line or reorder it.
- Library: a syntax error that shows the character it found prints a bidi control as a code
  point, such as `U+202E`, as it already did for control characters. So `Display` output cannot
  reorder the line either.

## [2.0.0] - 2026-10-13

check-json5 is now **jsonvet**, rewritten in Rust. In JSON5 and strict mode it gives the same
pass or fail as 1.4.1, apart from the differences listed below. I ran both on 20,000 generated
files plus the 114 json5-tests cases in each mode, and they agreed on every one. With the 70-file
corpus added later and a stricter comparison (20,184 files, 40,368 runs), 385 runs on 383 files
differ, all on purpose: a `\u` escape that cannot start an unquoted key, the depth limit, and a
syntax error reported after a duplicate key.

Upgrade: set `rev:` to the new tag. The repository moved to `simonvanlierde/jsonvet`, and the old
URL still works. The `check-json5` hook id, the `check-json5` command and `--strict` keep working
until 3.0. To change anything else, switch to the `jsonvet` hook id.

### Added

- Dialects: `json`, `i-json`, `jsonc`, `jwcc` (HuJSON), `json5` and `jsonl` (JSON Lines), picked
  by file extension or with `--dialect DIALECT[:GLOB]`. `.json` files stay JSON5 by default.
- Rules with ids and severities: `syntax`, `duplicate-key`, `invalid-number`,
  `invalid-code-point`, `byte-order-mark` and `missing-final-newline`, changed with `--error`,
  `--warn` and `--ignore`, and `--max-warnings N`.
- Settings in `jsonvet.toml`, or `[tool.jsonvet]` in `pyproject.toml`, found up to the
  repository root.
- A duplicate key's report gives the position of the first copy too.
- The hook also checks `.jsonl` and `.ndjson` files.
- The `jsonvet` Rust library and the `jsonvet-cli` crate.

### Changed

- **Breaking:** each output line gains the severity and rule, as in
  `file:4:5: error[duplicate-key] duplicate key $.a (first at 2:5)`. Syntax errors use jsonvet's
  own wording. GitHub annotations are `::error` or `::warning` by severity.
- **Breaking:** lines end at every JSON5 line terminator (LF, CR, CRLF, U+2028 and U+2029), so
  positions after a lone CR, U+2028 or U+2029 differ from 1.x.
- **Breaking:** `.jsonc`, `.code-workspace` and `.code-snippets` files are checked as JSONC, and
  `.hujson` and `.jwcc` files as JWCC. 1.4.1 read every file as JSON5, so JSON5-only syntax such
  as `{'a': 1, b: 2}` passed there and fails now. To keep the old verdict, pass
  `--dialect json5:GLOB` or add a `dialects` entry to the config file.
- The `check-json5` package on PyPI now only installs `jsonvet`. The wheel brings the `jsonvet`
  and `check-json5` commands.
- The hook installs a prebuilt binary, from wheels for Linux, macOS and Windows on x86-64 and
  arm64. It needs no Rust, and no longer starts Python on every run.
- Raw U+2028 and U+2029 inside strings pass in every JSON5 file, as the spec allows. 1.x
  rejected them in files that used more of JSON5 than comments and trailing commas.
- Nesting deeper than 10,000 levels is a syntax error, about where 1.4 stopped (9,998 levels).
  Library users can change it with `Config::max_depth`.
- Numbers of any length pass; 1.x capped integers at 1,000,000 digits.
- A `\u` escape in an unquoted JSON5 key fails when the character it stands for could not appear
  there literally, as in `{\u0301: 1}`. 1.x passed any escape.

### Deprecated

- The `check-json5` hook id, the `check-json5` command and `--strict` keep working until 3.0.
  Switch to the `jsonvet` hook id and `--dialect json:GLOB`.

### Removed

- **Breaking:** the importable Python module is gone.

## [1.4.1] - 2026-10-13

Upgrade: set `rev: v1.4.1`. Nothing else is needed.

### Fixed

- `--strict` passed a file where `NaN` or `Infinity` runs on into other text, such as
  `[NaN-2.5e3` or `Infinitynul }`. Those files now fail, with the constant's position.
- An unquoted JSON5 key written with a `\u` escape, such as `\u0061`, was compared with its
  escape still in place, so it did not match `a` or `'a'`, and its path showed the escape. Keys
  now compare by their decoded name.

## [1.4.0] - 2026-10-13

Upgrade: set `rev: v1.4.0`. Nothing else is needed.

### Added

- The hook also runs on Tailscale's `.hujson` and `.jwcc`, VS Code's `.code-workspace` and
  `.code-snippets`, `.webmanifest` and `.babelrc` files: all JSON, some with comments.

### Changed

- The hook checks JSON with only comments and trailing commas, such as `tsconfig.json`, with the
  C-speed `json` parser instead of `json5`. Whole hook runs are 11× faster on a 50 KB file and
  56× faster on a 2 MB one. Files that use more of JSON5 still go through `json5`.
- A number may have up to 1,000,000 digits. 1.3.0 lifted Python's limit of 4300 altogether,
  which let one file with a huge number stall a run. A longer number now fails its file with a
  message.

### Fixed

- A JSON5 file with comments and an unescaped U+2028 or U+2029 inside a string now passes, as
  the JSON5 spec allows. The `json5` package rejected it; strict JSON files already passed.
- A file with a duplicate key and an undecodable string after it crashed the run with a
  traceback and left the remaining files unchecked. It now reports the duplicate.
- A newline in a file name is printed as `\n`, so a file name can no longer inject a GitHub
  Actions workflow command into CI output.
- Checking a file with many duplicate keys took time that grew with the square of their
  number. 200,000 duplicates took 42 s; they now take under a second.
- `--strict` patterns match `./sub/a.json` like `sub/a.json`.

## [1.3.0] - 2026-10-13

Upgrade: set `rev: v1.3.0`. Nothing else is needed for the hook. Only a script that parses the
hook's output, or imports `pre_commit_hooks.check_json5`, needs a change (see Changed).

### Added

- Every failure prints as `file:line:col: message`, so editors and terminals link to it.
- A duplicate key reports its JSON path (`$.server.port`), and every repeated key in a file is
  listed, not only the first.
- On GitHub Actions, each failure is also an annotation on the pull request diff.
- `--strict GLOB` holds matching files to strict JSON: no comments, trailing commas or `NaN`.
  Repeat it to add patterns, and `!GLOB` exempts files.
- Published on PyPI, so `uvx check-json5 FILE...` works without pre-commit.

### Changed

- **Breaking:** the output format changed. `f.json: Failed to json decode (<string>:4
  Unexpected "," at column 8)` is now `f.json:4:8: Unexpected ","`.
- **Breaking:** the module moved from `pre_commit_hooks.check_json5` to
  `check_json5.check_json5`, so the PyPI package no longer collides with `pre-commit-hooks`. The
  `check-json5` command is unchanged.
- Tested on Python 3.15.

### Fixed

- A file nested deeper than Python's recursion limit crashed the run and left the remaining files
  unchecked. It now fails on its own.
- Valid JSON with an integer of more than 4300 digits failed.

## [1.2.1] - 2026-10-11

### Changed

- Faster start: a run over strict JSON no longer imports `json5`, `argparse`, `pathlib` or
  `typing`.

## [1.2.0] - 2026-07-06

### Added

- Strict JSON is parsed with the stdlib `json` parser first, falling back to `json5` only for
  files that use JSON5 features: about 500× faster on large files.
- The hook also runs on `.jsonc`, `.geojson` and `.jsonld` files.

## [1.1.0] - 2025-09-26

### Changed

- Packaging moved from Poetry to uv.

## [1.0.1] - 2025-12-26

### Changed

- No upper bound on the `json5` dependency.
- The hook also runs on `.json5` files.

## [1.0.0] - 2021-12-04

### Changed

- Renamed from `pre-commit-check-json5` to `check-json5`.

[Unreleased]: https://github.com/simonvanlierde/jsonvet/compare/v4.1.1...HEAD
[4.1.1]: https://github.com/simonvanlierde/jsonvet/compare/v4.1.0...v4.1.1
[4.1.0]: https://github.com/simonvanlierde/jsonvet/compare/v4.0.0...v4.1.0
[4.0.0]: https://github.com/simonvanlierde/jsonvet/compare/v3.5.1...v4.0.0
[3.5.1]: https://github.com/simonvanlierde/jsonvet/compare/v3.5.0...v3.5.1
[3.5.0]: https://github.com/simonvanlierde/jsonvet/compare/v3.4.0...v3.5.0
[3.4.0]: https://github.com/simonvanlierde/jsonvet/compare/v3.3.1...v3.4.0
[3.3.1]: https://github.com/simonvanlierde/jsonvet/compare/v3.3.0...v3.3.1
[3.3.0]: https://github.com/simonvanlierde/jsonvet/compare/v3.2.0...v3.3.0
[3.2.0]: https://github.com/simonvanlierde/jsonvet/compare/v3.1.1...v3.2.0
[3.1.1]: https://github.com/simonvanlierde/jsonvet/compare/v3.1.0...v3.1.1
[3.1.0]: https://github.com/simonvanlierde/jsonvet/compare/v3.0.0...v3.1.0
[3.0.0]: https://github.com/simonvanlierde/jsonvet/compare/v2.0.0...v3.0.0
[2.0.0]: https://github.com/simonvanlierde/jsonvet/compare/v1.4.1...v2.0.0
[1.4.1]: https://github.com/simonvanlierde/jsonvet/compare/v1.4.0...v1.4.1
[1.4.0]: https://github.com/simonvanlierde/jsonvet/compare/v1.3.0...v1.4.0
[1.3.0]: https://github.com/simonvanlierde/jsonvet/compare/v1.2.1...v1.3.0
[1.2.1]: https://github.com/simonvanlierde/jsonvet/compare/v1.2.0...v1.2.1
[1.2.0]: https://github.com/simonvanlierde/jsonvet/compare/v1.1.0...v1.2.0
[1.1.0]: https://github.com/simonvanlierde/jsonvet/compare/v1.0.1...v1.1.0
[1.0.1]: https://github.com/simonvanlierde/jsonvet/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/simonvanlierde/jsonvet/releases/tag/v1.0.0
