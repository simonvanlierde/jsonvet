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
longer host name does not match, and a dot segment, also percent-encoded, never matches. Every
redirect must also stay under a prefix.

The allowlist holds for the whole run, read from `--config FILE` or else from your own config
file, also where a project config file applies to a file. `--no-config` allows none.

A document's top-level `$schema` URL under a prefix comes before the catalog, as a local `$schema`
does. Downloads reuse the catalog's HTTPS client, limits and seven-day cache, in a cache folder of
their own. A remote schema that cannot be used is a note, as in
[0021](0021-unusable-catalog-schema-is-a-note.md), and the file is checked without a schema.
External `$ref`s stay unsupported.

The language server never waits for the network. It uses a single background worker and a
bounded queue to refresh missing or stale copies. The worker checks the current allowlist before
each download. A full queue lets checks continue using what is cached and leaves refused URLs
eligible for a later check. See [remote schemas](../usage.md#remote-schemas) for the limits.

## Consequences

No new dependency. Users with `remote-schemas` set read their own config file on every run, also
where a project config file applies, so an error in it stops those runs too. A run with prefixes
reads each file that holds `$schema` before checking it, as a catalog run reads every file.

## Confirmation

The tests in `crates/jsonvet-cli/tests/remote.rs` and the `remote_` tests in
`crates/jsonvet-cli/src/catalog.rs`.

## Revisit if

Users need external `$ref`s followed under the same prefixes, or a project needs a way to suggest
prefixes for its users to accept.
