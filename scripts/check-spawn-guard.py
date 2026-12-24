#!/usr/bin/env python3
"""check-spawn-guard — every `brain` process a test spawns goes through the shared spawn helper
(R-30).

The helper, `cmd/brain/tests/integration/common/mod.rs`, sets the child's HOME to a temporary
directory and removes BRAIN_DB_PATH and BRAIN_DOCS_ROOT from the child. A test that spawns the
binary any other way skips that scrub and can reach a developer's real database; nothing reports
it at the time. R-30 says the guard fails on any file that "references the brain binary", and
its list is examples, so this scans every `.rs` file under the given directory (opt-out polarity:
all files are read, and only the two paths below are exempt) and FAILS on a line of code that:

  * names a way to find the binary: any `cargo_bin` token (the function, `cargo_bin!` and
    `cargo_bin_cmd!` alike), any `CARGO_BIN_EXE_` or `CARGO_BIN_NAME` token, any `CARGO_PKG_NAME`,
    a `target/debug` or `target/release` path, or a `join("target")` step;
  * spawns a program that is not on the allowlist: every `Command::new(` (the std or the assert_cmd
    type, under any `use ... as` or `type` alias) must take a string literal naming one of ALLOWED
    below, the programs the tests spawn today. `"brain"`, a PATH lookup of the installed binary, and
    a non-literal argument (a path built at run time) fail. This is the permitted list, not a list of
    forbidden forms, so a spelling nobody thought of is refused by default. `sh` is not on it: its one
    use is inside the helper, and `sh -c` can run anything;
  * runs `git` in a way that can run something else (git's own configuration can launch any program):
    in the statement that builds it, and in later statements on a variable holding it, a `-c` must be
    followed by a literal whose key is in GIT_C_PERMITTED, a `-c` with no literal after it fails, any
    literal holding `alias.` or `!` fails, `--config-env` and `--exec-path` fail, and so does setting
    `GIT_*`, `EDITOR`, `VISUAL`, `PAGER` or `PATH` in its environment, or `.envs(`. A statement ends at a
    `;` outside every string literal and bracket, so `"a;b"` does not end it early;
  * uses `current_exe`, unless its `file:line` is on PINNED_CURRENT_EXE with the SHA-256 of that
    line's exact text and a reason: rewriting a pinned line in place (to `.join("brain")`, say) fails.

Known gaps. This is a regex over source text, so these still pass it.

Accepted gaps, spellings and launches this scan does not follow:
  * rare spellings: a turbofish, `<Command>::new`, whitespace around `::`, a function pointer, an alias
    declared in another file, `#[path]` or `include!`;
  * git launched through a configuration a test writes first (the `git config` subcommand, or a
    `.gitconfig` plus a HOME or XDG_CONFIG_HOME override in the environment), or through a hook script a
    test writes under `hooks/`;
  * a git command returned from a helper function, where this scan sees no `Command::new("git")` to
    follow.

Accepted gap, arguments this scan cannot read:
  * any argument passed through a variable (`.args(args)`, `.arg(key)`, `.env(k, ...)` with a variable
    key), which the `git` rules above cannot read.

The sentinel step (scripts/check-test-sentinels.py), whose before-and-after database check does not
read source, is the boundary that backs this guard behind both groups.

Exempt, by path relative to the root: `integration/common/mod.rs` (the helper) and
`integration/db_path_resolution_test.rs` (it sets HOME and BRAIN_DB_PATH at each of
its spawns).

Fail-closed: an unreadable or non-UTF-8 file, a missing directory, or fewer files than
`--min-files` (default 1) is a failure, never a skip. The detector proves itself on every run
against embedded positive samples (one for each known bypass) and embedded clean samples; if either stops behaving the run exits 2 instead of reporting
a clean tree. Whole-line `//` comments are ignored; block comments and string literals are not
parsed, so a string holding the text is a false positive. That polarity is deliberate: an
over-flag costs a rename, an under-flag is a silent escape from the scrub.

Run by scripts/check-test-sentinels.py (which `just check` runs), after scripts/test-check-spawn-guard.py.

Usage: check-spawn-guard.py --root cmd/brain/tests [--min-files N]
Exit: 0 clean, 1 violations, 2 apparatus failure.
"""

from __future__ import annotations

