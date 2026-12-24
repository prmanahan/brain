#!/usr/bin/env python3
"""check-test-sentinels — `just check`'s test step: the test suite runs under sentinels, and
a sentinel that changes fails the step (R-30).

A test that spawns `brain` without the shared helper's scrub (cmd/brain/tests/integration/common/mod.rs)
inherits the developer's BRAIN_DB_PATH, BRAIN_DOCS_ROOT and HOME and can write the real database. Nothing
reports it at the time. This script makes that write land on a decoy instead and fails when it does:

  1. runs the guard's own test (scripts/test-check-spawn-guard.py), then the spawn guard
     (scripts/check-spawn-guard.py) with a floor of the measured count of `.rs` files under
     cmd/brain/tests;
  2. builds target/debug/brain;
  3. POSITIVE CONTROLS, each under fresh sentinels, each an `#[ignore]` test that bypasses the scrub on
     purpose, run by name with `--ignored`: one spawns `brain task create` with BRAIN_DB_PATH set to
     BRAIN_SENTINEL_DB (the environment route; sentinel database 1 must change), one removes
     BRAIN_DB_PATH and keeps the inherited HOME (the brain.toml route; database 2 must change). This
     script's own check must report the sentinel changed. A check that cannot fail is not a check, so
     a control that leaves its sentinel unchanged fails the step;
     then REFUSAL CONTROLS: each seed run with the variables only this script sets missing or
     disagreeing (one thing altered per case, a path outside the temporary directory included), against decoy
     databases, must fail before spawning, with that case's own refusal text, and leave every decoy unchanged
     (a bare `cargo test -- --ignored` in a developer's own shell is exactly that run);
  4. under fresh sentinels, runs `cargo test --workspace --locked` (or, with --black-box, the black-box
     target's ignored tests) and fails, naming the sentinel, when any recorded hash or entry list differs.

Sentinels, all in a fresh temporary directory, never the live tracker database: two databases made by
the built binary's own `brain init`, and a directory. The child environment holds BRAIN_DB_PATH =
database 1, BRAIN_DOCS_ROOT = the directory, BRAIN_SENTINEL_DB (a name brain never reads) = database 1,
BRAIN_SENTINEL_DB2 (database 2), BRAIN_SENTINEL_HOME (the HOME below; only the second seed reads them) and BRAIN_SENTINEL_ROOT (the one
directory this script makes, named brain-sentinels-*, that every sentinel path sits under),
and a HOME whose .config/puck/brain.toml names database 2; CARGO_HOME and RUSTUP_HOME name the existing
toolchain install, since HOME no longer finds it. Recorded: the SHA-256 of each database file and of its
-wal, -shm and -journal siblings (an absent sibling is recorded as absent, so one appearing is a change),
and the directory's entry list.

Fail-closed: a missing toolchain directory, a failed init, a timeout, a seed that did not run
("1 passed" absent) and an embedded self-check that stops catching a seeded change all end the run.
Exit: 0 clean, 1 a sentinel changed or a test failed, 2 apparatus failure.

Usage: check-test-sentinels.py [--black-box]
"""

from __future__ import annotations

import hashlib
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GUARD_TEST = [sys.executable, "-B", str(ROOT / "scripts" / "test-check-spawn-guard.py")]
GUARD = [sys.executable, "-B", str(ROOT / "scripts" / "check-spawn-guard.py"), "--root", "cmd/brain/tests", "--min-files", "25"]
BUILD = ["cargo", "build", "--locked", "-p", "brain"]
CARGO_TEST = ["cargo", "test", "--workspace", "--locked"]
CARGO_TEST_BLACK_BOX = ["cargo", "test", "--locked", "-p", "brain", "--test", "blackbox", "--", "--ignored"]
CONTROL_ENV_TEST = "spawn_helper_test::the_sentinel_seed_bypasses_the_scrub_and_writes_sentinel_one"
CONTROL_HOME_TEST = "spawn_helper_test::the_sentinel_seed_reads_the_home_config_when_the_scrub_is_bypassed"
LONG = 3600  # a hang tripwire for build and test runs, not a latency assertion
DB1 = "sentinel database 1 (BRAIN_DB_PATH, BRAIN_SENTINEL_DB)"
DB2 = "sentinel database 2 (named by HOME/.config/puck/brain.toml)"
DIR = "sentinel directory (BRAIN_DOCS_ROOT)"
# (test name, the sentinel its seeded write must change, which route it takes)
CONTROLS = [
    (CONTROL_ENV_TEST, DB1, "BRAIN_DB_PATH"),
    (CONTROL_HOME_TEST, DB2, "the HOME brain.toml"),
]


