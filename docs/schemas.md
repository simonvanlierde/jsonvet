# JSON Schema

Check files against a JSON Schema. For the options and rules, see the [reference](usage.md).

```text
$ jsonvet --schema server.schema.json server.json
server.json:2:11: error[schema] "80" is not of type "integer" (at $.port)
```

jsonvet checks a file against the first of these that applies:

1. the schema `--schema` names
2. the last matching `schemas` entry in the file's config file
3. the file's own `$schema`: a local path, or a URL under a [`remote-schemas`](#remote-schemas) prefix
4. with `--schema-catalog`, the first match in the [SchemaStore catalog](#schemastore-catalog)

jsonvet ignores a `$schema` URL, without a note, unless you allow it in `remote-schemas`. If an
allowed URL cannot be downloaded, as when offline, jsonvet uses its cached copy, with a warning if
that is out of date. Without a copy, it checks the file without a schema and prints a note. Neither
an ignored URL nor a missing copy changes the exit code.

The schema's own `$schema` picks the draft: 4, 6, 7, 2019-09 or 2020-12. Without one, jsonvet uses
2020-12. Drafts 4, 6 and 7 check `format` values such as `date-time` and `uri`. 2019-09 and
2020-12 ignore `format`.

## SchemaStore catalog

`jsonvet --schema-catalog bower.json` looks up a schema for the file by its name in SchemaStore
and downloads it over HTTPS. The language server does not use the catalog. Checks without the flag
and the language server stay offline unless you allow [`$schema` downloads](#remote-schemas).

The catalog comes last. A file with a local `$schema` path does not use it, even if the schema
file is missing, and nor does a file with a `$schema` URL under a
[`remote-schemas`](#remote-schemas) prefix. Other `$schema` URLs are never fetched.
Catalog patterns are read as SchemaStore writes them (minimatch style): without `/` they match
file names at any depth, others match the normalized path. `*` and `?` stop at `/`, `**/` matches
any number of directories including none, and `{a,b}` and `[a-z]` work. Matching is
case-sensitive. `--stdin-filename` supplies the path for standard input.
For JSON Lines, a matching schema checks each document separately.

The first matching entry wins. Downloads and redirects support only `https://schemastore.org`,
`https://www.schemastore.org` and `https://json.schemastore.org`. A matched entry on another
origin cannot be used. External `$ref` files and URLs remain unsupported, including in
downloaded schemas. A matched schema that cannot be used does not stop the run. That file is
checked without a schema, and a note on stderr names the reason. JSON, JSON Lines and SARIF reports
hold the note too. Each such schema gets one note, which names the first file it matched.
Other files are checked as usual. The note leaves the exit code alone: 0, or 1 if other files
have errors. The one exception is a catalog schema that takes the run past its 1,000 patterns: that
stops the run (exit 2). [JSON Schema limits](#json-schema-limits) says what happens for the other
schema sources.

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
your own config file (see [Configuration file](usage.md#configuration-file) for where it is):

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
file still needs the schema. It checks its current `remote-schemas` prefixes before each download and logs
failures. It tries a URL again a week after its last try, or sooner if a settings file, a local
schema or a workspace folder changes. It downloads at most 32 schemas per session, not
counting failed downloads, and logs once when it reaches that limit.
After a successful download, it rechecks only open files that select that URL.

## JSON Schema limits

These limits apply to every schema, whatever named it. [design.md](design.md#--schema) gives the
reason for each.

- **A file's `$schema`.** jsonvet reads it in the file's top-level object. A local path is relative
  to the file's folder. A fragment, as in `s.json#`, is dropped. A `$schema` in JSON Lines is
  skipped.
- **Missing schema.** A `$schema` path to a missing file is skipped too, since a schema under
  `node_modules` may not be installed in CI. A note on stderr, and in JSON, JSON Lines and SARIF
  reports, names the path once, however many files name it, and the exit code is unchanged. With
  `--require-schema-files`, each such file has a schema error at the `$schema` value instead, so a
  typo fails the run (exit 1).
- **Unusable schema.** A `$schema` file that exists but cannot be read or used is
  a schema error at the `$schema` value. A schema named by `--schema` or a config file that is
  missing or cannot be used is a usage error (exit 2).
- **Inside the project.** A local schema named by `$schema` or by a config file the search finds must
  be inside the checked file's own project: the folder where the [config
  search](usage.md#configuration-file) stops. jsonvet refuses any path that is absolute, has a drive or network prefix such as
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
  Integers beyond 64 bits are compared as doubles, so `uniqueItems` can call two different ones
  equal, such as 18446744073709551616 and 18446744073709551617.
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
  pattern could not be checked. If the document fails whether or not the pattern matches, only
  that other error is reported. A schema with more than 1,000 different patterns, or a pattern that takes more than 2 MB
  compiled, cannot be used. The schemas one run reads may also hold no more than 1,000 patterns
  between them, each schema's different patterns counted on their own. The schema that goes past
  that is a usage error (exit 2) wherever it was named, and the run stops. The largest pattern in
  SchemaStore takes 715 KB, its schema has 457 patterns, and SchemaStore's 43 schemas with the
  most patterns hold 994 between them.
- **The schema file.** It may be in any dialect. What jsonvet does with a schema it cannot use depends on what named it, as **Unusable
  schema** above says. A schema is unusable in these cases:
  - a `$ref` to another file, or to a place the file does not have, even if nothing uses that `$ref`. A `$ref` resolves
    as jsonschema resolves it, against the base the `$id`s above it set;
  - nesting deeper than 128 levels, where each `$ref` followed counts as a level;
  - more than 5,000,000 objects and arrays with each `$ref` replaced by what it points at, every
    time it is followed, and every value in each `enum` and `const`. Beside
    `unevaluatedProperties` or `unevaluatedItems`, the schemas that apply to the same value
    (`allOf`, `anyOf`, `oneOf`, `if`, `then`, `else`, `dependentSchemas` and `$ref`s) count
    twice. SchemaStore's 1.6 MB `azure-pipelines.json` comes to about 3,210,000.

  A `$ref` back to a schema it is inside, as in `{"items": {"$ref": "#"}}`, is recursion and is
  fine.
