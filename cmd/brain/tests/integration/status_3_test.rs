// Fixture helpers sit outside `#[test]` bodies, so clippy.toml's allow-unwrap-in-tests does not
// reach them; a broken fixture should panic at setup (same carve-out as `init_test.rs`).
#![expect(
    clippy::unwrap_used,
    reason = "fixture helpers outside #[test] bodies aren't covered by clippy.toml's allow-*-in-tests"
)]

//! Only `init` creates: exit status 3 (spec R-18 to R-23, R-54, R-56).
//! Each test drives the built `brain` binary against a temporary HOME and temporary directories.
//! No environment is set on the test process: `BRAIN_DB_PATH`, `BRAIN_DOCS_ROOT`,
//! `CLAUDE_CODE_SESSION_ID` and `XDG_CONFIG_HOME` are removed from every child and set on it
//! only where a case names them, so a developer's own database is never reached.

use super::common::{brain_command, brain_via_sh};
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use super::common::fixture_git;

/// A session id the session-id rule accepts (non-empty, no `/`, no `..`, no whitespace).
const SESSION: &str = "t8-status-3-session";

/// What `--db <copy> task list` gives on a SQLite file whose only table is
/// unrelated: exit 1, `DATABASE_ERROR` ("no such table: tasks"). Held as
/// constants (R-56), not recomputed from the code under test.
const UNRELATED_STATUS: i32 = 1;
const UNRELATED_CODE: &str = "DATABASE_ERROR";

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn json_stdout(&self) -> Value {
        let parsed = serde_json::from_str(&self.stdout);
        assert!(parsed.is_ok(), "stdout is not JSON: {:?}", self.stdout);
        parsed.unwrap()
    }
    fn json_stderr(&self) -> Value {
        let parsed = serde_json::from_str(&self.stderr);
        assert!(parsed.is_ok(), "stderr is not JSON: {:?}", self.stderr);
        parsed.unwrap()
    }
}

/// The environment of one child run.
struct Ctx<'a> {
    home: &'a Path,
    cwd: &'a Path,
    session: Option<&'a str>,
    db_env: Option<&'a str>,
}

fn run(ctx: &Ctx<'_>, args: &[&str]) -> Run {
    run_env(ctx, args, None)
}

/// [`run`] with `XDG_CONFIG_HOME` set on the child (R-54's case); removed when `None`.
fn run_env(ctx: &Ctx<'_>, args: &[&str], xdg: Option<&Path>) -> Run {
    let mut cmd = brain_command();
    cmd.env_remove("BRAIN_DB_PATH")
        .env_remove("BRAIN_DOCS_ROOT")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", ctx.home)
        .current_dir(ctx.cwd)
        .timeout(Duration::from_secs(60))
        .args(args);
    if let Some(s) = ctx.session {
        cmd.env("CLAUDE_CODE_SESSION_ID", s);
    }
    if let Some(p) = ctx.db_env {
        cmd.env("BRAIN_DB_PATH", p);
    }
    if let Some(x) = xdg {
        cmd.env("XDG_CONFIG_HOME", x);
    }
    let out = cmd.output().unwrap();
    Run {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8(out.stdout).unwrap(),
        stderr: String::from_utf8(out.stderr).unwrap(),
    }
}

