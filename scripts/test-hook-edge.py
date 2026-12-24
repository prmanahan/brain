#!/usr/bin/env python3
# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""Edge tests for the secret hook (spec R-35).

Black box: every case builds a scratch git repository under its own temporary directory, copies
`.githooks/` into it, points `core.hooksPath` at the copy and drives `git commit` (and, for the
mode guard, `sh .githooks/check-hook-modes.sh`). It asserts only exit status and what a refusal
prints. It never imports, sources or reimplements the hook.

Declared source reads:
  * `.githooks/secret-patterns.sh`, read for ONE family name (`github-token`; the spec also spells
    it) and the shape of its vector (`gh` + one of `pousr` + `_` + 36 alphanumerics).
  * `ls .githooks` for the file name of the mode guard (`check-hook-modes.sh`). Its invocation
    (`sh .githooks/check-hook-modes.sh` from the repository root, exit status as the verdict).

The vector is built from fragments and random characters at run time, so this file never holds a
whole token and cannot trip the scan on its own commit.

Hook directory under test: `--hooks-dir DIR` when given, otherwise `.githooks/` beside this file's directory.
The environment is never read for it. The resolved directory is printed on every run.
Lives under `scripts/`, not `.githooks/`: the mode guard fails on any tracked file there it does not classify.
Run: `python3 scripts/test-hook-edge.py` (stdlib only), or
`uv run --no-config --no-project --python <managed 3.12> scripts/test-hook-edge.py`.
"""

import argparse
import os
import secrets
import shutil
import string
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HOOKS_SRC = (Path(__file__).resolve().parent.parent / ".githooks").resolve()  # main() may override
FAMILY = "github-token"  # declared read, see header
ALNUM = string.ascii_letters + string.digits
TIMEOUT = 120


def make_vector() -> str:
    """Return a whole token. Built from fragments and random characters, fresh per call."""
    body = "".join(secrets.choice(ALNUM) for _ in range(36))
    return "gh" + "p_" + body


def setUpModule() -> None:
    # The artifact must exist: fail, never skip.
    missing = [
        n
        for n in ("pre-commit", "commit-msg", "secret-patterns.sh", "check-hook-modes.sh")
        if not (HOOKS_SRC / n).is_file()
    ]
    if missing:
        raise RuntimeError(f"hook artifact missing under {HOOKS_SRC} (pass --hooks-dir): {missing}")
    for n in ("pre-commit", "commit-msg"):
        if not os.access(HOOKS_SRC / n, os.X_OK):
            raise RuntimeError(f"{HOOKS_SRC / n} is not executable")


class HookEdge(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.mkdtemp(prefix="hook-edge-")
        self.addCleanup(shutil.rmtree, tmp, ignore_errors=True)
        self.home = Path(tmp) / "home"
        self.home.mkdir()
        self.repo = Path(tmp) / "repo"
        self.repo.mkdir()
        # Opt-out polarity: no GIT_* variable of the caller reaches git. A private HOME, an empty
        # global config and no system config keep the operator's git configuration out of the run.
        self.env = {
            k: v
            for k, v in os.environ.items()
            if not k.startswith("GIT_")
        }
        (self.home / "empty.gitconfig").write_text("")
        self.env["GIT_CONFIG_NOSYSTEM"] = "1"
        self.env["GIT_CONFIG_GLOBAL"] = str(self.home / "empty.gitconfig")
        self.env["HOME"] = str(self.home)
        self.env["XDG_CONFIG_HOME"] = str(self.home / ".config")
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "edge@example.invalid")
        self.git("config", "user.name", "edge")
        # The copy is the artifact under test; the suites are not part of it.
        shutil.copytree(
            HOOKS_SRC, self.repo / ".githooks", ignore=shutil.ignore_patterns("test-*", "__pycache__")
        )

    def git(self, *args: str, check: bool = True) -> subprocess.CompletedProcess:
        p = subprocess.run(
            ["git", *args],
            cwd=self.repo,
            env=self.env,
            capture_output=True,
            text=True,
            timeout=TIMEOUT,
        )
        if check and p.returncode != 0:
            self.fail(f"git {args} setup step failed: {p.stdout}{p.stderr}")
        return p

    def install_hooks(self) -> None:
        self.git("config", "core.hooksPath", ".githooks")

    def stage(self, name: str, text: str) -> None:
        (self.repo / name).write_text(text)
        self.git("add", name)

    def commit(self, message: str) -> subprocess.CompletedProcess:
        return self.git("commit", "-q", "-m", message, check=False)

    def has_commit(self) -> bool:
        rc = self.git("rev-parse", "--verify", "-q", "HEAD", check=False).returncode
        self.assertIn(rc, (0, 1), f"rev-parse HEAD errored (rc={rc}), neither present nor absent")
        return rc == 0

    def assert_no_preview(self, out: str, token: str) -> None:
        """No window of 8 consecutive characters of the whole printed token, prefix included, appears
        in the output, so a masked or truncated preview of the match fails as the whole match does
        (R-35). The shell suites' `leaks_window` slides the same way."""
        for i in range(len(token) - 7):
            self.assertNotIn(token[i : i + 8], out, f"output previews the match (token chars {i}..{i + 7})")

    @staticmethod
    def output(p: subprocess.CompletedProcess) -> str:
        return p.stdout + p.stderr

    # --- control: without it every refusal below could be a hook that refuses everything -------

    def test_hk00_control_clean_commit_is_accepted(self) -> None:
        # Given the hooks installed and a staged line matching no family
        self.install_hooks()
        self.stage("notes.txt", "nothing secret here\n")
        # When git commit runs with a clean message
        p = self.commit("add notes")
        # Then it succeeds and the commit exists
        self.assertEqual(p.returncode, 0, self.output(p))
        self.assertTrue(self.has_commit())

    # --- R-35 / scenario "credential in the staged diff" (HK-01) --------------------------------

    def test_hk01_staged_credential_refused_naming_family_not_match(self) -> None:
        # Given the hooks installed and a staged added line holding a github-token vector
        self.install_hooks()
        token = make_vector()
        self.stage("config.txt", f"value = {token}\n")
        # When git commit runs
        p = self.commit("add config")
        # Then it exits non-zero, nothing is committed, the output names the family
        # and does not contain the matched text
        out = self.output(p)
        self.assertNotEqual(p.returncode, 0, out)
        self.assertFalse(self.has_commit(), "a refused commit must not land")
        self.assertIn(FAMILY, out)
        self.assert_no_preview(out, token)

    # --- R-35, commit message (HK-02) -----------------------------------------------------------

    def test_hk02_commit_message_credential_refused_naming_family_not_match(self) -> None:
        # Given the hooks installed, a clean staged change and a message holding a vector
        self.install_hooks()
        token = make_vector()
        self.stage("notes.txt", "nothing secret here\n")
        # When git commit runs
        p = self.commit(f"rotate {token}")
        # Then it exits non-zero, nothing is committed, the output names the family
        # and does not contain the matched text
        out = self.output(p)
        self.assertNotEqual(p.returncode, 0, out)
        self.assertFalse(self.has_commit(), "a refused commit must not land")
        self.assertIn(FAMILY, out)
        self.assert_no_preview(out, token)

    # --- R-35 mode guard (HK-03) --------------------------------------------------------

    def guard(self) -> subprocess.CompletedProcess:
        return subprocess.run(
            ["sh", ".githooks/check-hook-modes.sh"],
            cwd=self.repo,
            env=self.env,
            capture_output=True,
            text=True,
            timeout=TIMEOUT,
        )

    def test_hk03_hook_tracked_at_100644_fails_mode_guard(self) -> None:
        # Given the pre-commit hook tracked at mode 100644 in the index while the working-tree file
        # stays executable (a guard that read the working tree would pass it)
        self.git("add", ".githooks")
        self.git("update-index", "--chmod=-x", ".githooks/pre-commit")
        self.assertTrue(os.access(self.repo / ".githooks" / "pre-commit", os.X_OK))
        ls = self.git("ls-files", "-s", ".githooks/pre-commit").stdout
        self.assertTrue(ls.startswith("100644 "), ls)
        # When the mode guard runs
        p = self.guard()
        # Then it fails
        self.assertNotEqual(p.returncode, 0, self.output(p))

    def test_hk03_control_hooks_tracked_executable_pass_mode_guard(self) -> None:
        # Given the hooks tracked at the modes the artifact ships them with
        self.git("add", ".githooks")
        ls = self.git("ls-files", "-s", ".githooks/pre-commit", ".githooks/commit-msg").stdout
        self.assertEqual(ls.count("100755 "), 2, ls)
        # When the mode guard runs
        p = self.guard()
        # Then it passes
        self.assertEqual(p.returncode, 0, self.output(p))

    # --- R-35 fail closed: the pattern table absent (HK-04, HK-05) ------------------------------

    def test_hk04_pre_commit_refuses_when_pattern_table_absent(self) -> None:
        # Given only the pre-commit hook installed (commit-msg removed so it cannot be the refuser)
        # and the pattern table removed
        (self.repo / ".githooks" / "commit-msg").unlink()
        (self.repo / ".githooks" / "secret-patterns.sh").unlink()
        self.install_hooks()
        self.stage("notes.txt", "nothing secret here\n")
        # When git commit runs on a clean change
        p = self.commit("add notes")
        # Then it exits non-zero and nothing is committed
        self.assertNotEqual(p.returncode, 0, self.output(p))
        self.assertFalse(self.has_commit(), "a hook that cannot load its table must deny")

    def test_hk05_commit_msg_refuses_when_pattern_table_absent(self) -> None:
        # Given only the commit-msg hook installed (pre-commit removed so it cannot be the refuser)
        # and the pattern table removed
        (self.repo / ".githooks" / "pre-commit").unlink()
        (self.repo / ".githooks" / "secret-patterns.sh").unlink()
        self.install_hooks()
        self.stage("notes.txt", "nothing secret here\n")
        # When git commit runs with a clean message
        p = self.commit("add notes")
        # Then it exits non-zero and nothing is committed
        self.assertNotEqual(p.returncode, 0, self.output(p))
        self.assertFalse(self.has_commit(), "a hook that cannot load its table must deny")


