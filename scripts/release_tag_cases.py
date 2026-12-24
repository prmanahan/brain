"""R-72's cases for scripts/check-release-tag.sh, run by scripts/test-ci-wiring.py.

Each case runs the real script in a throwaway copy of a scratch repository, with a stand-in `gh` first
on PATH. The stand-in answers only the one call the script is meant to make, argument for argument, and
prints what the case gives it. It does not run the `--jq` filter: the case supplies the filtered lines,
so the filter's field order is checked only as text.

Run alone: python3 -B scripts/release_tag_cases.py
"""

import os
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from harness_bounds import HARNESS_WALL_CLOCK_SECONDS  # noqa: E402

SCRIPT = Path(__file__).resolve().parent / "check-release-tag.sh"

CI_PATH = ".github/workflows/ci.yml"
JQ = ".workflow_runs[] | [.path, .head_sha, .event, .head_branch, .status, .conclusion] | @tsv"

# Exit 97 means the script did not ask what it must ask.
STAND_IN_GH = """#!/bin/sh
want="repos/{owner}/{repo}/actions/workflows/ci.yml/runs?head_sha=$FAKE_SHA&event=push&branch=main"
if [ "$#" != 4 ] || [ "$1" != api ] || [ "$2" != "$want" ] || [ "$3" != --jq ] || [ "$4" != "$FAKE_JQ" ]; then
    echo "stand-in gh: unexpected arguments: $*" >&2
    exit 97
fi
cat "$FAKE_RUNS"
exit "$FAKE_GH_RC"
"""

# A `git` that does its job and then reports failure for one subcommand, so a script that reads the
# output and not the status passes it.
STAND_IN_GIT = """#!/bin/sh
"$REAL_GIT" "$@"
rc=$?
[ "$1" = "$FAIL_GIT" ] && exit 128
exit $rc
"""

CARGO_TOML = """[workspace]
members = []

[workspace.package]
edition = "2024"
version = "1.2.3"

[workspace.dependencies]
version = "9.9.9"
"""


def _run(args, env, cwd):
    return subprocess.run(args, cwd=cwd, env=env, capture_output=True, text=True, check=False, timeout=HARNESS_WALL_CLOCK_SECONDS)


