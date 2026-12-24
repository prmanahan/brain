#!/usr/bin/env python3
"""test-check-test-process-globals — proves scripts/check-test-process-globals.py can fail.

  - clean tree: the real cmd/brain/tests/integration passes (exit 0);
  - seeded red: a temp copy with one `set_var` line fails (exit 1) and the
    message names the file, line and the move-to-own-binary remedy;
  - positive control: pointed at libs/brain-core (which really calls set_var in
    its unit tests) it finds violations, so a zero elsewhere means something;
  - fail closed: a missing directory and an unmet --min-files exit 2.
"""

from __future__ import annotations

import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from harness_bounds import HARNESS_WALL_CLOCK_SECONDS  # noqa: E402

REPO = Path(__file__).resolve().parent.parent
CHECK = REPO / "scripts" / "check-test-process-globals.py"
TESTS = REPO / "cmd" / "brain" / "tests" / "integration"


def run(root: Path, *extra: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, str(CHECK), "--root", str(root), *extra],
        capture_output=True, text=True, timeout=HARNESS_WALL_CLOCK_SECONDS,
    )


class T(unittest.TestCase):
    def test_clean_tree_is_green(self):
        r = run(TESTS, "--min-files", "24")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_seeded_set_var_is_red(self):
        with tempfile.TemporaryDirectory() as d:
            dst = Path(d) / "integration"
            shutil.copytree(TESTS, dst)
            victim = dst / "task_test.rs"
            victim.write_text(victim.read_text() + '\n#[test]\nfn seeded() { std::env::set_var("X", "1"); }\n')
            r = run(dst)
            self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
            self.assertIn("task_test.rs", r.stdout)
            self.assertIn("tests/<name>.rs", r.stderr)

    def test_undeclared_module_is_red(self):
        with tempfile.TemporaryDirectory() as d:
            dst = Path(d) / "integration"
            shutil.copytree(TESTS, dst)
            (dst / "orphan_test.rs").write_text("#[test]\nfn t() {}\n")
            r = run(dst)
            self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
            self.assertIn("orphan_test", r.stdout)

    def test_positive_control_finds_set_var_in_brain_core(self):
        r = run(REPO / "libs" / "brain-core")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("db.rs", r.stdout)
        self.assertIn("set_var", r.stdout)

    def test_fails_closed(self):
        self.assertEqual(run(REPO / "no-such-dir").returncode, 2)
        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(run(Path(d), "--min-files", "1").returncode, 2)


if __name__ == "__main__":
    unittest.main()