def control_cmd(test: str) -> list[str]:
    return ["cargo", "test", "--locked", "-p", "brain", "--test", "integration", test, "--", "--ignored", "--exact"]


class Apparatus(Exception):
    """The check itself could not run; never read as a pass."""


def sha(path: Path) -> str:
    try:
        return hashlib.sha256(path.read_bytes()).hexdigest()
    except FileNotFoundError:
        return "<absent>"
    except OSError as e:
        raise Apparatus(f"cannot read {path}: {e}") from e


def snapshot(s: dict) -> dict:
    snap = {}
    for label, db in ((DB1, s["db1"]), (DB2, s["db2"])):
        for suffix in ("", "-wal", "-shm", "-journal"):
            snap[f"{label}{suffix or ' file'}"] = sha(Path(str(db) + suffix))
    try:
        snap[DIR] = ",".join(sorted(p.name for p in s["docs"].iterdir()))
    except OSError as e:
        raise Apparatus(f"cannot list {s['docs']}: {e}") from e
    return snap


def changed(before: dict, after: dict) -> list[str]:
    """Names whose recorded value differs; a name present on one side only counts."""
    return sorted(k for k in before.keys() | after.keys() if before.get(k) != after.get(k))


def self_check() -> None:
    """The snapshot and comparison prove themselves every run, on a scratch sentinel set made by the same
    layout and the real snapshot(): each seeded change must be named exactly, an untouched set must not."""
    with tempfile.TemporaryDirectory(prefix="brain-sentinels-selfcheck-") as tmp:
        s = layout(Path(tmp), "selfcheck")
        s["db1"].write_bytes(b"one")
        s["db2"].write_bytes(b"two")
        base = snapshot(s)

        def expect(what: str, want: list[str]) -> None:
            got = changed(base, snapshot(s))
            if got != sorted(want):
                raise Apparatus(f"embedded self-check: {what}: named {got}, expected {sorted(want)}")

        expect("an untouched set", [])
        for label, db in ((DB1, s["db1"]), (DB2, s["db2"])):
            for suffix in ("-wal", "-shm", "-journal"):
                side = Path(str(db) + suffix)
                side.write_bytes(b"x")
                expect(f"{label}{suffix} appearing", [f"{label}{suffix}"])
                side.unlink()
        for label, db in ((DB1, s["db1"]), (DB2, s["db2"])):
            db.write_bytes(db.read_bytes() + b"!")
            expect(f"{label} file changing", [f"{label} file"])
            db.write_bytes(db.read_bytes()[:-1])
        (s["docs"] / "new-entry").write_text("x")
        expect("a new directory entry", [DIR])
        (s["docs"] / "new-entry").unlink()
        (s["docs"] / "keep").unlink()
        expect("a directory entry removed", [DIR])
        (s["docs"] / "keep").write_text("sentinel\n")
        expect("the set restored", [])


def toolchain_dir(var: str, default: str) -> str:
    path = os.environ.get(var) or str(Path.home() / default)
    if not Path(path).is_dir():
        raise Apparatus(f"{var} resolves to {path}, which is not a directory")
    return path