/// A bare run: temporary HOME with no configuration, no session, no environment database.
fn bare(cwd: &Path, args: &[&str]) -> Run {
    let home = tempfile::tempdir().unwrap();
    run(
        &Ctx {
            home: home.path(),
            cwd,
            session: None,
            db_env: None,
        },
        args,
    )
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn write_toml(home: &Path, db_path: Option<&str>, file_root: Option<&Path>) {
    let dir = home.join(".config/puck");
    std::fs::create_dir_all(&dir).unwrap();
    let mut text = String::new();
    if let Some(p) = db_path {
        text.push_str(&format!("[database]\npath = \"{p}\"\n"));
    }
    if let Some(r) = file_root {
        text.push_str(&format!("[file]\nroot = \"{}\"\n", r.display()));
    }
    std::fs::write(dir.join("brain.toml"), text).unwrap();
}

fn git_repo(dir: &Path) {
    fixture_git(dir, &["init", "-q"]);
}

/// A brain database `init` created at `dir/name`, with one task titled `marker`.
fn init_db_with_marker(dir: &Path, name: &str, marker: &str) {
    let home = tempfile::tempdir().unwrap();
    let ctx = Ctx {
        home: home.path(),
        cwd: dir,
        session: None,
        db_env: None,
    };
    let init = run(&ctx, &["--db", name, "init"]);
    assert_eq!(init.code, 0, "{}", init.stderr);
    let made = run(&ctx, &["--db", name, "task", "create", "--title", marker]);
    assert_eq!(made.code, 0, "{}", made.stdout);
}

// ─── R-18: no create flag, no URI decoding ───────────────────────────────────────────

// R-18: `file:missing.db?mode=rwc` is a name, not a URI, and nothing creates it.
#[test]
fn a_uri_with_create_mode_names_a_missing_file_and_creates_nothing() {
    // Given an empty directory
    let dir = tempfile::tempdir().unwrap();
    // When `brain --db 'file:missing.db?mode=rwc' task list` runs there
    let r = bare(
        dir.path(),
        &["--db", "file:missing.db?mode=rwc", "task", "list"],
    );
    // Then it exits 3 and the directory is still empty
    assert_eq!(r.code, 3, "stdout: {}", r.stdout);
    assert_eq!(entries(dir.path()), Vec::<String>::new());
}

// R-18: `:memory:` is the file `./:memory:`, which does not exist.
#[test]
fn the_memory_name_is_a_missing_file_not_an_in_memory_database() {
    // Given a directory with no entry named `:memory:`
    let dir = tempfile::tempdir().unwrap();
    // When `brain --db :memory: task list` runs there
    let r = bare(dir.path(), &["--db", ":memory:", "task", "list"]);
    // Then it exits 3 and no `:memory:` entry appears
    assert_eq!(r.code, 3, "stdout: {}", r.stdout);
    assert_eq!(entries(dir.path()), Vec::<String>::new());
}

// R-18 property: whatever the spelling (URI prefixes, query and fragment suffixes, percent
// escapes, the memory names), a name with no directory entry exits 3 and creates nothing.
#[test]
fn no_spelling_of_a_missing_name_is_decoded_or_created() {
    let prefixes = ["", "file:", "file:///", "./file:", "../"];
    let stems = ["m", ":memory:", "a%2Fb", "x.db"];
    let suffixes = [
        "",
        "?mode=rwc",
        "?mode=memory&cache=shared",
        "#frag",
        "?nolock=1",
    ];
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    for p in prefixes {
        for s in stems {
            for x in suffixes {
                let name = format!("{p}{s}{x}");
                let r = bare(&work, &["--db", &name, "task", "list"]);
                assert_eq!(r.code, 3, "{name:?}: stdout {}", r.stdout);
                assert_eq!(entries(&work), Vec::<String>::new(), "{name:?}");
                assert_eq!(entries(dir.path()), vec!["work".to_string()], "{name:?}");
            }
        }
    }
}

/// A rollback-journal brain database holding a task titled `marker`, stored under the literal
/// relative name `file:x.db?nolock=1` in a fresh directory. No file named `x.db` exists.
fn literal_uri_named_database(marker: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    init_db_with_marker(dir.path(), "a.db", marker);
    {
        let conn = rusqlite::Connection::open(dir.path().join("a.db")).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "delete");
        conn.close().unwrap();
    }
    std::fs::rename(
        dir.path().join("a.db"),
        dir.path().join("file:x.db?nolock=1"),
    )
    .unwrap();
    assert_eq!(entries(dir.path()), vec!["file:x.db?nolock=1".to_string()]);
    dir
}

