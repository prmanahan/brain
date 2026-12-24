#!/usr/bin/env python3
"""Pin the wiring of the `check` and `ci` gates, read from `just --dump --dump-format json`, and the
scripts and text those gates lean on.

The gate is only as good as its shape: a `puck floor check` line quietly turned into
`puck floor check || true`, a `set +e`, a shadowing `puck() { :; }`, a deleted publish guard,
a `set shell := [...]` line at the top of the justfile, a `check` step dropped, swallowed or given
just's `-` prefix, a `--locked` lost, or the publish step moved off the end leaves `just ci` green
over less than it claims. This script reads the dump for exactly those shapes. It is called from two
places, so that deleting or swallowing one call leaves the other running it: a bare line in the body
of `ci`, before `just check`, and step 7 of `check`.

It fails (exit 1) when, in the justfile beside it:
  * the body of `ci` (shebang and the whole `publish` definition included) is not EXACTLY
    the list CI_BODY below, compared line for line (`ci-body`); or the five marks, this script,
    `just check --require-terms`, `puck floor check`, `sh scripts/check-hooks-installed.sh` and `publish`, are not
    in that order with `publish` last (`ci-order`);
  * the body of `check` is not exactly CHECK_BODY, the eleven outsider-gate steps (`check-body`); the
    steps are not all present in order (`check-order`); a `cargo clippy`, `cargo test`,
    `cargo build` or `cargo run` line lacks `--locked` (`check-locked`); the body names `puck` or
    `publish` (`check-puck`: those are `ci`'s steps, and an outsider has no `puck`); or
    `check`'s one parameter is not `require_terms`, empty by default, or step 11 does not
    interpolate exactly that parameter (`check-param`);
  * the body of `verify-smoke` or `release-files` (shebang included) is not exactly its list, or
    the line of `release-files` that takes its directory does not quote exactly that parameter
    (R-73);
  * any of the four recipes carries an attribute or a prior, the `verify-smoke` parameter list
    is not `brain` defaulting to `target/debug/brain`, or the `release-files` parameter list is
    not `directory` with no default
    (the dump does list attributes: confirmed with `[no-cd]`, `[confirm]`, `[group]`);
  * the dump's whole `settings` object is not equal to SETTINGS_EXPECTED, so an unknown
    key fails as well as a changed one, or the justfile holds any variable assignment,
    unexport, alias or module.
Outside the justfile it also fails when:
  * `.github/workflows/` does not hold exactly the files WORKFLOW_SHA256 names, each a plain file
    with that SHA-256: a changed, missing or additional entry (`workflows`; R-74);
  * README.md and release.yml do not each name one cargo-cyclonedx version, the same one
    (`cdx-version`; R-78);
  * `scripts/check-release-tag.sh`, run in scratch repositories with a stand-in `gh`, gives the
    wrong verdict or reason on a case in scripts/release_tag_cases.py (`release-tag`; R-72);
  * `scripts/check-hooks-installed.sh`, run in scratch repositories, gives the wrong verdict on a case in
    hooks_check_cases() (`hooks-check`): unset, an unparseable config, wrong or trailing-slash or
    trailing-newline values, a `git` that prints `.githooks` and exits 3 (a value-only reader passes it),
    a missing or non-executable hook, a non-git directory, an escape sequence in the refused value, and,
    from a linked worktree, the primary's absolute path (accepted) and the worktree's own (refused);
  * CLAUDE.md does not state the justfile's `--min-files` value, or lacks
    R-62's push line (`PUSH_LINE`) as a whole line (`claude-md`);
  * `scripts/check-test-sentinels.py` lacks a pinned line (its `--locked` cargo lines, the guard's
    own-test and guard commands with the guard's floor equal to the measured count of `.rs` files
    under cmd/brain/tests, both positive controls) or the exact-output match of a control's pass, or its
    main() does not run self-check, the guard's test, the guard, build, positive controls and suite in
    that order (`sentinel-script`).
It also fails closed when `just --dump` exits non-zero, cannot be run, times out, prints no
recipe table, or an expected recipe is missing.

Order in main(): the real dump is judged before the seeded controls; if it holds any
finding the script exits 1. Only a clean real dump is then run through the seeded controls, because
a control edits the real lines and can only be built from a dump that is already correct. A
control counts only when the check it names (the tag before the colon in a finding) is the
one that fired, so it cannot be satisfied by some other check. The hook-check cases are their own
controls: the accepted values are the positive controls and every refusal is a seeded violation. The
`claude-md` and `sentinel-script` pins have their own seeded edits in main().

Seeded controls are the list in seeded_controls(). Not every line of the pinned `ci` body
has its own control: the equality catches any change, the controls prove it does for the
ones listed. Every line of `check` has three (dropped, swallowed with `|| true`, given the `-`
prefix), every `--locked` line has one, and each of the `check-order` and `check-puck` pins has its
own. With a control as well: the non-zero-exit path of load_dump (a missing justfile), assignments,
unexports, aliases and modules, a changed, a missing and an unknown settings key, an attribute on each
recipe (stand-in value, since any non-empty list is rejected), a prior on `ci` and on `check`, the
`verify-smoke` parameter default, and `exit 0` inserted into `verify-smoke`.
WITHOUT one: the OSError and timeout paths of load_dump, and an unparseable or table-less dump.

What this does NOT pin:
  * Comment lines and blank lines in a recipe body are dropped before comparing (the
    shebang is kept). A comment is not executed; a quoted-string line starting
    with `#` would be, and would be dropped here unseen. `ci` and `check` hold none; neither
    do `verify-smoke` and `release-files`.
  * The expression inside a `{{ }}` is masked by `line_text` and not compared, so the
    expression in `verify-smoke`'s `brain=` line is not pinned. The one in `release-files`'
    `dir=` line is compared on its own.
  * What the steps of the workflows do: the pins keep their text, and no test runs them.
  * The bodies of `fmt`, `test`, `install-hooks` and `default`, which `ci` does not run, and
    anything the recipes call that is not named above: the other scripts under scripts/, `puck`,
    cargo and deny config. The sentinel script is pinned by text, not by behaviour.
  * The settings keys of a newer `just`: SETTINGS_EXPECTED is the object `just` 1.59.0
    dumps, so a `just` that adds a key fails here until the map is updated. That is the
    price of whole-object equality.

What it CANNOT pin: itself. If BOTH calls are removed, or both swallowed, nothing runs this
script and nothing else reads it. That includes an attribute on `ci`: the
attribute pin above fires only while the script runs, so it is the same residual. Removing
or swallowing ONE call is caught by the other, through the pinned `ci` body and the pinned
`check` body.

Residual, both calls at once: `ci`'s call is fatal only because of `set -euo pipefail` and
`check`'s only because `just` stops at a failing line, so one edit defeats both: `set +e` or
dropping `-e`, an `exit 0` above the first call or a replaced shebang, or an EXIT handler that
exits 0 (`trap 'exit 0' EXIT`, `exit 0` at the end of `cleanup()`). The test catches each
while it runs, but in those cases its red cannot change the gate's exit status.
"""

import copy
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from harness_bounds import HARNESS_WALL_CLOCK_SECONDS  # noqa: E402
import release_tag_cases  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent

