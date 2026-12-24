//! Shared fixture helpers for the integration tests.
//!
//! Usage: add `mod common;` at the top of a test file.  Each fixture
//! function is `pub` so all importing test files have access.
// One merged test binary compiles this module once, so the helper-lint
// carve-out lives here, where the lints fire.
#![expect(
    clippy::unwrap_used,
    reason = "fixture helpers outside #[test] bodies aren't covered by clippy.toml's \
              allow-*-in-tests; a broken fixture should panic loudly at setup, \
              not swallow the error"
)]

use assert_cmd::Command;
use std::ops::{Deref, DerefMut};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------
// The shared spawn helper (R-30). Every `brain` process a test under
// `cmd/brain/tests/` spawns goes through this section, except those of
// `db_path_resolution_test.rs`, which sets HOME and `BRAIN_DB_PATH` at each of its spawns.
// `scripts/check-spawn-guard.py` fails when any other file
// refers to the binary by name or path.
//
// The scrub acts on the CHILD's environment only: HOME becomes a temporary directory and
// `BRAIN_DB_PATH` and `BRAIN_DOCS_ROOT` are removed from the child, so a developer's real
// configuration and database never reach a test. This process's own environment is never
// touched (`scripts/check-test-process-globals.py` forbids that). A test that wants one of
// the three sets it on the child afterwards, to a temporary path.
// ---------------------------------------------------------------------

/// The variables removed from every brain child's environment.
const SCRUBBED: [&str; 2] = ["BRAIN_DB_PATH", "BRAIN_DOCS_ROOT"];

/// A `brain` command whose HOME is a temporary directory that lives as long as the command.
/// It derefs to `assert_cmd::Command`, so a call site chains on it as it did on the bare command.
pub struct BrainCommand {
    cmd: Command,
    _home: tempfile::TempDir,
}

impl Deref for BrainCommand {
    type Target = Command;
    fn deref(&self) -> &Command {
        &self.cmd
    }
}

impl DerefMut for BrainCommand {
    fn deref_mut(&mut self) -> &mut Command {
        &mut self.cmd
    }
}

fn scrubbed(mut cmd: Command) -> BrainCommand {
    let home = tempfile::tempdir().unwrap();
    cmd.env("HOME", home.path());
    for var in SCRUBBED {
        cmd.env_remove(var);
    }
    BrainCommand { cmd, _home: home }
}

/// The `brain` binary cargo built for this test target, scrubbed (R-30).
pub fn brain_command() -> BrainCommand {
    scrubbed(Command::cargo_bin("brain").unwrap())
}

/// The path of the binary [`brain_command`] runs. Private: a raw path is a way around the scrub.
fn brain_program() -> std::ffi::OsString {
    Command::cargo_bin("brain")
        .unwrap()
        .get_program()
        .to_os_string()
}

/// The R-30 scrub on a `std::process::Command` that will run brain: HOME is `home` (a
/// temporary directory the caller owns) and the two variables are removed from the child.
fn scrub_std(cmd: &mut std::process::Command, home: &Path) {
    cmd.env("HOME", home);
    for var in SCRUBBED {
        cmd.env_remove(var);
    }
}

/// `brain` run by a shell that first runs `prelude` (for example, to remove its own working
/// directory), then `exec`s brain with the arguments the caller adds. Scrubbed with `home`.
pub fn brain_via_sh(prelude: &str, home: &Path) -> std::process::Command {
    let mut sh = std::process::Command::new("sh");
    scrub_std(&mut sh, home);
    sh.arg("-c")
        .arg(format!("{prelude} && exec \"$0\" \"$@\""))
        .arg(brain_program());
    sh
}

/// R-15: the harness fails, naming the path, when the binary it needs is missing or not
/// executable. It never skips.
pub fn locate(path: &Path) -> Result<PathBuf, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("seam-bearing binary {} is missing: {e}", path.display()))?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return Err(format!(
            "seam-bearing binary {} is not an executable file",
            path.display()
        ));
    }
    Ok(path.to_path_buf())
}