EXPECTED_TESTS = {
    "test_hk00_control_clean_commit_is_accepted",
    "test_hk01_staged_credential_refused_naming_family_not_match",
    "test_hk02_commit_message_credential_refused_naming_family_not_match",
    "test_hk03_hook_tracked_at_100644_fails_mode_guard",
    "test_hk03_control_hooks_tracked_executable_pass_mode_guard",
    "test_hk04_pre_commit_refuses_when_pattern_table_absent",
    "test_hk05_commit_msg_refuses_when_pattern_table_absent",
}


def main() -> int:
    global HOOKS_SRC
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--hooks-dir", help="the hooks directory to test (default: .githooks/ of this repository)")
    args = ap.parse_args()
    if args.hooks_dir:
        HOOKS_SRC = Path(args.hooks_dir).resolve()
    print(f"hooks directory under test: {HOOKS_SRC}", flush=True)
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(HookEdge)
    ran = {t.id().rsplit(".", 1)[-1] for t in suite}
    if ran != EXPECTED_TESTS:
        print(
            f"test set differs from the expected set: missing {sorted(EXPECTED_TESTS - ran)}, "
            f"unexpected {sorted(ran - EXPECTED_TESTS)}",
            file=sys.stderr,
        )
        return 1
    result = unittest.TextTestRunner(verbosity=2).run(
        unittest.TestSuite([suite])
    )
    # unittest counts a skip in testsRun, and wasSuccessful() ignores skips and expected failures.
    clean = (
        result.wasSuccessful()
        and result.testsRun == len(EXPECTED_TESTS)
        and not result.skipped
        and not result.expectedFailures
        and not result.unexpectedSuccesses
    )
    return 0 if clean else 1


if __name__ == "__main__":
    sys.exit(main())
