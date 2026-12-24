# brain — project instructions

`brain` is the shared task tracker behind every Puck session: one shipped binary (`cmd/brain`)
and a gate-only check (`cmd/disclosure-check`), one library (`libs/brain-core`), and the SQLite
schema (`migrations/`). This repository
is the **code**. The maintainer's notes repository is the **content** — the tracker's data, research,
canon history and archives — and is a different thing. This repository's files and its gate do not write there;
the built `brain` binary does (`brain file`, `brain carrier write`, and the configured database).

## Layout

There is no crate-level `src/` anywhere in this workspace:

```
cmd/<binary>/main.rs           # NOT cmd/<binary>/src/main.rs
libs/<crate>/<crate_name>.rs   # NOT libs/<crate>/src/lib.rs
```

Each crate's `Cargo.toml` declares its path explicitly. A path built on the standard-Cargo
assumption matches zero files — nothing errors, the glob finds nothing. ⚠ **`libs/brain-core` is
the exception: its entrypoint is `lib.rs`, not `brain_core.rs`.** Do not "fix" it unasked.

`migrations/base-schema.sql` is the whole starting schema, version 31. `brain init` applies it and
writes one row, 31, to the `schema_migrations` ledger. A database is current when it has every table
and column that file names and a ledger row for 31. `brain migrate` changes nothing on a current
database and says so; it refuses an older one, or a file that is not a brain database, and
never opens it for writing. The next migration is version 32. Install the binary before migrating,
so the freshly installed binary drives it.

`docs/specs/brain.md` is the spec. The `R-NN` and `AIS-NN` ids in code and tests are its
requirements and acceptance rows.

## Merge posture

Work happens on a short-lived branch in a worktree and lands on `main`, the only long-lived
branch, by a rebase-merged pull request. Local `main` is only ever fast-forwarded from origin. One
delivery is one commit, and its message carries the task number. The gate runs in the worktree, on
the branch rebased onto current `main`, before the branch is pushed. GitHub runs `just check` on
pull requests, pushes to `main` and weekly, on Linux and macOS (`.github/workflows/ci.yml`). Both
`check (ubuntu-latest)` and `check (macos-latest)` must pass before a merge. When GitHub has no Mac
runner free, the macOS job is cancelled after 15 minutes; re-run it. A merge conflict or
`[skip ci]` gives a pull request no run. GitHub does
not run `just ci`'s extra steps (the private terms, `puck floor check`, the hook-install check, the
`dist/` publish), so those are local only. A pull request that touches `.github/`, `justfile`,
`scripts/` or `.githooks/` supplies its own gate, so its green check is not evidence by itself; read
its diff.

The gate is `just ci`. The one exception is a change to documentation only, together with the
wording check in `scripts/test-ci-wiring.py` that pins that documentation: it needs no full build,
only the checks that read the files. Those are `python3 -B scripts/test-ci-wiring.py` and, on the
committed change with `DISCLOSURE_TERMS` naming the terms file,
`cargo run --locked -p disclosure-check -- --require-terms`, which compiles only that check. Any
other change, including any Rust, Cargo, migration, justfile, hook or other script change, runs the
full `just ci`.

The repository is public: a commit message or pull request body carries no session URL and nothing
private, and the only trailer is the co-author line.

Dispatched agents never push, add a remote, or open or merge a pull request. Once the gate is green, the lead pushes the branch, opens the pull request and merges it (the puck:merge skill, GitHub case); no force-push and no direct push to main.

## Releasing

A release is published by `.github/workflows/release.yml` when a `vX.Y.Z` tag is pushed. In order:

1. The maintainer gives the go, naming the version and the commit.
2. The lead confirms that `gh api repos/{owner}/{repo}/immutable-releases` reports immutability on.
3. The lead pushes the tag.
4. The lead confirms that a run started.

The tag check refuses a commit whose `ci.yml` run on `main` has not succeeded yet. R-76 in the spec
says how to recover a failed run.

## Secret hooks

`.githooks/` holds a regex secret check: `pre-commit` over the added lines of the staged diff,
`commit-msg` over the message, one pattern table (`secret-patterns.sh`), a mode guard and a
`core.hooksPath` check. A refusal names the pattern and never prints the match. It is a
best-effort local layer: a clone must run `just install-hooks`, and `--no-verify` skips it. The
only exemption is AWS's documentation example key; ⛔ do not add another, whatever trips: halt and
report it. `core.hooksPath` lives in the config all worktrees of this repository share, so
`just install-hooks` takes effect on the primary checkout too.

