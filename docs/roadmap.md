# Roadmap

The next plans for jsonvet are more listings and more ways to install it.

The list covers the year to October 2027 in rough order, with no release dates. Last reviewed
2026-12-02. Released work is in [CHANGELOG.md](../CHANGELOG.md), and
[GOVERNANCE.md](../GOVERNANCE.md) says who decides what goes here. Ideas and bugs go in
[GitHub issues](https://github.com/simonvanlierde/jsonvet/issues).

## Planned

1. **Listings in linter registries and tool managers:** aqua and Trunk first, then MegaLinter.
2. **More ways to install.** A Homebrew tap
   ([#209](https://github.com/simonvanlierde/jsonvet/issues/209)), then conda-forge, winget,
   nixpkgs, AUR and mise ([#210](https://github.com/simonvanlierde/jsonvet/issues/210)). Each
   channel installs the release archives or wheels, so it follows a release.

Further speed work waits for a file someone finds slow.

## Not planned

- Fetching anything from the network by default, schemas included
  ([0006](decisions/0006-offline-json-schema-in-every-build.md)).
- A wall-clock timeout in place of the deterministic caps
  ([0010](decisions/0010-schema-limits-are-deterministic-caps.md)).
- `unsafe` code ([0002](decisions/0002-no-unsafe-code.md)).
- The formats in [design.md](design.md#not-supported): JSON text sequences (RFC 7464) and
  Hjson.