// R-18: in one directory, a rollback-journal brain database under the literal
// name `file:x.db?nolock=1` with a marker task, and a byte-identical `twin.db`. The same command
// on each exits 0 and prints the marker; afterwards the literal file is byte-equal to the twin
// and the directory holds exactly those two entries. A URI-decoded open would create `x.db` and
// leave the literal file untouched.
#[test]
fn a_file_uri_shaped_name_is_handled_like_an_ordinary_name() {
    // Given the literal-named database and a byte-identical twin in the same directory
    let dir = literal_uri_named_database("t8-marker-twin");
    let literal = dir.path().join("file:x.db?nolock=1");
    let twin = dir.path().join("twin.db");
    std::fs::copy(&literal, &twin).unwrap();
    assert_eq!(
        std::fs::read(&literal).unwrap(),
        std::fs::read(&twin).unwrap()
    );
    // When `task list` runs on the literal name and then on the twin
    let a = bare(dir.path(), &["--db", "file:x.db?nolock=1", "task", "list"]);
    let b = bare(dir.path(), &["--db", "twin.db", "task", "list"]);
    // Then each exits 0 and prints the marker
    assert_eq!(a.code, 0, "{}", a.stdout);
    assert_eq!(b.code, 0, "{}", b.stdout);
    assert!(a.stdout.contains("t8-marker-twin"), "{}", a.stdout);
    assert!(b.stdout.contains("t8-marker-twin"), "{}", b.stdout);
    // And the literal file is byte-equal to the twin, with exactly those two entries
    assert!(
        std::fs::read(&literal).unwrap() == std::fs::read(&twin).unwrap(),
        "the literal file differs from twin.db"
    );
    assert_eq!(
        entries(dir.path()),
        vec!["file:x.db?nolock=1".to_string(), "twin.db".to_string()]
    );
}

// ─── R-19: absence is the first decision; only NotFound is status 3 ────────────────────────

// R-19: a dangling symlink has an entry, so it is not absent: exit 1 CONNECTION_FAILED,
// the link's target is not created, the directory is unchanged.
#[test]
fn a_dangling_symlink_is_a_connection_failure_and_its_target_is_not_created() {
    let dir = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(dir.path().join("nowhere.db"), dir.path().join("link.db")).unwrap();
    let before = entries(dir.path());
    let r = bare(dir.path(), &["--json", "--db", "link.db", "task", "list"]);
    assert_eq!(r.code, 1, "stdout: {}", r.stdout);
    let v = r.json_stdout();
    assert_eq!(v["code"], "CONNECTION_FAILED");
    // R-19: the detail names the path and the operating-system error.
    let detail = v["detail"].as_str().unwrap();
    assert!(detail.contains("link.db"), "{detail}");
    assert!(detail.contains("No such file or directory"), "{detail}");
    assert_eq!(r.stderr, "");
    assert_eq!(entries(dir.path()), before);
    assert!(!dir.path().join("nowhere.db").exists());
}

// R-19: a directory at the path has an entry: exit 1 CONNECTION_FAILED.
#[test]
fn a_directory_at_the_path_is_a_connection_failure() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("d.db")).unwrap();
    let r = bare(dir.path(), &["--json", "--db", "d.db", "task", "list"]);
    assert_eq!(r.code, 1, "stdout: {}", r.stdout);
    let v = r.json_stdout();
    assert_eq!(v["code"], "CONNECTION_FAILED");
    // R-19: the detail names the path and the operating-system error.
    let detail = v["detail"].as_str().unwrap();
    assert!(detail.contains("d.db"), "{detail}");
    assert!(detail.contains("Is a directory"), "{detail}");
    assert_eq!(entries(dir.path()), vec!["d.db".to_string()]);
}