## Departures from P-RustDefault

The default is Rust for anything this repository builds and runs. These are the departures.

- **`.githooks/` and `scripts/check-hooks-installed.sh` are POSIX shell.** The hooks follow a
  sibling project's shell secret hook, and are this repository's own copy, not a shared artifact.
  `scripts/check-hooks-installed.sh` is shell because it sources `.githooks/hooks-path.sh`, so the
  install check and the hooks share one reader and verdict.
- **`scripts/check-release-tag.sh` is POSIX shell.** The release workflow runs it before anything
  is installed or built, and it is a few `git` and `gh` calls, each of whose failure refuses.
- **`scripts/check-test-sentinels.py` and its spawn guard `scripts/check-spawn-guard.py` are
  Python**, for consistency with the other `scripts/*.py` gate checks. The guard also has to run
  before any cargo build.

## Gate

`just check` is the outsider gate and `just ci` is the one run before landing, except for a
documentation-only change (see Merge posture). `check` holds no `puck`.

`just check` runs steps 1 to 11, in order: format; `cargo clippy --locked` under
`-D warnings`; `cargo test --locked`, run through `scripts/check-test-sentinels.py` (below); `cargo deny check` (needs `cargo-deny` installed); the
process-globals check (`--min-files 25`, over `cmd/brain/tests`) and its test; `scripts/test-ci-wiring.py`, which pins
the bodies of `check`, `ci`, `verify-smoke` and `release-files`, and the whole of `ci.yml` and `release.yml`, the only
files `.github/workflows/` may hold, and runs the release tag
check on scratch repositories (`scripts/release_tag_cases.py`); the two hook suites in no-install-check mode
(`.githooks/test-pre-commit.sh`, `.githooks/test-commit-msg.sh`) and the hook edge suite
(`scripts/test-hook-edge.py`, which has no install check and so no such mode); `cargo build
--locked`; and a `verify-smoke` that runs the built `brain` on a temp database it builds with
`brain init`. Step 3 is the sentinel step: the script runs the spawn guard's own test and the spawn guard, builds
`target/debug/brain`, proves itself on two seeded writes to sentinel databases, one by `BRAIN_DB_PATH` and one by a HOME `brain.toml` (a check that cannot
fail is not a check), then runs `cargo test --workspace --locked` with `BRAIN_DB_PATH`,
`BRAIN_DOCS_ROOT` and a HOME `brain.toml` naming temporary sentinels, and fails, naming the
sentinel, if one changed. `python3 scripts/check-test-sentinels.py --black-box` runs the black-box
target's ignored tests the same way; it is never run by a bare `cargo test`. Step 11 runs `disclosure-check` (R-69) over HEAD's committed tree. `check` takes one parameter, empty by default, which step 11 passes on: `just ci` passes `--require-terms`, so the run refuses unless `DISCLOSURE_TERMS` names the terms file.

`just ci` runs `scripts/test-ci-wiring.py`, then `just check --require-terms`, then `puck floor check` (`puck`
from `PATH`), then the hook-installation check (`scripts/check-hooks-installed.sh`, `ci`'s only install check:
`git config --get core.hooksPath` must exit 0 and read `.githooks` or the primary checkout's absolute
`.githooks`, and `pre-commit` and `commit-msg` must be executable there; an unset value or any git error
fails), then the `dist/` publish, which runs only on a clean `main` in the primary checkout
and prints `publish: skipped` anywhere else. The publish puts in `dist/` what `just release-files <directory>`
makes: the release binary and its SBOM, built from a clean HEAD and checked. That recipe needs
`cargo-cyclonedx`, and the release workflow calls it too. `FLOOR secret-scan HELD` on every run is expected:
puck's probe for it is not built, so the line is printed whether or not a hook is installed. This
repository's secret detection is the hooks under `.githooks/`. `just install-hooks` turns them on.

⛔ Read what it reported, never only its exit status. `just ci | tail -4` exits with `tail`'s
status, so a red gate reports success. Capture to a file and check `$?`:

```
out=$(mktemp); just ci >"$out" 2>&1; echo "EXIT: $?"
```

Suppressions in Rust are `#[expect(..., reason = "...")]`, not `#[allow(...)]`. `Cargo.lock` is
committed; the toolchain is pinned in `rust-toolchain.toml`.