/// The binary these tests run must be the one cargo built for this test target. Compared
/// after resolving links (a temporary directory may sit under a symlink); the error names both.
pub fn same_binary(located: &Path, cargo_built: &Path) -> Result<(), String> {
    let resolve = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if resolve(located) == resolve(cargo_built) {
        return Ok(());
    }
    Err(format!(
        "the seam-bearing binary {} is not the binary cargo built for this test target, {}",
        located.display(),
        cargo_built.display()
    ))
}

/// The dev-profile binary of this workspace (`CARGO_TARGET_DIR` unset, as R-15 states), which
/// must also be the binary cargo built for this test target.
pub fn debug_brain() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let located = locate(&root.join("target/debug/brain")).unwrap();
    same_binary(&located, Path::new(env!("CARGO_BIN_EXE_brain"))).unwrap();
    located
}

/// [`brain_command`] for the dev-profile binary [`debug_brain`] names, the one that carries
/// the `BRAIN_INIT_TEST_SEAM` seams.
pub fn debug_brain_command() -> BrainCommand {
    scrubbed(Command::new(debug_brain()))
}

/// The dev-profile binary as a `std::process::Command`, scrubbed with the caller's `home`, for
/// a test that needs a `Child` (concurrent runs, piped output).
pub fn debug_brain_std_command(home: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(debug_brain());
    scrub_std(&mut cmd, home);
    cmd
}

// ---------------------------------------------------------------------
// `brain file` fixtures.
//
// ⛔ SANDBOX CONSTRAINT: every one of these builds and operates ONLY against
// a throwaway git repo inside a `tempfile::tempdir()`. NEVER point any of
// this at a real docs repository.
// `db_path` is placed INSIDE the same temp repo (`<repo>/puck.db`) as a
// self-contained fixture layout. `brain file` resolves nothing from it:
// `file_cmd` below builds its own throwaway `HOME` with an explicit
// `[file].root` config entry.
// ---------------------------------------------------------------------

