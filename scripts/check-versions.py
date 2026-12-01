# /// script
# requires-python = ">=3.11"
# ///
"""Check that every place naming jsonvet's release version agrees.

The crates' version (Cargo.toml), the VS Code extension's (editors/vscode/package.json), the
`=x.y.z` pin of the library in the CLI crate, the wheel pin in the hook placeholder (setup.py), the
`rev:` in the hook examples (README.md, docs/usage.md and docs/format.md), the `jsonvet@X.Y.Z`
Trunk pin in docs/usage.md and a heading in the CHANGELOG must name the same release, or a hook
install would pull another version than the tag.

The speed table in docs/design.md, which `scripts/bench.py --write` fills in, must name the
release's minor version (`jsonvet 3.2` for 3.2.x), so each minor release measures again. The
README benchmark summary must match the table.

The minimum supported Rust has three places too: `rust-version` in Cargo.toml, the toolchain of
ci.yml's msrv job and `cargo +X` in the justfile's msrv recipe.

The manylinux_2_28 build image's digest and `RELEASE_RUST` are repeated across workflows (the
image in ci.yml's hook job and wheels.yml, the Rust in ci.yml, wheels.yml and bench.yml), and
Renovate bumps each copy on its own, so the copies must stay equal.

Every maturin pin (the justfile, the Python bindings' README and the maturin-action steps of ci.yml,
wheels.yml and release.yml) must name one version.

README.md and the Python bindings' README are published to crates.io and PyPI, where a relative
link breaks, so every link in them must be absolute.

action.yml's description must stay under 125 characters, or the release cannot be listed on the
GitHub Marketplace. The tag fixes it for good, so the check runs before one.

The CHANGELOG rule holds on main and on a release branch alike. Main keeps the last release's
version until a release commit bumps it, so `## [X.Y.Z]` exists there already; the release commit
moves the Unreleased entries under a new `## [X.Y.Z]` heading in the same change that bumps the
version.
"""

import json
import re
import sys
import tomllib
from pathlib import Path

from bench import readme_summary

# The GitHub Marketplace refuses an action whose description has 125 characters or more.
MARKETPLACE_ABOUT = 125

ROOT = Path(__file__).resolve().parent.parent
PUBLISHED_READMES = ["README.md", "crates/jsonvet-python/README.md"]  # shown on crates.io and PyPI
REV_DOCS = ["README.md", "docs/usage.md", "docs/format.md"]  # each shows one hook `rev:`


def relative_links(path: Path) -> list[str]:
    """Markdown link targets in the file that are neither absolute URLs nor in-page anchors."""
    return [t for t in re.findall(r"\]\(([^)\s]+)", path.read_text()) if not re.match(r"(https?://|mailto:|#)", t)]


def pep440(cargo: str) -> str:
    """Cargo's `2.0.0-alpha.1` as Python's `2.0.0a1`."""
    for long, short in (("-alpha.", "a"), ("-beta.", "b"), ("-rc.", "rc")):
        cargo = cargo.replace(long, short)
    return cargo


def first(pattern: str, path: str | Path) -> str | None:
    """The first group of the pattern's first match in the file, or None."""
    match = re.search(pattern, (ROOT / path).read_text(), re.MULTILINE | re.DOTALL)
    return match[1] if match else None


