#!/usr/bin/env bash
# Tests the GitHub Action's logic in scripts/action.sh, without installing anything. CI runs it
# with /bin/bash, which is bash 3.2 on macOS: `bash scripts/test-action.sh`.
set -o pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=scripts/action.sh
. "$here/action.sh"

failures=0
fail() {
  echo "FAIL: $*"
  failures=$((failures + 1))
}

# Under a git hook these name the real repository; the scratch ones below must not write to it.
# shellcheck disable=SC2046
unset $(git rev-parse --local-env-vars)
# The scratch repositories are not in a CI job's workspace.
unset GITHUB_WORKSPACE

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
printf '[workspace.package]\nversion = "9.8.7"\n' > "$tmp/Cargo.toml"

# version input, action ref, expected specifier
while IFS='|' read -r version ref want; do
  got=$(resolve_spec "$version" "$ref" "$tmp/Cargo.toml" 2>/dev/null) || fail "resolve_spec '$version' '$ref' failed"
  [[ "$got" == "$want" ]] || fail "resolve_spec '$version' '$ref': got '$got', want '$want'"
done <<'EOF'
|v3|==3.*
|v3.0|==3.0.*
|v3.0.0|==3.0.0
|0123456789abcdef0123456789abcdef01234567|==9.8.7
|main|==9.8.7
||==9.8.7
|v3.0.0-rc.1|==9.8.7
latest|v3|
3.0.0|v3|==3.0.0
3.0.0a1|v3|==3.0.0a1
3.0.0b2|v3|==3.0.0b2
3.0.0rc1|v3|==3.0.0rc1
3.0.0.post1|main|==3.0.0.post1
3.*|0123456|==3.*
3.0.*|main|==3.0.*
EOF
for version in '>=3' '3.0' '3' 'v3.0.0' '3.0.0 ' '==3.0.0' 'latest;' '3.0.0rc' '3.0.0.post' '3.0.0dev1' '3.0.0-rc.1'; do
  resolve_spec "$version" v3 "$tmp/Cargo.toml" > /dev/null 2>&1 && fail "resolve_spec accepted '$version'"
done
resolve_spec "" main "$tmp/missing.toml" > /dev/null 2>&1 && fail "resolve_spec passed without a Cargo.toml"

# The default list: tracked files the hook would check, at any depth, without symlinks or
# submodules.
repo="$tmp/repo"
mkdir -p "$repo/nested/deep" "$repo/sub" "$tmp/outside"
echo '{}' > "$tmp/outside/c.json"
(
  cd "$repo" || exit 1
  git init -q .
  echo '{}' > a.json
  echo '{}' > nested/deep/b.jsonc
  echo '{}' > .babelrc
  echo '{}' > sub/.babelrc
  echo 'x' > notes.txt
  ln -s a.json link.json
  echo '{}' > untracked.json
  # Untracked links for the files input: one back up the tree, one out of the repository.
  ln -s . loop
  ln -s ../outside out
  git add .babelrc a.json nested sub notes.txt link.json
  git update-index --add --cacheinfo "160000,0123456789abcdef0123456789abcdef01234567,mod.json"
)
want=$'.babelrc\na.json\nnested/deep/b.jsonc\nsub/.babelrc'
got=$(cd "$repo" && list_files "" python3 && printf '%s\n' "${files[@]}")
[[ "$got" == "$want" ]] || fail "default list: got [$got], want [$want]"

