#!/usr/bin/env python3
"""check-test-process-globals — a merged integration-test binary shares ONE
process across every test file in it. A test that mutates
process-global state there changes what every other test in the binary sees,
and it passes single-threaded and flakes under the parallel runner — no error,
no signal at the moment of the merge.

This scans every `.rs` file under the given test directory (opt-out polarity:
all files are read; nothing is enumerated as included) and FAILS when a line of
code uses a process-global mutator:

  std::env::set_var / remove_var / set_current_dir
  std::panic::set_hook / take_hook
  std::process::exit / abort
  `static mut`, OnceLock / OnceCell / LazyLock, thread_local!

The remedy is in the failure text: move that test into its own
`tests/<name>.rs` binary, which cargo builds and runs as a separate process.

Fail-closed: an unreadable or non-UTF-8 file, a missing directory, or fewer
files than `--min-files` is a failure, never a skip (an empty population and a
broken scan are indistinguishable otherwise). The detector also proves itself
on every run against embedded positive samples — if it stops flagging them the
run exits 2 rather than reporting a clean tree.

⚠ Line comments are ignored; block comments and string literals are not
parsed, so a string containing `set_var(` is a false positive. That polarity is
deliberate: an over-flag costs a rename, an under-flag is a silent flake.

Usage: check-test-process-globals.py --root cmd/brain/tests/integration [--min-files N]
Exit: 0 clean, 1 violations, 2 apparatus failure.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

PATTERNS = [
    (re.compile(r"\benv::(set_var|remove_var|set_current_dir)\b"), "mutates process environment / cwd"),
    (re.compile(r"\bset_current_dir\b"), "changes the process cwd"),
    (re.compile(r"\bpanic::(set_hook|take_hook)\b"), "installs or removes the process panic hook"),
    (re.compile(r"\bprocess::(exit|abort)\b"), "ends the whole shared process"),
    (re.compile(r"\bstatic\s+mut\b"), "mutable static"),
    (re.compile(r"\b(OnceLock|OnceCell|LazyLock)\b"), "process-wide lazily initialised state"),
    (re.compile(r"\bthread_local!"), "thread-local state outlives a test on a reused runner thread"),
]

# Embedded positive controls: each MUST be flagged by scan_text.
SAMPLES = [
    'std::env::set_var("A", "b");',
    "env::remove_var(\"A\");",
    "std::env::set_current_dir(\"/\").unwrap();",
    "std::panic::set_hook(Box::new(|_| {}));",
    "let _ = std::panic::take_hook();",
    "std::process::exit(1);",
    "std::process::abort();",
    "static mut COUNTER: u32 = 0;",
    "static CELL: OnceLock<u32> = OnceLock::new();",
    "thread_local! { static X: u8 = 0; }",
]

REMEDY = (
    "Move the test into its own `tests/<name>.rs` binary (a separate process) "
    "instead of this merged one, or inject the value through a child process "
    "(`assert_cmd::Command::env(..)`) rather than mutating this process."
)


def scan_text(text: str):
    """Yield (lineno, reason, line) for each code line using a process-global mutator."""
    for n, raw in enumerate(text.splitlines(), 1):
        code = raw.split("//", 1)[0]
        for pat, reason in PATTERNS:
            if pat.search(code):
                yield n, reason, raw.strip()
                break


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", required=True, type=Path)
    ap.add_argument("--min-files", type=int, default=1)
    args = ap.parse_args()

    for s in SAMPLES:
        if not list(scan_text(s)):
            print(f"check-test-process-globals: DETECTOR BROKEN - did not flag sample: {s}", file=sys.stderr)
            return 2

    if not args.root.is_dir():
        print(f"check-test-process-globals: {args.root} is not a directory", file=sys.stderr)
        return 2
    files = sorted(args.root.rglob("*.rs"))
    if len(files) < args.min_files:
        print(f"check-test-process-globals: scanned {len(files)} files under {args.root}, need >= {args.min_files}", file=sys.stderr)
        return 2

    bad = 0
    # Reconciliation (puck-trustworthy-signal): in a merged binary a file with
    # no `mod <stem>;` in main.rs is never compiled - coverage narrows while the
    # gate stays green. Every top-level .rs next to main.rs must be declared.
    main_rs = args.root / "main.rs"
    if main_rs.is_file():
        declared = set(re.findall(r"^\s*(?:pub\s+)?mod\s+(\w+)\s*;", main_rs.read_text(encoding="utf-8"), re.M))
        for f in sorted(args.root.glob("*.rs")) + sorted(p / "mod.rs" for p in args.root.iterdir() if (p / "mod.rs").is_file()):
            stem = f.parent.name if f.name == "mod.rs" else f.stem
            if f.name != "main.rs" and stem not in declared:
                bad += 1
                print(f"{f}: not declared as `mod {stem};` in {main_rs} - it would never be compiled or run")
    for f in files:
        try:
            text = f.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError) as e:
            print(f"check-test-process-globals: cannot read {f}: {e}", file=sys.stderr)
            return 2
        for n, reason, line in scan_text(text):
            bad += 1
            print(f"{f}:{n}: {reason}: {line}")
    if bad:
        print(f"\ncheck-test-process-globals: {bad} violation(s) under {args.root}. {REMEDY}", file=sys.stderr)
        return 1
    print(f"check-test-process-globals: {len(files)} files under {args.root}, no process-global mutation")
    return 0


if __name__ == "__main__":
    sys.exit(main())