// R-19: an `lstat` error that is not NotFound (permission denied on the parent) is a
// failure, never "absent". Reported skipped under euid 0 only (R-19).
#[test]
fn an_lstat_permission_error_is_a_connection_failure_not_absence() {
    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let euid = std::process::Command::new("id").arg("-u").output().unwrap();
    let is_root = String::from_utf8(euid.stdout).unwrap().trim() == "0";
    let denied = std::fs::read_dir(&locked).is_err();
    // Mode 000 must deny a non-root user: not denied there is a broken fixture, a failure.
    let r = if is_root {
        None
    } else {
        assert!(denied, "mode 000 did not deny a non-root user");
        Some(bare(
            dir.path(),
            &["--json", "--db", "locked/x.db", "task", "list"],
        ))
    };
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    let Some(r) = r else {
        eprintln!("SKIPPED: euid 0, where mode 000 does not deny");
        return;
    };
    assert_eq!(r.code, 1, "stdout: {}", r.stdout);
    let v = r.json_stdout();
    assert_eq!(v["code"], "CONNECTION_FAILED");
    assert!(
        v["detail"].as_str().unwrap().contains("locked/x.db"),
        "detail names the path: {v}"
    );
}

// R-19: a parent that is a regular file is an lstat error (not NotFound): exit 1.
#[test]
fn a_regular_file_as_the_parent_is_a_connection_failure() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("f"), b"x").unwrap();
    let r = bare(dir.path(), &["--json", "--db", "f/x.db", "task", "list"]);
    assert_eq!(r.code, 1, "stdout: {}", r.stdout);
    assert_eq!(r.json_stdout()["code"], "CONNECTION_FAILED");
    assert_eq!(entries(dir.path()), vec!["f".to_string()]);
}

// R-19 (order): absence is decided before anything else, so a working directory that has been
// removed does not turn a missing ABSOLUTE path into an exit-1 failure.
#[test]
fn a_removed_working_directory_does_not_hide_a_missing_absolute_path() {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.db");
    // The shell removes its own working directory, then replaces itself with `brain`.
    let out = brain_via_sh("mkdir gone && cd gone && rmdir ../gone", home.path())
        .args(["--json", "--db"])
        .arg(&missing)
        .args(["task", "list"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(3), "stdout: {stdout}");
    let v: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["code"], "DATABASE_NOT_FOUND");
    assert!(out.stderr.is_empty());
}

// R-19: a dangling symlink as a parent component has an entry, so the parent "exists" as far as
// the detail goes: status 3 still (lstat of the path says NotFound), with the plain "run
// `brain init`" detail and no "create the directory" advice.
#[test]
fn a_dangling_symlink_parent_is_status_3_with_the_plain_detail() {
    let dir = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(dir.path().join("nowhere"), dir.path().join("link")).unwrap();
    let r = bare(dir.path(), &["--json", "--db", "link/x.db", "task", "list"]);
    assert_eq!(r.code, 3, "stdout: {}", r.stdout);
    let v = r.json_stdout();
    assert_eq!(v["code"], "DATABASE_NOT_FOUND");
    let detail = v["detail"].as_str().unwrap();
    assert!(detail.contains("brain init"), "{detail}");
    assert!(!detail.contains("does not exist"), "{detail}");
    assert_eq!(entries(dir.path()), vec!["link".to_string()]);
}

// R-19 / R-21: a missing parent directory is NotFound: exit 3, and the detail names the
// directory to create before `brain init`.
#[test]
fn a_missing_parent_directory_is_status_3_and_names_the_directory() {
    let dir = tempfile::tempdir().unwrap();
    let missing_dir = dir.path().join("nodir");
    let db = missing_dir.join("x.db");
    let db_s = db.to_str().unwrap();
    let r = bare(dir.path(), &["--json", "--db", db_s, "task", "list"]);
    assert_eq!(r.code, 3, "stdout: {}", r.stdout);
    let v = r.json_stdout();
    assert_eq!(v["code"], "DATABASE_NOT_FOUND");
    let detail = v["detail"].as_str().unwrap();
    assert!(detail.contains(missing_dir.to_str().unwrap()), "{detail}");
    assert!(detail.contains("brain init"), "{detail}");
    assert_eq!(r.stderr, "");
    assert_eq!(entries(dir.path()), Vec::<String>::new());
}