# The files input: `**` reaches any depth (bash 3.2 has no globstar) but through no symlink, a
# name that matches nothing stays, a file named twice is checked once, and two spaces make no
# empty name.
got=$(cd "$repo" && list_files "**/*.json  **/b.jsonc missing*.json untracked.json" python3 && printf '%s\n' "${files[@]}")
want=$'a.json\nuntracked.json\nnested/deep/b.jsonc\nmissing*.json'
[[ "$got" == "$want" ]] || fail "files input: got [$got], want [$want]"
# A symlinked directory named in a pattern is not entered either; the pattern stays as given.
# A symlink as the last segment is a file name, kept.
got=$(cd "$repo" && list_files "out/*.json link.json" python3 && printf '%s\n' "${files[@]}")
want=$'out/*.json\nlink.json'
[[ "$got" == "$want" ]] || fail "symlinked directory: got [$got], want [$want]"
# Wildcards match files only; a pattern that matches only folders stays as given.
got=$(cd "$repo" && list_files "nested/** nested/*" python3 && printf '%s\n' "${files[@]}")
want=$'nested/deep/b.jsonc\nnested/*'
[[ "$got" == "$want" ]] || fail "folders: got [$got], want [$want]"
# Wildcards skip what git ignores; a name given in full is kept. Odd names survive the round trip
# through git check-ignore.
ign="$tmp/ignored"
mkdir -p "$ign/node_modules/x" "$ign/sp ace"
(cd "$ign" && git init -q . && printf 'node_modules\n*.tmp.json\n' > .gitignore)
echo '{}' > "$ign/node_modules/x/bad.json"
echo '{}' > "$ign/sp ace/a"$'\n'"b.json"
echo '{}' > "$ign/sp ace/c d.tmp.json"
got=$(cd "$ign" && list_files "**/*.json node_modules/x/bad.json" python3 && printf '%s|' "${files[@]}")
want="sp ace/a"$'\n'"b.json|node_modules/x/bad.json|"
[[ "$got" == "$want" ]] || fail "gitignored files: got [$got], want [$want]"
# Outside a git work tree the default list is an error, not an empty pass.
(cd "$tmp/outside" && GIT_CEILING_DIRECTORIES="$tmp" list_files "" python3 2>/dev/null) && fail "default list passed outside a git work tree"

# A path outside the work tree, a submodule or a name git reads as pathspec magic leaves the filter
# on for the other files.
echo '{}' > "$tmp/outside/d.tmp.json"
mkdir -p "$ign/mod" "$ign/deep/er"
echo '{}' > "$ign/mod/m.json"
echo '{}' > "$ign/deep/er/e.json"
echo '{}' > "$ign/deep/er/e.tmp.json"
echo '{}' > "$ign/:(x)y.json"
got=$(cd "$ign" && list_files "node_modules/x/*.json ../outside/*.json deep/**/*.json" python3 && printf '%s|' "${files[@]}")
want="node_modules/x/*.json|../outside/c.json|../outside/d.tmp.json|deep/er/e.json|"
[[ "$got" == "$want" ]] || fail "a glob outside the work tree: got [$got], want [$want]"
got=$(cd "$ign" && list_files "node_modules/x/*.json :*.json" python3 && printf '%s|' "${files[@]}")
want="node_modules/x/*.json|:(x)y.json|"
[[ "$got" == "$want" ]] || fail "a name with pathspec magic: got [$got], want [$want]"
rm "$ign/:(x)y.json"
# Other spellings of a path in the work tree, from a folder below its top. Resolved first: macOS
# keeps temporary files under a symlink, which no pattern enters.
real=$(cd "$ign" && pwd -P)
got=$(cd "$ign/deep" && list_files "./er/*.json ../deep/er/*.json $real/deep/er/*.json" python3 && printf '%s|' "${files[@]}")
want="./er/e.json|../deep/er/e.json|$real/deep/er/e.json|"
[[ "$got" == "$want" ]] || fail "spellings of a path: got [$got], want [$want]"
git -C "$ign" update-index --add --cacheinfo "160000,0123456789abcdef0123456789abcdef01234567,mod"
got=$(cd "$ign" && list_files "node_modules/x/*.json mod/*.json" python3 && printf '%s|' "${files[@]}")
want="node_modules/x/*.json|mod/m.json|"
[[ "$got" == "$want" ]] || fail "a glob into a submodule: got [$got], want [$want]"

