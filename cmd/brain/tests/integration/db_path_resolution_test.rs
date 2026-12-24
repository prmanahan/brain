// `clippy.toml`'s `allow-unwrap-in-tests` only reaches code inside `#[test]`
// fn bodies (see `search_test.rs`'s identical header). `brain_cmd` and
// `create_tasks_db` are fixture helpers called FROM tests, not tests
// themselves, so they still trip `unwrap_used` under `--all-targets -D
// warnings`. `expect` not `allow`, so this leaves the gate automatically if
// clippy's test-detection ever widens to cover helpers too.
#![expect(
    clippy::unwrap_used,
    reason = "fixture helpers outside #[test] bodies aren't covered by clippy.toml's allow-unwrap-in-tests; a broken fixture should panic loudly at setup, not swallow the error"
)]

//! Integration tests for `brain` resolving its db path.
//!
//! Config resolves at exactly `~/.config/puck/brain.toml`. No
//! upward walk from cwd, no fallback. Missing/unreadable/malformed config
//! is a hard error naming the path tried.
//!
//! These drive the real compiled `brain` binary (never a live database —
//! `$HOME` is redirected to a temp dir on every test), through the CLI and
//! not through calling library functions directly.

use assert_cmd::Command;

fn brain_cmd() -> Command {
    Command::cargo_bin("brain").unwrap()
}

/// Minimal `tasks` table — matches `search_test.rs::setup_test_db`, which is
/// the columns `task_list`'s `SELECT` names plus `repo_id` (`task_create`
/// inserts it unconditionally). Also carries an empty `repos` table:
/// `task_list` LEFT JOINs `repos`, and SQLite validates that table
/// reference when the query is prepared regardless of whether any row in
/// this fixture ever sets `repo_id` — omitting it is `no such table`, not an
/// empty result.
fn create_tasks_db(path: &std::path::Path) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE tasks (
             id INTEGER PRIMARY KEY, parent_id INTEGER, title TEXT NOT NULL,
             description TEXT, status TEXT NOT NULL DEFAULT 'open', priority TEXT,
             assigned_to TEXT, created_by TEXT NOT NULL, due_date TEXT,
             created_at TEXT NOT NULL DEFAULT (datetime('now')),
             updated_at TEXT NOT NULL DEFAULT (datetime('now')),
             completed_at TEXT, project_id INTEGER,
             repo_id INTEGER
         );
         CREATE TABLE repos (
             id INTEGER PRIMARY KEY,
             name TEXT NOT NULL
         );",
    )
    .unwrap();
}

/// ⛔ A cwd containing `vault/`, with no config resolvable anywhere, must not
/// fall back to a relative `./vault/puck.db`: opening that with create would
/// make an empty database, and a write against it would report success. That
/// is a data-loss shape, not an ergonomics one.
#[test]
fn no_config_and_vault_dir_present_errors_and_creates_no_database() {
    let home = tempfile::tempdir().unwrap(); // no .config/puck/brain.toml
    let cwd = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(cwd.path().join("vault")).unwrap();

    let output = brain_cmd()
        .env_remove("BRAIN_DB_PATH")
        .env("HOME", home.path())
        .current_dir(cwd.path())
        .args(["task", "list"])
        .output()
        .unwrap();

    assert!(
        !output.status.success(),
        "expected brain to fail with no resolvable config; stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected_path = home
        .path()
        .join(".config/puck/brain.toml")
        .display()
        .to_string();
    assert!(
        stdout.contains(&expected_path),
        "error should name the expected config path {expected_path}; got {stdout}"
    );

    assert!(
        !cwd.path().join("vault/puck.db").exists(),
        "brain must not silently create vault/puck.db when config resolution fails"
    );
}

/// Positive control on the zero above: the new fixed location, once
/// populated, resolves and opens successfully — proves the assertion above
/// is catching a real absence, not a broken test apparatus that would
/// reject any config.
#[test]
fn config_present_at_new_location_resolves_and_opens() {
    let home = tempfile::tempdir().unwrap();
    let config_dir = home.path().join(".config/puck");
    std::fs::create_dir_all(&config_dir).unwrap();

    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("test.db");
    create_tasks_db(&db_path);

    std::fs::write(
        config_dir.join("brain.toml"),
        format!("[database]\npath = \"{}\"\n", db_path.display()),
    )
    .unwrap();

    let output = brain_cmd()
        .env_remove("BRAIN_DB_PATH")
        .env("HOME", home.path())
        .current_dir(db_dir.path())
        .args(["task", "list"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "expected brain to resolve the new config location; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The explicit `--db` flag still wins over config resolution entirely,
/// even when no config is resolvable: only the fallback is refused, not the
/// overrides.
#[test]
fn explicit_db_flag_wins_even_with_no_config() {
    let home = tempfile::tempdir().unwrap(); // no .config/puck/brain.toml
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("explicit.db");
    create_tasks_db(&db_path);

    let output = brain_cmd()
        .env_remove("BRAIN_DB_PATH")
        .env("HOME", home.path())
        .args(["--db", db_path.to_str().unwrap(), "task", "list"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "explicit --db must win even with no resolvable config; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// `BRAIN_DB_PATH` still wins over config resolution, ranking below the
/// explicit flag and above the config file.
#[test]
fn env_var_wins_over_missing_config() {
    let home = tempfile::tempdir().unwrap(); // no .config/puck/brain.toml
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("env.db");
    create_tasks_db(&db_path);

    let output = brain_cmd()
        .env("HOME", home.path())
        .env("BRAIN_DB_PATH", db_path.to_str().unwrap())
        .args(["task", "list"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "BRAIN_DB_PATH must win over a missing config; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
