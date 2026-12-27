# CI

Run jsonvet in GitHub Actions, GitLab CI or Trunk, check only the files a change touches, and
upload SARIF or GitLab reports.
For the options and rules, see the [reference](usage.md).

## GitHub Action

Add these steps to a job in your workflow. The Action checks every tracked JSON file, and
the step fails when one has an error.

```yaml
steps:
  - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
    with:
      persist-credentials: false
  - uses: simonvanlierde/jsonvet@v4
```

To check only the files a pull request touches, use
[this recipe](#check-only-changed-files-in-ci) instead.

Inputs go under `with:`, and all are optional:

| Input     | What it does                                                                                |
| --------- | ------------------------------------------------------------------------------------------- |
| `files`   | paths or globs to check, separated by spaces; by default every tracked file the hook checks |
| `args`    | extra options, separated by spaces, such as `--dialect json:package.json`                         |
| `sarif`   | also write a SARIF file to this path, besides the usual log and annotations                 |
| `version` | the jsonvet version to install: `X.Y.Z` (also with a suffix such as `rc1` or `.post1`), `X.*`, `X.Y.*` or `latest` |
| `verify`  | `true` (the default) checks the wheel's attestation before installing it; `false` skips that |

- In `files`, `**` matches folders at any depth on every runner. A glob matches files only.
- A glob skips symlinks and files git ignores, such as those in `node_modules`. To check one,
  name it in full.
- The default `files` needs `actions/checkout` first, and leaves out symlinks and submodules.
- If the default `files` finds no JSON files, the step passes with a warning. A glob that matches
  nothing fails it.
- Windows limits a command line to 32,767 characters. With thousands of JSON files on a Windows
  runner, narrow `files`.

Do not pass `--fix` in `args`. The fixes stay on the runner and are not committed, but the log
and the SARIF file report the fixed files, so the step can pass.

`sarif` does not change the log, which is text. To change the log, pass `--format` in `args`.

By default the Action installs the release that matches its own tag. `@v4` gets the newest 4.x on
PyPI, and `@v4.0.0` gets 4.0.0. Pinned to a commit or a branch, it installs the release named in
that commit's `Cargo.toml`, not the code in it.

Before it installs the wheel, the Action checks that the wheel came from jsonvet's
`release.yml`, run for a release tag ([how](../SECURITY.md#verifying-a-release)). It installs the
wheel unchecked, with a notice, on a runner without `gh`, and for a `version` older than 3.1.0,
such as `3.0.0` or `3.0.*`. Set `verify: false` on GitHub Enterprise Server.

## Check only changed files in CI

If your repository already has lint errors, use this recipe to check only the files a change
touches. It checks each of those files in full, so a new key can raise a duplicate on a line you
did not change.

Commit this script as `check-changed.sh`. It takes the target branch or its commit SHA, and exits
non-zero when a file it checks has an error. Run it from the root of a clean checkout, with jsonvet on
`PATH` and enough Git history to find the merge base with `HEAD`.

```bash
#!/usr/bin/env bash
set -eo pipefail

base=$(git merge-base -- "${1:?pass the target branch or commit}" HEAD)
changed=$(mktemp)
trap 'rm -f "$changed"' EXIT
git diff --name-only -z --no-renames "$base" HEAD -- >"$changed"

files=()
while IFS= read -r -d '' path; do
  case "/$path" in
    */jsonvet.toml | */pyproject.toml | */.gitattributes | */.gitignore | */.ignore | \
      /schemas/* | *.schema.json)
      jsonvet .
      exit
      ;;
  esac
  case "/$path" in
    *.json | *.jsonc | *.json5 | *.jsonl | *.ndjson | *.geojson | *.jsonld | \
      *.hujson | *.jwcc | *.code-workspace | *.code-snippets | *.webmanifest | */.babelrc)
      if [[ -f "$path" && ! -L "$path" ]]; then
        files+=("$path")
      fi
      ;;
  esac
done <"$changed"

if ((${#files[@]})); then
  printf '%s\0' "${files[@]}" | xargs -0 jsonvet --
fi
```

Save this workflow as `.github/workflows/jsonvet.yml` to run it on each pull request:

```yaml
name: Check changed JSON files
on: pull_request

jobs:
  jsonvet:
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          fetch-depth: 0 # all history, for the merge base
          persist-credentials: false
      - uses: astral-sh/setup-uv@07a047e608db84b3d8c06cd9a7c7dcc9c355c18e # v10.3.2
      - run: uv tool install 'jsonvet==4.*'
      - run: bash check-changed.sh "$BASE_REF"
        env:
          BASE_REF: HEAD^1 # the target branch's side of the merge commit the checkout is on
```

If a change touches or deletes a file on the first list, the script runs `jsonvet .` instead, which
skips [hidden and ignored files](usage.md#folders). `.gitattributes` is there because it can alter the checked-out bytes of files Git does not
list as changed. Add any other settings, schema paths and local schema dependencies your checks
use.

The second list picks files by name. jsonvet checks a file you name even if `exclude` or an
[ignore file](usage.md#folders) names it, so skip those paths before they are added to `files`.

`xargs -0` splits the paths into batches that fit the system's command-line limit. A failed batch
still fails the job.

## Trunk Code Quality

Trunk can run jsonvet as a custom linter. Add this example to your existing
`.trunk/trunk.yaml`. If you already have a Python runtime enabled, keep that entry.

```yaml
runtimes:
  enabled:
    - python@3.14.4
lint:
  enabled:
    - jsonvet@4.1.1
  definitions:
    - name: jsonvet
      runtime: python
      package: jsonvet
      files: [json]
      commands:
        - name: lint
          run: jsonvet -- ${target}
          output: pass_fail
          success_codes: [0, 1]
```

Run `trunk check --filter=jsonvet --all` to check files Trunk classifies as JSON.
Trunk installs the pinned PyPI package and reports one pass or fail per file.
Exit code 1 is a lint failure. Exit code 2 means jsonvet could not run the check.

The example follows [Trunk's custom linter format](https://github.com/trunk-io/docs/blob/main/code-quality/overview/linters/custom-linters.md)
and the [community jsonvet definition in use at 3ware](https://github.com/3ware/trunk-code-quality-plugins/blob/7f030452217c8721f2e2b7770d80024b3c02d01f/linters/jsonvet/plugin.yaml).

## SARIF

`--format sarif` prints one SARIF 2.1.0 document instead of text lines:

```bash
jsonvet --format sarif -- package.json 'settings copy.json' > jsonvet.sarif
```

- Each problem is a result with its rule, severity, message and position. The position ends
  (`endColumn`, and `endLine` when needed) just past the problem's text. A schema error has no end, and
  neither has a problem between two characters, such as a missing `,`. A file jsonvet cannot
  read is a result under the rule `unreadable`.
- Each rule includes its help text and a link to its section in the
  [reference](usage.md#rules-and-severities).
- Runtime notices, such as a stale catalog cache, appear in tool notifications and on stderr. With
  `--fix -`, notices stay inside the report on stderr.
- GitHub rejects a run with more than 25,000 results, and keeps only the 5,000 most severe of a
  run it accepts. So jsonvet writes the first 25,000, and counts the rest in a tool notification
  and on stderr.

The exit status and `--max-warnings` work as with text, and no annotations are printed. On exit 2
or 101 the document may be cut off, so do not upload it.

### Code scanning

To upload to GitHub code scanning, run the CLI instead of the Action, so the workflow can tell a
run with findings from one that failed. This workflow checks the JSON files in the checkout.

```yaml
name: Check JSON with jsonvet
on: push

jobs:
  jsonvet:
    runs-on: ubuntu-latest
    permissions:
      contents: read
      security-events: write
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - uses: astral-sh/setup-uv@07a047e608db84b3d8c06cd9a7c7dcc9c355c18e # v10.3.2
      - name: Run jsonvet and write SARIF
        id: report
        env:
          SARIF: ${{ runner.temp }}/jsonvet.sarif
        run: |
          status=0
          uvx --from 'jsonvet==4.*' jsonvet --format sarif . > "$SARIF" || status=$?
          if [ "$status" -le 1 ] && [ -s "$SARIF" ]; then
            echo 'ready=true' >> "$GITHUB_OUTPUT"
          fi
          exit "$status"
      - uses: github/codeql-action/upload-sarif@24c54180a607b1449ed407dd24f251e4e9147c8d # v4.38.3
        if: ${{ !cancelled() && steps.report.outputs.ready == 'true' }}
        with:
          sarif_file: ${{ runner.temp }}/jsonvet.sarif
```

The check still fails when it finds problems. The upload runs only when jsonvet completes
the report, with exit 0 or 1.

## GitLab Code Quality

`--format gitlab` writes a [GitLab Code Quality report](https://docs.gitlab.com/ci/testing/code_quality/#code-quality-report-format).
Add this job to `.gitlab-ci.yml`. It needs jsonvet installed in the job's image or on the runner.
The hidden directory keeps the report out of the file walk.

```yaml
jsonvet:
  script:
    - |
      mkdir -p .jsonvet-report
      jsonvet_status=0
      jsonvet --format gitlab . > .jsonvet-report/gl-code-quality-report.json || jsonvet_status=$?
      if [ "$jsonvet_status" -gt 1 ]; then
        rm .jsonvet-report/gl-code-quality-report.json
      fi
      exit "$jsonvet_status"
  artifacts:
    when: always
    reports:
      codequality: .jsonvet-report/gl-code-quality-report.json
```

The report is a JSON array. Errors have severity `major` and warnings have severity `minor`.
Files must have UTF-8 paths inside the checkout, or inside the working directory when you run
outside Git. Use `--stdin-filename` to give standard input a path GitLab can match to a file.
A finding keeps its fingerprint when its line number or severity changes. The fingerprint uses
the path, the rule, the message without a position such as `(first at 2:3)`, and a count that tells
identical findings in one file apart.

A completed check exits 0 or 1 and writes the full array. Usage errors are written to standard
error as text and can leave an empty or incomplete report. When fixing standard input, the
report goes to standard error and the fixed text goes to standard output. That mode
leaves out runtime notices, such as a missing local schema or a stale catalog cache. To keep
them, use `--format json` or `sarif`.
