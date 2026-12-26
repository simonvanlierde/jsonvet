# Contributing

To report a bug or ask for a feature, open an
[issue](https://github.com/simonvanlierde/jsonvet/issues). Say what you did, what you expected,
what happened, and the jsonvet version (`jsonvet --version`). Report a vulnerability as
[SECURITY.md](SECURITY.md) says, not in an issue.

Everyone here follows the [code of conduct](CODE_OF_CONDUCT.md).

To build jsonvet, run its checks and tests, or cut a release, read
[DEVELOPMENT.md](DEVELOPMENT.md).

## Pull requests

`main` takes changes only through pull requests. Write commit subjects as
[Conventional Commits](https://www.conventionalcommits.org/), such as
`fix(parser): reject a lone CR in a JWCC comment`. A change in behaviour comes with a test that
fails without it, and a bug fix with a test that reproduces the bug. A change that reopens a
choice in [docs/decisions/](docs/decisions/README.md) brings the evidence its "Revisit if" asks for.
A pull request over 500 changed lines (generated files excluded) gets a CI warning: split a
refactor into its own pull request.

Put each detail of the docs in one place and link to it: the README to get started,
`docs/usage.md`, `docs/ci.md` and `docs/schemas.md` for the reference, `docs/design.md` for why, and
[docs/decisions/](docs/decisions/README.md) for the choices behind it.

## Choosing dependencies

Prefer the standard library or a crate the workspace already uses. A new dependency in `jsonvet`
or `jsonvet-cli` needs a reason in the pull request: what it saves, that it is maintained, and for
a speed-up, the measurement [0004](docs/decisions/0004-measure-before-adopting-a-speed-up.md) asks
for. `cargo deny` checks that every crate in `Cargo.lock` comes from crates.io, has a permissive
licence and has no RustSec advisory or unmaintained notice. Renovate bumps the pins
([schedule](docs/design.md#dependencies-and-pins)); do not bump a pin by hand.

## Sign off your commits

Every commit in a pull request has a `Signed-off-by:` line, which says you wrote the change
or have the right to submit it under the MIT and Apache-2.0 licenses: the
[Developer Certificate of Origin 1.1](https://developercertificate.org/). `git commit -s` adds
it. `git rebase --signoff upstream/main` adds it to commits you already made. The `DCO sign-off`
check fails any pull request with a commit that lacks it, the maintainer's and Renovate's
included.

## Who maintains this

[GOVERNANCE.md](GOVERNANCE.md) names the maintainer, who can publish each package, and what
happens if the maintainer is unavailable. [docs/roadmap.md](docs/roadmap.md) says what is planned.