// R-19: an empty resolved path is CONFIG_ERROR (exit 1) before any lstat, and the detail names
// the source that supplied it.
#[test]
fn an_empty_path_is_a_config_error_naming_its_source() {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let ctx = |db_env| Ctx {
        home: home.path(),
        cwd: dir.path(),
        session: None,
        db_env,
    };
    // from --db
    let r = run(&ctx(None), &["--json", "--db", "", "task", "list"]);
    assert_eq!(r.code, 1, "stdout: {}", r.stdout);
    let v = r.json_stdout();
    assert_eq!(v["code"], "CONFIG_ERROR");
    assert!(v["detail"].as_str().unwrap().contains("--db"), "{v}");
    // from BRAIN_DB_PATH
    let r = run(&ctx(Some("")), &["--json", "task", "list"]);
    assert_eq!(r.code, 1, "stdout: {}", r.stdout);
    let v = r.json_stdout();
    assert_eq!(v["code"], "CONFIG_ERROR");
    assert!(
        v["detail"].as_str().unwrap().contains("BRAIN_DB_PATH"),
        "{v}"
    );
    // from brain.toml
    write_toml(home.path(), Some(""), None);
    let r = run(&ctx(None), &["--json", "task", "list"]);
    assert_eq!(r.code, 1, "stdout: {}", r.stdout);
    let v = r.json_stdout();
    assert_eq!(v["code"], "CONFIG_ERROR");
    let toml = home.path().join(".config/puck/brain.toml");
    assert!(
        v["detail"]
            .as_str()
            .unwrap()
            .contains(toml.to_str().unwrap()),
        "{v}"
    );
    assert_eq!(entries(dir.path()), Vec::<String>::new());
}

// R-19: a help or version request resolves no path: exit 0, empty stderr, nothing created,
// whatever the database state.
#[test]
fn help_and_version_resolve_no_database_path() {
    let dir = tempfile::tempdir().unwrap();
    for argv in [
        vec!["--db", "missing.db", "--help"],
        vec!["--db", "missing.db", "help", "task"],
        vec!["--db", "missing.db", "task", "list", "--help"],
        vec!["--db", "missing.db", "--version"],
    ] {
        let r = bare(dir.path(), &argv);
        assert_eq!(r.code, 0, "{argv:?}: {}", r.stderr);
        assert_eq!(r.stderr, "", "{argv:?}");
        assert_eq!(entries(dir.path()), Vec::<String>::new(), "{argv:?}");
    }
}

// ─── R-20, R-54: path resolution is unchanged ──────────────────────────────────────────────

// R-20 / Scenario: declined setup: no `--db`, no `BRAIN_DB_PATH`, no `brain.toml` is
// `CONFIG_ERROR` on stdout with exit 1, never status 3.
#[test]
fn no_configuration_is_a_config_error_not_status_3() {
    let dir = tempfile::tempdir().unwrap();
    let r = bare(dir.path(), &["--json", "task", "list"]);
    assert_eq!(r.code, 1, "stdout: {}", r.stdout);
    assert_eq!(r.json_stdout()["code"], "CONFIG_ERROR");
    assert_eq!(r.stderr, "");
}

