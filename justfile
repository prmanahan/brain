# Justfile for brain — run `just --list` to see available recipes.

# Default recipe — show help
default:
    @just --list

# ─── The complete gate ──────────────────────────────────────────────────────
# `check` is the outsider gate: eleven steps, in order, and nothing of the
# maintainer's. `ci` is what a developer or agent runs before landing: the wiring test,
# `check`, then the maintainer's steps. It must never enforce strictly less than any other
# recipe here. It calls `check` with `--require-terms`, so step 11 refuses without the
# terms file (R-32, R-69).
# `puck floor check` is the repository-floor line and sits in the body of `ci`, since it
# reads the gate from the recipe that holds it: it follows `just check` below to the
# `verify-smoke` the gate reaches. Bare `puck`, from PATH, on purpose:
# `deploy-prune` deletes the versioned plugin directories an absolute
# path would name. `check` holds no `puck`, so an outsider needs none.
# `FLOOR secret-scan HELD` is printed on every run because puck's probe is not built, so
# the line does not change when a hook lands. This repository's secret detection is the
# pre-commit and commit-msg hooks under .githooks; their two suites run in `check` step 8,
# in no-install-check mode. The edge suite scripts/test-hook-edge.py runs there too; it has
# no install check and so no such mode, since it only ever drives scratch repositories.
# `just install-hooks` turns the hooks on. `ci` ends with scripts/check-hooks-installed.sh, its only
# install check (the suites run with --no-install-check): it fails unless `git config --get
# core.hooksPath` exits 0 and reads exactly `.githooks` or the primary checkout's absolute
# `.githooks`, and `pre-commit` and `commit-msg` are executable files in the directory git runs hooks from.
# The LAST command in the body is `publish` (R-32): only a green `ci` on a clean
# `main` in the primary checkout writes `dist/brain` and `dist/brain_bin.cdx.json`,
# which the plugin repo consumes. Branch, primary checkout and cleanness are read at
# the start for the skip decision; `publish` reads HEAD and cleanness again before the
# release build and again just before the swap, and refuses on a change or a git error.
# `scripts/test-ci-wiring.py` compares the bodies of ci, check, verify-smoke and release-files with an
# expected list (comment and blank lines aside), pins the whole
# justfile settings object and the recipes' attributes, and is called twice, from the
# body of ci and from step 7 of check, so each call is pinned by the other. If both calls
# go, nothing runs it.
# Residual: both calls are fatal only because of `set -euo pipefail` (in `ci`) and just's
# stop-on-first-failing-line (in `check`), so one edit defeats both: `set +e` or dropping
# `-e`, an `exit 0` above the first call or a replaced shebang, or an EXIT handler that
# exits 0 (`trap 'exit 0' EXIT`, `exit 0` at the end of `cleanup()`). The test catches each
# while it runs, but in those cases its red cannot change the gate's exit status.
ci:
    #!/usr/bin/env bash
    set -euo pipefail
    skip=
    br=$(git symbolic-ref --short -q HEAD || true)
    gd=$(git rev-parse --path-format=absolute --git-dir) || gd=
    gc=$(git rev-parse --path-format=absolute --git-common-dir) || gc=
    if ! st=$(git status --porcelain); then
        skip="git status failed"
    elif [ "$br" != main ]; then
        skip="not on branch main"
    elif [ -z "$gd" ] || [ "$gd" != "$gc" ]; then
        skip="not the primary checkout (a linked worktree)"
    elif [ -n "$st" ]; then
        skip="working tree not clean"
    fi
    start_sha=$(git rev-parse HEAD)
    cleanup() {
        find cmd -maxdepth 2 -name '*_bin.cdx.json' -delete
        rm -rf dist.new dist.old
    }
    publish() {
        if [ -n "$skip" ]; then
            echo "publish: skipped, $skip; dist/ untouched"
            return 0
        fi
        die() { echo "publish: $*" >&2; exit 1; }
        # Read twice, here and again just before the swap: the release build below is the
        # longest step. A git error is a refusal, never a clean answer.
        recheck() {
            [ "$(git rev-parse HEAD)" = "$start_sha" ] || die "HEAD moved during the run"
            now=$(git status --porcelain) || die "git status failed"
            [ -z "$now" ] || die "working tree dirty after the gates"
        }
        recheck
        # A run that reaches here owns dist.new and dist.old; any left by a crash goes.
        rm -rf dist.new dist.old
        # R-73: the recipe the release workflow also calls builds and checks the two files.
        just release-files dist.new
        # Rename-based swap: a reader in the gap, or after a crash in it, finds no
        # dist/ and refuses until the next green run.
        recheck
        if [ -d dist ]; then mv dist dist.old; fi
        # mv onto an existing directory nests dist.new inside it and exits 0.
        [ ! -e dist ] || die "dist/ exists at the swap; refusing to nest dist.new into it"
        mv dist.new dist
        rm -rf dist.old
        echo "publish: dist/ <- ${start_sha:0:7}"
    }
    trap cleanup EXIT
    python3 scripts/test-ci-wiring.py
    just check --require-terms
    puck floor check
    sh scripts/check-hooks-installed.sh
    echo "just ci: gates green; secret-scan HELD"
    publish