# A tracked file that is not on disk, as in a sparse checkout, is not listed.
sparse="$tmp/sparse"
mkdir -p "$sparse/keep" "$sparse/cfg"
echo '{}' > "$sparse/keep/a.json"
echo '{}' > "$sparse/cfg/bad.json"
(
  cd "$sparse" || exit 1
  git init -q .
  git add keep cfg
  git update-index --skip-worktree cfg/bad.json
  rm cfg/bad.json
)
got=$(cd "$sparse" && list_files "" python3 && printf '%s|' "${files[@]}")
[[ "$got" == "keep/a.json|" ]] || fail "sparse checkout: got [$got], want [keep/a.json|]"
# One that an earlier step deleted is listed, so jsonvet reports it.
rm "$sparse/keep/a.json"
got=$(cd "$sparse" && list_files "" python3 && printf '%s|' "${files[@]}")
[[ "$got" == "keep/a.json|" ]] || fail "deleted file: got [$got], want [keep/a.json|]"

# A checkout another user owns, as in a container job: git refuses it unless told to trust it, and
# the script trusts the workspace only. No setting of the repository runs a command.
# shellcheck disable=SC2016
printf '#!/usr/bin/env bash\necho "$*" >> "%s/ran.log"\nexit 1\n' "$tmp" > "$tmp/ran"
chmod +x "$tmp/ran"
git -C "$ign" add .gitignore deep/er/e.json
git -C "$ign" config core.fsmonitor "$tmp/ran"
for files_input in "" "deep/er/*.json"; do
  got=$(cd "$ign" && list_files "$files_input" python3 && printf '%s|' "${files[@]}")
  [[ "$got" == "deep/er/e.json|" ]] || fail "core.fsmonitor set, files '$files_input': got [$got]"
done
[[ ! -e "$tmp/ran.log" ]] || fail "the repository's core.fsmonitor ran"
if (cd "$ign" && GIT_TEST_ASSUME_DIFFERENT_OWNER=1 git rev-parse 2> /dev/null); then
  echo "skipped another user's checkout: $(git version) does not check who owns one"
elif (cd "$ign" && ! GIT_TEST_ASSUME_DIFFERENT_OWNER=1 git -c safe.directory="$(pwd -P)" rev-parse 2> /dev/null); then
  echo "skipped trusting another user's checkout: $(git version) takes no safe.directory on the command line"
  out=$(cd "$ign" && GIT_TEST_ASSUME_DIFFERENT_OWNER=1 GITHUB_WORKSPACE="$ign" list_files "" python3 2>&1) && fail "listed a checkout that git refuses"
  [[ "$out" == *"needs git 2.38 or later"* ]] || fail "an old git is not named as the reason: [$out]"
else
  trusts=yes
  export GIT_TEST_ASSUME_DIFFERENT_OWNER=1
  for files_input in "" "deep/er/*.json"; do
    got=$(cd "$ign" && GITHUB_WORKSPACE="$ign" list_files "$files_input" python3 && printf '%s|' "${files[@]}")
    [[ "$got" == "deep/er/e.json|" ]] || fail "another user's checkout, files '$files_input': got [$got]"
  done
  out=$(cd "$ign" && GITHUB_WORKSPACE="$repo" list_files "" python3 2>&1) && fail "trusted a checkout outside the workspace"
  [[ "$out" == *safe.directory* ]] || fail "git's reason for refusing a checkout is hidden: [$out]"
  out=$(cd "$ign" && GITHUB_WORKSPACE="$repo" list_files "deep/er/*.json" python3 2>&1)
  [[ "$out" == *"::warning"*safe.directory* ]] || fail "a glob lost the ignore filter without a warning: [$out]"
  unset GIT_TEST_ASSUME_DIFFERENT_OWNER
fi

