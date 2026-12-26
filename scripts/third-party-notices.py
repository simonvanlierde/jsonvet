# /// script
# requires-python = ">=3.11"
# ///
"""Write the licence texts of the third-party code inside a jsonvet artifact.

Usage: python3 scripts/third-party-notices.py cargo CRATE OUT
       python3 scripts/third-party-notices.py npm METAFILE OUT

`cargo` covers the normal dependencies of a workspace crate at the versions in Cargo.lock, on every
target it ships for, so each platform's wheel holds the same file. `npm` covers the packages in an
esbuild metafile, whose paths are relative to the current folder. A package without a licence file
is listed with the licence and authors it declares, and named on standard error.
"""

import json
import re
import runpy
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LICENSE_FILE = re.compile(
    r"(un)?licen[cs]e([-._].*)?|copying(\..*)?|copyright(\.txt|\.md)?|(third-?party-?)?notices?(\.txt|\.md)?",
    re.IGNORECASE,
)


def cargo(*args: str) -> str:
    """Run cargo on the locked workspace and return what it prints."""
    command = ["cargo", *args, "--locked", "--manifest-path", str(ROOT / "Cargo.toml")]
    return subprocess.run(command, check=True, stdout=subprocess.PIPE, encoding="utf-8").stdout  # noqa: S603


def crates(crate: str) -> list[tuple[dict, Path]]:
    """Every registry crate `crate` builds with, and its source folder."""
    if crate == "jsonvet-wasm":
        targets = ["wasm32-unknown-unknown"]
    else:
        targets = [target for *_, target in runpy.run_path(str(ROOT / "scripts/release-archives.py"))["TARGETS"]]
    # `cargo tree` and not the graph in `cargo metadata`, which turns on the dev-dependencies' features.
    tree = cargo("tree", "-p", crate, "-e", "normal", "--prefix", "none", *(f"--target={t}" for t in targets))
    used = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
    packages = json.loads(cargo("metadata", "--format-version=1"))["packages"]
    return [
        (package, Path(package["manifest_path"]).parent)
        for package in packages
        if package["source"] and (package["name"], f"v{package['version']}") in used
    ]


def npm_packages(metafile: str) -> list[tuple[dict, Path]]:
    """Every npm package with a file in the bundle, and its folder."""
    inputs = json.loads(Path(metafile).read_text(encoding="utf-8"))["inputs"]
    folders = {m[0] for path in inputs if (m := re.match(r".*node_modules/(@[^/]+/)?[^/]+", path))}
    return [(json.loads(Path(f, "package.json").read_text(encoding="utf-8")), Path(f)) for f in folders]


def main() -> int:
    """Exit 1 when no package is found, which means the wrong input."""
    kind, source, out = sys.argv[1:]
    packages = {"cargo": crates, "npm": npm_packages}[kind](source)
    if not packages:
        print(f"{source}: no third-party packages", file=sys.stderr)
        return 1

    summary: list[str] = []
    # Many packages ship the same text: print it once, under the names of all of them. The key ignores
    # line breaks and indentation, the only difference between most copies of Apache-2.0.
    texts: dict[str, tuple[str, list[str]]] = {}
    for package, folder in sorted(packages, key=lambda p: (p[0]["name"], p[0]["version"])):
        name = f"{package['name']} {package['version']}"
        line = f"{name}: {package.get('license') or 'no licence declared'}"
        files = sorted(f for f in folder.rglob("*") if LICENSE_FILE.fullmatch(f.name) and f.is_file())
        if not files:
            authors = ", ".join(package.get("authors") or []) or "not named"
            line += f" (the package has no licence file; authors: {authors}; {package.get('repository')})"
            print(f"no licence file: {line}", file=sys.stderr)
        summary.append(line)
        for file in files:
            text = file.read_text(encoding="utf-8").strip("\n")
            names = texts.setdefault(" ".join(text.split()), (text, []))[1]
            if name not in names:
                names.append(name)

    rule = "=" * 80
    parts = [
        "This jsonvet package contains third-party software under the licences below.",
        "\n".join(summary),
        *(f"{rule}\n{', '.join(names)}\n{rule}\n\n{text}" for text, names in texts.values()),
    ]
    Path(out).write_text("\n\n".join(parts) + "\n", encoding="utf-8", newline="\n")
    print(f"{out}: {len(packages)} packages, {len(texts)} texts")
    return 0


if __name__ == "__main__":
    sys.exit(main())