// R-54: no database path comes from `$HOME/.puck/brain.toml` or `$XDG_CONFIG_HOME/puck/brain.toml`.
#[test]
fn the_database_path_has_no_other_source_than_the_three() {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let db = dir.path().join("elsewhere.db");
    let toml = format!("[database]\npath = \"{}\"\n", db.display());
    std::fs::create_dir_all(home.path().join(".puck")).unwrap();
    std::fs::write(home.path().join(".puck/brain.toml"), &toml).unwrap();
    std::fs::create_dir_all(xdg.path().join("puck")).unwrap();
    std::fs::write(xdg.path().join("puck/brain.toml"), &toml).unwrap();
    for (argv, on_stderr) in [
        (vec!["--json", "task", "list"], false),
        (vec!["--json", "init"], true),
    ] {
        let r = run_env(
            &Ctx {
                home: home.path(),
                cwd: dir.path(),
                session: None,
                db_env: None,
            },
            &argv,
            Some(xdg.path()),
        );
        assert_eq!(r.code, 1, "{argv:?}: {}{}", r.stdout, r.stderr);
        let v = if on_stderr {
            r.json_stderr()
        } else {
            r.json_stdout()
        };
        assert_eq!(v["code"], "CONFIG_ERROR", "{argv:?}");
    }
    assert!(!db.exists());
}

// ─── R-21: stream, form, usage errors ──────────────────────────────────────────────────────

// R-21 / Scenario: configured but missing database: `brain.toml` names a missing path and has
// no `[file]` section, the session id is unset, and `carrier get` still exits 3.
#[test]
fn a_configured_but_missing_database_is_status_3_before_any_other_precondition() {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let db = dir.path().join("configured.db");
    write_toml(home.path(), Some(db.to_str().unwrap()), None);
    let r = run(
        &Ctx {
            home: home.path(),
            cwd: dir.path(),
            session: None,
            db_env: None,
        },
        &["--json", "carrier", "get"],
    );
    assert_eq!(r.code, 3, "stdout: {}", r.stdout);
    assert_eq!(r.stderr, "");
    let v = r.json_stdout();
    assert_eq!(v["code"], "DATABASE_NOT_FOUND");
    let detail = v["detail"].as_str().unwrap();
    assert!(detail.contains(db.to_str().unwrap()), "{detail}");
    assert!(detail.contains("brain init"), "{detail}");
    assert_eq!(entries(dir.path()), Vec::<String>::new());
}

// R-21: a clap usage error exits 2 whatever the database state (missing, or present).
#[test]
fn a_usage_error_exits_2_whether_or_not_the_database_exists() {
    let dir = tempfile::tempdir().unwrap();
    let missing = bare(dir.path(), &["--db", "missing.db", "task", "bogus"]);
    assert_eq!(missing.code, 2, "stdout: {}", missing.stdout);
    assert_eq!(entries(dir.path()), Vec::<String>::new());
    init_db_with_marker(dir.path(), "here.db", "t8-usage");
    let present = bare(dir.path(), &["--db", "here.db", "task", "bogus"]);
    assert_eq!(present.code, 2, "stdout: {}", present.stdout);
}

// ─── R-22: after-help ──────────────────────────────────────────────────────────────────────

// R-22: `brain --help` lists statuses 0, 1, 2 and 3, one line each, and the line for 3 names
// `DATABASE_NOT_FOUND`.
#[test]
fn help_documents_exit_statuses_0_to_3() {
    let dir = tempfile::tempdir().unwrap();
    let r = bare(dir.path(), &["--help"]);
    assert_eq!(r.code, 0);
    let lines: Vec<&str> = r.stdout.lines().map(str::trim).collect();
    for status in ["0", "1", "2", "3"] {
        let found: Vec<&&str> = lines
            .iter()
            .filter(|l| l.split_whitespace().next() == Some(status))
            .collect();
        assert_eq!(found.len(), 1, "one line for status {status}: {}", r.stdout);
    }
    let three = lines
        .iter()
        .find(|l| l.split_whitespace().next() == Some("3"))
        .unwrap();
    assert!(three.contains("DATABASE_NOT_FOUND"), "{three}");
}

// ─── R-23: every top-level command, both precondition states, three path sources ───────────