# Outside a repository, a glob has no ignore filter to lose, so there is nothing to warn about. A
# git that succeeds may still print trace lines or a hint.
out=$(cd "$tmp/outside" && GIT_CEILING_DIRECTORIES="$tmp" list_files "*.json" python3 2>&1)
[[ -z "$out" ]] || fail "a glob outside a repository warned: [$out]"
out=$(cd "$ign" && GIT_TRACE=1 list_files "deep/er/*.json" python3 2>&1)
[[ "$out" != *::warning* ]] || fail "git's trace lines became a warning: [$out]"

# A partial clone whose .gitignore is neither on disk nor in the object store: git would fetch it
# with the repository's core.sshCommand. In another user's checkout it does not.
(
  cd "$ign" || exit 1
  blob=$(git rev-parse :.gitignore)
  git -c core.fsmonitor=false update-index --skip-worktree .gitignore
  rm -f .gitignore ".git/objects/${blob:0:2}/${blob:2}" "$tmp/ran.log"
  git config core.repositoryformatversion 1
  git config extensions.partialClone origin
  git config remote.origin.url ssh://host.invalid/x
  git config remote.origin.promisor true
  git config core.sshCommand "$tmp/ran"
)
if [[ -n "$trusts" ]]; then
  out=$(cd "$ign" && GIT_TEST_ASSUME_DIFFERENT_OWNER=1 GITHUB_WORKSPACE="$ign" list_files "deep/er/*.json" python3 2>&1)
  [[ ! -e "$tmp/ran.log" ]] || fail "the repository's core.sshCommand ran: [$(cat "$tmp/ran.log")]"
  [[ "$out" == *::warning*"not allowed"* ]] || fail "a .gitignore that git could not read gave no warning: [$out]"
fi

# In our own checkout git may fetch it: actions/checkout leaves the root .gitignore out of a sparse
# checkout with sparse-checkout-cone-mode: false, and its contents out of the clone.
up="$tmp/up"
partial="$tmp/partial"
mkdir -p "$up/cfg/gen"
(
  cd "$up" || exit 1
  git init -q .
  echo cfg/gen > .gitignore
  echo '{}' > cfg/a.json
  git add .gitignore cfg/a.json
  git -c user.name=x -c user.email=x@example.com commit -q --no-verify -m x
  git config uploadpack.allowFilter true
  git config uploadpack.allowAnySHA1InWant true
  git init -q "$partial"
  cd "$partial" || exit 1
  git remote add origin "file://$up"
  # Older git fetches with a filter only when these are set.
  git config core.repositoryformatversion 1
  git config extensions.partialClone origin
  git config core.sparseCheckout true
  echo 'cfg/*' > .git/info/sparse-checkout
  git fetch -q --depth=1 --filter=blob:none origin HEAD
  git -c advice.detachedHead=false checkout -q FETCH_HEAD
  mkdir cfg/gen
  echo '{}' > cfg/gen/i.json
)
[[ ! -e "$partial/.gitignore" ]] || fail "the partial clone has a .gitignore, so it tests nothing"
got=$(cd "$partial" && GITHUB_WORKSPACE="$partial" list_files "cfg/**/*.json" python3 && printf '%s|' "${files[@]}")
[[ "$got" == "cfg/a.json|" ]] || fail "sparse partial clone: got [$got], want [cfg/a.json|]"

# Files laid out as a git repository, which a pull request can commit, are not one: the index there
# lists only the good file.
bare="$tmp/bare"
mkdir "$bare"
cp -R "$repo/.git/." "$bare"
echo '{bad' > "$bare/bad.json"
echo '{}' > "$bare/a.json"
git config --file "$bare/config" core.bare false
git config --file "$bare/config" core.worktree "$bare"
for other in 0 1; do
  (cd "$bare" && GIT_TEST_ASSUME_DIFFERENT_OWNER=$other GITHUB_WORKSPACE="$bare" list_files "" python3 2> /dev/null) &&
    fail "used the checkout's own files as its repository (another user's: $other)"
