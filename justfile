# Developer tasks. Each recipe runs the command CI runs for the same step (.github/workflows/).
# Tool versions: mise.toml.

# Where cargo puts its output, for the recipes that run the release binary.
target := env("CARGO_TARGET_DIR", "target")

# The CPU `just counters` pins to, such as `just core=2 counters FILE`. Pick a P-core on a hybrid CPU.
core := "0"

# The CPU lists `just threads` times, such as `just cpus=0,0-15 threads`.
cpus := "0,0-1,0-3,0-7"

[doc("List the recipes.")]
default:
    @just --list

# Once per clone: the json5-tests submodule and the git hooks (commit and push).
setup:
    git submodule update --init
    prek install

# cargo deny runs first, so a failure in a later check cannot hide a new RustSec advisory on
# the weekly run. The fuzz crate is a workspace with its own Cargo.lock, so it gets a call of its
# own, without the licence check: it never ships, and libfuzzer-sys adds NCSA.
# prek runs the repo's Python (the hook placeholder and scripts/) and the workflows
# through the ruff and zizmor hooks in .pre-commit-config.yaml, so its revs are the only ruff and
# zizmor pins, and citesync, so the citation files cannot drift in a commit made without the
# hooks. Only these: the other hooks guard commits or repeat the cargo steps. check-versions.py:
# the crates and the placeholder's wheel pin name one release. Zenodo reads CITATION.cff on each
# release and refuses a file the schema rejects; the schema allows a licence list, but Zenodo
# takes one id (3.4.0 and 3.5.0 failed with a list). matrix-check: the conformance page is
# rendered from conformance/results/, and the parser runs stay local. `run.py --check`: a parser
# or image bump must come with a matrix re-run, so the results say what ran.
# zizmor runs twice at most: its online audits (CI sets GH_TOKEN) fail on a GitHub 5xx now and
# then, and a real finding fails both runs.
[doc("ci.yml `lint`, which runs this recipe.")]
lint:
    cargo deny check --hide-inclusion-graph advisories bans licenses sources
    cargo deny --manifest-path fuzz/Cargo.toml check --hide-inclusion-graph advisories bans sources
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
    prek run ruff-check ruff-format citesync --all-files --show-diff-on-failure
    prek run zizmor --all-files || prek run zizmor --all-files
    uv run scripts/check-versions.py
    uvx cffconvert@2.0.0 --validate -i CITATION.cff
    uvx cffconvert@2.0.0 -f zenodo -i CITATION.cff | jq -e '.license.id | type == "string"'
    just matrix-check
    uv run conformance/run.py --check

# ci.yml `test`. nextest skips doctests, so they run on their own.
test:
    cargo nextest run --workspace --locked
    cargo test --workspace --doc --locked

# Counts instructions on an input of size n and 10n, so a quadratic path fails.
[doc("ci.yml `scaling`: code paths that could turn quadratic stay linear (needs valgrind, so Linux).")]
scaling:
    cargo build --release --locked --manifest-path fuzz/Cargo.toml --bin diff_json5
    JSONVET_DIFF_JSON5={{ absolute_path(env("CARGO_TARGET_DIR", "fuzz/target")) }}/release/diff_json5 \
        cargo test --release --locked -p jsonvet-cli --test scaling -- --ignored

# ARGS go to gungraun, such as --save-baseline=base or --baseline=base.
[doc("ci.yml `bench`: instruction counts for `check` and `--schema` (needs valgrind and gungraun-runner, so Linux).")]
counts *ARGS:
    cargo bench --locked -p jsonvet --bench check -- {{ ARGS }}
    cargo bench --locked -p jsonvet-cli --bench schema -- {{ ARGS }}

# ci.yml `scaling`, after the scaling test: jsonvet against check-json5 1.4.1 on generated files (CI samples 5,000).
differential CASES="5000" SEED="7":
    cargo build --release --locked -p jsonvet-cli
    uv run scripts/differential.py --cases {{ CASES }} --seed {{ SEED }} --jsonvet {{ target }}/release/jsonvet

# ci.yml `lint` and `test` on this OS. DEVELOPMENT.md lists the CI jobs it leaves out.
check: lint test

# ci.yml `msrv`: the oldest Rust the crates support (`rust-version` in Cargo.toml).
msrv:
    cargo +1.88 check --workspace --lib --bins --locked

