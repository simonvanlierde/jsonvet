# Governance

jsonvet has one maintainer: Simon van Lierde
([@simonvanlierde](https://github.com/simonvanlierde)). This page says who decides what and who
can change the repository and the packages.

## How decisions are made

- The maintainer decides what goes in and what goes on the [roadmap](docs/roadmap.md), reviews and
  merges every pull request, triages issues, tags releases, and handles security reports as
  [SECURITY.md](SECURITY.md) says.
- Anyone can propose a change in an issue or a pull request, as
  [CONTRIBUTING.md](CONTRIBUTING.md) describes. The maintainer says yes, asks for changes, or says
  no with a reason, in the open on that issue or pull request.
- The maintainer writes down in [docs/decisions/](docs/decisions/README.md) each choice that was
  argued or measured against an alternative, so the reasoning stays visible.
- The maintainer enforces the [code of conduct](CODE_OF_CONDUCT.md).

## Access

- @simonvanlierde is the only account with access to the repository, as admin.
- `main` takes changes only through pull requests, with the checks in the `protect-main` ruleset
  passing, including the `DCO sign-off` check. Force-pushes and deletion are blocked. The ruleset
  asks for one approving review, which the admin may skip when merging, since there is no second
  reviewer.
- The current packages are `jsonvet` on PyPI and `jsonvet` and `jsonvet-cli` on crates.io.
  @simonvanlierde is the only owner of each. Only `release.yml` publishes them,
  through trusted publishing with no stored token. Its `pypi` and `crates-io` environments accept
  only `v*` tags and wait for an approval from @simonvanlierde.
- The VS Code extension `simonvanlierde.jsonvet` is also published by `release.yml`, to the
  Marketplace and Open VSX through trusted publishing, so all four registries hold no stored
  token. The `vscode-marketplace` and `open-vsx` environments also accept only `v*` tags and wait
  for an approval from @simonvanlierde. That approval gates the publish job. The Marketplace
  trusts the repository and `release.yml`, not the environment.
- The maintainer signs release tags with their key ([CONTRIBUTING.md](CONTRIBUTING.md#releasing)).
- Renovate opens the dependency pull requests.

## If the maintainer is unavailable

A named person can take over the GitHub repository. The recovery details for PyPI, crates.io and
Zenodo are in an emergency-access vault.

The code, the release history and the docs are public under the MIT and Apache-2.0 licenses, so anyone can fork the
project. Installed copies, the pre-commit hook and the GitHub Action keep working without upkeep,
because each release is pinned on PyPI and crates.io.

## Changes to this page

The maintainer changes this page through a normal pull request. A new maintainer is named here
first, with how they are added and how decisions are made among them.