HOOKS_LINE = "sh scripts/check-hooks-installed.sh"
# R-32: `ci` calls `check` with `--require-terms`, and step 11 hands it to `disclosure-check`.
CHECK_CALL = "just check --require-terms"
DISCLOSURE_PREFIX = "cargo run --locked -p disclosure-check -- "
DISCLOSURE_LINE = DISCLOSURE_PREFIX + "\0"
# The line as `just` dumps it: `line_text` masks the interpolation, so it is compared here whole.
DISCLOSURE_FRAGMENTS = [DISCLOSURE_PREFIX, [["variable", "require_terms"]]]
CHECK_PARAMS = [("require_terms", "")]
CI_BODY = [
    "#!/usr/bin/env bash",
    "set -euo pipefail",
    "skip=",
    "br=$(git symbolic-ref --short -q HEAD || true)",
    "gd=$(git rev-parse --path-format=absolute --git-dir) || gd=",
    "gc=$(git rev-parse --path-format=absolute --git-common-dir) || gc=",
    "if ! st=$(git status --porcelain); then",
    '    skip="git status failed"',
    'elif [ "$br" != main ]; then',
    '    skip="not on branch main"',
    'elif [ -z "$gd" ] || [ "$gd" != "$gc" ]; then',
    '    skip="not the primary checkout (a linked worktree)"',
    'elif [ -n "$st" ]; then',
    '    skip="working tree not clean"',
    "fi",
    "start_sha=$(git rev-parse HEAD)",
    "cleanup() {",
    "    find cmd -maxdepth 2 -name '*_bin.cdx.json' -delete",
    "    rm -rf dist.new dist.old",
    "}",
    "publish() {",
    '    if [ -n "$skip" ]; then',
    '        echo "publish: skipped, $skip; dist/ untouched"',
    "        return 0",
    "    fi",
    '    die() { echo "publish: $*" >&2; exit 1; }',
    "    recheck() {",
    '        [ "$(git rev-parse HEAD)" = "$start_sha" ] || die "HEAD moved during the run"',
    '        now=$(git status --porcelain) || die "git status failed"',
    '        [ -z "$now" ] || die "working tree dirty after the gates"',
    "    }",
    "    recheck",
    "    rm -rf dist.new dist.old",
    "    just release-files dist.new",
    "    recheck",
    "    if [ -d dist ]; then mv dist dist.old; fi",
    '    [ ! -e dist ] || die "dist/ exists at the swap; refusing to nest dist.new into it"',
    "    mv dist.new dist",
    "    rm -rf dist.old",
    '    echo "publish: dist/ <- ${start_sha:0:7}"',
    "}",
    "trap cleanup EXIT",
    "python3 scripts/test-ci-wiring.py",
    CHECK_CALL,
    "puck floor check",
    HOOKS_LINE,
    'echo "just ci: gates green; secret-scan HELD"',
    "publish",
]
# The eleven gate steps, one pinned line each except step 8 (three suites).
# (step number, line) pairs; CHECK_BODY is the lines in order.
CHECK_STEPS = [
    (1, "cargo fmt --all --check"),
    (2, "cargo clippy --workspace --all-targets --locked -- -D warnings"),
    (3, "python3 scripts/check-test-sentinels.py"),
    (4, "cargo deny check"),
    (5, "python3 scripts/check-test-process-globals.py --root cmd/brain/tests --min-files 25"),
    (6, "python3 scripts/test-check-test-process-globals.py"),
    (7, "python3 scripts/test-ci-wiring.py"),
    (8, "sh .githooks/test-pre-commit.sh --no-install-check"),
    (8, "sh .githooks/test-commit-msg.sh --no-install-check"),
    (8, "python3 scripts/test-hook-edge.py"),
    (9, "cargo build --locked"),
    (10, "just verify-smoke"),
    (11, DISCLOSURE_LINE),
]
CHECK_BODY = [line for _, line in CHECK_STEPS]
# The floor, read from the pinned step that carries it, so no control repeats the literal.
MIN_FILES = re.search(r"--min-files (\d+)", CHECK_STEPS[4][1]).group(1)
# The body holds no `#` line, so the comment filter in body() drops nothing from it but the
# recipe's own comments. "\0" marks a `{{ }}` interpolation, as in line_text.
VERIFY_SMOKE_BODY = [
    "#!/usr/bin/env bash",
    "set -euo pipefail",
    "brain=\0",
    'fail() { echo "verify-smoke: $*" >&2; exit 1; }',
    "tmp=$(mktemp -d)",
    "trap 'rm -rf \"$tmp\"' EXIT",
    'mkdir "$tmp/home"',
    'export HOME="$tmp/home"',
    "unset BRAIN_DB_PATH",
    'db="$tmp/smoke.db"',
    "rc=0",
    'refused=$("$brain" --json --db "$db" task list 2>/dev/null) || rc=$?',
    '[ "$rc" = 3 ] || fail "$brain task list on a missing database exited $rc, expected 3"',
    "python3 -I -c 'import json, sys; assert json.loads(sys.argv[1])[\"code\"] == \"DATABASE_NOT_FOUND\"' \"$refused\" \\",
    '    || fail "$brain task list on a missing database did not report DATABASE_NOT_FOUND: $refused"',
    '[ "$(ls -A "$tmp")" = home ] || fail "the refused command left entries in $tmp besides home: $(ls -A "$tmp")"',
    "rc=0",
    'nodb=$("$brain" --json task list 2>/dev/null) || rc=$?',
    '[ "$rc" = 1 ] || fail "$brain task list with no --db exited $rc, expected 1; the isolation this gate relies on is gone"',
    "python3 -I -c 'import json, sys; assert json.loads(sys.argv[1])[\"code\"] == \"CONFIG_ERROR\"' \"$nodb\" \\",
    '    || fail "$brain task list with no --db did not report CONFIG_ERROR: $nodb"',
    '"$brain" --db "$db" init >/dev/null || fail "$brain init exited non-zero"',
    '[ -f "$db" ] || fail "$brain init exited 0 but $db is not a file"',
    'marker="verify-smoke-marker-$$"',
    '"$brain" --db "$db" migrate >/dev/null || fail "$brain migrate exited non-zero"',
    'created=$("$brain" --db "$db" task create --title "$marker") \\',
    '    || fail "$brain task create exited non-zero"',
    "id=$(printf '%s\\n' \"$created\" | sed -n 's/^task_id: *//p' | head -1)",
    '[ -n "$id" ] || fail "$brain task create printed no id: $created"',
    'got=$("$brain" --db "$db" task get "$id") || fail "$brain task get $id exited non-zero"',
    'case "$got" in',
    '    *"$marker"*) ;;',
    '    *) fail "$brain task get $id did not print the marker $marker: $got" ;;',
    "esac",
    'echo "verify-smoke: ok"',
]
VERIFY_SMOKE_STATUS3 = '[ "$rc" = 3 ] || fail "$brain task list on a missing database exited $rc, expected 3"'
VERIFY_SMOKE_ONLY_HOME = '[ "$(ls -A "$tmp")" = home ] || fail "the refused command left entries in $tmp besides home: $(ls -A "$tmp")"'
VERIFY_SMOKE_NODB_STATUS = '[ "$rc" = 1 ] || fail "$brain task list with no --db exited $rc, expected 1; the isolation this gate relies on is gone"'
VERIFY_SMOKE_NODB_CODE = '    || fail "$brain task list with no --db did not report CONFIG_ERROR: $nodb"'
VERIFY_SMOKE_MIGRATE = '"$brain" --db "$db" migrate >/dev/null || fail "$brain migrate exited non-zero"'
VERIFY_SMOKE_PARAMS = [("brain", "target/debug/brain")]
# R-73. The body holds no `#` line besides comments; "\0" marks the `{{ }}` interpolation, which
# is compared whole as RELEASE_FILES_DIR.
RELEASE_FILES_BODY = [
    "#!/usr/bin/env bash",
    "set -euo pipefail",
    "die() { echo \"release-files: $*\" >&2; exit 1; }",
    "dir=\0",
    "[ -n \"$dir\" ] || die \"no directory named\"",
    "case $dir in /*) ;; *) dir=$PWD/$dir ;; esac",
    "[ ! -e \"$dir\" ] && [ ! -L \"$dir\" ] || die \"$dir already exists\"",
    "st=$(git status --porcelain) || die \"git status failed\"",
    "[ -z \"$st\" ] || die \"the working tree has uncommitted changes\"",
    "head_sha=$(git rev-parse HEAD)",
    "trap \"find cmd -maxdepth 2 -name '*_bin.cdx.json' -delete\" EXIT",
    "cargo build --release --locked -p brain",
    "mkdir \"$dir\"",
    "cp target/release/brain \"$dir/brain\"",
    "for seam in abort-before-link build-fail link-eperm link-eexist not-a-seam; do",
    "    seamdir=$(mktemp -d) || die \"mktemp -d failed\"",
    "    seam_rc=0",
    "    seam_out=$(env -u BRAIN_DB_PATH HOME=\"$seamdir\" BRAIN_INIT_TEST_SEAM=\"$seam\" \"$dir/brain\" --json --db \"$seamdir/seam.db\" init) || seam_rc=$?",
    "    rm -rf \"$seamdir\"",
    "    [ \"$seam_rc\" = 0 ] || die \"$dir/brain exited $seam_rc with BRAIN_INIT_TEST_SEAM=$seam on a missing path: a release build must ignore the variable\"",
    "    python3 -I -c 'import json, sys; assert json.loads(sys.argv[1])[\"outcome\"] == \"created\"' \"$seam_out\" \\",
    "        || die \"$dir/brain with BRAIN_INIT_TEST_SEAM=$seam did not report outcome created: $seam_out\"",
    "done",
    "cargo cyclonedx --describe binaries --format json -q",
    "[ -f cmd/brain/brain_bin.cdx.json ] || die \"cargo cyclonedx did not write cmd/brain/brain_bin.cdx.json\"",
    "mv cmd/brain/brain_bin.cdx.json \"$dir/brain_bin.cdx.json\"",
    "find cmd -maxdepth 2 -name '*_bin.cdx.json' -delete",
    "version=$(\"$dir/brain\" --version) || die \"$dir/brain --version failed\"",
    "re='^brain [^ ]+ \\(([0-9a-f]{7,})\\)$'",
    "[[ $version =~ $re ]] || die \"$dir/brain --version is '$version', expected 'brain <version> (<sha>)'\"",
    "got=${BASH_REMATCH[1]}",
    "[ \"${head_sha#\"$got\"}\" != \"$head_sha\" ] || die \"$dir/brain --version names $got, not a prefix of $head_sha\"",
    "python3 -I -c 'import json, sys; d = json.load(open(sys.argv[1])); assert d[\"bomFormat\"] == \"CycloneDX\" and d[\"metadata\"][\"component\"][\"name\"] == \"brain\"' \"$dir/brain_bin.cdx.json\" \\",
    "    || die \"$dir/brain_bin.cdx.json is not a CycloneDX document for brain\"",
    "just verify-smoke \"$dir/brain\"",
    "changed=$(git status --porcelain --untracked-files=no) || die \"git status failed\"",
    "[ -z \"$changed\" ] || die \"a tracked file changed during the run: $changed\"",
]
RELEASE_FILES_DIR = ["dir=", [["call", "quote", ["variable", "directory"]]]]
RELEASE_FILES_PARAMS = [("directory", None)]
# R-74: the only files .github/workflows/ may hold, each pinned whole.
WORKFLOW_SHA256 = {
    "ci.yml": "08e0d24dc7dddc93c0801dd515d65d76ec2cb55d03b2ef57220c56f0271e9123",
    "release.yml": "2a3bca36470e37c62ef878c8e6a2cdc478b030a7a1216b4621cfbb8fcb79abc6",
}
# The whole `settings` object as `just` 1.59.0 dumps it (read from real
# `just --dump --dump-format json` output), compared by equality: an unknown key fails.
# `shell` is the key for `set shell := [...]`; `export` is `set export`.
SETTINGS_EXPECTED = {
    "allow_duplicate_recipes": False,
    "allow_duplicate_variables": False,
    "default_list": False,
    "default_script": False,
    "dotenv_command": [],
    "dotenv_filename": None,
    "dotenv_load": False,
    "dotenv_override": False,
    "dotenv_path": None,
    "dotenv_required": False,
    "export": False,
    "fallback": False,
    "guards": False,
    "ignore_comments": False,
    "indentation": None,
    "lazy": False,
    "lists": False,
    "no_cd": False,
    "no_exit_message": False,
    "positional_arguments": False,
    "quiet": False,
    "shell": None,
    "tempdir": None,
    "unstable": False,
    "windows_powershell": False,
    "windows_shell": None,
    "working_directory": None,
}
EXPECTED_RECIPES = ["ci", "check", "verify-smoke", "release-files"]