# Package the VS Code extension as editors/vscode/jsonvet-<version>.vsix. Nothing is published.
vsix:
    cd editors/vscode && rm -rf bin && cp ../../LICENSE-MIT ../../LICENSE-APACHE ../../CHANGELOG.md . && pnpm install --frozen-lockfile && pnpm run build && python3 ../../scripts/third-party-notices.py npm out/meta.json THIRD-PARTY-NOTICES.txt && pnpm exec vsce package --no-dependencies --skip-license --allow-unused-files-pattern

# Re-run the conformance matrix (needs docker), then render docs/conformance.md.
matrix:
    cargo build --release --locked -p jsonvet-cli
    uv run conformance/run.py --jsonvet {{ target }}/release/jsonvet
    uv run conformance/report.py

# Refresh the matrix's lock files after you change a parser pin, then run `just matrix`.
matrix-lock:
    uv run conformance/run.py --lock

# `just lint`: the rendered page is up to date. Fails on uncommitted edits to those files.
matrix-check:
    uv run conformance/report.py
    git diff --exit-code docs/conformance.md docs/conformance.json README.md

# Fuzz one target for 20 minutes, as fuzz.yml does: check, diff_serde_json, diff_json5, parse, fix, format, config, config_file, schema or prescan.
fuzz TARGET:
    cd fuzz && cargo +nightly fuzz run -O {{ TARGET }} -- -max_total_time=1200 -print_final_stats=1

# mutants.yml splits it into 64 shards. The 8 GiB cap, as in mutants.yml, makes a mutant that
# allocates without end fail its test instead of taking the machine's memory. macOS refuses the
# cap, so the run goes on without it there.
[doc("Mutation testing over the crates in one go (over an hour; mutants.yml shards it).")]
mutants:
    ulimit -v 8388608 2>/dev/null || echo "no memory cap on this system"; cargo mutants --workspace --no-shuffle --profile mutants

# CI cannot move a tag past workflow changes (DEVELOPMENT.md), so this runs by hand. A draft
# or pre-release stops it.
[doc("Point the major tag (vX) at the newest published vX.Y.Z (CI cannot move it).")]
major:
    #!/usr/bin/env bash
    set -euo pipefail
    git fetch --quiet --tags --force origin
    # Pre-releases have a `-` in the tag.
    tag=$(git tag --list 'v[0-9]*.[0-9]*.[0-9]*' --sort=-v:refname | sed '/-/d' | head -1)
    if [ -z "$tag" ] || [ "$(gh release view "$tag" --json isDraft,isPrerelease -q '.isDraft or .isPrerelease')" != false ]; then
        echo "$tag is not published yet: approve its release.yml run first" >&2
        exit 1
    fi
    git push --force origin "$tag^{commit}:refs/tags/${tag%%.*}"
    echo "${tag%%.*} now points at $tag"

# Time jsonvet against check-json5 1.4.1 (needs hyperfine).
bench *ARGS:
    cargo build --release --locked -p jsonvet-cli
    uv run scripts/bench.py --jsonvet {{ target }}/release/jsonvet {{ ARGS }}

# One input per scanner path plus three real-world files (doc-pretty.json is 88.5 MB).
[doc("Write bench.py's files and 16 large inputs into DIR, for the profiling recipes.")]
profile-files DIR=(target / "profile-files"):
    uv run scripts/bench.py --files {{ DIR }}

# Release code with line tables and frame pointers, in target/profiling.
[private]
profiling-build:
    RUSTFLAGS="-C force-frame-pointers=yes" cargo build --locked --profile profiling -p jsonvet-cli

# Samples at 10 kHz and writes the symbols beside the profile, so `samply load` opens it once both
# files are copied to another machine. Linux needs perf_event_paranoid at 1 or lower.
[doc("Record where `jsonvet FILES` spends its time with samply, into target/profile.json.gz.")]
profile +FILES: profiling-build
    @command -v samply >/dev/null || { echo "needs samply: https://github.com/mstange/samply" >&2; exit 1; }
    samply record --save-only --unstable-presymbolicate --rate 10000 -o {{ target }}/profile.json.gz \
        {{ target }}/profiling/jsonvet {{ FILES }}

# Mean of 10 runs on one CPU (`core`). Not in CI, where `just counts` gates.
[doc("Hardware counters for `jsonvet FILES` on one CPU: IPC, branch and cache misses (Linux perf).")]
counters +FILES: profiling-build
    @command -v perf >/dev/null || { echo "needs Linux perf (linux-tools)" >&2; exit 1; }
    taskset -c {{ core }} perf stat -r 10 -e '{instructions,cycles}' -e '{branches,branch-misses}' \
        -e '{cache-references,cache-misses}' {{ target }}/profiling/jsonvet {{ FILES }}