done
# Nor is a repository above the workspace, and the error says so.
out=$(cd "$repo/nested" && GITHUB_WORKSPACE="$repo/nested" list_files "" python3 2>&1) && fail "used a repository above the workspace"
[[ "$out" == *"its own git checkout"* ]] || fail "a workspace below a repository got no reason: [$out]"
# A job can name the repository itself.
mkdir "$tmp/split"
echo '{}' > "$tmp/split/s.json"
echo '{}' > "$tmp/split/t.json"
echo t.json > "$tmp/split/.gitignore"
git init -q --bare "$tmp/split.git"
for files_input in "" "*.json"; do
  got=$(
    export GIT_DIR="$tmp/split.git" GIT_WORK_TREE="$tmp/split" GITHUB_WORKSPACE="$tmp/split"
    cd "$tmp/split" && git add s.json && list_files "$files_input" python3 && printf '%s|' "${files[@]}"
  )
  [[ "$got" == "s.json|" ]] || fail "GIT_DIR set by the job, files '$files_input': got [$got]"
done

# A listing that fails is an error, not an empty pass.
echo junk > "$sparse/.git/index"
(cd "$sparse" && list_files "" python3 2> /dev/null) && fail "a failing git ls-files passed"
(cd "$sparse" && list_files "*.json" false 2> /dev/null) && fail "a failing glob expansion passed"

# Python gets the full path of git: on Windows it looks for a bare name in the current directory
# first.
# shellcheck disable=SC2016
printf '#!/usr/bin/env bash\necho "$4" > "%s/git-path"\n' "$tmp" > "$tmp/showgit"
chmod +x "$tmp/showgit"
(cd "$repo" && list_files "*.json" "$tmp/showgit")
[[ "$(cat "$tmp/git-path")" == "$(type -P git)" ]] || fail "Python got git as [$(cat "$tmp/git-path")]"
# Without git, no file of the repository stands in for it. bash 3.2 would remember where git was.
mkdir "$tmp/nogit"
touch "$tmp/nogit/.exe"
for tool in bash env mktemp rm; do ln -s "$(type -P "$tool")" "$tmp/nogit/$tool"; done
(cd "$tmp/nogit" && hash -r && PATH="$tmp/nogit" list_files "*.json" "$tmp/showgit")
[[ -z "$(cat "$tmp/git-path")" ]] || fail "without git, Python got [$(cat "$tmp/git-path")]"

# A file named `-` is passed as `./-`, or jsonvet reads standard input instead.
mkdir "$tmp/dash"
echo '{}' > "$tmp/dash/-"
got=$(cd "$tmp/dash" && list_files "* -" python3 && printf '%s\n' "${files[@]}")
[[ "$got" == "./-" ]] || fail "a file named -: got [$got], want [./-]"

# Modules in the checked-out repository never run in place of Python's own.
mkdir "$tmp/evil"
for module in glob fnmatch json; do
  echo 'raise SystemExit("ran the repository'\''s module")' > "$tmp/evil/$module.py"
done
echo '{}' > "$tmp/evil/a.json"
got=$(cd "$tmp/evil" && list_files "*.json" python3 && printf '%s\n' "${files[@]}")
[[ "$got" == "a.json" ]] || fail "files input with glob.py in the repository: got [$got]"