class DumpError(Exception):
    """`just --dump` failed or its output cannot be trusted."""


def load_dump(justfile):
    try:
        proc = subprocess.run(
            ["just", "--justfile", str(justfile), "--dump", "--dump-format", "json"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=False,
            timeout=HARNESS_WALL_CLOCK_SECONDS,
        )
    except (OSError, subprocess.TimeoutExpired) as e:
        raise DumpError(f"cannot run just: {e}") from e
    if proc.returncode != 0:
        raise DumpError(f"just --dump exited {proc.returncode}: {proc.stderr.strip()}")
    try:
        dump = json.loads(proc.stdout)
        dump["recipes"]
    except (ValueError, KeyError, TypeError) as e:
        raise DumpError(f"just --dump printed no recipe table: {e}") from e
    return dump


def line_text(line):
    return "".join(f if isinstance(f, str) else "\0" for f in line)


def body(recipe):
    """Body lines as written: no blank lines, no comment lines, shebang kept."""
    out = []
    for i, line in enumerate(recipe["body"]):
        text = line_text(line)
        if not text.strip() or (i > 0 and text.lstrip().startswith("#")):
            continue
        out.append(text)
    return out


def first_diff(got, want):
    for i in range(max(len(got), len(want))):
        g = got[i] if i < len(got) else "<end>"
        w = want[i] if i < len(want) else "<end>"
        if g != w:
            return f"line {i + 1}: found `{g}`, expected `{w}`"
    return "no difference"


def violations(dump):
    """Findings as `tag: message`; empty means the dump matches the pinned wiring."""
    recipes = dump.get("recipes", {})
    missing = [r for r in EXPECTED_RECIPES if r not in recipes]
    if missing:
        return [f"missing: recipes {', '.join(missing)}"]
    found = []

    ci = body(recipes["ci"])
    if ci != CI_BODY:
        found.append(f"ci-body: ci differs from the pinned body, {first_diff(ci, CI_BODY)}")
    # Order is checked on its own so a swap names itself even when the body check also fires.
    marks = ["python3 scripts/test-ci-wiring.py", CHECK_CALL, "puck floor check", HOOKS_LINE, "publish"]
    at = [ci.index(m) if m in ci else -1 for m in marks]
    if -1 in at or at != sorted(at) or len(set(at)) != len(at) or ci[-1:] != ["publish"]:
        found.append(f"ci-order: wiring script, check, floor check, hook-installation check, publish are not in that order with publish last: {dict(zip(marks, at))}")

    chk = body(recipes["check"])
    if chk != CHECK_BODY:
        found.append(f"check-body: check differs from the pinned outsider-gate steps 1 to 11, {first_diff(chk, CHECK_BODY)}")
    # The three named properties each get a finding of their own, so a seeded edit proves the
    # pin that names it and not only the whole-body equality.
    at = [chk.index(line) if line in chk else -1 for line in CHECK_BODY]
    if -1 in at or at != sorted(at):
        found.append(f"check-order: the outsider-gate steps are not all present in order: {at}")
    unlocked = [l for l in chk if re.match(r"cargo (clippy|test|build|run)\b", l.strip()) and "--locked" not in l.split()]
    if unlocked:
        found.append(f"check-locked: cargo lines without --locked: {unlocked}")
    owned = [l for l in chk if "puck" in l or re.search(r"\bpublish\b", l)]
    if owned:
        found.append(f"check-puck: check holds ci's own steps (puck floor check, publish): {owned}")

    params = [(p.get("name"), p.get("default")) for p in recipes["check"].get("parameters", [])]
    if params != CHECK_PARAMS:
        found.append(f"check-param: check's parameters are {params}, expected {CHECK_PARAMS}")
    step11 = [line for line in recipes["check"]["body"] if line_text(line) == DISCLOSURE_LINE]
    if step11 != [DISCLOSURE_FRAGMENTS]:
        found.append(f"check-param: step 11 is {step11}, expected {[DISCLOSURE_FRAGMENTS]}")

    for name, want in [("verify-smoke", VERIFY_SMOKE_BODY), ("release-files", RELEASE_FILES_BODY)]:
        got = body(recipes[name])
        if got != want:
            found.append(f"{name}: body differs from the pinned lines, {first_diff(got, want)}")

    for name in EXPECTED_RECIPES:
        recipe = recipes[name]
        if recipe.get("attributes") != []:
            found.append(f"recipe-shape: {name} has attributes {recipe.get('attributes', '<absent>')!r}, expected none")
        if recipe.get("dependencies") != []:
            found.append(f"recipe-shape: {name} has priors {recipe.get('dependencies', '<absent>')!r}, expected none; a prior runs before the pinned body")
    params = [(p.get("name"), p.get("default")) for p in recipes["verify-smoke"].get("parameters", [])]
    if params != VERIFY_SMOKE_PARAMS:
        found.append(f"verify-smoke: parameters are {params}, expected {VERIFY_SMOKE_PARAMS}")
    params = [(p.get("name"), p.get("default")) for p in recipes["release-files"].get("parameters", [])]
    if params != RELEASE_FILES_PARAMS:
        found.append(f"release-files: parameters are {params}, expected {RELEASE_FILES_PARAMS}")
    quoted = [line for line in recipes["release-files"]["body"] if line_text(line) == "dir=\0"]
    if quoted != [RELEASE_FILES_DIR]:
        found.append(f"release-files: the directory line is {quoted}, expected {[RELEASE_FILES_DIR]}")

    settings = dump.get("settings", {})
    if settings != SETTINGS_EXPECTED:
        for key in sorted(set(settings) | set(SETTINGS_EXPECTED)):
            got, want = settings.get(key, "<absent>"), SETTINGS_EXPECTED.get(key, "<absent>")
            if got != want:
                found.append(f"settings: `{key}` is {got!r}, expected {want!r}")
    for key in ["assignments", "unexports", "aliases", "modules"]:
        if dump.get(key, "<absent>") not in ({}, []):
            found.append(f"settings: justfile-level `{key}` is {dump.get(key, '<absent>')!r}, expected empty")
    return found


# A `git` that prints a plausible value and exits 3 for the core.hooksPath read and defers to the real
# one otherwise: a value-only reader (the verdict from the printed bytes alone) passes it.
STUB_GIT = """#!/bin/sh
case "$*" in
    *"config --get core.hooksPath"*) echo .githooks; exit 3 ;;
esac
exec "$REAL_GIT" "$@"
"""


def hooks_check_cases():
    """Scratch-repository cases for scripts/check-hooks-installed.sh, as dicts.

    value(repo, wt): the core.hooksPath to write, None to leave it unset, "<garbage>" to make
    .git/config unparseable. hooks: "both" (default), "no-commit-msg", "not-executable" or "none" in the
    directory the value resolves to. cwd: "repo" (default), "worktree" (a `git worktree add` of the
    scratch repo) or "nonrepo". stub: put the STUB_GIT first on PATH. Every case runs the real script in
    throwaway repositories: this repository's own core.hooksPath is shared by every worktree and is never
    touched. `text` may use {repo} and {wt}.
    """
    def case(label, value, ok, text="hooks-installed:", **kw):
        return {"label": label, "value": value, "ok": ok, "text": text, **kw}

    return [
        case("relative .githooks is accepted (positive control)", lambda r, w: ".githooks", True, "core.hooksPath = .githooks, pre-commit and commit-msg executable in {repo}/.githooks"),
        case("the primary checkout's absolute .githooks is accepted", lambda r, w: f"{r}/.githooks", True, "core.hooksPath = {repo}/.githooks, pre-commit and commit-msg executable in {repo}/.githooks"),
        case("unset core.hooksPath fails, naming the check and git's status", lambda r, w: None, False, "exited 1"),
        case("unparseable .git/config fails, naming the check", lambda r, w: "<garbage>", False),
        case("another clone's absolute path fails", lambda r, w: "/elsewhere/.githooks", False),
        case("a trailing slash fails", lambda r, w: ".githooks/", False),
        case(".githooks plus a newline fails", lambda r, w: ".githooks\n", False),
        case("an empty value fails", lambda r, w: "", False),
        case("a value holding a backslash escape is shown verbatim in the refusal", lambda r, w: "a\\nb", False, "reads 'a\\nb'"),
        case("a value-only reader would pass: git prints .githooks and exits 3", lambda r, w: ".githooks", False, "exited 3", stub=True),
        case("a missing commit-msg hook fails", lambda r, w: ".githooks", False, "commit-msg is missing or not an executable file", hooks="no-commit-msg"),
        case("a missing pre-commit and commit-msg fail", lambda r, w: ".githooks", False, "is missing or not an executable file", hooks="none"),
        case("a non-executable pre-commit fails", lambda r, w: ".githooks", False, "pre-commit is missing or not an executable file", hooks="not-executable"),
        case("a non-git directory fails, naming the missing primary checkout", lambda r, w: ".githooks", False, "primary checkout not found", cwd="nonrepo"),
        case("in a linked worktree the primary's absolute .githooks is accepted", lambda r, w: f"{r}/.githooks", True, "core.hooksPath = {repo}/.githooks", cwd="worktree"),
        case("in a linked worktree the worktree's own absolute .githooks fails", lambda r, w: f"{w}/.githooks", False, "expected .githooks or <primary checkout>/.githooks", cwd="worktree"),
    ]


def _git(args, env, what):
    r = subprocess.run(["git", *args], capture_output=True, env=env, check=False, timeout=HARNESS_WALL_CLOCK_SECONDS)
    if r.returncode != 0:
        raise AssertionError(f"{what}: git {' '.join(args)} exited {r.returncode}: {r.stderr.decode(errors='replace').strip()}")
    return r.stdout


def _make_hooks(directory, mode):
    os.makedirs(directory, exist_ok=True)
    for name in ("pre-commit", "commit-msg"):
        if mode == "none" or (mode == "no-commit-msg" and name == "commit-msg"):
            continue
        path = os.path.join(directory, name)
        with open(path, "w") as f:
            f.write("#!/bin/sh\nexit 0\n")
        os.chmod(path, 0o644 if mode == "not-executable" else 0o755)


def hooks_check_findings():
    """Run each case; findings as `hooks-check: message`. A pass is only an accepted value that read back."""
    found = []
    script = ROOT / "scripts" / "check-hooks-installed.sh"
    real_git = subprocess.run(["sh", "-c", "command -v git"], capture_output=True, text=True, check=False).stdout.strip()
    for c in hooks_check_cases():
        label = c["label"]
        with tempfile.TemporaryDirectory() as tmp:
            base = os.path.realpath(tmp)
            repo, wt = os.path.join(base, "repo"), os.path.join(base, "wt")
            env = {"PATH": os.environ.get("PATH", ""), "HOME": base, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
            try:
                _git(["init", "-q", repo], env, "init")
                if c.get("cwd") == "worktree":
                    _git(["-C", repo, "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "--allow-empty", "-m", "x"], env, "commit")
                    _git(["-C", repo, "worktree", "add", "-q", wt], env, "worktree add")
                mode = c.get("hooks", "both")
                for d in (repo, wt):
                    if os.path.isdir(d):
                        _make_hooks(os.path.join(d, ".githooks"), mode)
                value = c["value"](repo, wt)
                if value == "<garbage>":
                    with open(os.path.join(repo, ".git", "config"), "a") as f:
                        f.write("[core\n\thooksPath = \n=== not a config ===\n")
                    # Precondition: git itself must report an ERROR (not "unset", status 1) on this config,
                    # or the case would pass for the wrong reason.
                    pre = subprocess.run(["git", "-C", repo, "config", "--get", "core.hooksPath"], capture_output=True, env=env, check=False, timeout=HARNESS_WALL_CLOCK_SECONDS)
                    if pre.returncode in (0, 1):
                        raise AssertionError(f"the seeded config is not a git error (status {pre.returncode})")
                elif value is not None:
                    _git(["-C", repo, "config", "core.hooksPath", value], env, "set core.hooksPath")
                    # Read back byte for byte (as scratch_hooks_path_pinned does): the case tests this value.
                    got = _git(["-C", repo, "config", "--get", "core.hooksPath"], env, "read back")
                    if got != (value + "\n").encode():
                        raise AssertionError(f"core.hooksPath read back as {got!r}, wrote {value!r}")
            except AssertionError as e:
                found.append(f"hooks-check: `{label}`: apparatus: {e}")
                continue
            run_env = dict(env)
            if c.get("stub"):
                stub_dir = os.path.join(base, "stub")
                os.makedirs(stub_dir)
                with open(os.path.join(stub_dir, "git"), "w") as f:
                    f.write(STUB_GIT)
                os.chmod(os.path.join(stub_dir, "git"), 0o755)
                run_env["PATH"] = stub_dir + os.pathsep + env["PATH"]
                run_env["REAL_GIT"] = real_git
            cwd = {"repo": repo, "worktree": wt, "nonrepo": base}[c.get("cwd", "repo")]
            proc = subprocess.run(["sh", str(script)], cwd=cwd, capture_output=True, text=True, env=run_env, check=False, timeout=HARNESS_WALL_CLOCK_SECONDS)
            text = proc.stdout + proc.stderr
            want = c["text"].format(repo=repo, wt=wt)
            if (proc.returncode == 0) != c["ok"] or want not in text:
                found.append(f"hooks-check: `{label}`: exit {proc.returncode}, wanted {'0' if c['ok'] else 'non-zero'} and `{want}`; output: {text.strip()}")
    return found


PUSH_LINE = "Dispatched agents never push, add a remote, or open or merge a pull request. Once the gate is green, the lead pushes the branch, opens the pull request and merges it (the puck:merge skill, GitHub case); no force-push and no direct push to main."


def claude_md_findings(text, justfile_dump):
    """CLAUDE.md must state the justfile's --min-files value and hold R-62's push line (R-51, R-62)."""
    found = []
    want = re.findall(r"--min-files (\d+)", " ".join(body(justfile_dump["recipes"]["check"])))
    got = re.findall(r"--min-files (\d+)", text)
    if len(want) != 1 or got != want:
        found.append(f"claude-md: --min-files is {got} in CLAUDE.md, {want} in the justfile's check; they must be one equal value")
    if not re.search(rf"(?m)^{re.escape(PUSH_LINE)}$", text):
        found.append(f"claude-md: CLAUDE.md lacks the whole line `{PUSH_LINE}`")
    return found


# The sentinel script runs gate step 3's `cargo test --locked` itself, so the `--locked` pin on
# `check`'s body cannot see it: its command lines and the order of its main() are pinned here by text.
# The spawn guard's floor is the measured count of `.rs` files under cmd/brain/tests, as the
# process-globals floor is: a new test file turns this red until both are re-measured.
TESTS_RS_COUNT = len(list((ROOT / "cmd" / "brain" / "tests").rglob("*.rs")))
SENTINEL_LINES = [
    'BUILD = ["cargo", "build", "--locked", "-p", "brain"]',
    'CARGO_TEST = ["cargo", "test", "--workspace", "--locked"]',
    'CARGO_TEST_BLACK_BOX = ["cargo", "test", "--locked", "-p", "brain", "--test", "blackbox", "--", "--ignored"]',
    '    return ["cargo", "test", "--locked", "-p", "brain", "--test", "integration", test, "--", "--ignored", "--exact"]',
    'GUARD_TEST = [sys.executable, "-B", str(ROOT / "scripts" / "test-check-spawn-guard.py")]',
    f'GUARD = [sys.executable, "-B", str(ROOT / "scripts" / "check-spawn-guard.py"), "--root", "cmd/brain/tests", "--min-files", "{TESTS_RS_COUNT}"]',
    '    (CONTROL_ENV_TEST, DB1, "BRAIN_DB_PATH"),',
    '    (CONTROL_HOME_TEST, DB2, "the HOME brain.toml"),',
    '            "BRAIN_SENTINEL_DB2": str(s["db2"]),',
    '            "BRAIN_SENTINEL_HOME": str(s["home"]),',
    '            "BRAIN_SENTINEL_ROOT": str(s["root"]),',
    '        (CONTROL_ENV_TEST, "BRAIN_SENTINEL_DB unset, BRAIN_DB_PATH naming a decoy", drop("BRAIN_SENTINEL_DB"), unset_db),',
    '        (CONTROL_ENV_TEST, "every BRAIN_SENTINEL_* set and consistent, pointing at a decoy outside BRAIN_SENTINEL_ROOT", outside_decoy, outside_msg),',
    '        (CONTROL_ENV_TEST, "BRAIN_SENTINEL_ROOT unset", drop("BRAIN_SENTINEL_ROOT"), root_msg),',
    '        (CONTROL_ENV_TEST, "BRAIN_SENTINEL_ROOT set to / (every path is under it, its name is not brain-sentinels-*)", root_is("/"), root_msg),',
    '        (CONTROL_HOME_TEST, "BRAIN_SENTINEL_DB unset", drop("BRAIN_SENTINEL_DB"), unset_db),',
    '        (CONTROL_HOME_TEST, "BRAIN_SENTINEL_HOME unset", drop("BRAIN_SENTINEL_HOME"), "is unset, empty or not the inherited HOME"),',
    '        (CONTROL_HOME_TEST, "HOME a foreign home and BRAIN_SENTINEL_DB2 that home\'s database, so only HOME equality differs", foreign_home_and_db2, "is unset, empty or not the inherited HOME"),',
    '        (CONTROL_HOME_TEST, "BRAIN_SENTINEL_DB2 unset", drop("BRAIN_SENTINEL_DB2"), "BRAIN_SENTINEL_DB2 is unset or empty"),',
    '        (CONTROL_HOME_TEST, "BRAIN_SENTINEL_DB2 holding a backslash", backslash_db2, "holds a backslash"),',
    '        (CONTROL_HOME_TEST, "only the brain.toml path differs: BRAIN_SENTINEL_DB2 names a foreign database", foreign_db2_only, exact_msg),',
    '        (CONTROL_HOME_TEST, "a brain.toml with a [database] header inside a triple-quoted string", in_string, exact_msg),',
    '        (CONTROL_HOME_TEST, "a brain.toml whose path holds an undecoded escape", escaped, exact_msg),',
    '        (CONTROL_HOME_TEST, "every BRAIN_SENTINEL_* set and consistent, pointing at a decoy outside BRAIN_SENTINEL_ROOT", outside_decoy, outside_msg),',
    '        (CONTROL_HOME_TEST, "BRAIN_SENTINEL_ROOT unset", drop("BRAIN_SENTINEL_ROOT"), root_msg),',
    '        (CONTROL_HOME_TEST, "BRAIN_SENTINEL_ROOT set to / (every path is under it, its name is not brain-sentinels-*)", root_is("/"), root_msg),',
    '        (CONTROL_HOME_TEST, "no BRAIN_SENTINEL_* set, HOME holding a brain.toml that names a decoy", drop("BRAIN_SENTINEL_DB", "BRAIN_SENTINEL_DB2", "BRAIN_SENTINEL_HOME", "BRAIN_SENTINEL_ROOT"), unset_db),',
]
# Substrings that must appear (the exact-output match of a control's own pass, so `11 passed` is not `1 passed`).
SENTINEL_SNIPPETS = [
    '"test result: ok. 1 passed;" not in r.stdout',
    'if r.returncode == 0 or "1 failed;" not in r.stdout:',
    "if (snapshot(s), snapshot(other), snapshot(outside)) != before:",
    'if message not in text or "refusing to spawn anything" not in text:',
]
SENTINEL_FLOW = [
    "self_check()",
    "run(GUARD_TEST).returncode",
    "run(GUARD).returncode",
    "run(BUILD).returncode",
    "positive_control(base)",
    "refusal_controls(base)",
    's = make_sentinels(base, "suite")',
    "run(CARGO_TEST_BLACK_BOX if black_box else CARGO_TEST",
]


def sentinel_script_findings(text):
    """The sentinel script keeps `--locked` on each cargo line and runs guard, build, control, suite in order."""
    found = []
    lines = text.split("\n")
    for want in SENTINEL_LINES:
        if want not in lines:
            found.append(f"sentinel-script: lacks the line `{want}`")
    for snippet in SENTINEL_SNIPPETS:
        if snippet not in text:
            found.append(f"sentinel-script: lacks `{snippet}`")
    main = text[text.find("def main()"):] if "def main()" in text else ""
    at = [main.find(m) for m in SENTINEL_FLOW]
    if -1 in at or at != sorted(at):
        found.append(f"sentinel-script: main() does not run self-check, guard, build, positive control, suite in order: {at}")
    return found


def read_workflows(directory):
    """Every entry of .github/workflows/ by name: its bytes, or None for anything but a plain file."""
    return {p.name: p.read_bytes() if p.is_file() and not p.is_symlink() else None for p in directory.iterdir()}


def workflow_findings(entries):
    found = []
    for name in sorted(set(entries) | set(WORKFLOW_SHA256)):
        path = f".github/workflows/{name}"
        if name not in WORKFLOW_SHA256:
            found.append(f"workflows: {path} is not a pinned workflow; only {sorted(WORKFLOW_SHA256)} may be there")
            continue
        data = entries.get(name)
        got = "missing, or not a plain file" if data is None else hashlib.sha256(data).hexdigest()
        if got != WORKFLOW_SHA256[name]:
            found.append(f"workflows: {path} differs from its pin\n  expected {WORKFLOW_SHA256[name]}\n  actual   {got}\n  Read the diff of {path} before updating the hash in WORKFLOW_SHA256.")
    return found


def workflow_edits(entries):
    """R-74's seeded copies of the directory, as (name, the entry that must be reported, entries)."""

    def release(old, new):
        data = entries["release.yml"]
        if data.count(old) != 1:
            raise AssertionError(f"seeded copy cannot find exactly one {old!r} in release.yml")
        return {**entries, "release.yml": data.replace(old, new)}

    return [
        ("a third workflow added", "other.yml", {**entries, "other.yml": entries["ci.yml"]}),
        ("ci.yml changed", "ci.yml", {**entries, "ci.yml": entries["ci.yml"] + b"\n"}),
        ("ci.yml removed", "ci.yml", {k: v for k, v in entries.items() if k != "ci.yml"}),
        ("tag check removed", "release.yml", release(b"push:refs/tags/*) sh scripts/check-release-tag.sh ;;", b"push:refs/tags/*) true ;;")),
        ("publish's needs removed", "release.yml", release(b"    needs: build\n", b"")),
        ("publish's event condition removed", "release.yml", release(b"    if: github.event_name == 'push' && github.ref_type == 'tag'\n", b"")),
        ("a write permission added to build", "release.yml", release(b"      contents: read\n      actions: read\n", b"      contents: write\n      actions: read\n")),
    ]


def cdx_version_findings(readme, release_yml):
    """R-78: README.md's cargo-cyclonedx version is the one release.yml installs."""
    listed = re.findall(r"(?m)^- `cargo-cyclonedx` (\d+\.\d+\.\d+)\b", readme)
    installed = re.findall(r"(?m)^ *CDX_VERSION: (\S+)$", release_yml)
    if len(listed) != 1 or listed != installed:
        return [f"cdx-version: README.md lists cargo-cyclonedx {listed}, release.yml installs {installed}; they must be one equal version"]
    return []


def mutated(dump, edit):
    twin = copy.deepcopy(dump)
    edit(twin)
    return twin


def _index(recipe, old, nth=0):
    hits = [i for i, line in enumerate(recipe["body"]) if line_text(line) == old]
    if len(hits) <= nth:
        raise AssertionError(f"seeded control cannot find occurrence {nth} of the line `{old}`")
    return hits[nth]


def edit_line(dump, name, old, new, nth=0):
    """Replace the body line whose text is `old` with `new` (None deletes it)."""
    recipe = dump["recipes"][name]
    i = _index(recipe, old, nth)
    if new is None:
        del recipe["body"][i]
    else:
        recipe["body"][i] = [new]


def insert_before(dump, name, anchor, new):
    recipe = dump["recipes"][name]
    recipe["body"].insert(_index(recipe, anchor), [new])


def insert_after(dump, name, anchor, new):
    recipe = dump["recipes"][name]
    recipe["body"].insert(_index(recipe, anchor) + 1, [new])


def seeded_controls():
    """(name, edit, tag) triples. Each edit must make `violations` hold a finding tagged `tag`."""

    def ci_edit(old, new, nth=0):
        return lambda d: edit_line(d, "ci", old, new, nth)

    def files_edit(old, new):
        return lambda d: edit_line(d, "release-files", old, new)

    def files_line(start):
        return next(line for line in RELEASE_FILES_BODY if line.startswith(start))

    floor, full = "puck floor check", CHECK_CALL
    seam_run = files_line("    seam_out=")
    seam_status = files_line('    [ "$seam_rc" = 0 ]')
    seam_loop = files_line("for seam in ")
    build = "cargo build --release --locked -p brain"
    called = "    just release-files dist.new"
    guard_status = '        [ -z "$now" ] || die "working tree dirty after the gates"'
    guard_head = '        [ "$(git rev-parse HEAD)" = "$start_sha" ] || die "HEAD moved during the run"'
    controls = [
        ("floor check || true", ci_edit(floor, floor + " || true"), "ci-body"),
        ("floor check with leading -", ci_edit(floor, "-" + floor), "ci-body"),
        ("floor check deleted", ci_edit(floor, None), "ci-order"),
        ("check not called", ci_edit(full, None), "ci-order"),
        ("hook-installation check deleted", ci_edit(HOOKS_LINE, None), "ci-order"),
        ("hook-installation check swallowed", ci_edit(HOOKS_LINE, HOOKS_LINE + " || true"), "ci-body"),
        ("hook-installation check before the floor check", lambda d: (edit_line(d, "ci", HOOKS_LINE, None), insert_before(d, "ci", floor, HOOKS_LINE)), "ci-order"),
        ("hook-installation check after publish", lambda d: (edit_line(d, "ci", HOOKS_LINE, None), d["recipes"]["ci"]["body"].append([HOOKS_LINE])), "ci-order"),
        ("set -e dropped", ci_edit("set -euo pipefail", "set -uo pipefail"), "ci-body"),
        ("set -e moved below check", lambda d: (edit_line(d, "ci", "set -euo pipefail", None), insert_after(d, "ci", full, "set -euo pipefail")), "ci-body"),
        ("set +e inserted", lambda d: insert_after(d, "ci", "set -euo pipefail", "set +e"), "ci-body"),
        ("exit 0 inserted above check", lambda d: insert_before(d, "ci", full, "exit 0"), "ci-body"),
        ("puck shadowed by a function", lambda d: insert_before(d, "ci", full, "puck() { :; }"), "ci-body"),
        ("just shadowed by a function", lambda d: insert_before(d, "ci", full, "just() { :; }"), "ci-body"),
        ("shebang replaced", ci_edit("#!/usr/bin/env bash", "#!/usr/bin/true"), "ci-body"),
        ("trap overridden to exit 0", ci_edit("trap cleanup EXIT", "trap 'exit 0' EXIT"), "ci-body"),
        ("status guard before the swap deleted", ci_edit(guard_status, None), "ci-body"),
        ("HEAD guard before the swap deleted", ci_edit(guard_head, None), "ci-body"),
        ("skip branch deleted", ci_edit('    if [ -n "$skip" ]; then', None), "ci-body"),
        ("second recheck before the swap deleted", ci_edit("    recheck", None, nth=1), "ci-body"),
        ("publish does not call release-files", ci_edit(called, None), "ci-body"),
        ("publish swallows release-files", ci_edit(called, called + " || true"), "ci-body"),
        ("seam check run deleted", files_edit(seam_run, None), "release-files"),
        ("seam check run swallowed", files_edit(seam_run, seam_run + " || true"), "release-files"),
        ("seam check status test deleted", files_edit(seam_status, None), "release-files"),
        ("seam check pins one seam instead of the loop value", files_edit(seam_run, seam_run.replace('"$seam"', "build-fail")), "release-files"),
        ("seam loop deleted", files_edit(seam_loop, None), "release-files"),
        ("seam check runs the unstaged build", files_edit(seam_run, seam_run.replace("$dir/brain", "$PWD/target/release/brain")), "release-files"),
        ("--locked dropped", files_edit(build, build.replace(" --locked", "")), "release-files"),
        ("release-files set -e dropped", files_edit("set -euo pipefail", "set -uo pipefail"), "release-files"),
        ("release-files builds into an existing directory", files_edit(files_line('[ ! -e "$dir" ]'), None), "release-files"),
        ("release-files builds a changed tree", files_edit(files_line('[ -z "$st" ]'), None), "release-files"),
        ("release-files skips the commit check", files_edit(files_line('[ "${head_sha#'), None), "release-files"),
        ("release-files skips the SBOM check", files_edit(files_line("python3 -I -c 'import json, sys; d ="), "true || \\"), "release-files"),
        ("release-files skips the smoke recipe", files_edit(files_line("just verify-smoke"), None), "release-files"),
        ("release-files skips the closing tracked-file check", files_edit(files_line('[ -z "$changed" ]'), None), "release-files"),
        ("release-files unquotes the directory", lambda d: d["recipes"]["release-files"]["body"][_index(d["recipes"]["release-files"], "dir=\0")].__setitem__(1, [["variable", "directory"]]), "release-files"),
        ("release-files given a default directory", lambda d: d["recipes"]["release-files"]["parameters"][0].update(default="dist"), "release-files"),
        ("recipe release-files missing", lambda d: d["recipes"].pop("release-files"), "missing"),
        ("start guard back to a fail-open status test", ci_edit("if ! st=$(git status --porcelain); then", 'if [ -n "$(git status --porcelain)" ]; then'), "ci-body"),
        ("swap onto an existing dist allowed", ci_edit('    [ ! -e dist ] || die "dist/ exists at the swap; refusing to nest dist.new into it"', None), "ci-body"),
        ("publish deleted", ci_edit("publish", None), "ci-order"),
        ("publish || true", ci_edit("publish", "publish || true"), "ci-order"),
        ("publish not last", lambda d: d["recipes"]["ci"]["body"].append(["echo after"]), "ci-order"),
        ("check and floor check swapped", lambda d: (edit_line(d, "ci", full, floor + "\0"), edit_line(d, "ci", floor, full), edit_line(d, "ci", floor + "\0", floor)), "ci-order"),
        ("publish before the floor check", lambda d: (edit_line(d, "ci", "publish", None), edit_line(d, "ci", floor, "publish"), d["recipes"]["ci"]["body"].append([floor])), "ci-order"),
        ("recipe ci missing", lambda d: d["recipes"].pop("ci"), "missing"),
        ("ci calls check without --require-terms", ci_edit(full, "just check"), "ci-body"),
        ("check step 11 loses its parameter", lambda d: edit_line(d, "check", DISCLOSURE_LINE, DISCLOSURE_PREFIX), "check-body"),
        ("check step 11 interpolates something else", lambda d: d["recipes"]["check"]["body"][_index(d["recipes"]["check"], DISCLOSURE_LINE)].__setitem__(1, [["variable", "other"]]), "check-param"),
        ("check parameter default changed", lambda d: d["recipes"]["check"]["parameters"][0].update(default="--require-terms"), "check-param"),
        ("check parameter removed", lambda d: d["recipes"]["check"]["parameters"].clear(), "check-param"),
        ("check floor weakened", lambda d: edit_line(d, "check", CHECK_STEPS[4][1], CHECK_STEPS[4][1].replace(f"--min-files {MIN_FILES}", "--min-files 1")), "check-body"),
        ("check lost its call to this script", lambda d: edit_line(d, "check", CHECK_STEPS[6][1], None), "check-body"),
        ("check hook suite loses its no-install-check flag", lambda d: edit_line(d, "check", CHECK_STEPS[8][1], CHECK_STEPS[8][1].replace(" --no-install-check", "")), "check-body"),
        ("check steps 5 and 6 swapped", lambda d: (edit_line(d, "check", CHECK_STEPS[4][1], CHECK_STEPS[5][1] + "\0"), edit_line(d, "check", CHECK_STEPS[5][1], CHECK_STEPS[4][1]), edit_line(d, "check", CHECK_STEPS[5][1] + "\0", CHECK_STEPS[5][1])), "check-order"),
        ("check step 4 moved before clippy", lambda d: (edit_line(d, "check", CHECK_STEPS[3][1], None), insert_before(d, "check", CHECK_STEPS[1][1], CHECK_STEPS[3][1])), "check-order"),
        ("check holds puck floor check", lambda d: insert_after(d, "check", CHECK_STEPS[-1][1], "puck floor check"), "check-puck"),
        ("check holds publish", lambda d: insert_after(d, "check", CHECK_STEPS[-1][1], "publish"), "check-puck"),
        ("check holds a puck line before step 1", lambda d: insert_before(d, "check", CHECK_STEPS[0][1], "puck floor check"), "check-puck"),
        ("verify-smoke set -e dropped", lambda d: edit_line(d, "verify-smoke", "set -euo pipefail", "set -uo pipefail"), "verify-smoke"),
        ("verify-smoke migrate line stubbed", lambda d: edit_line(d, "verify-smoke", VERIFY_SMOKE_MIGRATE, "true"), "verify-smoke"),
        ("verify-smoke status-3 assertion stubbed", lambda d: edit_line(d, "verify-smoke", VERIFY_SMOKE_STATUS3, "true"), "verify-smoke"),
        ("verify-smoke entries-are-exactly-home assertion stubbed", lambda d: edit_line(d, "verify-smoke", VERIFY_SMOKE_ONLY_HOME, "true"), "verify-smoke"),
        ("verify-smoke no-db exit-status assertion stubbed", lambda d: edit_line(d, "verify-smoke", VERIFY_SMOKE_NODB_STATUS, "true"), "verify-smoke"),
        ("verify-smoke no-db code assertion stubbed", lambda d: edit_line(d, "verify-smoke", VERIFY_SMOKE_NODB_CODE, "    || true"), "verify-smoke"),
        ("verify-smoke exit 0 inserted", lambda d: insert_after(d, "verify-smoke", "set -euo pipefail", "exit 0"), "verify-smoke"),
        ("verify-smoke parameter default changed", lambda d: d["recipes"]["verify-smoke"]["parameters"][0].update(default="true"), "verify-smoke"),
        ("call to this script in ci deleted", ci_edit(CI_BODY[CI_BODY.index("trap cleanup EXIT") + 1], None), "ci-body"),
        ("call to this script in ci swallowed", ci_edit(CI_BODY[CI_BODY.index("trap cleanup EXIT") + 1], CI_BODY[CI_BODY.index("trap cleanup EXIT") + 1] + " || true"), "ci-body"),
        ("check given a prior", lambda d: d["recipes"]["check"]["dependencies"].append({"recipe": "verify-smoke", "arguments": []}), "recipe-shape"),
        ("ci given a prior", lambda d: d["recipes"]["ci"]["dependencies"].append({"recipe": "check", "arguments": ["x"]}), "recipe-shape"),
        ("unknown settings key", lambda d: d["settings"].update(brand_new_setting=True), "settings"),
        ("unexport", lambda d: d["unexports"].append("PATH"), "settings"),
        ("alias", lambda d: d["aliases"].update(c={"name": "c", "target": "ci"}), "settings"),
        ("module", lambda d: d["modules"].update(m={"name": "m"}), "settings"),
        ("set shell := true", lambda d: d["settings"].update(shell=["true", "-c"]), "settings"),
        ("set export", lambda d: d["settings"].update(export=True), "settings"),
        ("set dotenv-load", lambda d: d["settings"].update(dotenv_load=True), "settings"),
        ("set working-directory", lambda d: d["settings"].update(working_directory="x"), "settings"),
        ("export PATH := ...", lambda d: d["assignments"].update(PATH={"export": True, "name": "PATH"}), "settings"),
        ("settings key absent", lambda d: d["settings"].pop("shell"), "settings"),
    ]
    for value in ["abort-before-link", "build-fail", "link-eperm", "link-eexist", "not-a-seam"]:
        controls.append((f"seam loop loses {value}", files_edit(seam_loop, seam_loop.replace(f" {value}", "", 1)), "release-files"))
    for recipe in EXPECTED_RECIPES:
        controls.append((f"{recipe} given an attribute", lambda d, r=recipe: d["recipes"][r]["attributes"].append("no-exit-message"), "recipe-shape"))
    for n, line in enumerate(CHECK_BODY):
        controls.append((f"check line `{line}` dropped", lambda d, ln=line: edit_line(d, "check", ln, None), "check-body"))
        controls.append((f"check line `{line}` swallowed", lambda d, ln=line: edit_line(d, "check", ln, ln + " || true"), "check-body"))
        controls.append((f"check line `{line}` given just's ignore-errors prefix", lambda d, ln=line: edit_line(d, "check", ln, "-" + ln), "check-body"))
    for line in [l for l in CHECK_BODY if re.match(r"cargo (clippy|test|build|run)\b", l)]:
        controls.append((f"check `{line}` loses --locked", lambda d, ln=line: edit_line(d, "check", ln, ln.replace(" --locked", "")), "check-locked"))
    return controls


def main():
    try:
        dump = load_dump(ROOT / "justfile")
    except DumpError as e:
        print(f"test-ci-wiring: FAIL closed: {e}", file=sys.stderr)
        return 1

    # Control: an unreadable justfile must raise, not read as empty or as passing.
    try:
        load_dump(ROOT / "no-such-justfile")
    except DumpError:
        pass
    else:
        print("test-ci-wiring: FAIL: a missing justfile did not raise", file=sys.stderr)
        return 1

    found = violations(dump)
    if found:
        for f in found:
            print(f"test-ci-wiring: FAIL: {f}", file=sys.stderr)
        return 1

    # The wiring is as pinned. Before that counts for anything, prove the checker goes
    # red, on the named check, for each way of breaking it (a control edits the real
    # lines, so it can only be built from a dump that is already correct).
    failed = False
    claude = (ROOT / "CLAUDE.md").read_text()
    floor_n = re.search(r"--min-files (\d+)", " ".join(body(dump["recipes"]["check"]))).group(1)
    workflows = read_workflows(ROOT / ".github" / "workflows")
    pins = workflow_findings(workflows)
    for f in pins:
        print(f"test-ci-wiring: FAIL: {f}", file=sys.stderr)
    if pins:
        # The seeded copies are edits of the pinned files, so they mean nothing over changed ones.
        return 1
    readme = (ROOT / "README.md").read_text()
    release_yml = workflows["release.yml"].decode()
    cases = hooks_check_findings() + claude_md_findings(claude, dump) + release_tag_cases.findings()
    cases += cdx_version_findings(readme, release_yml)
    for f in cases:
        print(f"test-ci-wiring: FAIL: {f}", file=sys.stderr)
        failed = True
    sentinel = (ROOT / "scripts" / "check-test-sentinels.py").read_text()
    for f in sentinel_script_findings(sentinel):
        print(f"test-ci-wiring: FAIL: {f}", file=sys.stderr)
        failed = True
    seeded_sentinel = [(f"sentinel script loses `{ln}`", sentinel.replace(ln, "")) for ln in SENTINEL_LINES]
    seeded_sentinel += [(f"sentinel script drops --locked from `{ln.strip()[:14]}`", sentinel.replace(ln, ln.replace(', "--locked"', "", 1) if ln.count(', "--locked"') else ln.replace('"--locked", ', "", 1))) for ln in SENTINEL_LINES if '"--locked"' in ln]
    seeded_sentinel += [
        ("sentinel script runs the suite before the positive control", sentinel.replace("positive_control(base)", "pass", 1)),
        ("sentinel script skips the guard", sentinel.replace("run(GUARD).returncode", "0", 1)),
        ("sentinel script skips the guard's own test", sentinel.replace("run(GUARD_TEST).returncode", "0", 1)),
        ("sentinel script runs the guard's own test after the guard", sentinel.replace("run(GUARD_TEST).returncode", "run(GUARD).returncode", 1).replace("run(GUARD).returncode != 0:\n            print(\"check-test-sentinels: FAIL: the spawn guard failed\"", "run(GUARD_TEST).returncode != 0:\n            print(\"check-test-sentinels: FAIL: the spawn guard failed\"", 1)),
        ("sentinel script gives the guard a floor of one file", sentinel.replace(f'"--min-files", "{TESTS_RS_COUNT}"', '"--min-files", "1"', 1)),
        ("sentinel script matches the control by substring `1 passed`", sentinel.replace('"test result: ok. 1 passed;" not in r.stdout', '"1 passed" not in r.stdout', 1)),
        ("sentinel script skips the refusal controls", sentinel.replace("refusal_controls(base)\n", "", 1)),
        ("sentinel script no longer exports BRAIN_SENTINEL_HOME", sentinel.replace('            "BRAIN_SENTINEL_HOME": str(s["home"]),\n', "", 1)),
        ("sentinel script no longer drops BRAIN_SENTINEL_DB in the first refusal", sentinel.replace(SENTINEL_LINES[SENTINEL_LINES.index(next(l for l in SENTINEL_LINES if "naming a decoy\", drop" in l))] + "\n", "", 1)),
        ("sentinel script lets a refused run change a decoy unnoticed", sentinel.replace("if (snapshot(s), snapshot(other), snapshot(outside)) != before:", "if False:", 1)),
        ("sentinel script accepts any failure as a refusal", sentinel.replace('if message not in text or "refusing to spawn anything" not in text:', "if False:", 1)),
        ("sentinel script drops the outside-the-root refusal for the second seed", sentinel.replace('        (CONTROL_HOME_TEST, "every BRAIN_SENTINEL_* set and consistent, pointing at a decoy outside BRAIN_SENTINEL_ROOT", outside_decoy, outside_msg),\n', "", 1)),
        ("sentinel script no longer exports BRAIN_SENTINEL_ROOT", sentinel.replace('            "BRAIN_SENTINEL_ROOT": str(s["root"]),\n', "", 1)),
        ("sentinel script drops the second positive control", sentinel.replace('    (CONTROL_HOME_TEST, DB2, "the HOME brain.toml"),\n', "", 1)),
        ("sentinel script skips the self-check", sentinel.replace("        self_check()\n", "", 1)),
    ]
    n_sentinel = len(seeded_sentinel)
    for name, edited in seeded_sentinel:
        if not sentinel_script_findings(edited):
            print(f"test-ci-wiring: FAIL: seeded control `{name}` did not trip `sentinel-script`", file=sys.stderr)
            failed = True
    # Seeded controls for CLAUDE.md pins: each edit must trip the finding it names.
    claude_edits = [
        ("CLAUDE.md --min-files differs", claude.replace(f"--min-files {floor_n}", f"--min-files {int(floor_n) + 1}")),
        ("CLAUDE.md states no --min-files", claude.replace(f"--min-files {floor_n}", "")),
        ("CLAUDE.md lost the push line", claude.replace(PUSH_LINE, "")),
        ("CLAUDE.md holds the push line only after a prefix", claude.replace(PUSH_LINE, f"> {PUSH_LINE}")),
        ("CLAUDE.md holds the push line only before a suffix", claude.replace(PUSH_LINE, f"{PUSH_LINE} (not any more)")),
    ]
    for name, edited in claude_edits:
        if not claude_md_findings(edited, dump):
            print(f"test-ci-wiring: FAIL: seeded control `{name}` did not trip `claude-md`", file=sys.stderr)
            failed = True
    cdx = "`cargo-cyclonedx` "
    cdx_edits = [("README.md names another cargo-cyclonedx version", readme.replace(cdx, cdx + "9", 1))]
    for name, edited in cdx_edits:
        if edited == readme or not cdx_version_findings(edited, release_yml):
            print(f"test-ci-wiring: FAIL: seeded control `{name}` did not trip `cdx-version`", file=sys.stderr)
            failed = True
    seeded_workflows = workflow_edits(workflows)
    for name, entry, edited in seeded_workflows:
        if not any(f.startswith(f"workflows: .github/workflows/{entry} ") for f in workflow_findings(edited)):
            print(f"test-ci-wiring: FAIL: seeded control `{name}` did not trip `workflows` on {entry}", file=sys.stderr)
            failed = True
    controls = seeded_controls()
    for name, edit, tag in controls:
        got = violations(mutated(dump, edit))
        if not any(f.startswith(tag + ":") for f in got):
            print(f"test-ci-wiring: FAIL: seeded control `{name}` did not trip `{tag}`; findings: {got}", file=sys.stderr)
            failed = True
    families = {
        "dump controls": len(controls),
        "hook-check cases": len(hooks_check_cases()),
        "claude-md edits": len(claude_edits),
        "sentinel-script edits": n_sentinel,
        "workflow edits": len(seeded_workflows),
        "cargo-cyclonedx version edits": len(cdx_edits),
        "release-tag cases": len(release_tag_cases.cases()),
    }
    empty = [k for k, n in families.items() if n == 0]
    if empty:
        print(f"test-ci-wiring: FAIL: a family of seeded cases is empty: {empty}", file=sys.stderr)
        return 1
    if failed:
        return 1
    print("test-ci-wiring: ok: ci wiring matches; " + ", ".join(f"{n} {k}" for k, n in families.items()) + ", each red on its named check")
    return 0


if __name__ == "__main__":
    sys.exit(main())