# REF (a commit, branch or tag) is built in a temporary worktree into target/compare-ref. Each
# count is the mean of 3 runs on one CPU (`core`); on a hybrid CPU pick a P-core, such as
# `just core=2 compare main`.
[doc("Instructions on the 14 large cases, REF against this tree, as a Markdown table (Linux perf).")]
compare REF DIR=(target / "profile-files"): profiling-build
    #!/usr/bin/env bash
    set -euo pipefail
    command -v perf >/dev/null || { echo "needs Linux perf (linux-tools)" >&2; exit 1; }
    tree=$(mktemp -d)
    trap 'git -C "{{ justfile_directory() }}" worktree remove --force "$tree"' EXIT
    git worktree add --quiet --detach "$tree" "{{ REF }}"
    RUSTFLAGS="-C force-frame-pointers=yes" cargo build --quiet --locked --profile profiling -p jsonvet-cli \
        --manifest-path "$tree/Cargo.toml" --target-dir "{{ target }}/compare-ref"
    # Hybrid CPUs name the P-core counter cpu_core/instructions/.
    event=instructions
    perf list 2>/dev/null | grep -q cpu_core/instructions/ && event=cpu_core/instructions/
    count() { taskset -c {{ core }} perf stat -x, -r 3 -e "$event" "$@" 2>&1 >/dev/null | cut -d, -f1 | tail -1; }
    echo "| Case | {{ REF }} (M) | this tree (M) | Change |"
    echo "|:--|--:|--:|--:|"
    ref="{{ absolute_path(target) }}/compare-ref/profiling/jsonvet"
    this="{{ absolute_path(target) }}/profiling/jsonvet"
    cd "{{ DIR }}"
    for case in doc-pretty.json doc-min.json rows.json strings.json strings-ascii.json strings-accent.json \
        numbers.json deep.json doc.jsonc doc.json5 rows.jsonl canada-x*.json citm_catalog-x*.json twitter-x*.json; do
        [ -f "$case" ] || { echo "no $case in {{ DIR }}: run just profile-files" >&2; exit 1; }
        before=$(count "$ref" "$case")
        after=$(count "$this" "$case")
        awk -v c="$case" -v b="$before" -v a="$after" \
            'BEGIN { printf "| %s | %.0f | %.0f | %+.1f%% |\n", c, b / 1e6, a / 1e6, (a - b) / b * 100 }'
    done

# One hyperfine run per CPU list in `cpus`, pinned with taskset. `s[0-9]` leaves out strings.json and
# strings-ascii.json, two of the large cases.
[doc("How the 1,000 small files from `just profile-files` scale over 1 to 8 CPUs (hyperfine).")]
threads DIR=(target / "profile-files"): profiling-build
    hyperfine --shell=bash --warmup 3 -L cpus {{ cpus }} 'taskset -c {cpus} {{ target }}/profiling/jsonvet {{ DIR }}/s[0-9]*.json'

# Needs the wasm32 target and wasm-bindgen-cli at the version in Cargo.lock; the deploy also runs
# wasm-opt. Runs the page's tests and smoke test first, and builds into site/.
[doc("Build the playground and docs site as pages.yml does, then serve it at http://127.0.0.1:8000/jsonvet/.")]
playground PORT="8000":
    #!/usr/bin/env bash
    set -euo pipefail
    want=$(cargo pkgid --locked wasm-bindgen | sed 's/.*@//')
    if [ "$(wasm-bindgen --version 2>/dev/null | cut -d' ' -f2)" != "$want" ]; then
        echo "needs wasm-bindgen-cli $want: cargo install wasm-bindgen-cli --version $want --locked" >&2
        exit 1
    fi
    node --test playground/*.test.mjs
    pnpm --dir scripts/docs-site install --frozen-lockfile
    pnpm --dir scripts/docs-site run check
    pnpm --dir scripts/docs-site test
    cargo build --locked -p jsonvet-wasm --target wasm32-unknown-unknown --profile wasm
    wasm-bindgen --target web --no-typescript --out-dir playground/pkg \
        {{ target }}/wasm32-unknown-unknown/wasm/jsonvet_wasm.wasm
    python3 scripts/third-party-notices.py cargo jsonvet-wasm playground/pkg/THIRD-PARTY-NOTICES.txt
    node playground/smoke.mjs
    pnpm --dir scripts/docs-site run build
    node playground/serve.mjs {{ PORT }}
