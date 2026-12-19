# Security

jsonvet reads files it did not write, often in CI on pull requests from strangers. So I treat a
crafted file that does any of these as a security bug:

- crashes jsonvet, hangs it, or makes it use far more memory or time than the file's size explains;
- gets an output line past the escaping, so it can drive a terminal or pass for a GitHub workflow
  command;
- makes the GitHub Action read or write outside the files it was given.

That holds for every file jsonvet reads: the files it checks, config and ignore files, and
schemas. A way to make jsonvet read or show a file outside the project, through a schema path the
project picks, is a security bug too
([0012](docs/decisions/0012-schema-paths-stay-in-the-project.md)).

[docs/assurance-case.md](docs/assurance-case.md) argues how jsonvet meets these requirements.

jsonvet downloads nothing by default. Only the `--schema-catalog` option and `remote-schemas` in
your own config file, or in one you name with `--config`, make it contact a host. A project's
config file cannot turn either on
([0023](docs/decisions/0023-remote-schemas-from-your-own-config.md)). So a way to make jsonvet
contact a host you did not allow, or download a `$schema` URL outside your `remote-schemas`
prefixes, redirects included, is a security bug too. Report it as below.

## Known limits

Three cases are known and still open. Until they close, review schema changes in pull requests
from strangers before CI runs them. The first two need a schema that jsonvet cannot check one part
at a time ([design.md](docs/design.md#--schema)).

- jsonschema collects every error of one validation call before jsonvet sees any. So a schema
  that puts an `anyOf` around `additionalProperties` can take gigabytes on a document with many
  failing values ([sizes](docs/schemas.md#json-schema-limits)). Closing it needs a way in
  jsonschema to stop early.
- A string too costly to match against a pattern under an `allOf`, beside many strings that fail
  that pattern, costs more than the input explains, and the cost grows faster than the input.
  One beside 1,600,000 failing strings (a 9.6 MB file) took 62 s and 7.5 GB, against 6.3 s and
  1.35 GB without it.
- Compiling a schema's patterns is capped per pattern, per schema and per run
  ([caps](docs/schemas.md#json-schema-limits)), but what the caps allow is still far more than a
  schema's size explains. 1,000 patterns just under 2 MB compiled, in a 32 KB schema, take 3.5 s
  and 1.4 GB on a file that passes. A failing document, or one lookahead among the patterns, makes
  jsonvet compile them a second time to check it a member at a time: 7.5 s and 2.7 GB, or 11 s
  with the lookahead. That is the most for one run, however many schemas it reads.

Output grows linearly with the input, but can be many times its size: up to 172 times in GitHub
Actions, for a file of 200,000 duplicate keys of 4 bytes each. Duplicate-key reports stay
complete, as 1.4's are, so a CI log can be large.

## Report a vulnerability

Report a vulnerability privately through
[GitHub's vulnerability reporting](https://github.com/simonvanlierde/jsonvet/security/advisories/new),
not in a public issue or pull request. Include the file, or the smallest part of it that still
shows the problem, the command you ran, the jsonvet version (`jsonvet --version`) and the impact
you expect. I'll reply within a week, to say whether I can reproduce it and when I expect a fix.

## Fixes and disclosure

A fix ships in a new release on GitHub, PyPI and crates.io. Then I publish the GitHub security
advisory, with a CVE where one applies, and link it from the CHANGELOG. It credits you unless
you'd rather not be named.

## Scope

In scope:

- Anything in the list at the top of this page, for every file jsonvet reads.
- The GitHub Action (`action.yml` and `scripts/action.sh`), including its release check.
- The release workflow and the files it publishes.
- The playground: `crates/jsonvet-wasm`, `playground/` and `.github/workflows/pages.yml`, which
  deploys it to GitHub Pages.

Out of scope:

- The open cases under "Known limits". A new way to reach them, or a fix, is in scope.
- A vulnerability in a tool jsonvet builds on or runs, such as jsonschema, a runner or GitHub
  Actions. Report it upstream. A pin or setting that jsonvet should change is in scope.
- A check that jsonvet reports wrongly, or a file it accepts or rejects against its dialect.
  Open an issue for those.

## Supported versions

Fixes go into the newest jsonvet release.

## Verifying a release

From 3.1.0, releases have build provenance for the PyPI wheels and sdist, binary archives, SBOM
and `SHA256SUMS`. VS Code extensions have it from their first release in 4.1.0. Provenance records
that a file came from this repository's `release.yml` for the release tag. To check a file, use
the [GitHub CLI](https://cli.github.com/):

```bash
gh attestation verify jsonvet-x86_64-unknown-linux-gnu.tar.gz --repo simonvanlierde/jsonvet \
  --signer-workflow simonvanlierde/jsonvet/.github/workflows/release.yml \
  --source-ref refs/tags/v4.0.0
```

Use the tag of the release you downloaded.

The same works on a wheel downloaded from PyPI (`pip download jsonvet --no-deps`). From 3.5.0,
releases include the build provenance bundle. Add `--bundle jsonvet.intoto.jsonl` to use it
instead of fetching attestations from GitHub.

From 3.5.0, the binaries and jsonvet wheels also have a separate SBOM attestation. Add
`--predicate-type https://cyclonedx.org/bom` to check it. If you use a downloaded bundle, pass
`--bundle jsonvet.cdx.intoto.jsonl` instead of the build provenance bundle.

PyPI shows the wheels' own PEP 740 attestations on each file's page. To check downloaded
archives against the release's checksums, run `sha256sum --check --ignore-missing SHA256SUMS`.

The Linux and macOS binaries also embed their dependency list, so a scanner can check an
installed binary: `cargo audit bin $(command -v jsonvet)` (`cargo install cargo-audit`).

The GitHub Action checks that the wheel it downloads has provenance from `release.yml` on a
version tag, and stops if verification fails. It does not pin the exact source tag as the command
above does. See the [Action reference](docs/ci.md#github-action) for when it skips verification.