def layout(base: Path, tag: str) -> dict:
    """The sentinel paths under base/tag, with the directory, its entry and the HOME brain.toml written."""
    d = base / tag
    s = {"db1": d / "sentinel-1.db", "db2": d / "sentinel-2.db", "docs": d / "sentinel-docs", "home": d / "home"}
    s["docs"].mkdir(parents=True)
    (s["docs"] / "keep").write_text("sentinel\n")
    (s["home"] / ".config" / "puck").mkdir(parents=True)
    (s["home"] / ".config" / "puck" / "brain.toml").write_text(f'[database]\npath = "{s["db2"]}"\n')
    return s


def make_sentinels(base: Path, tag: str) -> dict:
    s = layout(base, tag)
    s["root"] = base
    brain = ROOT / "target" / "debug" / "brain"
    init_home = base / tag / "init-home"
    init_home.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith("BRAIN_")}
    env["HOME"] = str(init_home)
    for db in (s["db1"], s["db2"]):
        r = subprocess.run([str(brain), "--db", str(db), "init"], capture_output=True, text=True, env=env, timeout=LONG, check=False)
        if r.returncode != 0 or not db.is_file():
            raise Apparatus(f"`brain init` for {db} exited {r.returncode}: {r.stdout}{r.stderr}")
    return s


def child_env(s: dict) -> dict:
    env = {k: v for k, v in os.environ.items() if not k.startswith("BRAIN_")}
    env.update(
        {
            "BRAIN_DB_PATH": str(s["db1"]),
            "BRAIN_DOCS_ROOT": str(s["docs"]),
            "BRAIN_SENTINEL_DB": str(s["db1"]),
            "BRAIN_SENTINEL_DB2": str(s["db2"]),
            "BRAIN_SENTINEL_HOME": str(s["home"]),
            "BRAIN_SENTINEL_ROOT": str(s["root"]),
            "HOME": str(s["home"]),
            "CARGO_HOME": toolchain_dir("CARGO_HOME", ".cargo"),
            "RUSTUP_HOME": toolchain_dir("RUSTUP_HOME", ".rustup"),
        }
    )
    return env


def run(cmd: list[str], env: dict | None = None, capture: bool = False) -> subprocess.CompletedProcess:
    try:
        return subprocess.run(cmd, cwd=ROOT, env=env, capture_output=capture, text=True, timeout=LONG, check=False)
    except (OSError, subprocess.TimeoutExpired) as e:
        raise Apparatus(f"cannot run {' '.join(cmd)}: {e}") from e


def positive_control(base: Path) -> None:
    for n, (test, sentinel, route) in enumerate(CONTROLS):
        s = make_sentinels(base, f"control-{n}")
        before = snapshot(s)
        r = run(control_cmd(test), child_env(s), capture=True)
        print(r.stdout + r.stderr, end="")
        if r.returncode != 0 or "test result: ok. 1 passed;" not in r.stdout:
            raise Apparatus(f"positive control `{test}` did not run and pass (exit {r.returncode}); the check is unproven")
        got = changed(before, snapshot(s))
        if f"{sentinel} file" not in got:
            raise Apparatus(f"positive control `{test}`: the seeded write by way of {route} left {sentinel} unchanged ({got}); this check cannot see that write, so it proves nothing")
        print(f"check-test-sentinels: positive control: the seeded write by way of {route} changed {sentinel}, as it must")