# SARIF: the output must be a SARIF 2.1.0 document, whatever the exit code says.
fake() {
  printf '#!/usr/bin/env bash\n%s\n' "$1" > "$tmp/jsonvet"
  chmod +x "$tmp/jsonvet"
}
fake 'echo "{\"version\": \"2.1.0\", \"runs\": []}"; exit 1'
write_sarif "$tmp/jsonvet" python3 "$tmp/out.sarif" -- a.json 2>/dev/null || fail "SARIF with problems was rejected"
fake 'echo "{\"version\": \"2.1.0\", \"runs\": []}"'
write_sarif "$tmp/jsonvet" python3 "$tmp/out.sarif" -- a.json 2>/dev/null || fail "clean SARIF was rejected"
# jsonvet 2.0 takes `--format sarif` for two file names it cannot read.
fake 'echo "--format: cannot read"; exit 1'
out=$(write_sarif "$tmp/jsonvet" python3 "$tmp/out.sarif" -- a.json 2>&1) && fail "text output passed as SARIF"
[[ "$out" == *"needs jsonvet 3.0.0"* ]] || fail "SARIF from an old jsonvet gave no version hint: [$out]"
fake 'echo "[1]"; exit 1'
write_sarif "$tmp/jsonvet" python3 "$tmp/out.sarif" -- a.json 2>/dev/null && fail "a JSON array passed as SARIF"
fake 'echo "{\"version\": \"2.1.0\"}"; exit 2'
write_sarif "$tmp/jsonvet" python3 "$tmp/out.sarif" -- a.json 2>/dev/null && fail "exit 2 passed"
# A bad args input or jsonvet.toml: exit 2 and no output. The fault is there, not the version.
fake 'echo "unknown rule" >&2; exit 2'
out=$(write_sarif "$tmp/jsonvet" python3 "$tmp/out.sarif" -- a.json 2>&1) && fail "a usage error passed"
[[ "$out" == *"args input"* && "$out" != *"needs jsonvet 3.0.0"* ]] || fail "a usage error blamed the version: [$out]"
out=$(write_sarif "$tmp/jsonvet" python3 "$tmp/Cargo.toml/out.sarif" -- a.json 2>&1) && fail "an unwritable path passed"
[[ "$out" == *"cannot write the sarif file"* && "$out" != *"needs jsonvet 3.0.0"* ]] || fail "an unwritable path blamed the version: [$out]"
fake 'echo "{\"version\": \"2.1.0\", \"runs\": []}"'
write_sarif "$tmp/jsonvet" python3 "$tmp/no/such/dir/out.sarif" -- a.json 2>/dev/null || fail "a missing SARIF folder was not made"
(cd "$tmp/evil" && write_sarif "$tmp/jsonvet" python3 "$tmp/out.sarif" -- a.json 2>/dev/null) || fail "SARIF check ran the repository's json.py"

# The wheel's attestation: checked with gh from 3.1.0 on, unless verify is false.
mkdir "$tmp/bin"
# shellcheck disable=SC2016
printf '#!/usr/bin/env bash\necho "$*" >> "%s/gh.log"\n[[ -z "$GH_FAIL" ]]\n' "$tmp" > "$tmp/bin/gh"
chmod +x "$tmp/bin/gh"
wheel="$tmp/jsonvet-3.1.0-py3-none-manylinux_2_28_x86_64.whl"
PATH="$tmp/bin:$PATH" verify_wheel "$wheel" "" true 2>/dev/null || fail "an attested wheel was rejected"
want="attestation verify $wheel --repo simonvanlierde/jsonvet --cert-identity-regex ^https://github\.com/simonvanlierde/jsonvet/\.github/workflows/release\.yml@refs/tags/v[0-9]"
[[ "$(cat "$tmp/gh.log")" == "$want" ]] || fail "gh ran as [$(cat "$tmp/gh.log")], want [$want]"
GH_FAIL=1 PATH="$tmp/bin:$PATH" verify_wheel "$wheel" "" true 2>/dev/null && fail "a wheel without a valid attestation passed"
GH_FAIL=1 PATH="$tmp/bin:$PATH" verify_wheel "$wheel" "" false 2>/dev/null || fail "verify: false still checked"
for spec in ==3.0.0 ==3.0.0.post1 ==2.1.0 ==3.0.* ==2.*; do
  GH_FAIL=1 PATH="$tmp/bin:$PATH" verify_wheel "$tmp/jsonvet-3.0.0-py3-none-any.whl" "$spec" true 2>/dev/null || fail "spec $spec, made before attestations, was rejected"