import argparse
import hashlib
import re
import sys
from pathlib import Path

PATTERNS = [
    (re.compile(r"\bcargo_bin\w*"), "a cargo_bin lookup (function, cargo_bin! or cargo_bin_cmd!)"),
    (re.compile(r"CARGO_BIN_EXE_|\bCARGO_BIN_NAME\b|\bCARGO_PKG_NAME\b"), "a cargo environment name for the binary"),
    (re.compile(r"target/(?:debug|release)\b"), "a path into target/debug or target/release"),
    (re.compile(r'\bjoin\(\s*"target"\s*\)'), 'a join("target") step'),
]
# The programs the tests spawn today (the `Command::new(` literals under cmd/brain/tests).
ALLOWED = {"git", "mkfifo", "sleep", "id"}
# `current_exe` re-runs the test binary itself (a child of that very test, never `brain`). Each entry is
# `file:line` relative to the root, the SHA-256 of that line's exact text, and its reason; a new use, a
# moved line, or a line rewritten in place fails until the entry is updated on purpose.
PINNED_CURRENT_EXE = {
    "integration/carrier_date_seam_test.rs:37": (
        "6463a5be2875837df28a539023f571e8051c3eec4691156e7c7d05669d2fc8e3",
        "re-executes this test binary with TZ set, to read the local date in a child",
    ),
    "integration/carrier_date_zone_pair_test.rs:40": (
        "6463a5be2875837df28a539023f571e8051c3eec4691156e7c7d05669d2fc8e3",
        "re-executes this test binary with TZ set, to read the local date in a child",
    ),
}
# The `-c` keys a test may give git outside the helper: the commit identity of a scratch repository.
# The tree uses none today; every other key can run a program (core.editor, core.fsmonitor, alias.*, ...).
GIT_C_PERMITTED = {"user.name", "user.email"}
EXEMPT = {"integration/common/mod.rs", "integration/db_path_resolution_test.rs"}

SAMPLES = [
    'let c = Command::cargo_bin("brain").unwrap();',
    'assert_cmd::Command::cargo_bin(\n    "brain",\n)',
    'let p = env!("CARGO_BIN_EXE_brain");',
    'let p = root.join("target/debug/brain");',
    'let p = "/x/target/release/brain";',
    'let c = std::process::Command::new("brain");',
    'let c = Command::new("brain");',
    'let c = StdCommand::new(&path);',
    'let c = Command::new(some_dir.join("brain"));',
    'let c = Command::new(format!("br{}", "ain"));',
    'let c = Command::new("git-but-not");',
    'let c = assert_cmd::Command::cargo_bin(env!("CARGO_PKG_NAME"));',
    'let p = env!(concat!("CARGO_BIN_EXE_", "brain"));',
    'let c = assert_cmd::cargo_bin!("brain");',
    'let c = assert_cmd::cargo::cargo_bin_cmd!();',
    'let p = root.join("../../target/debug").join("brain");',
    'let p = root.join("target").join("debug").join("brain");',
    'let c = Command::new(std::env::current_exe().unwrap().join("../brain"));',
    'let me = std::env::current_exe().unwrap();',
    "use std::process::Command as Spawn;\nlet c = Spawn::new(\"brain\");",
    'let c = Command::new("sh").args(["-c", "brain task list"]);',
    'let c = Command::new("sh").arg("-c").arg("exec \\"$0\\"").arg(debug_brain());',
    'let c = Command::new("git").args(["-c", "alias.b=!brain task list", "b"]);',
    'let c = std::process::Command::new("git")\n    .args(["-c", "core.pager=x!y", "log"]);',
    'let c = std::process::Command::new("git").args(["-c", "core.editor=brain task list", "commit"]);',
    'let c = std::process::Command::new("git").args(["-c", "core.fsmonitor=brain", "status"]);',
    'let c = std::process::Command::new("git").env("GIT_PAGER", "brain").arg("log");',
    'let c = std::process::Command::new("git").env("GIT_EDITOR", "brain").arg("commit");',
    'let c = std::process::Command::new("git").env("EDITOR", "brain").arg("commit");',
    'let c = std::process::Command::new("git").env("PAGER", "brain").arg("log");',
    'let c = std::process::Command::new("git").arg("x;y").args(["-c", "alias.b=!brain", "b"]);',
    'let c = std::process::Command::new("git").arg("a;b").args(["-c", "core.editor=brain", "commit"]);',
    'let mut g = std::process::Command::new("git");\ng.arg("-c");\ng.arg("core.editor=brain");',
    'let mut g = Command::new("git");\ng.args(["-c", "alias.b=!brain", "b"]);',
    'let mut g = Command::new("git");\ng.env("GIT_EDITOR", "brain");',
    'let c = std::process::Command::new("git").arg("-c").arg(key);',
    "type Proc = std::process::Command;\nlet c = Proc::new(\"brain\");",
]
# These must NOT be flagged.
CLEAN_SAMPLES = [
    'let c = std::process::Command::new("git");',
    'let c = Command::new(\n    "sleep",\n);',
    'let c = std::process::Command::new("git").args(["commit", "-m", "x"]);',
    'let c = std::process::Command::new("git").args(["config", "user.email", "t@example.com"]);',
    'let c = std::process::Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q"]);',
    'let c = std::process::Command::new("git").arg("-c").arg("user.name=t").arg("log");',
    'let c = std::process::Command::new("git").arg("a;b").arg("log").output();\nlet d = 1;',
    'let mut g = std::process::Command::new("git");\ng.args(["status"]);\ng.env_remove("GIT_DIR");',
    'let c = StdCommand::new("mkfifo");',
    '// Command::cargo_bin("brain") and CARGO_BIN_EXE_brain in a comment',
    "let c = brain_command();",
]