def refusal_controls(base: Path) -> None:
    """Each seed, run where the script's own variables are missing or disagree, must refuse for the
    named reason and change nothing. Every case alters ONE thing, so only one check can be what refuses."""

    def drop(*names: str):
        def tweak(env: dict, s: dict, other: dict, outside: dict) -> None:
            for n in names:
                del env[n]
        return tweak

    def foreign_home_and_db2(env: dict, s: dict, other: dict, outside: dict) -> None:
        env["HOME"] = str(other["home"])
        env["BRAIN_SENTINEL_DB2"] = str(other["db2"])

    def foreign_db2_only(env: dict, s: dict, other: dict, outside: dict) -> None:
        env["BRAIN_SENTINEL_DB2"] = str(other["db2"])

    def outside_decoy(env: dict, s: dict, other: dict, outside: dict) -> None:
        root = env["BRAIN_SENTINEL_ROOT"]
        env.update(child_env(outside))
        env["BRAIN_SENTINEL_ROOT"] = root

    def root_is(value: str):
        def tweak(env: dict, s: dict, other: dict, outside: dict) -> None:
            env["BRAIN_SENTINEL_ROOT"] = value
        return tweak

    def write_config(text_for):
        def tweak(env: dict, s: dict, other: dict, outside: dict) -> None:
            (s["home"] / ".config" / "puck" / "brain.toml").write_text(text_for(s, other))
        return tweak

    def backslash_db2(env: dict, s: dict, other: dict, outside: dict) -> None:
        env["BRAIN_SENTINEL_DB2"] = str(s["db2"]) + "\\"

    # Crafted configs: each makes a hand-written TOML reader agree with a path brain does not use.
    in_string = write_config(lambda s, o: f'note = """\n[database]\npath = "{s["db2"]}"\n"""\n[database]\npath = "{o["db2"]}"\n')
    escaped = write_config(lambda s, o: f'[database]\npath = "{str(s["db2"])[:-1]}\\u0062"\n')

    unset_db = "BRAIN_SENTINEL_DB is unset or empty"
    outside_msg = "is not under BRAIN_SENTINEL_ROOT"
    root_msg = "is unset, empty or not a brain-sentinels-* directory"
    exact_msg = "is not exactly what the sentinel script wrote"
    cases = [
        (CONTROL_ENV_TEST, "BRAIN_SENTINEL_DB unset, BRAIN_DB_PATH naming a decoy", drop("BRAIN_SENTINEL_DB"), unset_db),
        (CONTROL_ENV_TEST, "every BRAIN_SENTINEL_* set and consistent, pointing at a decoy outside BRAIN_SENTINEL_ROOT", outside_decoy, outside_msg),
        (CONTROL_ENV_TEST, "BRAIN_SENTINEL_ROOT unset", drop("BRAIN_SENTINEL_ROOT"), root_msg),
        (CONTROL_ENV_TEST, "BRAIN_SENTINEL_ROOT set to / (every path is under it, its name is not brain-sentinels-*)", root_is("/"), root_msg),
        (CONTROL_HOME_TEST, "BRAIN_SENTINEL_DB unset", drop("BRAIN_SENTINEL_DB"), unset_db),
        (CONTROL_HOME_TEST, "BRAIN_SENTINEL_HOME unset", drop("BRAIN_SENTINEL_HOME"), "is unset, empty or not the inherited HOME"),
        (CONTROL_HOME_TEST, "HOME a foreign home and BRAIN_SENTINEL_DB2 that home's database, so only HOME equality differs", foreign_home_and_db2, "is unset, empty or not the inherited HOME"),
        (CONTROL_HOME_TEST, "BRAIN_SENTINEL_DB2 unset", drop("BRAIN_SENTINEL_DB2"), "BRAIN_SENTINEL_DB2 is unset or empty"),
        (CONTROL_HOME_TEST, "BRAIN_SENTINEL_DB2 holding a backslash", backslash_db2, "holds a backslash"),
        (CONTROL_HOME_TEST, "only the brain.toml path differs: BRAIN_SENTINEL_DB2 names a foreign database", foreign_db2_only, exact_msg),
        (CONTROL_HOME_TEST, "a brain.toml with a [database] header inside a triple-quoted string", in_string, exact_msg),
        (CONTROL_HOME_TEST, "a brain.toml whose path holds an undecoded escape", escaped, exact_msg),
        (CONTROL_HOME_TEST, "every BRAIN_SENTINEL_* set and consistent, pointing at a decoy outside BRAIN_SENTINEL_ROOT", outside_decoy, outside_msg),
        (CONTROL_HOME_TEST, "BRAIN_SENTINEL_ROOT unset", drop("BRAIN_SENTINEL_ROOT"), root_msg),
        (CONTROL_HOME_TEST, "BRAIN_SENTINEL_ROOT set to / (every path is under it, its name is not brain-sentinels-*)", root_is("/"), root_msg),
        (CONTROL_HOME_TEST, "no BRAIN_SENTINEL_* set, HOME holding a brain.toml that names a decoy", drop("BRAIN_SENTINEL_DB", "BRAIN_SENTINEL_DB2", "BRAIN_SENTINEL_HOME", "BRAIN_SENTINEL_ROOT"), unset_db),
    ]
    # A decoy set that is NOT under the temporary directory, without touching the developer's home:
    # inside this repository's target/, which cargo already owns.
    target = ROOT / "target"
    if not target.is_dir():
        raise Apparatus(f"{target} is not a directory; no place for a decoy outside the temporary directory")
    with tempfile.TemporaryDirectory(prefix="brain-sentinels-outside-", dir=target) as out_dir:
        if Path(out_dir).resolve().is_relative_to(Path(tempfile.gettempdir()).resolve()):
            raise Apparatus(f"{out_dir} is under the temporary directory, so it cannot stand for a path outside it")
        outside = make_sentinels(Path(out_dir), "outside")
        for n, (test, what, tweak, message) in enumerate(cases):
            s, other = make_sentinels(base, f"refusal-{n}"), make_sentinels(base, f"refusal-{n}-other")
            before = (snapshot(s), snapshot(other), snapshot(outside))
            env = child_env(s)
            tweak(env, s, other, outside)
            r = run(control_cmd(test), env, capture=True)
            text = r.stdout + r.stderr
            if r.returncode == 0 or "1 failed;" not in r.stdout:
                raise Apparatus(f"refusal control ({what}): `{test}` did not fail (exit {r.returncode}), so it can write where it should refuse:\n{text}")
            if message not in text or "refusing to spawn anything" not in text:
                raise Apparatus(f"refusal control ({what}): `{test}` failed, but not with its refusal `{message}`; some other check or fault stopped it:\n{text}")
            if (snapshot(s), snapshot(other), snapshot(outside)) != before:
                raise Apparatus(f"refusal control ({what}): `{test}` refused but a decoy changed")
            print(f"check-test-sentinels: refusal control: {what}: refused with `{message}`, every decoy unchanged")