def main() -> int:
    """Print each version and exit 1 when they differ or the CHANGELOG has no heading for it."""
    package = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]
    cargo = package["version"]
    pins = re.findall(r"jsonvet==([^\"']+)", (ROOT / "setup.py").read_text())
    cli = tomllib.loads((ROOT / "crates" / "jsonvet-cli" / "Cargo.toml").read_text())
    cli_pin = cli["dependencies"]["jsonvet"]["version"].removeprefix("=")
    revs_per_doc = {doc: re.findall(r"^\s*rev: v(\S+)\s*$", (ROOT / doc).read_text(), re.MULTILINE) for doc in REV_DOCS}
    revs = [rev for found_revs in revs_per_doc.values() for rev in found_revs]
    found = {"Cargo.toml": pep440(cargo), "hook wheel pin": pins[0] if len(pins) == 1 else None}
    found["cli crate pin"] = pep440(cli_pin)
    found["vscode extension"] = pep440(
        json.loads((ROOT / "editors" / "vscode" / "package.json").read_text())["version"]
    )
    trunk = re.findall(r"jsonvet@(\S+)", (ROOT / "docs/usage.md").read_text())
    found["usage.md trunk pin"] = pep440(trunk[0]) if len(trunk) == 1 else None
    found.update({f"hook rev {i + 1}": pep440(rev) for i, rev in enumerate(revs)})
    print(f"{'cargo version':16} {cargo}")  # the tag's form; the rows below are PEP 440
    for where, version in found.items():
        print(f"{where:16} {version}")
    heading = f"## [{cargo}]"
    has_heading = any(line.startswith(heading) for line in (ROOT / "CHANGELOG.md").read_text().splitlines())
    print(f"{'CHANGELOG':16} {'has' if has_heading else 'lacks'} {heading}")
    msrvs = {
        "rust-version": package["rust-version"],
        "ci.yml msrv": first(r'^  msrv:$.*?toolchain: "([^"]+)"', ".github/workflows/ci.yml"),
        "just msrv": first(r"^msrv:\n\s+cargo \+(\S+)", "justfile"),
    }
    for where, version in msrvs.items():
        print(f"{where:16} {version}")
    minor = ".".join(cargo.split("-")[0].split(".")[:2])
    speed = first(r"<!-- speed:start -->.*?\| jsonvet (\S+) +\|", "docs/design.md")
    print(f"{'design.md speed':16} {speed}")
    table = first(r"<!-- speed:start -->(.*?)<!-- speed:end -->", "docs/design.md")
    claim = first(r"<!-- speed:start -->\n(.*?)<!-- speed:end -->", "README.md")
    speed_matches = bool(speed) and table is not None and claim == readme_summary(table.splitlines())
    print(f"{'README speed':16} {'matches' if speed_matches else 'differs from'} the table")
    workflows = Path(".github/workflows")
    image = r"container: (quay\.io/pypa/manylinux_2_28_x86_64:\S+)"
    shared = {
        "manylinux image": [first(image, workflows / name) for name in ("ci.yml", "wheels.yml")],
        "RELEASE_RUST": [
            first(r'RELEASE_RUST: "([^"]+)"', workflows / name) for name in ("ci.yml", "wheels.yml", "bench.yml")
        ],
    }
    for where, copies in shared.items():
        print(f"{where:16} {'equal' if len(set(copies)) == 1 and None not in copies else 'differ'}")
    maturin_files = {
        "justfile": (r"maturin@(\S+)", "justfile"),
        "python README": (r"maturin==(\S+)", "crates/jsonvet-python/README.md"),
        **{name: (r"maturin-version: v(\S+)", workflows / name) for name in ("ci.yml", "wheels.yml", "release.yml")},
    }
    maturin = {name: re.findall(pattern, (ROOT / path).read_text()) for name, (pattern, path) in maturin_files.items()}
    maturin_equal = all(maturin.values()) and len({pin for pins in maturin.values() for pin in pins}) == 1
    print(f"{'maturin pins':16} {'equal' if maturin_equal else 'differ'}")
    relative = {doc: relative_links(ROOT / doc) for doc in PUBLISHED_READMES}
    print(f"{'relative links':16} {sum(map(len, relative.values()))}")
    about = first(r"^description: ([^\n]*)", "action.yml") or ""
    print(f"{'action about':16} {len(about)} characters")
    if (
        any(len(found_revs) != 1 for found_revs in revs_per_doc.values())
        or len(set(found.values())) != 1
        or not has_heading
        or len(set(msrvs.values())) != 1
        or speed != minor
        or not speed_matches
        or any(len(set(copies)) != 1 or None in copies for copies in shared.values())
        or not maturin_equal
        or any(relative.values())
        or not 0 < len(about) < MARKETPLACE_ABOUT
    ):
        print("versions differ", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