def strip_comments(text: str) -> str:
    """Blank whole-line `//` comments, keeping every line number."""
    return "\n".join("" if l.lstrip().startswith("//") else l for l in text.split("\n"))


STRING = re.compile(r'"((?:[^"\\]|\\.)*)"')


def stmt_end(code: str, pos: int) -> int:
    """Index of the `;` that ends the statement holding `pos` (or the end of the text): a `;` outside every
    string literal and every bracket opened since `pos`, or the close of the bracket that holds the statement."""
    depth, i, n = 0, pos, len(code)
    while i < n:
        c = code[i]
        if c == '"':
            i += 1
            while i < n and code[i] != '"':
                i += 2 if code[i] == "\\" else 1
        elif c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
            if depth < 0:
                return i
        elif c == ";" and depth == 0:
            return i
        i += 1
    return n


def git_statement_findings(stmt: str) -> list[str]:
    """What in one statement that builds or adjusts a git command could make git run another program."""
    found = []
    lits = [m.group(1) for m in STRING.finditer(stmt)]
    for i, lit in enumerate(lits):
        if lit == "-c" or (lit.startswith("-c") and len(lit) > 2):
            value = lit[2:] if len(lit) > 2 else (lits[i + 1] if i + 1 < len(lits) else None)
            key = None if value is None else value.split("=", 1)[0]
            if key not in GIT_C_PERMITTED:
                found.append(f"git -c with a key ({key!r}) not in {sorted(GIT_C_PERMITTED)}, which can run any program")
        if lit.startswith("alias.") or "!" in lit:
            found.append('git given an alias.* or a "!" argument, which can run any program')
        if lit.startswith(("--config-env", "--exec-path")):
            found.append(f"git given {lit.split('=')[0]}, which can run any program")
    if re.search(r'\.arg\(\s*"-c"\s*\)\s*\.arg\(\s*[^"\s]', stmt) or re.search(r'"-c"\s*,\s*[^"\s\]]', stmt):
        found.append("git -c followed by a non-literal value")
    if re.search(r'\.env\(\s*"(?:GIT_\w*|EDITOR|VISUAL|PAGER|PATH)"', stmt) or ".envs(" in stmt:
        found.append("git given GIT_*, EDITOR, VISUAL, PAGER or PATH in its environment, or envs(...)")
    return found


def git_findings(code: str, m: re.Match) -> list[str]:
    """Findings for the git command started at match `m`: its own statement, then later statements on a
    variable holding it (`let mut g = Command::new("git"); g.arg(...);`)."""
    found = git_statement_findings(code[m.start() : stmt_end(code, m.start())])
    before = code[: m.start()]
    cut = max(before.rfind(";"), before.rfind("{"), before.rfind("}"))
    held = re.match(r"\s*let\s+(?:mut\s+)?(\w+)\b", before[cut + 1 :])
    if held:
        name = re.escape(held.group(1))
        pos = stmt_end(code, m.start()) + 1
        while pos < len(code):
            end = stmt_end(code, pos)
            stmt = code[pos:end]
            if re.match(rf"\s*{name}\s*\.", stmt):
                found += git_statement_findings(stmt)
            if end >= len(code) or code[end] != ";":
                break
            pos = end + 1
    return found