/// Create the database at `db_path` with `brain init`, HOME pointed at its directory.
pub fn init_db(db_path: &str) {
    let out = brain_command()
        .env_remove("BRAIN_DB_PATH")
        .env_remove("BRAIN_DOCS_ROOT")
        .env("HOME", std::path::Path::new(db_path).parent().unwrap())
        .args(["--db", db_path, "init"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "fixture setup: brain init failed; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Build a throwaway git repo with an initialized `puck.db` inside it. Returns
/// `(TempDir, db_path)` — `db_path` is `<repo>/puck.db`.
pub fn init_brain_repo() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "user.email", "test@example.com"]);
    run(&["config", "user.name", "Test"]);
    run(&["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.path().join("README.md"), "seed\n").unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "seed"]);

    let db_path = dir.path().join("puck.db").to_str().unwrap().to_string();

    init_db(&db_path);

    (dir, db_path)
}

/// Invoke `brain --db <db_path> file <args...>` with `CLAUDE_CODE_SESSION_ID`
/// set to `session_id` in the CHILD process's environment only — this
/// process's own env is never touched, so parallel tests need no
/// `ENV_LOCK`.
///
/// ⛔ SANDBOX MECHANISM, not just a redundant safety net: `brain file`
/// resolves its root from `[file].root` in `~/.config/puck/brain.toml` ONLY —
/// no flag, no `BRAIN_DOCS_ROOT` env, no db-path-derived fallback of any kind
/// (see `brain_core::db::resolve_file_root`'s doc comment). An
/// `assert_cmd::Command` inherits the launching shell's environment by
/// default, so if this helper didn't override `HOME`, every one of these
/// tests would silently resolve against whatever `[file].root` the
/// DEVELOPER'S OWN real `~/.config/puck/brain.toml` happens to name —
/// exactly the sandbox escape this file's module doc warns against.
/// Building a throwaway `HOME` with a config naming the sandboxed repo as
/// `[file].root`, per call, pins the resolution structurally rather than by
/// luck. The returned `TempDir` lives only for the duration of this
/// synchronous call (dropped when the function returns, after `.output()`
/// has already blocked until the child exits) — nothing in `brain file`
/// itself needs `HOME` to persist past the call.
pub fn file_cmd(db_path: &str, session_id: &str, args: &[&str]) -> std::process::Output {
    // `--json` is load-bearing for both outcomes: tests parse stdout as JSON,
    // and success acks and errors are both compact by default.
    let mut full: Vec<&str> = vec!["--db", db_path, "--json", "file"];
    full.extend_from_slice(args);
    let sandbox_root = std::path::Path::new(db_path)
        .parent()
        .unwrap()
        .to_path_buf();

    let home = tempfile::tempdir().unwrap();
    let config_dir = home.path().join(".config/puck");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("brain.toml"),
        format!(
            "[database]\npath = \"unused-brain-file-resolves-independently\"\n\n\
             [file]\nroot = \"{}\"\n",
            sandbox_root.display()
        ),
    )
    .unwrap();

    brain_command()
        .args(&full)
        .env("BRAIN_DB_PATH", db_path)
        .env("HOME", home.path())
        .env("CLAUDE_CODE_SESSION_ID", session_id)
        .output()
        .unwrap()
}

/// Positive control, not an assumption: assert the CLI actually resolved
/// into the sandboxed temp repo before a test proceeds to do anything
/// destructive. Panics loudly (rather than silently trusting the sandbox)
/// if `worktree_path` is not inside `repo`.
pub fn assert_sandboxed(worktree_path: &str, repo: &std::path::Path) {
    let repo_canon = repo.canonicalize().unwrap();
    // `.unwrap()`, not `.expect(...)`, so this stays inside the
    // `clippy::unwrap_used` carve-out the consumers already declare, instead of
    // adding a second lint class (`clippy::expect_used`).
    let wt = std::path::Path::new(worktree_path).canonicalize().unwrap();
    assert!(
        wt.starts_with(&repo_canon),
        "SAFETY: worktree path {worktree_path} is not inside the sandboxed temp repo {}; \
         refusing to proceed",
        repo.display()
    );
}

/// The statements of the committed `migrations/base-schema.sql`, in file order.
pub fn base_schema_statements() -> Vec<String> {
    let file =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations/base-schema.sql");
    std::fs::read_to_string(file)
        .unwrap()
        .split(";\n\n")
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// R-16: `sqlite_master` text of the database equals the committed statements, text
/// for text; the only extra entry allowed is `sqlite_sequence`.
pub fn assert_schema_matches_base(db: &std::path::Path) {
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let mut got: Vec<String> = conn
        .prepare(
            "SELECT sql FROM sqlite_master WHERE sql IS NOT NULL AND name <> 'sqlite_sequence'",
        )
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut want = base_schema_statements();
    assert_eq!(want.len(), 17);
    got.sort();
    want.sort();
    assert_eq!(got, want, "schema text");
}

/// R-16: the ledger holds exactly version 31, "base schema" (named here, not
/// read from `init`'s own declaration).
pub fn assert_ledger_is_kept(db: &std::path::Path) {
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let got: Vec<(i64, String)> = conn
        .prepare("SELECT version, description FROM schema_migrations ORDER BY version")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(got, [(31, "base schema".to_string())], "ledger");
}

/// The schema and the ledger together.
pub fn assert_meets_fd1(db: &std::path::Path) {
    assert_schema_matches_base(db);
    assert_ledger_is_kept(db);
}

/// Run `git` in a fixture repository with nothing of the host's git configuration reaching it:
/// HOME is a fresh temporary directory, system and global configuration are
/// off, and every variable that redirects git's repository, index, objects or configuration is
/// removed. A fixture therefore owns its identity (set with `git config` in the repository), and
/// the call asserts the command succeeded. Returns stdout.
pub fn fixture_git(repo: &std::path::Path, args: &[&str]) -> String {
    let home = tempfile::tempdir().unwrap();
    let mut cmd = std::process::Command::new("git");
    cmd.current_dir(repo)
        .args(args)
        .env("HOME", home.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_CONFIG_COUNT",
        "XDG_CONFIG_HOME",
    ] {
        cmd.env_remove(var);
    }
    // `GIT_CONFIG_KEY_<n>` and `GIT_CONFIG_VALUE_<n>` act only through GIT_CONFIG_COUNT, removed
    // above; removing the first few as well keeps the scrub explicit.
    for n in 0..8 {
        cmd.env_remove(format!("GIT_CONFIG_KEY_{n}"))
            .env_remove(format!("GIT_CONFIG_VALUE_{n}"));
    }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}