# ─── Release files ───────────────────────────────────────────────────────────
# R-73: the one place that says what a good release binary is. It builds `brain` and its SBOM from
# HEAD into `directory`, which must not exist yet, and checks both. A relative directory is resolved
# from the repository root, where `just` runs a recipe. The release workflow and `ci`'s `dist/`
# publish both call it. It refuses at the end if a tracked file, Cargo.lock included, changed during
# the run: cargo-cyclonedx has no --locked. A run that fails leaves the directory as far as it got.
release-files directory:
    #!/usr/bin/env bash
    set -euo pipefail
    die() { echo "release-files: $*" >&2; exit 1; }
    dir={{quote(directory)}}
    [ -n "$dir" ] || die "no directory named"
    case $dir in /*) ;; *) dir=$PWD/$dir ;; esac
    # -L too: -e is false for a dangling symlink.
    [ ! -e "$dir" ] && [ ! -L "$dir" ] || die "$dir already exists"
    st=$(git status --porcelain) || die "git status failed"
    [ -z "$st" ] || die "the working tree has uncommitted changes"
    head_sha=$(git rev-parse HEAD)
    trap "find cmd -maxdepth 2 -name '*_bin.cdx.json' -delete" EXIT
    cargo build --release --locked -p brain
    mkdir "$dir"
    cp target/release/brain "$dir/brain"
    # R-15: the release binary must ignore BRAIN_INIT_TEST_SEAM, whatever its value. A build that kept debug assertions would honour a
    # seam and make `init` exit 1 or abort here. One run per seam value plus one invalid value, each in a
    # fresh temp dir on a missing path. The check runs the copied binary, not a file: RUSTFLAGS and user
    # cargo configuration change debug assertions without touching Cargo.toml.
    for seam in abort-before-link build-fail link-eperm link-eexist not-a-seam; do
        seamdir=$(mktemp -d) || die "mktemp -d failed"
        seam_rc=0
        seam_out=$(env -u BRAIN_DB_PATH HOME="$seamdir" BRAIN_INIT_TEST_SEAM="$seam" "$dir/brain" --json --db "$seamdir/seam.db" init) || seam_rc=$?
        rm -rf "$seamdir"
        [ "$seam_rc" = 0 ] || die "$dir/brain exited $seam_rc with BRAIN_INIT_TEST_SEAM=$seam on a missing path: a release build must ignore the variable"
        python3 -I -c 'import json, sys; assert json.loads(sys.argv[1])["outcome"] == "created"' "$seam_out" \
            || die "$dir/brain with BRAIN_INIT_TEST_SEAM=$seam did not report outcome created: $seam_out"
    done
    # cargo-cyclonedx has no output-directory flag: it writes into cmd/brain/, and
    # the trap on EXIT removes that on every exit path.
    cargo cyclonedx --describe binaries --format json -q
    [ -f cmd/brain/brain_bin.cdx.json ] || die "cargo cyclonedx did not write cmd/brain/brain_bin.cdx.json"
    mv cmd/brain/brain_bin.cdx.json "$dir/brain_bin.cdx.json"
    # One SBOM per workspace binary: the others are untracked and would leave the tree dirty.
    find cmd -maxdepth 2 -name '*_bin.cdx.json' -delete
    # --version names this commit, the SBOM parses and names brain, and the smoke recipe passes
    # against the binary in the directory.
    version=$("$dir/brain" --version) || die "$dir/brain --version failed"
    re='^brain [^ ]+ \(([0-9a-f]{7,})\)$'
    [[ $version =~ $re ]] || die "$dir/brain --version is '$version', expected 'brain <version> (<sha>)'"
    got=${BASH_REMATCH[1]}
    [ "${head_sha#"$got"}" != "$head_sha" ] || die "$dir/brain --version names $got, not a prefix of $head_sha"
    python3 -I -c 'import json, sys; d = json.load(open(sys.argv[1])); assert d["bomFormat"] == "CycloneDX" and d["metadata"]["component"]["name"] == "brain"' "$dir/brain_bin.cdx.json" \
        || die "$dir/brain_bin.cdx.json is not a CycloneDX document for brain"
    just verify-smoke "$dir/brain"
    # Last: the SBOM step runs without --locked, so this is what says the files came from HEAD as
    # committed. Untracked files are left out, since `directory` may lie inside the repository.
    changed=$(git status --porcelain --untracked-files=no) || die "git status failed"
    [ -z "$changed" ] || die "a tracked file changed during the run: $changed"

# The outsider gate, in the order a failure is cheapest to read. Each
# line is its own shell and `just` stops at the first one that fails. `--locked` is on every
# cargo step that resolves dependencies, and `cargo deny check` follows `clippy --locked`,
# which fails if `Cargo.lock` would change, so deny reads the committed lock. `--min-files 25`
# (line 5) is the floor under cmd/brain/tests, the integration and black-box targets alike: a walk
# that finds fewer files than that is a broken walk, not a clean repo; 25 is the count of `*.rs`
# files there, and CLAUDE.md states the same value (test-ci-wiring.py compares them; the spawn
# guard's floor in scripts/check-test-sentinels.py is the same count, pinned there).
# Step 3 is `cargo test --workspace --locked` run through scripts/check-test-sentinels.py (R-30):
# it runs the guard's own test and the spawn guard, builds target/debug/brain, proves itself on a seeded write, then runs the
# tests under sentinel databases and fails, naming the sentinel, if one changed.
# Step 9 builds before step 10 on purpose: `verify-smoke` runs the built binary.
# Step 11 is `disclosure-check` (R-69) over HEAD's committed tree. `require_terms` is empty by
# default, so an outsider with no terms file runs the path forms only; `ci` passes
# `--require-terms`.
check require_terms="":
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    python3 scripts/check-test-sentinels.py
    cargo deny check
    python3 scripts/check-test-process-globals.py --root cmd/brain/tests --min-files 25
    python3 scripts/test-check-test-process-globals.py
    python3 scripts/test-ci-wiring.py
    sh .githooks/test-pre-commit.sh --no-install-check
    sh .githooks/test-commit-msg.sh --no-install-check
    python3 scripts/test-hook-edge.py
    cargo build --locked
    just verify-smoke
    cargo run --locked -p disclosure-check -- {{require_terms}}

# ─── Smoke ───────────────────────────────────────────────────────────────────
# Runs the BUILT `brain` on realistic input and asserts a success exit plus one
# output fact: against a temp database, `init` builds it, `migrate` leaves it current,
# `task create` with a marker title, `task get` prints the marker. A stub that exits 0
# silently fails here.
# The first assertion is the status-3 refusal: a command on the missing temp database
# exits 3 `DATABASE_NOT_FOUND` and creates nothing: the temp dir's entries are exactly
# `home`, so a sidecar file is caught too. It is the control for everything after it,
# since `init` is what makes the file.
# `BRAIN_DB_PATH` is unset and `HOME` is an empty temp dir, so a call that omits
# `--db` errors instead of touching a real database; the recipe asserts that exact
# error: exit 1 `CONFIG_ERROR` on stdout (R-20; a missing `brain.toml` is not status 3).
# Its failure names this recipe: `just`'s own "Recipe `verify-smoke` failed" line.
verify-smoke brain="target/debug/brain":
    #!/usr/bin/env bash
    set -euo pipefail
    brain={{quote(brain)}}
    fail() { echo "verify-smoke: $*" >&2; exit 1; }
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    mkdir "$tmp/home"
    export HOME="$tmp/home"
    unset BRAIN_DB_PATH
    db="$tmp/smoke.db"
    rc=0
    refused=$("$brain" --json --db "$db" task list 2>/dev/null) || rc=$?
    [ "$rc" = 3 ] || fail "$brain task list on a missing database exited $rc, expected 3"
    python3 -I -c 'import json, sys; assert json.loads(sys.argv[1])["code"] == "DATABASE_NOT_FOUND"' "$refused" \
        || fail "$brain task list on a missing database did not report DATABASE_NOT_FOUND: $refused"
    [ "$(ls -A "$tmp")" = home ] || fail "the refused command left entries in $tmp besides home: $(ls -A "$tmp")"
    rc=0
    nodb=$("$brain" --json task list 2>/dev/null) || rc=$?
    [ "$rc" = 1 ] || fail "$brain task list with no --db exited $rc, expected 1; the isolation this gate relies on is gone"
    python3 -I -c 'import json, sys; assert json.loads(sys.argv[1])["code"] == "CONFIG_ERROR"' "$nodb" \
        || fail "$brain task list with no --db did not report CONFIG_ERROR: $nodb"
    "$brain" --db "$db" init >/dev/null || fail "$brain init exited non-zero"
    [ -f "$db" ] || fail "$brain init exited 0 but $db is not a file"
    marker="verify-smoke-marker-$$"
    "$brain" --db "$db" migrate >/dev/null || fail "$brain migrate exited non-zero"
    created=$("$brain" --db "$db" task create --title "$marker") \
        || fail "$brain task create exited non-zero"
    id=$(printf '%s\n' "$created" | sed -n 's/^task_id: *//p' | head -1)
    [ -n "$id" ] || fail "$brain task create printed no id: $created"
    got=$("$brain" --db "$db" task get "$id") || fail "$brain task get $id exited non-zero"
    case "$got" in
        *"$marker"*) ;;
        *) fail "$brain task get $id did not print the marker $marker: $got" ;;
    esac
    echo "verify-smoke: ok"

# ─── Hooks ───────────────────────────────────────────────────────────────────
# Turns on the pre-commit and commit-msg secret checks for this clone. The value is read back with
# the hooks' own byte-exact reader and judged by the same check the suites use: a bare
# `$(git config --get ...)` strips trailing newlines, so a value of `.githooks` plus a newline would
# read as installed while git ran no hook.
install-hooks:
    #!/usr/bin/env bash
    set -euo pipefail
    REALGIT=$(command -v git)
    . .githooks/hooks-path.sh
    git config core.hooksPath .githooks
    hooks_path_read .
    hooks_path_ok "$hp" "" || { echo "install-hooks: core.hooksPath reads '$hp', expected .githooks" >&2; exit 1; }
    echo "install-hooks: core.hooksPath = .githooks"

# Auto-format all Rust source files.
fmt:
    cargo fmt --all

# Run the full test suite.
test:
    cargo test --workspace
