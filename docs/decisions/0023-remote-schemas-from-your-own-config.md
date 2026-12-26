# 23. Remote `$schema` URLs under prefixes in your own config file

Status: accepted (2026-12-04)

Supersedes in part [0016](0016-opt-in-schemastore-catalog.md): a document's `$schema` URL can now
be downloaded, and a config file can enable that, but only your own.

## Context

[#374](https://github.com/simonvanlierde/jsonvet/issues/374) asks for a config setting that
fetches the schema a file names by URL, so a user does not download and point at it by hand. Under
0016 document URLs are never fetched and no config file can enable networking: a cloned project's
`jsonvet.toml` must not make jsonvet contact a host of the project's choosing. The language server
was offline too, and the request starts in an editor.

## Options

- **Stay offline.** The user downloads the schema and names it in `schemas`. No new code, but the
  schema goes stale and every project repeats the step.
- **A command line flag only**, such as a repeated `--schema-host`, like `--schema-catalog`.
  0016 stays whole, but an editor has no command line to pass it on.
- **An allowlist of URL prefixes in your own config file.** The user's own file and a file named
  with `--config` are the user's choice; a project's file is not, so there the key is a usage
  error.

Argued, not measured.

## Decision

The third option. `remote-schemas` lists HTTPS URL prefixes. A prefix ending in `/` allows every
URL below it, any other only itself. The host is compared exactly, so a user name in the URL or a
longer host name does not match. Dot segments and escaped path separators never match. Every
redirect must also stay under a prefix.

The allowlist holds for the whole run, read from `--config FILE` or else from your own config
file, also where a project config file applies to a file. `--no-config` allows none.

A document's top-level `$schema` URL under a prefix comes before the catalog, as a local `$schema`
does. Downloads reuse the catalog's HTTPS client, limits and seven-day cache, in a cache folder of
their own. A failed origin does not stop lookups at other origins or in the catalog. A remote
schema that cannot be used is a note, as in
[0021](0021-unusable-catalog-schema-is-a-note.md), and the file is checked without a schema.
Diagnostics do not quote the selected schema's contents, as with a local `$schema` path.
External `$ref`s stay unsupported.

The language server never waits for the network. It uses a single background worker and a
bounded queue to refresh missing or stale copies. The worker checks the current allowlist before
each download. A full queue lets checks continue using what is cached. When a download finishes,
the worker can take URLs that open files still need. Successful downloads recheck only the open
files that selected that URL. See [remote schemas](../usage.md#remote-schemas) for the limits.

## Consequences

No new dependency. Checks also read the user's own config when a project config file applies.
An error in the user's config stops those runs too. With remote prefixes set, jsonvet looks for a
`$schema` URL before checking a file.

A repository picks the paths and queries under a prefix, so it would pick the number of
downloads too. A CLI run, or a language server session, downloads at most 32 remote schemas, a
fixed count rather than a time budget (ADR 0010). Cached copies and requests skipped after an
origin failed do not count; in the language server, failed downloads do not either, as a `$schema`
typed one key at a time names many URLs that fail. A cache write deletes entries in its folder
neither downloaded nor used as a stale copy for four weeks, so query variants do not pile up.
Four weeks rather than the seven-day staleness window, as the catalog index is saved before the
schemas, and a run that refreshes one entry may still need another's stale copy as its fallback. Messages, reports and logs show a schema URL without
its user name, query or fragment.

## Confirmation

The tests in `crates/jsonvet-cli/tests/it/remote.rs` and the `remote_` tests in
`crates/jsonvet-cli/src/catalog.rs`.

## Revisit if

Users need external `$ref`s followed under the same prefixes, or a project needs a way to suggest
prefixes for its users to accept.