#[derive(Clone, Copy, Debug)]
enum State {
    /// HOME's `brain.toml` names an existing git repository as `[file].root`, and the session
    /// id is valid.
    EveryPreconditionMet,
    /// No session id and no `[file].root`.
    NoPreconditionMet,
}

#[derive(Clone, Copy, Debug)]
enum Source {
    Flag,
    Env,
    Toml,
}

// R-23: for each argv of the table, a missing path in an existing directory is status 3
// with the path and `brain init` on stdout, stderr empty and the directory unchanged, in both
// forms, both states and from each of the three sources.
#[test]
fn every_top_level_command_exits_3_on_a_missing_database() {
    let table: [&[&str]; 8] = [
        &["task", "list"],
        &["activity", "list"],
        &["project", "list"],
        &["repo", "list"],
        &["carrier", "root", "list"],
        &["search", "x"],
        &["file", "begin", "--message", "m"],
        &["migrate"],
    ];
    let repo = tempfile::tempdir().unwrap();
    git_repo(repo.path());
    for state in [State::EveryPreconditionMet, State::NoPreconditionMet] {
        for source in [Source::Flag, Source::Env, Source::Toml] {
            let dir = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            let db = dir.path().join("missing.db");
            let db_s = db.to_str().unwrap();
            let file_root = match state {
                State::EveryPreconditionMet => Some(repo.path()),
                State::NoPreconditionMet => None,
            };
            write_toml(
                home.path(),
                matches!(source, Source::Toml).then_some(db_s),
                file_root,
            );
            if !matches!(source, Source::Toml) && file_root.is_none() {
                // no brain.toml at all
                std::fs::remove_file(home.path().join(".config/puck/brain.toml")).unwrap();
            }
            let ctx = Ctx {
                home: home.path(),
                cwd: dir.path(),
                session: matches!(state, State::EveryPreconditionMet).then_some(SESSION),
                db_env: matches!(source, Source::Env).then_some(db_s),
            };
            for argv in table {
                for json in [false, true] {
                    let mut args: Vec<&str> = Vec::new();
                    if json {
                        args.push("--json");
                    }
                    if matches!(source, Source::Flag) {
                        args.extend(["--db", db_s]);
                    }
                    args.extend(argv);
                    let what = format!("{state:?} {source:?} {args:?}");
                    let r = run(&ctx, &args);
                    assert_eq!(r.code, 3, "{what}: stdout {}", r.stdout);
                    assert_eq!(r.stderr, "", "{what}");
                    assert!(r.stdout.contains(db_s), "{what}: {}", r.stdout);
                    assert!(r.stdout.contains("brain init"), "{what}: {}", r.stdout);
                    assert_eq!(entries(dir.path()), Vec::<String>::new(), "{what}");
                    if json {
                        assert_eq!(r.json_stdout()["code"], "DATABASE_NOT_FOUND", "{what}");
                    }
                }
            }
        }
    }
}

// ─── R-56: no new refusal of a non-brain database ──────────────────────────────────────────

// R-56: on a SQLite file with one unrelated table, `task list` fails with its
// own query's status and code, and none of the `init` codes.
#[test]
fn an_unrelated_sqlite_file_gets_the_reference_status_and_code() {
    let dir = tempfile::tempdir().unwrap();
    {
        let conn = rusqlite::Connection::open(dir.path().join("u.db")).unwrap();
        conn.execute_batch("CREATE TABLE unrelated(a INTEGER);")
            .unwrap();
        conn.close().unwrap();
    }
    let r = bare(dir.path(), &["--json", "--db", "u.db", "task", "list"]);
    assert_eq!(r.code, UNRELATED_STATUS, "stdout: {}", r.stdout);
    assert_eq!(r.json_stdout()["code"], UNRELATED_CODE);
    for introduced in ["DATABASE_NOT_FOUND", "INIT_BEHIND", "INIT_REFUSED"] {
        assert!(!r.stdout.contains(introduced), "{}", r.stdout);
    }
}