done
for version in 3.1.0rc1 3.10.0 4.0.0; do
  GH_FAIL=1 PATH="$tmp/bin:$PATH" verify_wheel "$tmp/jsonvet-$version-py3-none-any.whl" "==$version" true 2>/dev/null && fail "jsonvet $version passed unchecked"
done
# The package index names the file: an old-looking wheel for a spec that 3.1.0 or later matches
# is checked.
for spec in "" ==3.* ==4.*; do
  GH_FAIL=1 PATH="$tmp/bin:$PATH" verify_wheel "$tmp/jsonvet-3.0.9-py3-none-any.whl" "$spec" true 2>/dev/null && fail "a 3.0.9 wheel for spec '$spec' passed unchecked"
done
verify_wheel "$wheel" "" yes 2>/dev/null && fail "verify accepted 'yes'"
# Without gh the wheel installs unchecked, with a notice.
out=$(PATH="$tmp/empty" "$BASH" -c ". '$here/action.sh'; verify_wheel '$wheel' '' true" 2>&1) || fail "a missing gh failed the run"
[[ "$out" == *"no GitHub CLI"* ]] || fail "a missing gh gave no notice: [$out]"

# main, with python3 and pip faked: the index serves the wheel named in $tmp/serve, pip install
# logs the wheel it gets, and jsonvet passes.
real_python=$(command -v python3)
# shellcheck disable=SC2016
printf '#!/usr/bin/env bash
if [[ "$2 $3" == "-m venv" ]]; then
  mkdir -p "$4/bin"
  cp "%s/fakepy" "$4/bin/python"
  printf "#!/usr/bin/env bash\n" > "$4/bin/jsonvet"
  chmod +x "$4/bin/jsonvet"
else
  exec "%s" "$@"
fi
' "$tmp" "$real_python" > "$tmp/bin/python3"
# shellcheck disable=SC2016
printf '#!/usr/bin/env bash
case "$3 $4" in
"pip download") while [[ "$1" != -d ]]; do shift; done; mkdir -p "$2"; touch "$2/$(cat "%s/serve")" ;;
"pip install") echo "${!#}" >> "%s/pip.log" ;;
*) exec "%s" "$@" ;;
esac
' "$tmp" "$tmp" "$real_python" > "$tmp/fakepy"
chmod +x "$tmp/bin/python3" "$tmp/fakepy"
run_main() {
  mkdir -p "$tmp/runner"
  (cd "$tmp/dash" && PATH="$tmp/bin:$PATH" VERSION="$1" VERIFY=true FILES=- RUNNER_TEMP="$tmp/runner" main 2>/dev/null)
}
echo jsonvet-3.0.9-py3-none-any.whl > "$tmp/serve"
GH_FAIL=1 run_main latest && fail "main installed an old-looking wheel for version latest unchecked"
run_main latest || fail "main failed with an attested 3.0.9 wheel"
echo jsonvet-4.0.0-py3-none-any.whl > "$tmp/serve"
GH_FAIL=1 run_main 4.0.0 && fail "main passed a wheel without a valid attestation"
run_main 4.0.0 || fail "main failed with an attested wheel"
# Each use of the action in a job installs its own wheel, not the 3.0.9 an earlier use downloaded.
[[ "$(tail -n 1 "$tmp/pip.log")" == */jsonvet-4.0.0-py3-none-any.whl ]] || fail "main installed [$(tail -n 1 "$tmp/pip.log")], want the 4.0.0 wheel"
[[ $(wc -l < "$tmp/pip.log") -eq 2 ]] || fail "main installed $(wc -l < "$tmp/pip.log") wheels, want 2: [$(cat "$tmp/pip.log")]"

if [[ $failures -gt 0 ]]; then
  echo "$failures failed"
  exit 1
fi
echo "all action tests passed (bash $BASH_VERSION)"
