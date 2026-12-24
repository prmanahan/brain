#!/usr/bin/env python3
"""test-check-spawn-guard — proves scripts/check-spawn-guard.py can fail (R-30).

  - seeded red: `Command::cargo_bin("brain")` in a file under integration/ fails (exit 1) naming
    the file and line; `CARGO_BIN_EXE_brain` under blackbox/ fails the same way;
  - every other reference form is red too, among them the known bypasses: `Command::new("brain")`, `cargo_bin(env!("CARGO_PKG_NAME"))`,
    `env!(concat!("CARGO_BIN_EXE_", ...))`, `cargo_bin!` and `cargo_bin_cmd!`, a split
    `join("../../target/debug").join("brain")`, `current_exe()` plus `../brain`; a non-literal or
    unlisted program, under an alias too, is red; the listed programs and the pinned current_exe lines pass;
  - passes without them: the real cmd/brain/tests tree is clean, and the seeded forms are clean in the
    two exempt files and on a whole-line comment;
  - fail closed: a missing directory and an unmet --min-files exit 2.
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from harness_bounds import HARNESS_WALL_CLOCK_SECONDS  # noqa: E402

REPO = Path(__file__).resolve().parent.parent
CHECK = REPO / "scripts" / "check-spawn-guard.py"
TESTS = REPO / "cmd" / "brain" / "tests"


def run(root: Path, *extra: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, str(CHECK), "--root", str(root), *extra],
        capture_output=True, text=True, timeout=HARNESS_WALL_CLOCK_SECONDS,
    )


def seeded(rel: str, body: str) -> subprocess.CompletedProcess:
    with tempfile.TemporaryDirectory() as d:
        root = Path(d) / "tests"
        f = root / rel
        f.parent.mkdir(parents=True)
        f.write_text(body)
        (root / "integration").mkdir(exist_ok=True)
        (root / "integration" / "clean_test.rs").write_text("fn ok() {}\n")
        return run(root)


class T(unittest.TestCase):
    def test_real_tree_is_clean(self):
        r = run(TESTS, "--min-files", "5")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_seeded_cargo_bin_under_integration_is_red(self):
        r = seeded("integration/x_test.rs", 'fn t() {\n    let c = Command::cargo_bin("brain").unwrap();\n}\n')
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("x_test.rs:2", r.stdout)

    def test_seeded_cargo_bin_exe_under_blackbox_is_red(self):
        r = seeded("blackbox/main.rs", 'const P: &str = env!("CARGO_BIN_EXE_brain");\n')
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("main.rs:1", r.stdout)

    BYPASSES = [
        'let c = assert_cmd::Command::cargo_bin(\n    "brain",\n);\n',
        'let p = root.join("target/debug/brain");\n',
        'let p = "/x/target/release/brain";\n',
        'let c = std::process::Command::new("brain");\n',
        'let c = Command::new("brain");\n',
        'let c = StdCommand::new(&path);\n',
        'let c = Command::new(dir.join("brain"));\n',
        'let c = Command::new("rm");\n',
        'let c = Command::new("sh").args(["-c", "brain task list"]);\n',
        'let c = Command::new("sh").arg("-c").arg("exec \\"$0\\"").arg(debug_brain());\n',
        'let c = std::process::Command::new("git").args(["-c", "alias.b=!brain task list", "b"]);\n',
        'let c = std::process::Command::new("git")\n    .args(["-c", "core.pager=x!y", "log"])\n    .output();\n',
        'let c = std::process::Command::new("git").args(["-c", "core.editor=brain task list", "commit"]);\n',
        'let c = std::process::Command::new("git").args(["-c", "core.fsmonitor=brain", "status"]);\n',
        'let c = std::process::Command::new("git").env("GIT_PAGER", "brain").arg("log");\n',
        'let c = std::process::Command::new("git").env("GIT_EDITOR", "brain").arg("commit");\n',
        'let c = std::process::Command::new("git").env("EDITOR", "brain").arg("commit");\n',
        'let c = std::process::Command::new("git").env("PAGER", "brain").arg("log");\n',
        'let c = std::process::Command::new("git").arg("x;y").args(["-c", "alias.b=!brain", "b"]);\n',
        'let c = std::process::Command::new("git").arg("a;b").args(["-c", "core.editor=brain", "commit"]);\n',
        'let mut g = std::process::Command::new("git");\ng.arg("-c");\ng.arg("core.editor=brain");\n',
        'let mut g = Command::new("git");\ng.args(["-c", "alias.b=!brain", "b"]);\n',
        'let mut g = Command::new("git");\ng.args(["status"]);\ng.env("GIT_EDITOR", "brain");\n',
        'let c = std::process::Command::new("git").arg("-c").arg(key);\n',
        'let c = std::process::Command::new("git").envs(vars).arg("log");\n',
        'let c = assert_cmd::Command::cargo_bin(env!("CARGO_PKG_NAME")).unwrap();\n',
        'let p = env!(concat!("CARGO_BIN_EXE_", "brain"));\n',
        'let c = assert_cmd::cargo_bin!("brain");\n',
        'let c = assert_cmd::cargo::cargo_bin_cmd!();\n',
        'let p = root.join("../../target/debug").join("brain");\n',
        'let p = root.join("target").join("debug").join("brain");\n',
        'let c = Command::new(std::env::current_exe().unwrap().join("../brain"));\n',
        'let me = std::env::current_exe().unwrap();\n',
        'use std::process::Command as Spawn;\nlet c = Spawn::new("brain");\n',
        'type Proc = std::process::Command;\nlet c = Proc::new(&p);\n',
    ]

    def test_every_bypass_is_red(self):
        for body in self.BYPASSES:
            with self.subTest(body=body):
                r = seeded("integration/y_test.rs", body)
                self.assertEqual(r.returncode, 1, r.stdout + r.stderr)

    def test_the_same_bypasses_are_red_under_blackbox_too(self):
        for body in self.BYPASSES:
            with self.subTest(body=body):
                r = seeded("blackbox/main.rs", body)
                self.assertEqual(r.returncode, 1, r.stdout + r.stderr)

    def test_listed_programs_pass(self):
        for prog in ["git", "mkfifo", "sleep", "id"]:
            with self.subTest(prog=prog):
                r = seeded("integration/ok_test.rs", f'let c = std::process::Command::new("{prog}");\nlet d = Command::new(\n    "{prog}",\n);\n')
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_git_with_only_the_identity_keys_and_a_plain_environment_passes(self):
        for body in [
            'let s = std::process::Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q"]).status();\n',
            'let s = std::process::Command::new("git").arg("-c").arg("user.name=t").arg("log").status();\n',
            'let s = std::process::Command::new("git").arg("a;b").arg("log").status();\nlet d = 1;\n',
            'let mut g = std::process::Command::new("git");\ng.args(["status"]);\ng.env_remove("GIT_DIR");\n',
        ]:
            with self.subTest(body=body):
                r = seeded("integration/ok_test.rs", body)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_git_without_an_alias_or_a_bang_passes(self):
        body = 'let s = std::process::Command::new("git")\n    .args(["-c", "user.name=t", "commit", "-q", "-m", "x"])\n    .status();\nassert!(s.is_ok());\n'
        r = seeded("integration/ok_test.rs", body)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_pinned_current_exe_passes_only_at_its_pinned_line_and_text(self):
        call = '    let mut cmd = Command::new(std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?);\n'
        r = seeded("integration/carrier_date_seam_test.rs", "\n" * 36 + call)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        r = seeded("integration/carrier_date_seam_test.rs", "\n" * 37 + call)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        r = seeded("integration/other_test.rs", "\n" * 36 + call)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)

    def test_a_pinned_line_rewritten_in_place_is_red(self):
        for rewrite in [
            '    let mut cmd = Command::new(std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?.with_file_name("brain"));\n',
            '    let mut cmd = Command::new(std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?.join("brain"));\n',
            '    let mut cmd = Command::new(std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?); // x\n',
        ]:
            with self.subTest(rewrite=rewrite):
                r = seeded("integration/carrier_date_seam_test.rs", "\n" * 36 + rewrite)
                self.assertEqual(r.returncode, 1, r.stdout + r.stderr)

    def test_exempt_files_and_comments_pass(self):
        seed = 'Command::cargo_bin("brain"); env!("CARGO_BIN_EXE_brain"); "target/debug/brain";\n'
        for rel in ["integration/common/mod.rs", "integration/db_path_resolution_test.rs"]:
            with self.subTest(rel=rel):
                r = seeded(rel, seed)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        r = seeded("integration/z_test.rs", '// Command::cargo_bin("brain")\n//! CARGO_BIN_EXE_brain\n')
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_a_same_named_file_outside_integration_is_not_exempt(self):
        r = seeded("blackbox/common/mod.rs", 'Command::cargo_bin("brain");\n')
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)

    def test_missing_root_and_unmet_min_files_fail_closed(self):
        self.assertEqual(run(REPO / "no-such-dir").returncode, 2)
        self.assertEqual(run(TESTS, "--min-files", "100000").returncode, 2)


if __name__ == "__main__":
    unittest.main()