def scan_text(text: str, rel: str = "") -> list[tuple[int, str]]:
    """Findings as (line, what) for one file's text; `rel` is its path under the root, for the pinned list."""
    code = strip_comments(text)
    hits = []

    def line_of(pos: int) -> int:
        return code.count("\n", 0, pos) + 1

    for rx, what in PATTERNS:
        for m in rx.finditer(code):
            hits.append((line_of(m.start()), what))
    names = {"Command"}
    names |= set(re.findall(r"\bCommand\s+as\s+(\w+)", code))
    names |= set(re.findall(r"\btype\s+(\w+)\s*=\s*[\w:]*Command\b", code))
    new_rx = re.compile(r"\b(?:\w*Command|%s)::new\s*\(\s*" % "|".join(sorted(map(re.escape, names))))
    raw = text.split("\n")

    def pinned(line: int) -> bool:
        """The line is on PINNED_CURRENT_EXE and its exact text still hashes to the pinned value."""
        want = PINNED_CURRENT_EXE.get(f"{rel}:{line}")
        return bool(want) and line <= len(raw) and hashlib.sha256(raw[line - 1].encode()).hexdigest() == want[0]

    for m in new_rx.finditer(code):
        line = line_of(m.start())
        lit = re.match(r'"([^"\\]*)"\s*,?\s*\)', code[m.end():])
        if lit and lit.group(1) in ALLOWED:
            if lit.group(1) == "git":
                for why in git_findings(code, m):
                    hits.append((line, why))
            continue
        if pinned(line) and code[m.end():].startswith(("std::env::current_exe()", "env::current_exe()")):
            continue
        what = f'Command::new("{lit.group(1)}") is not on the allowlist {sorted(ALLOWED)}' if lit else "Command::new with a non-literal program"
        hits.append((line, what))
    for m in re.finditer(r"\bcurrent_exe\b", code):
        line = line_of(m.start())
        if not pinned(line):
            hits.append((line, "current_exe outside the helper, or on a pinned line whose text changed (PINNED_CURRENT_EXE)"))
    return sorted(set(hits))


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", required=True)
    ap.add_argument("--min-files", type=int, default=1)
    args = ap.parse_args()

    for s in SAMPLES:
        if not scan_text(s):
            print(f"check-spawn-guard: APPARATUS: embedded sample not flagged: {s!r}", file=sys.stderr)
            return 2
    for ok in CLEAN_SAMPLES:
        if scan_text(ok):
            print(f"check-spawn-guard: APPARATUS: embedded clean sample flagged: {ok!r}", file=sys.stderr)
            return 2

    root = Path(args.root)
    if not root.is_dir():
        print(f"check-spawn-guard: APPARATUS: {root} is not a directory", file=sys.stderr)
        return 2
    files = sorted(root.rglob("*.rs"))
    if len(files) < args.min_files:
        print(f"check-spawn-guard: APPARATUS: found {len(files)} .rs files under {root}, expected at least {args.min_files}", file=sys.stderr)
        return 2
    bad = 0
    for f in files:
        rel = f.relative_to(root).as_posix()
        try:
            text = f.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError) as e:
            print(f"check-spawn-guard: APPARATUS: cannot read {f}: {e}", file=sys.stderr)
            return 2
        if rel in EXEMPT:
            continue
        for line, what in scan_text(text, rel):
            print(f"{f}:{line}: {what}")
            bad += 1
    if bad:
        print(
            "check-spawn-guard: FAIL: spawn brain through `brain_command()` in "
            "cmd/brain/tests/integration/common/mod.rs, which sets HOME to a temporary directory "
            "and removes BRAIN_DB_PATH and BRAIN_DOCS_ROOT from the child (R-30)",
            file=sys.stderr,
        )
        return 1
    print(f"check-spawn-guard: ok: {len(files)} files, no brain binary reference outside the helper")
    return 0


if __name__ == "__main__":
    sys.exit(main())
