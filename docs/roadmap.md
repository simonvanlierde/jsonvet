# Roadmap

See what is planned for jsonvet next: install channels, formatter and editor features, and speed.

The list covers the year to October 2027 in rough order, with no release dates. Last reviewed
2026-12-02. Released work is in [CHANGELOG.md](../CHANGELOG.md), and
[GOVERNANCE.md](../GOVERNANCE.md) says who decides what goes here. Ideas and bugs go in
[GitHub issues](https://github.com/simonvanlierde/jsonvet/issues).

## Planned

1. **Listings in linter registries and tool managers:** aqua and Trunk first, then MegaLinter.
2. **Faster scanning** of numbers, non-ASCII strings and many small files
   ([#353](https://github.com/simonvanlierde/jsonvet/issues/353)).
3. **Sorting keys** in `jsonvet fmt`, opt-in, with comments kept with their keys
   ([#352](https://github.com/simonvanlierde/jsonvet/issues/352)).
4. **Zed setup** for the language server
   ([#355](https://github.com/simonvanlierde/jsonvet/issues/355)).
5. **Completion and hover from the schema** in `jsonvet lsp`
   ([#354](https://github.com/simonvanlierde/jsonvet/issues/354)).
6. **More ways to install.** A Homebrew tap
   ([#209](https://github.com/simonvanlierde/jsonvet/issues/209)), then conda-forge, winget,
   nixpkgs, AUR and mise ([#210](https://github.com/simonvanlierde/jsonvet/issues/210)). Each
   channel installs the release archives or wheels, so it follows a release.

## Not planned

- Fetching anything from the network by default, schemas included
  ([0006](decisions/0006-offline-json-schema-in-every-build.md)).
- A wall-clock timeout in place of the deterministic caps
  ([0010](decisions/0010-schema-limits-are-deterministic-caps.md)).
- `unsafe` code ([0002](decisions/0002-no-unsafe-code.md)).
- The formats in [design.md](design.md#not-supported): JSON text sequences (RFC 7464) and
  Hjson.
