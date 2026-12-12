# Decision records

Each record is a choice where we measured or argued an alternative and turned it down, with the
numbers, so nobody argues it again without new evidence. A new decision lands in the same pull
request as its code.

A record has Context, Options (with their numbers, date and setting, or "argued, not measured"),
Decision, Consequences, Confirmation (the test or CI job that keeps it true) and Revisit if, as in
[MADR 4](https://adr.github.io/madr/).

We don't rewrite an accepted record. To change a decision, bring what its "Revisit if" asks for
and add a new record; the old one gets `Status: superseded by NNNN (YYYY-MM-DD)`. Fixing a typo,
a link or a renamed test is fine.

| # | Decision | Date |
| --- | --- | --- |
| [0001](0001-one-parser-and-the-1.4-contract.md) | One hand-written parser for six dialects, under a contract with check-json5 1.4 | 2026-10-13 |
| [0002](0002-no-unsafe-code.md) | No unsafe code | 2026-10-19 |
| [0003](0003-siphash-for-duplicate-keys.md) | SipHash with OS keys for the duplicate-key index | 2026-10-20 |
| [0004](0004-measure-before-adopting-a-speed-up.md) | Measure a speed-up first, and weigh it against what it costs | 2026-10-19 |
| [0005](0005-nearest-config-file-replaces.md) | The nearest config file applies, and replaces the ones above it | 2026-10-20 |
| [0006](0006-offline-json-schema-in-every-build.md) | `--schema` on the jsonschema crate, offline, in every build (superseded in part by 0016) | 2026-10-18 |
| [0007](0007-hand-written-output-with-one-escaping-rule.md) | SARIF written by hand, with one escaping rule for every output | 2026-10-14 |
| [0008](0008-binary-wheels-behind-a-placeholder.md) | A Rust binary in PyPI wheels, installed through a `setup.py` placeholder | 2026-10-13 |
| [0009](0009-where-the-config-search-stops.md) | Where the config search stops, and what a bad config may show | 2026-10-20 |
| [0010](0010-schema-limits-are-deterministic-caps.md) | `--schema` limits are deterministic caps, not a timeout | 2026-10-20 |
| [0011](0011-release-tooling.md) | cargo-release bumps the version, the tag starts the rest | 2026-10-21 |
| [0012](0012-schema-paths-stay-in-the-project.md) | Schema paths from a project stay in it, and their errors quote nothing | 2026-10-23 |
| [0013](0013-messages-in-a-plain-catalog.md) | Messages in a plain catalog, picked from the locale, with machine output in English | 2026-10-28 |
| [0014](0014-schema-checks-the-documents-own-nodes.md) | `--schema` checks the document's own nodes, through jsonschema's `Json` trait | 2026-11-01 |
| [0015](0015-a-language-server-on-lsp-server.md) | A language server in the CLI, on lsp-server, with messages in serde_json | 2026-11-06 |
| [0016](0016-opt-in-schemastore-catalog.md) | An opt-in SchemaStore catalog over HTTPS (superseded in part by 0021 and 0023) | 2026-11-10 |
| [0017](0017-docs-pages-built-with-marked.md) | The docs pages are built from the Markdown with marked (superseded by 0019) | 2026-11-11 |
| [0018](0018-docs-search.md) | Docs search is a build-time index in a script of its own (superseded by 0019) | 2026-11-15 |
| [0019](0019-docs-on-starlight.md) | The docs are built with Starlight, under a docs CSP that hashes its inline scripts and styles | 2026-11-16 |
| [0020](0020-json-lines-records.md) | JSON Lines output: the JSON diagnostic, a record per file, a summary last | 2026-11-28 |
| [0021](0021-unusable-catalog-schema-is-a-note.md) | A catalog schema that cannot be used is a note, and the file is checked without a schema | 2026-11-30 |
| [0022](0022-syntax-error-recovery.md) | Recover after the first syntax error without changing the first pass | 2026-12-03 |
| [0023](0023-remote-schemas-from-your-own-config.md) | Remote `$schema` URLs under prefixes in your own config file | 2026-12-04 |
| [0024](0024-diff-preview-output-and-exit-status.md) | `--diff` prints unified diffs of the write path, and exits 1 when a file would change | 2026-12-11 |