def _git(repo, env, *args):
    r = _run(["git", "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "core.hooksPath=" + os.devnull, *args], env, repo)
    if r.returncode != 0:
        raise AssertionError(f"git {' '.join(args)} exited {r.returncode}: {r.stderr.strip()}")
    return r.stdout.strip()


def _base_env(home):
    return {"PATH": os.environ.get("PATH", ""), "HOME": home, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}


def _template(repo, env, cargo_toml):
    """A repository whose HEAD holds `cargo_toml` and is the tip of origin/main."""
    os.makedirs(repo)
    _git(repo, env, "init", "-q")
    Path(repo, "Cargo.toml").write_text(cargo_toml)
    _git(repo, env, "add", "Cargo.toml")
    _git(repo, env, "commit", "-q", "-m", "release")
    _git(repo, env, "update-ref", "refs/remotes/origin/main", "HEAD")


def line(sha, path=CI_PATH, event="push", branch="main", status="completed", conclusion="success"):
    return "\t".join([path, sha, event, branch, status, conclusion]) + "\n"


def cases():
    """Dicts. ok: the verdict. text: what stdout plus stderr must hold, which names the reason."""

    def case(label, ok, text, **kw):
        return {"label": label, "ok": ok, "text": text, **kw}

    passed = "release-tag: ok"
    no_run = "no successful ci.yml run"
    out = [
        case("all four hold (positive control)", True, passed),
        case("a failed run beside a successful one", True, passed, runs=lambda s: line(s, conclusion="failure") + line(s)),
        case("the rehearsal takes its tag from Cargo.toml", True, "release-tag: ok: v1.2.3", args=["--rehearsal"], tag=None),
        case("the rehearsal still needs the ci.yml run", False, no_run, args=["--rehearsal"], tag=None, runs=lambda s: ""),
        case("the tag names another version", False, "Cargo.toml says 1.2.3", tag="v1.2.4"),
        case("the commit is not on main", False, "is not on main", off_main=True),
        case("there is no origin/main", False, "origin/main", no_main=True),
        case("the run is missing", False, no_run, runs=lambda s: ""),
        case("the run is unfinished", False, "in_progress", runs=lambda s: line(s, status="in_progress", conclusion="")),
        case("the run was cancelled", False, "cancelled", runs=lambda s: line(s, conclusion="cancelled")),
        case("the run failed", False, "failure", runs=lambda s: line(s, conclusion="failure")),
        case("a green run of another commit", False, no_run, runs=lambda s: line("0" * 40)),
        case("a green run started by a pull request", False, no_run, runs=lambda s: line(s, event="pull_request")),
        case("a green run started by the schedule", False, no_run, runs=lambda s: line(s, event="schedule")),
        case("a green run on another branch", False, no_run, runs=lambda s: line(s, branch="topic")),
        case("a green run of another workflow", False, no_run, runs=lambda s: line(s, path=".github/workflows/other.yml")),
        case("a green run with a field too many", False, no_run, runs=lambda s: line(s).replace("\n", "\textra\n")),
        case("gh prints a green run and fails", False, "gh api failed", gh_rc=1),
        case("no tag is given", False, "RELEASE_TAG", tag=None),
        case("an empty tag", False, "RELEASE_TAG", tag=""),
        case("an unknown argument", False, "usage", args=["--skip"]),
        case("Cargo.toml has no workspace version", False, "cannot read the version", cargo=CARGO_TOML.replace('version = "1.2.3"\n', "")),
        case("Cargo.toml has two workspace versions", False, "cannot read the version", cargo=CARGO_TOML.replace('version = "1.2.3"\n', 'version = "1.2.3"\nversion = "1.2.3"\n')),
    ]
    for sub, reason in [("rev-parse", "git rev-parse of HEAD failed"), ("show", "git show of HEAD:Cargo.toml failed"), ("merge-base", "git merge-base failed")]:
        out.append(case(f"git {sub} fails after printing its answer", False, reason, fail_git=sub))
    for tag in ["1.2.3", "v1.2", "v1.2.3.4", "v1.2.3-rc1", "v1.2.", "v1..3", "v.2.3", "vv1.2.3", "v1.2.3\nv1.2.3", "v1.2.3$(touch pwned)", "v1.2.3; touch pwned"]:
        out.append(case(f"the tag {tag!r} has the wrong form", False, "not of the form vX.Y.Z", tag=tag))
    return out


def _one(c, base, template, sha):
    """One case's finding, or None."""
    tmp = os.path.join(base, f"case-{c['n']}")
    os.makedirs(tmp)
    repo = os.path.join(tmp, "repo")
    env = _base_env(tmp)
    try:
        if "cargo" in c:
            _template(repo, env, c["cargo"])
            sha = _git(repo, env, "rev-parse", "HEAD")
        else:
            shutil.copytree(template, repo, symlinks=True)
        if c.get("off_main"):
            _git(repo, env, "commit", "-q", "--allow-empty", "-m", "unmerged")
            sha = _git(repo, env, "rev-parse", "HEAD")
        if c.get("no_main"):
            _git(repo, env, "update-ref", "-d", "refs/remotes/origin/main")
    except AssertionError as e:
        return f"release-tag: `{c['label']}`: apparatus: {e}"
    stubs = os.path.join(tmp, "stubs")
    os.makedirs(stubs)
    for name, body in [("gh", STAND_IN_GH)] + ([("git", STAND_IN_GIT)] if "fail_git" in c else []):
        Path(stubs, name).write_text(body)
        os.chmod(os.path.join(stubs, name), 0o755)
    runs = os.path.join(tmp, "runs.tsv")
    Path(runs).write_text(c.get("runs", line)(sha))
    env.update(PATH=stubs + os.pathsep + env["PATH"], FAKE_SHA=sha, FAKE_JQ=JQ, FAKE_RUNS=runs, FAKE_GH_RC=str(c.get("gh_rc", 0)))
    env.update(FAIL_GIT=c.get("fail_git", ""), REAL_GIT=shutil.which("git") or "git")
    tag = c.get("tag", "v1.2.3")
    if tag is not None:
        env["RELEASE_TAG"] = tag
    r = _run(["sh", str(SCRIPT), *c.get("args", [])], env, repo)
    text = r.stdout + r.stderr
    if os.path.exists(os.path.join(repo, "pwned")):
        return f"release-tag: `{c['label']}`: the tag name ran as a command"
    if (r.returncode == 0) != c["ok"] or c["text"] not in text or "stand-in gh:" in text:
        return f"release-tag: `{c['label']}`: exit {r.returncode}, wanted {'0' if c['ok'] else 'non-zero'} and `{c['text']}`; output: {text.strip()!r}"
    return None


def findings():
    """Run every case; a list of `release-tag: message`, empty when each verdict and reason is right."""
    with tempfile.TemporaryDirectory() as tmp:
        base = os.path.realpath(tmp)
        env = _base_env(base)
        template = os.path.join(base, "template")
        try:
            _template(template, env, CARGO_TOML)
            sha = _git(template, env, "rev-parse", "HEAD")
        except AssertionError as e:
            return [f"release-tag: apparatus: {e}"]
        numbered = [dict(c, n=n) for n, c in enumerate(cases())]
        with ThreadPoolExecutor(max_workers=8) as pool:
            found = pool.map(lambda c: _one(c, base, template, sha), numbered)
            return [f for f in found if f]


if __name__ == "__main__":
    found = findings()
    for f in found:
        print(f, file=sys.stderr)
    print(f"release_tag_cases: {len(cases())} cases, {len(found)} findings")
    sys.exit(1 if found or not cases() else 0)
