#!/usr/bin/env bash
# The jsonvet GitHub Action's step, run by action.yml with the inputs in FILES, ARGS, SARIF and
# VERSION. scripts/test-action.sh sources this file to test the functions one by one.
#
# It runs on Linux, macOS and Windows runners, and macOS may run bash 3.2: no `set -u` (bash 3.2
# calls an empty array unbound), no globstar, no mapfile.
set -o pipefail

error() {
  echo "::error title=jsonvet action::$*" >&2
}

# Prints the pip version specifier for the jsonvet to install, empty for the newest release.
# Arguments: the `version` input, the action's ref, the action's Cargo.toml.
resolve_spec() {
  local version="$1" ref="$2" cargo_toml="$3"
  local exact='^[0-9]+\.[0-9]+\.[0-9]+((a|b|rc)[0-9]+|\.post[0-9]+)?$' series='^[0-9]+(\.[0-9]+)?\.\*$' tag='^v[0-9]+(\.[0-9]+){0,2}$'
  if [[ -n "$version" ]]; then
    if [[ "$version" == latest ]]; then
      echo ""
    elif [[ "$version" =~ $exact || "$version" =~ $series ]]; then
      echo "==$version"
    else
      error "version must be X.Y.Z, X.Y.ZrcN, X.Y.Z.postN, X.*, X.Y.* or latest, not '$version'"
      return 2
    fi
  elif [[ "$ref" =~ $tag ]]; then
    version="${ref#v}"
    local dots="${version//[^.]/}"
    # A full version pins it; a major or minor tag takes the newest release under it.
    if [[ ${#dots} -eq 2 ]]; then echo "==$version"; else echo "==$version.*"; fi
  else
    # A commit SHA or a branch: the version in that commit's Cargo.toml, which between
    # releases is the last release, not the code in that commit.
    version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$cargo_toml" | head -n 1)
    if [[ -z "$version" ]]; then
      error "found no version in $cargo_toml; set the version input"
      return 2
    fi
    echo "::notice title=jsonvet action::${ref:-this action} is not a release tag, so it installs jsonvet $version, the release named in its Cargo.toml" >&2
    echo "==$version"
  fi
}

# Sets up this script's git calls: `git_options` for all of them, and a `git` that passes them.
# Call it in a subshell, so that nothing else trusts the folder.
prepare_git() {
  local workspace reason
  # git runs core.fsmonitor as a command when it reads the index.
  git_options=(-c core.fsmonitor=false)
  git() { command git "${git_options[@]}" "$@"; }
  [[ -n "$GITHUB_WORKSPACE" ]] || return 0
  if [[ ! -e "$GITHUB_WORKSPACE/.git" ]]; then
    # git would take a workspace laid out like a .git folder, which a pull request can commit, for
    # the repository. Naming the .git that is not there stops the search, unless the job itself
    # says where the repository is.
    [[ -n "$GIT_DIR" ]] || git_options+=("--git-dir=$GITHUB_WORKSPACE/.git")
  elif ! reason=$(git rev-parse 2>&1) && [[ "$reason" == *safe.directory* ]]; then
    # In a container job another user can own the checkout, and git then refuses it with advice to
    # set safe.directory. Trust the workspace, the folder the job checked out to: a pull request
    # cannot commit its .git.
    workspace=$(cd "$GITHUB_WORKSPACE" && pwd -P) || return
    git_options+=(-c "safe.directory=$workspace")
    # In a partial clone, reading a missing object fetches it with commands the repository's
    # settings can name, such as core.sshCommand. No allowed protocol means no fetch.
    export GIT_ALLOW_PROTOCOL=
    if ! reason=$(git rev-parse 2>&1) && [[ "$reason" == *safe.directory* ]]; then
      echo "::warning title=jsonvet action::another user owns the checkout, and $(git version) is too old for this step to trust it: that needs git 2.38 or later" >&2
    fi
  fi
}

# Prints the index entries of the default list, each with its `ls-files -t` tag and ending in NUL:
# the same file names as the pre-commit hook's `files` pattern. A pathspec `*` also matches `/`, so
# `*.json` finds files at any depth.
tracked_files() (
  prepare_git
  git ls-files -z -s -t -- '*.json' '*.jsonc' '*.json5' '*.geojson' \
    '*.jsonld' '*.hujson' '*.jwcc' '*.code-workspace' '*.code-snippets' \
    '*.webmanifest' '*.jsonl' '*.ndjson' '.babelrc' '*/.babelrc'
)

# Prints the files that paths and globs name, each ending in NUL. Arguments: the Python, then the
# paths and globs. Python expands the globs, since bash 3.2 has no globstar. A pattern that matches
# nothing stays as it is, so jsonvet reports it as unreadable rather than checking nothing. A file
# two patterns match is checked once. Wildcards skip symlinks, like the default list: glob.glob
# follows them, so a link `loop -> .` repeats the tree under `**` and `out -> /` leaves the
# repository. Wildcards also skip what git ignores, such as node_modules, as jsonvet does for a
# folder.
expand_globs() (
  python="$1"
  shift
  prepare_git
  # The full path: on Windows, Python looks for a bare `git` in the current directory first, where
  # the checked-out repository can hold a git.exe.
  git=$(type -P git)
  [[ -n "$git" && -f "$git.exe" ]] && git="$git.exe"
  "$python" -I -c '
import glob, os, subprocess, sys
from fnmatch import fnmatch

def expand(done, parts):
    if not parts:
        if "/".join(done):
            yield "/".join(done)
        return
    head, rest = parts[0], parts[1:]
    if not glob.has_magic(head):
        path = "/".join(done + [head]) or "/"
        # A symlinked directory is not entered, as the wildcards enter none either.
        if os.path.lexists(path) and not (rest and os.path.islink(path)):
            yield from expand(done + [head], rest)
        return
    try:
        entries = list(os.scandir("/".join(done) + "/" if done else "."))
    except OSError:
        return
    if head == "**":
        yield from expand(done, rest)
    for entry in entries:
        if entry.is_symlink() or entry.name.startswith(".") and not head.startswith("."):
            continue
        if head == "**":
            if entry.is_dir():
                yield from expand(done + [entry.name], parts)
            elif not rest:
                yield "/".join(done + [entry.name])
        elif fnmatch(entry.name, head) and (not rest or entry.is_dir()):
            yield from expand(done + [entry.name], rest)

def run_git(*args, stdin=b"", codes=(0,)):
    try:
        done = subprocess.run([*git, *args], input=stdin, capture_output=True)
        code, reason, output = done.returncode, os.fsdecode(done.stderr), done.stdout
    except OSError as error:
        code, reason, output = None, str(error), None
    # Outside a git work tree nothing is ignored, and that is no problem to report. A fetch this
    # script blocks leaves out a .gitignore, though git succeeds.
    if code not in codes and "not a git repository" not in reason or "not allowed" in reason:
        print("::warning title=jsonvet action::globs in the files input may match files git "
              f"ignores: git {args[0]} said:", *reason.split(), file=sys.stderr)
    return output if code in codes else None

def ignored(paths):
    top = run_git("rev-parse", "--show-toplevel") if git[0] and paths else None
    if top is None:
        return set()
    top = os.path.join(os.path.realpath(os.fsdecode(top.rstrip(b"\r\n"))), "")
    index = run_git("ls-files", "-z", "-s", "--full-name", "--", ":(top)")
    if index is None:
        return set()
    # One path outside the work tree or in a submodule makes check-ignore refuse them all, so
    # those are not asked about and count as not ignored.
    submodules = tuple(os.fsdecode(entry.split(b"\t", 1)[1]) + "/"
                       for entry in index.split(b"\0") if entry.startswith(b"160000 "))
    asked = {}
    for path in paths:
        folder, name = os.path.split(path)
        full = os.path.join(os.path.realpath(folder or "."), name)
        inside = full[len(top):].replace(os.sep, "/")
        if full.startswith(top) and not inside.startswith(submodules):
            # With the :(top) prefix, a name that itself starts with a colon is only a name.
            asked[path] = os.fsencode(":(top)" + inside)
    # Exit 1 means none is ignored.
    found = run_git("check-ignore", "-z", "--stdin", codes=(0, 1),
                    stdin=b"".join(spec + b"\0" for spec in asked.values()))
    found = set((found or b"").split(b"\0"))
    return {path for path, spec in asked.items() if spec in found}

split = sys.argv.index("--")
git = sys.argv[1:split]
matches = []
for pattern in sys.argv[split + 1:]:
    # Wildcards match files only: jsonvet cannot check a folder.
    matches.append((pattern, [p for p in sorted(expand([], pattern.replace(os.sep, "/").split("/")))
                              if not (glob.has_magic(pattern) and os.path.isdir(p))]))
skip = ignored([p for pattern, matched in matches if glob.has_magic(pattern) for p in matched])
seen = set()
for pattern, matched in matches:
    # A name given in full is checked even when git ignores it.
    matched = [p for p in matched if not (glob.has_magic(pattern) and p in skip)]
    for path in matched or [pattern]:
        if path not in seen:
            seen.add(path)
            sys.stdout.buffer.write(os.fsencode(path.replace(os.sep, "/")) + b"\0")
' "$git" "${git_options[@]}" -- "$@"
)

# Fills `files` with what to check. Arguments: the `files` input, the Python that expands globs.
list_files() {
  local input="$1" python="$2" file line list temp status=0
  files=()
  # A file, not a pipe: bash loses the exit status of a process substitution.
  temp="${RUNNER_TEMP:-${TMPDIR:-/tmp}}"
  list=$(mktemp "${temp//\\//}/jsonvet-files.XXXXXX") || return 2
  if [[ -n "$input" ]]; then
    # Word splitting is the point: the input is a space-separated list.
    set -f
    # shellcheck disable=SC2206
    local words=($input)
    set +f
    if expand_globs "$python" "${words[@]}" > "$list"; then
      # jsonvet reads a file named `-` as standard input, so it gets a `./`.
      while IFS= read -r -d '' file; do
        [[ "$file" == - ]] && file=./-
        files+=("$file")
      done < "$list"
    else
      error "could not expand the files input, as the error above says"
      status=2
    fi
  elif tracked_files > "$list"; then
    # Only regular files: pre-commit's `types: [text]` skips symlinks (mode 120000) and submodules
    # (160000). A file that a sparse checkout left out (tag S) is not on disk. jsonvet reports any
    # other missing file.
    while IFS= read -r -d '' line; do
      file="${line#*$'\t'}"
      [[ "$line" == ?" 100"* ]] || continue
      [[ "$line" == S* && ! -e "$file" ]] || files+=("$file")
    done < "$list"
  else
    error "git could not list the tracked files, as its error above says. The default file list needs the workspace to have its own git checkout, not one in a folder above it: run actions/checkout first, or set the files input, which works without one"
    status=2
  fi
  rm -f "$list"
  return "$status"
}

# Checks the build provenance attestation of a downloaded jsonvet wheel: it must come from this
# repository's release.yml, run for a pushed v* tag. Releases before 3.1.0 have no attestation,
# so a spec that only they match installs with a notice, as on a runner without gh: only the
# runner's owner can take gh away or pick the spec. The wheel's file name never decides, since
# whoever controls the package index names the file. Arguments: the wheel, the pip version
# specifier, the `verify` input.
verify_wheel() {
  local wheel="$1" spec="$2" verify="$3" version
  # `jsonvet-<version>-<tags>.whl`, read without external commands.
  version=${wheel##*/}
  version=${version#*-}
  version=${version%%-*}
  if [[ "$verify" == false ]]; then
    echo "::notice title=jsonvet action::verify is false, so the jsonvet $version wheel's attestation is not checked" >&2
    return 0
  elif [[ "$verify" != true ]]; then
    error "verify must be true or false, not '$verify'"
    return 2
  fi
  # ==2.1.0, ==3.0.0.post1, ==3.0.*, ==2.*: no 3.1.0 or later can match.
  if [[ "$spec" =~ ^==[0-2]\. || "$spec" =~ ^==3\.0\. ]]; then
    echo "::notice title=jsonvet action::jsonvet $version has no attestation to check: releases before 3.1.0 have none" >&2
    return 0
  fi
  if ! command -v gh > /dev/null; then
    echo "::notice title=jsonvet action::this runner has no GitHub CLI (gh), so the jsonvet $version wheel's attestation is not checked; install gh to check it" >&2
    return 0
  fi
  # The certificate names the workflow and the ref it ran for: release.yml on a v* tag.
  if ! gh attestation verify "$wheel" --repo simonvanlierde/jsonvet \
    --cert-identity-regex '^https://github\.com/simonvanlierde/jsonvet/\.github/workflows/release\.yml@refs/tags/v[0-9]' > /dev/null; then
    error "the jsonvet $version wheel from PyPI has no valid attestation from simonvanlierde/jsonvet's release workflow, so it was not installed; set verify: false only if you trust your package index"
    return 2
  fi
}

# Writes the SARIF file. Arguments: the jsonvet binary, the Python, the SARIF path, then the
# jsonvet arguments with the SARIF format selected. Exit 1 means problems found, but older jsonvet
# treats `--format` as a file name. Check the document as well as the exit status.
write_sarif() {
  local jsonvet="$1" python="$2" sarif="$3"
  shift 3
  local status=0
  if ! mkdir -p -- "$(dirname -- "$sarif")" || ! : > "$sarif"; then
    error "cannot write the sarif file $sarif, as the error above says"
    return 2
  fi
  "$jsonvet" "$@" > "$sarif" || status=$?
  if [[ $status -gt 1 ]] || ! "$python" -I -c '
import json, sys
try:
    sys.exit(json.load(open(sys.argv[1], encoding="utf-8")).get("version") != "2.1.0")
except (OSError, ValueError, AttributeError):
    sys.exit(1)
' "$sarif"; then
    if [[ $status -gt 2 ]]; then
      error "jsonvet did not write SARIF to $sarif: it could not run (exit $status)"
    elif [[ $status -eq 2 ]]; then
      error "jsonvet did not write SARIF to $sarif (exit 2): check the args input and jsonvet.toml, as its error above says"
    else
      error "jsonvet did not write SARIF to $sarif (exit $status); the sarif input needs jsonvet 3.0.0 or later, and no -- in the args input"
    fi
    return 2
  fi
}

# The inputs come from the environment, in capitals.
# shellcheck disable=SC2153
main() {
  local spec
  spec=$(resolve_spec "$VERSION" "$ACTION_REF" "$GITHUB_ACTION_PATH/Cargo.toml") || exit 2

  local venv="$RUNNER_TEMP/jsonvet-venv" python=python3
  # On Windows `python3` can be the Microsoft Store stub.
  [[ "$RUNNER_OS" == Windows ]] && python=python
  # -I keeps the checked-out repository off Python's path, so a json.py or venv/ in it never runs.
  "$python" -I -m venv "$venv" || exit 2
  local bin="$venv/bin"
  [[ -d "$bin" ]] || bin="$venv/Scripts"
  # Downloaded first, so the wheel's attestation is checked before it is installed.
  # Forward slashes: a `\` in a Windows path would escape the next character in the glob.
  # A new folder for each use of the action in a job, so the glob finds only this wheel.
  local wheels
  wheels=$(mktemp -d "${RUNNER_TEMP//\\//}/jsonvet-wheel.XXXXXX") || exit 2
  "$bin/python" -I -m pip download -q --disable-pip-version-check --no-deps --only-binary :all: \
    -d "$wheels" "jsonvet$spec" || exit 2
  local found=("$wheels"/jsonvet-*.whl)
  verify_wheel "${found[0]}" "$spec" "$VERIFY" || exit 2
  # Only gh needs the token; jsonvet reads files from strangers.
  unset GH_TOKEN
  "$bin/python" -I -m pip install -q --disable-pip-version-check --no-deps --no-index "${found[0]}" || exit 2
  "$bin/jsonvet" --version

  set -f
  # shellcheck disable=SC2206
  local args=($ARGS)
  set +f
  list_files "$FILES" "$bin/python" || exit 2
  if [[ ${#files[@]} -eq 0 ]]; then
    echo "::warning title=jsonvet action::found no JSON files to check" >&2
  fi
  # NOTE: one command line for all files; Windows caps it at 32,767 characters, so a
  # repository with thousands of files needs batching there.

  # The first run controls the log and the step's exit status. It can report findings before
  # the report run writes them to a file.
  local status=0
  "$bin/jsonvet" "${args[@]}" -- "${files[@]}" || status=$?
  if [[ -n "$SARIF" ]]; then
    # The last --format wins. Keep the file separator after the report options.
    write_sarif "$bin/jsonvet" "$bin/python" "$SARIF" "${args[@]}" --format sarif -- "${files[@]}" || exit 2
  fi
  exit "$status"
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  main
fi