def main() -> int:
    sys.stdout.reconfigure(line_buffering=True)
    black_box = "--black-box" in sys.argv[1:]
    unknown = [a for a in sys.argv[1:] if a != "--black-box"]
    if unknown:
        print(f"check-test-sentinels: unknown arguments {unknown}", file=sys.stderr)
        return 2
    try:
        self_check()
        if run(GUARD_TEST).returncode != 0:
            print("check-test-sentinels: FAIL: the spawn guard's own test failed", file=sys.stderr)
            return 1
        if run(GUARD).returncode != 0:
            print("check-test-sentinels: FAIL: the spawn guard failed", file=sys.stderr)
            return 1
        if run(BUILD).returncode != 0:
            print("check-test-sentinels: FAIL: cargo build failed", file=sys.stderr)
            return 1
        with tempfile.TemporaryDirectory(prefix="brain-sentinels-") as tmp:
            base = Path(tmp)
            positive_control(base)
            refusal_controls(base)
            s = make_sentinels(base, "suite")
            before = snapshot(s)
            r = run(CARGO_TEST_BLACK_BOX if black_box else CARGO_TEST, child_env(s))
            moved = changed(before, snapshot(s))
            for name in moved:
                print(f"check-test-sentinels: FAIL: {name} changed during the run; a test reached a real brain database or directory without the spawn helper's scrub", file=sys.stderr)
            if r.returncode != 0:
                print(f"check-test-sentinels: FAIL: `{' '.join(CARGO_TEST_BLACK_BOX if black_box else CARGO_TEST)}` exited {r.returncode}", file=sys.stderr)
            if moved or r.returncode != 0:
                return 1
    except Apparatus as e:
        print(f"check-test-sentinels: APPARATUS: {e}", file=sys.stderr)
        return 2
    print("check-test-sentinels: ok: every sentinel unchanged; positive controls saw their seeded writes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
