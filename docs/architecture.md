# jsonvet architecture

Follow a check from the CLI, editor or playground through the parser to its diagnostics.
See the [design](design.md) and [decisions](decisions/README.md) for why each part works this way.

Last reviewed: 2026-12-10

## How a check runs

The library in `crates/jsonvet/` parses text and returns a report of problems with their positions.
It works in memory. The command line and language server in `crates/jsonvet-cli/`
and the playground's WebAssembly build both use the library. The hook and GitHub Action install
the CLI wheel.

```mermaid
flowchart LR
  files["files and stdin"] --> cli["jsonvet CLI: args, settings, walk"]
  vscode["VS Code extension"] -- "LSP over stdio" --> lsp["jsonvet lsp"]
  playground["playground page"] --> wasm["jsonvet-wasm"]
  subgraph library ["crates/jsonvet"]
    parse["parse: events"] --> rules["rules and suppressions"] --> report["report"]
    parse --> fixes["fix and format"]
  end
  cli --> parse
  lsp --> parse
  wasm --> parse
  parse --> schema["schema validation: jsonschema (CLI and LSP only)"]
  report --> out["CLI output"]
  schema --> out
  report --> editor["editor diagnostics"]
  schema --> editor
```

1. The CLI's `settings.rs` resolves settings for each file, and `glob.rs` matches the file
   patterns. The walk, language server and [file inspection](usage.md#inspect-a-file) share
   this resolver. Inspection reports the selected policy without validating or fetching schemas.
2. The library's `parse.rs` reads the bytes with a stack of open containers instead of recursion
   and emits value events when the caller asks for them. The parser and inline suppressions
   produce diagnostics with byte offsets. A separate pass looks only for further syntax errors.
3. If a schema applies, the validator folds the same events into the values jsonschema checks
   (`crates/jsonvet-cli/src/schema/`) and places each schema error at its key or value.
   The CLI includes these errors in its report. The language server checks local schemas, and
   `$schema` URLs your own config allows ([remote schemas](schemas.md#remote-schemas)), for
   diagnostics and uses them for completion and hover. The browser build does not check schemas.
4. The CLI turns byte offsets into lines and columns and writes its report as text, JSON, JSON Lines,
   SARIF or GitLab Code Quality. `--fix` and `jsonvet fmt` write the result through `write.rs`, which
   replaces a file safely.

## The parts

```text
crates/jsonvet/        library: the parser, rules and positions. Depends on hashbrown, memchr and
                       unicode-properties.
crates/jsonvet-cli/    jsonvet CLI: arguments, config, output, --schema
                       (jsonschema, serde_json) and the language server, `jsonvet lsp`
                       (lsp-server). Built into the PyPI wheels by maturin.
crates/jsonvet-wasm/   the library as WebAssembly for the playground: `check`, `fix`, `format` and `version`
editors/vscode/        the VS Code extension: a thin client for `jsonvet lsp`, in TypeScript
playground/            the browser playground: a static page around the wasm
scripts/docs-site/    builds the reference pages and copies the playground into the same site
setup.py               placeholder that pre-commit installs: pins the jsonvet wheel
action.yml             the GitHub Action: installs the jsonvet wheel from PyPI and runs it
fuzz/  tests/  scripts/
```

### The library interface

The public API is `check`, `Config`, `Dialect`, `UnknownDialect`, `Rule`, `Severity`, `UnknownRule`,
`Location`, `Report`, `Problem`, `Related` and `RelatedKind` ([docs.rs](https://docs.rs/jsonvet)).
Each type is `#[non_exhaustive]` or has private fields, so a new variant or field is not a breaking
change. Other exports serve jsonvet's own crates and are outside the versioned API.
See the [library source](../crates/jsonvet/src/lib.rs) for those exports.

`format` is the formatter behind `jsonvet fmt`. It checks the text first and returns the report if
there is a syntax error. Then it reads its own token stream, so the check path is unchanged: it
attaches each comment to the token it sits next to, and lays the tree out from the tree alone, so
a second run changes nothing. The tree is flat vectors of 16-byte records with 32-bit offsets into
the text. JSON Lines writes one record at a time. For other dialects a first pass counts the output
before allocation. Both paths reject output larger than 64 MiB or 16 times the input, whichever is
greater. The formatter recurses once per nesting level, which `max_depth` bounds.

`check` takes UTF-8 text and returns syntax and rule problems together in a `Report`, with offsets
on character boundaries. A `Report` is `Send` but not `Sync`, because `location` caches line starts
inside it.

The parser keeps an explicit stack of frames, not recursion, so the depth limit is a setting and
not the call stack's size. Past 32 keys, an object's keys go through a hash index keyed with std's
SipHash, seeded by the OS, to resist deliberate hash collisions
([0003](decisions/0003-siphash-for-duplicate-keys.md)). The workspace forbids `unsafe` code
([0002](decisions/0002-no-unsafe-code.md)).

### Python packaging

pre-commit installs a `language: python` hook with `pip install .`. The root `setup.py` is a
placeholder that depends on the exact released `jsonvet` wheel, so a hook install downloads a
binary and never compiles Rust ([0008](decisions/0008-binary-wheels-behind-a-placeholder.md)).
maturin builds the wheels with `bindings = "bin"`, for Linux (glibc 2.28 or newer, and musl),
macOS and Windows, each on x86-64 and arm64.
