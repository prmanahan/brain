// ─── Test-helper lint carve-out ──────────────────────────────────────────
// The root clippy.toml gives test code a looser bar (allow-unwrap-in-tests and
// friends), but that only reaches code inside `#[test]` functions. Helpers such
// as `fn setup()` are not covered. `expect` not `allow`, so each entry leaves
// the gate when its last use does.
#![expect(
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers outside #[test] bodies aren't covered by clippy.toml's allow-*-in-tests"
)]

use super::common::{brain_command, init_db};

fn setup_test_db() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db").to_str().unwrap().to_string();

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // The same CHECK clauses as the base schema's `tasks` table. A fixture
    // without them is laxer than the real schema, and drift between a Rust enum
    // and the database CHECK could not fail here.
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE tasks (
             id INTEGER PRIMARY KEY, parent_id INTEGER, title TEXT NOT NULL,
             description TEXT,
             status TEXT NOT NULL DEFAULT 'open'
                 CHECK(status IN ('open','in_progress','blocked','done','cancelled','backlog')),
             priority TEXT
                 CHECK(priority IN ('low','medium','high','urgent')),
             assigned_to TEXT, created_by TEXT NOT NULL, due_date TEXT,
             created_at TEXT NOT NULL DEFAULT (datetime('now')),
             updated_at TEXT NOT NULL DEFAULT (datetime('now')),
             completed_at TEXT, project_id INTEGER,
             -- `repo_id` is named unconditionally by `task_create`'s INSERT,
             -- so every fixture that runs `task create` needs the column.
             -- Declared bare here, without the production
             -- `REFERENCES repos(id) ON DELETE SET NULL`: this fixture has no
             -- `repos` table and the CLI opens with `PRAGMA foreign_keys = ON`,
             -- so a REFERENCES clause would fail every INSERT with
             -- `no such table: main.repos`. `setup_repo_test_db()` below gets
             -- the column (and the real FK) from the base schema.
             repo_id INTEGER
         );
         -- `task_get`/`task_list`/`task_list_tree` LEFT JOIN
         -- `repos`, and `task_get` also joins `task_groups`+`groups` for its
         -- `groups` line. SQLite validates every table reference when a
         -- query is PREPARED, regardless of whether a row ever matches, so
         -- these three empty tables are required for `task get`/`task list`
         -- to run against this fixture at all.
         CREATE TABLE repos (
             id INTEGER PRIMARY KEY,
             name TEXT NOT NULL
         );
         CREATE TABLE groups (
             id INTEGER PRIMARY KEY,
             name TEXT NOT NULL
         );
         CREATE TABLE task_groups (
             task_id INTEGER NOT NULL,
             group_id INTEGER NOT NULL
         );",
    )
    .unwrap();
    drop(conn);
    (dir, db_path)
}

#[test]
fn task_create_returns_id() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "task",
            "create",
            "--title",
            "Build brain CLI",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["task_id"], 1);
}

#[test]
fn task_create_with_optional_fields() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Build brain CLI",
            "--description",
            "Rust CLI for puck.db",
            "--assigned-to",
            "Rune",
            "--priority",
            "high",
            "--project-id",
            "1",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
}

#[test]
fn task_update_changes_status() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Test",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "task",
            "update",
            "1",
            "--status",
            "in_progress",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["status"], "in_progress");
}

#[test]
fn task_update_status_cancelled_round_trips() {
    // `--status cancelled` must parse, persist, and read back correctly
    // end-to-end through the CLI: the schema permits it, so the CLI must too.
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Superseded task",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "task",
            "update",
            "1",
            "--status",
            "cancelled",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["status"], "cancelled");

    // Round-trips on read back too, not just the update response.
    let get_output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    assert!(get_output.status.success());
    let get_v: serde_json::Value = serde_json::from_slice(&get_output.stdout).unwrap();
    assert_eq!(get_v["status"], "cancelled");
}

#[test]
fn task_update_status_backlog_round_trips() {
    // `--status backlog` must parse, persist, and read back correctly
    // end-to-end through the CLI: the schema permits it, so the CLI must too.
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Captured, not started",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "task", "update", "1", "--status", "backlog",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["status"], "backlog");

    // Round-trips on read back too, not just the update response.
    let get_output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    assert!(get_output.status.success());
    let get_v: serde_json::Value = serde_json::from_slice(&get_output.stdout).unwrap();
    assert_eq!(get_v["status"], "backlog");

    // Backlog is NOT terminal (unlike Cancelled/Done) — task_update's
    // `is_done` branch checks `== TaskStatus::Done` specifically, so setting
    // a task to Backlog must not stamp `completed_at`.
    assert!(get_v["completed_at"].is_null());
}

#[test]
fn task_get_returns_full_record() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Test task",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["title"], "Test task");
    assert_eq!(v["status"], "open");
}

#[test]
fn task_list_returns_array() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Task 1",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Task 2",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args(["--db", &db_path, "--json", "task", "list"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2);
}

#[test]
fn task_list_filters_by_status() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Task 1",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Task 2",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    brain_command()
        .args(["--db", &db_path, "task", "update", "1", "--status", "done"])
        .output()
        .unwrap();
    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "task", "list", "--status", "open",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1);
}

#[test]
fn task_list_filters_by_priority() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "High task",
            "--created-by",
            "Puck",
            "--priority",
            "high",
        ])
        .output()
        .unwrap();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Low task",
            "--created-by",
            "Puck",
            "--priority",
            "low",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "task",
            "list",
            "--priority",
            "high",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["title"], "High task");
}

#[test]
fn task_list_priority_unset_selects_null_rows() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Has priority",
            "--created-by",
            "Puck",
            "--priority",
            "medium",
        ])
        .output()
        .unwrap();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "No priority",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "task",
            "list",
            "--priority",
            "unset",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["title"], "No priority");
    assert!(arr[0]["priority"].is_null());
}

#[test]
fn task_list_priority_composes_with_status_and_project_id() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Matches all filters",
            "--created-by",
            "Puck",
            "--priority",
            "high",
            "--project",
            "1",
        ])
        .output()
        .unwrap();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Wrong project",
            "--created-by",
            "Puck",
            "--priority",
            "high",
            "--project",
            "2",
        ])
        .output()
        .unwrap();
    // Right priority + project, but will be marked done — excluded by status.
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Done already",
            "--created-by",
            "Puck",
            "--priority",
            "high",
            "--project",
            "1",
        ])
        .output()
        .unwrap();
    brain_command()
        .args(["--db", &db_path, "task", "update", "3", "--status", "done"])
        .output()
        .unwrap();

    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "task",
            "list",
            "--priority",
            "high",
            "--status",
            "open",
            "--project",
            "1",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["title"], "Matches all filters");
}

// --- priority/status enum vs. database CHECK drift detector ---
//
// `setup_test_db()` above carries the schema's CHECK clauses, so a Rust enum
// value the database refuses fails in these tests rather than in use. The
// schema permits priority ('low','medium','high','urgent').

/// Shared round-trip body for `task_priority_*_round_trips` below: create a
/// task with `--priority <value>`, then confirm it persists and reads back
/// identically through `task get`. Exercises `task create --priority`, which
/// is free-form (parsed via `Priority::FromStr`, not a `clap::ValueEnum`).
fn assert_priority_round_trips(value: &str) {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Priority round trip",
            "--created-by",
            "Puck",
            "--priority",
            value,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "task create --priority {value} should succeed; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let get_output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    assert!(
        get_output.status.success(),
        "task get should succeed after create --priority {value}"
    );
    let v: serde_json::Value = serde_json::from_slice(&get_output.stdout).unwrap();
    assert_eq!(
        v["priority"], value,
        "priority did not round-trip through create+get for {value}"
    );
}

#[test]
fn task_priority_low_round_trips() {
    assert_priority_round_trips("low");
}

#[test]
fn task_priority_medium_round_trips() {
    assert_priority_round_trips("medium");
}

#[test]
fn task_priority_high_round_trips() {
    assert_priority_round_trips("high");
}

#[test]
fn task_priority_urgent_round_trips() {
    assert_priority_round_trips("urgent");
}

/// Shared round-trip body for `task_status_*_round_trips_against_live_check`
/// below: create a task, `task update --status <value>`, and confirm the
/// value persists through both the update response and a fresh `task get`,
/// for every value the schema's CHECK permits.
fn assert_status_round_trips(value: &str) {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Status round trip",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();

    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "task", "update", "1", "--status", value,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "task update --status {value} should succeed; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["status"], value, "update response did not echo {value}");

    let get_output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    assert!(get_output.status.success());
    let get_v: serde_json::Value = serde_json::from_slice(&get_output.stdout).unwrap();
    assert_eq!(
        get_v["status"], value,
        "status did not round-trip through update+get for {value}"
    );
}

#[test]
fn task_status_open_round_trips_against_live_check() {
    assert_status_round_trips("open");
}

#[test]
fn task_status_in_progress_round_trips_against_live_check() {
    assert_status_round_trips("in_progress");
}

#[test]
fn task_status_blocked_round_trips_against_live_check() {
    assert_status_round_trips("blocked");
}

#[test]
fn task_status_done_round_trips_against_live_check() {
    assert_status_round_trips("done");
}

#[test]
fn task_status_cancelled_round_trips_against_live_check() {
    assert_status_round_trips("cancelled");
}

#[test]
fn task_status_backlog_round_trips_against_live_check() {
    assert_status_round_trips("backlog");
}

#[test]
fn task_list_priority_help_lists_possible_values() {
    // PriorityFilterArg mirrors Priority, so its rendered `--help`
    // possible-values list must carry `urgent`.
    let output = brain_command()
        .args(["task", "list", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("urgent"),
        "expected possible values rendered from the type, got: {text}"
    );
    assert!(
        text.contains("unset"),
        "expected possible values rendered from the type, got: {text}"
    );
}

/// `urgent` is a permitted priority, and the `list --priority` filter (the
/// ValueEnum surface — distinct from `create`'s free-form `--priority`,
/// covered by `task_priority_urgent_round_trips` above) must accept it. A
/// genuinely-invalid value must still be rejected.
#[test]
fn task_list_priority_urgent_accepted_bogus_value_rejected() {
    let (_dir, db_path) = setup_test_db();

    let urgent_output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "task",
            "list",
            "--priority",
            "urgent",
        ])
        .output()
        .unwrap();
    assert!(
        urgent_output.status.success(),
        "task list --priority urgent should succeed; stderr: {}",
        String::from_utf8_lossy(&urgent_output.stderr)
    );

    // A value that was never valid stays rejected.
    let bogus_output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "task",
            "list",
            "--priority",
            "not_a_real_priority",
        ])
        .output()
        .unwrap();
    assert!(
        !bogus_output.status.success(),
        "task list --priority not_a_real_priority should be rejected"
    );
}

#[test]
fn task_get_not_found_returns_error() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "999"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["code"], "NOT_FOUND");
}

#[test]
fn invalid_status_rejected_by_parser() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "update",
            "1",
            "--status",
            "pending_review",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
}

// --- task add alias ---

#[test]
fn task_add_is_alias_for_task_create() {
    let (_dir, db_path) = setup_test_db();
    // "task add" should behave identically to "task create"
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "task",
            "add",
            "--title",
            "Added via alias",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "task add should succeed: {:?}",
        output
    );
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["task_id"], 1);
}

// --- --format flag ---

#[test]
fn task_list_format_json_is_default() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Format test",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    // No --format flag: should return parseable JSON array
    let output = brain_command()
        .args(["--db", &db_path, "--json", "task", "list"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(v.is_array());
}

#[test]
fn task_list_format_json_explicit() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Format test",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "task", "list", "--format", "json",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(v.is_array());
}

#[test]
fn task_list_format_table_outputs_header_row() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "My table task",
            "--created-by",
            "Puck",
            "--priority",
            "high",
            "--assigned-to",
            "Rune",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "task", "list", "--format", "table",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    // Header must be present
    assert!(
        text.contains("ID"),
        "expected ID column header, got: {text}"
    );
    assert!(
        text.contains("TITLE"),
        "expected TITLE column header, got: {text}"
    );
    assert!(
        text.contains("STATUS"),
        "expected STATUS column header, got: {text}"
    );
    // Task data must appear
    assert!(
        text.contains("My table task"),
        "expected task title, got: {text}"
    );
    assert!(text.contains("open"), "expected status, got: {text}");
    // Must not be valid JSON
    assert!(
        serde_json::from_str::<serde_json::Value>(&text).is_err(),
        "table output should not be valid JSON"
    );
}

#[test]
fn task_list_format_table_empty_shows_no_results_message() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "task", "list", "--format", "table",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    // Should still emit a header or a "no tasks" message — not an error
    assert!(!text.is_empty(), "output should not be empty");
}

#[test]
fn task_list_invalid_format_rejected() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "task", "list", "--format", "csv",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success(), "csv format should be rejected");
}

// --- task update --project-id ---

#[test]
fn task_update_project_id_flag() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Project ID test",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "update",
            "1",
            "--project-id",
            "42",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "task update --project-id should succeed: {:?}",
        output
    );
    // Verify the project_id was stored
    let get_output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&get_output.stdout).unwrap();
    assert_eq!(v["project_id"], 42);
}

/// `--project` is a long-flag alias for `--project-id` on task subcommands, an
/// easy guess to make. Creating with `--project <id>` must store the same value
/// as `--project-id <id>`.
#[test]
fn task_create_project_alias_matches_project_id() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Project alias test",
            "--project",
            "42",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "task create --project should succeed: {:?}",
        output
    );
    // Verify the project_id was stored identically to --project-id.
    let get_output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&get_output.stdout).unwrap();
    assert_eq!(v["project_id"], 42);
}

// --- subtask support: --parent-id, --tree, subtask summary, PARENT column ---

fn create_task(db_path: &str, title: &str) -> i64 {
    let output = brain_command()
        .args([
            "--db",
            db_path,
            "--json",
            "task",
            "create",
            "--title",
            title,
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "create_task failed: {:?}", output);
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    v["task_id"].as_i64().unwrap()
}

fn create_child_task(db_path: &str, title: &str, parent_id: i64) -> i64 {
    let pid = parent_id.to_string();
    let output = brain_command()
        .args([
            "--db",
            db_path,
            "--json",
            "task",
            "create",
            "--title",
            title,
            "--created-by",
            "Puck",
            "--parent-id",
            &pid,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "create_child_task failed: {:?}",
        output
    );
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    v["task_id"].as_i64().unwrap()
}

#[test]
fn task_list_parent_id_returns_direct_children() {
    let (_dir, db_path) = setup_test_db();
    let parent_id = create_task(&db_path, "Parent");
    let c1 = create_child_task(&db_path, "Child 1", parent_id);
    let c2 = create_child_task(&db_path, "Child 2", parent_id);
    let c3 = create_child_task(&db_path, "Child 3", parent_id);

    let pid_str = parent_id.to_string();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "task",
            "list",
            "--parent-id",
            &pid_str,
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 3);
    let ids: Vec<i64> = arr.iter().map(|t| t["id"].as_i64().unwrap()).collect();
    assert!(ids.contains(&c1));
    assert!(ids.contains(&c2));
    assert!(ids.contains(&c3));
    assert!(!ids.contains(&parent_id));
}

#[test]
fn task_list_parent_id_not_found_returns_error() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "task",
            "list",
            "--parent-id",
            "9999",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["code"], "NOT_FOUND");
}

#[test]
fn task_list_tree_and_parent_id_mutual_exclusion() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "task",
            "list",
            "--tree",
            "--parent-id",
            "1",
        ])
        .output()
        .unwrap();
    // clap should reject this combination
    assert!(!output.status.success());
}

#[test]
fn task_list_tree_returns_nested_json() {
    let (_dir, db_path) = setup_test_db();
    let parent_id = create_task(&db_path, "Parent");
    let c1 = create_child_task(&db_path, "Child 1", parent_id);
    let c2 = create_child_task(&db_path, "Child 2", parent_id);

    let output = brain_command()
        .args(["--db", &db_path, "--json", "task", "list", "--tree"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let arr = v.as_array().unwrap();

    // One root
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["id"].as_i64().unwrap(), parent_id);

    let children = arr[0]["children"].as_array().unwrap();
    assert_eq!(children.len(), 2);
    let child_ids: Vec<i64> = children.iter().map(|t| t["id"].as_i64().unwrap()).collect();
    assert!(child_ids.contains(&c1));
    assert!(child_ids.contains(&c2));
}

#[test]
fn task_list_tree_table_format_shows_indented_children() {
    let (_dir, db_path) = setup_test_db();
    let parent_id = create_task(&db_path, "Root task");
    create_child_task(&db_path, "Child task", parent_id);

    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "task", "list", "--tree", "--format", "table",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Root task"), "expected root task: {text}");
    assert!(text.contains("└─"), "expected tree indent marker: {text}");
    assert!(text.contains("Child task"), "expected child task: {text}");
}

#[test]
fn task_get_includes_subtasks_field() {
    let (_dir, db_path) = setup_test_db();
    let parent_id = create_task(&db_path, "Parent");
    create_child_task(&db_path, "Child A", parent_id);
    create_child_task(&db_path, "Child B", parent_id);

    let pid_str = parent_id.to_string();
    let output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", &pid_str])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let subtasks = v["subtasks"].as_array().expect("subtasks must be array");
    assert_eq!(subtasks.len(), 2);
    // Each subtask must have id, title, status
    for st in subtasks {
        assert!(st["id"].is_number());
        assert!(st["title"].is_string());
        assert!(st["status"].is_string());
    }
}

#[test]
fn task_get_subtasks_empty_for_leaf_task() {
    let (_dir, db_path) = setup_test_db();
    create_task(&db_path, "Lone task");

    let output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let subtasks = v["subtasks"].as_array().expect("subtasks must be array");
    assert_eq!(subtasks.len(), 0);
}

#[test]
fn task_list_table_shows_parent_column_when_children_present() {
    let (_dir, db_path) = setup_test_db();
    let parent_id = create_task(&db_path, "Parent task");
    create_child_task(&db_path, "Child task", parent_id);

    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "task", "list", "--format", "table",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("PARENT"),
        "expected PARENT column when subtasks present: {text}"
    );
}

#[test]
fn task_list_table_omits_parent_column_for_root_only_tasks() {
    let (_dir, db_path) = setup_test_db();
    create_task(&db_path, "Root only task");

    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "task", "list", "--format", "table",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        !text.contains("PARENT"),
        "PARENT column should be absent for root-only tasks: {text}"
    );
}

// --- task update --description ---

#[test]
fn task_update_description_flag() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "create",
            "--title",
            "Desc test",
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "update",
            "1",
            "--description",
            "new description text",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "task update --description should succeed: {:?}",
        output
    );
    // Verify the description was stored
    let get_output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&get_output.stdout).unwrap();
    assert_eq!(v["description"], "new description text");
}

// --- task update --title ---

fn create_task_with_title(db_path: &str, title: &str) {
    brain_command()
        .args([
            "--db",
            db_path,
            "task",
            "create",
            "--title",
            title,
            "--created-by",
            "Puck",
        ])
        .output()
        .unwrap();
}

#[test]
fn task_update_title_changes_title() {
    let (_dir, db_path) = setup_test_db();
    create_task_with_title(&db_path, "old title");

    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "update",
            "1",
            "--title",
            "new title",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "task update --title should succeed; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let get_output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&get_output.stdout).unwrap();
    assert_eq!(v["title"], "new title");
}

#[test]
fn task_update_title_alongside_status() {
    // Both title and status update in one call.
    let (_dir, db_path) = setup_test_db();
    create_task_with_title(&db_path, "v1 title");

    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "update",
            "1",
            "--title",
            "v2 title",
            "--status",
            "in_progress",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());

    let get_output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&get_output.stdout).unwrap();
    assert_eq!(v["title"], "v2 title");
    assert_eq!(v["status"], "in_progress");
}

#[test]
fn task_update_without_title_preserves_existing_title() {
    // --title omitted must not null the existing title — preserve-when-None.
    let (_dir, db_path) = setup_test_db();
    create_task_with_title(&db_path, "keep me");

    brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "update",
            "1",
            "--status",
            "in_progress",
        ])
        .output()
        .unwrap();

    let get_output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&get_output.stdout).unwrap();
    assert_eq!(v["title"], "keep me");
    assert_eq!(v["status"], "in_progress");
}

// --- task get/update --id ---

#[test]
fn task_get_accepts_id_flag() {
    let (_dir, db_path) = setup_test_db();
    create_task_with_title(&db_path, "t1");

    let output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "--id", "1"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "task get --id 1 should succeed; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["id"], 1);
    assert_eq!(v["title"], "t1");
}

#[test]
fn task_get_accepts_positional_id() {
    let (_dir, db_path) = setup_test_db();
    create_task_with_title(&db_path, "t1");

    let output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["id"], 1);
}

#[test]
fn task_get_rejects_both_positional_and_flag() {
    let (_dir, db_path) = setup_test_db();
    create_task_with_title(&db_path, "t1");

    let output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1", "--id", "1"])
        .output()
        .unwrap();
    assert!(!output.status.success());
}

#[test]
fn task_update_accepts_id_flag() {
    let (_dir, db_path) = setup_test_db();
    create_task_with_title(&db_path, "t1");

    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "task",
            "update",
            "--id",
            "1",
            "--status",
            "in_progress",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "task update --id 1 --status in_progress should succeed; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["status"], "in_progress");
}

#[test]
fn task_update_accepts_positional_id() {
    let (_dir, db_path) = setup_test_db();
    create_task_with_title(&db_path, "t1");

    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "update",
            "1",
            "--status",
            "in_progress",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
}

/// `task show <id>` is a `visible_alias` for `task get <id>` (typo-friction
/// fix). Both must resolve to the same get handler and produce identical
/// output. Both reads target the same row, so stdout is byte-stable.
#[test]
fn task_show_aliases_get() {
    let (_dir, db_path) = setup_test_db();
    create_task_with_title(&db_path, "aliased task");

    let get_output = brain_command()
        .args(["--db", &db_path, "--json", "task", "get", "1"])
        .output()
        .unwrap();
    let show_output = brain_command()
        .args(["--db", &db_path, "--json", "task", "show", "1"])
        .output()
        .unwrap();

    assert!(get_output.status.success());
    assert!(
        show_output.status.success(),
        "task show 1 should succeed; stderr: {}",
        String::from_utf8_lossy(&show_output.stderr)
    );
    assert_eq!(
        show_output.stdout, get_output.stdout,
        "task show must produce identical output to task get"
    );
}

#[test]
fn task_update_rejects_both_positional_and_flag() {
    let (_dir, db_path) = setup_test_db();
    create_task_with_title(&db_path, "t1");

    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "task",
            "update",
            "1",
            "--id",
            "1",
            "--status",
            "in_progress",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
}

// ============================================================================
// `--repo` on task create / update / list
//
// These tests pin the three surfaces that write and filter `tasks.repo_id`,
// plus the rule that keeps the column from silently filling with NULLs — an
// unresolvable `--repo` is a hard error.
//
// `repo_id` is deliberately NOT in `task get` / `task list` JSON output, so
// every assertion below reads the column straight out of SQLite. Asserting
// through a projection that doesn't carry the field would prove nothing.
// ============================================================================

/// An initialized database seeded with one project and two repos.
///
/// Two repos, not one: with a single row, "resolved by id" and "resolved by
/// name" cannot be told apart from "returned the only repo there is".
fn setup_repo_test_db() -> (tempfile::TempDir, String, i64, i64) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db").to_str().unwrap().to_string();
    init_db(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();

    conn.execute(
        "INSERT INTO projects (id, name, description, path)
         VALUES (6, 'platform', 'Puck Platform', '/tmp/platform')",
        [],
    )
    .unwrap();
    let democli_id: i64 = conn
        .query_row(
            "INSERT INTO repos (name, path, project_id)
             VALUES ('democli', '/tmp/democli', 6) RETURNING id",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let example_id: i64 = conn
        .query_row(
            "INSERT INTO repos (name, path, project_id)
             VALUES ('example', '/repo/example', 6) RETURNING id",
            [],
            |row| row.get(0),
        )
        .unwrap();

    drop(conn);
    (dir, db_path, democli_id, example_id)
}

/// Read `tasks.repo_id` directly. `task get`/`task list` print the resolved
/// repo NAME (`repo`); the raw FK column the CLI does not surface anywhere, and
/// some tests assert on the id rather than the name.
fn read_repo_id(db_path: &str, task_id: i64) -> Option<i64> {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.query_row(
        "SELECT repo_id FROM tasks WHERE id = ?1",
        [task_id],
        |row| row.get::<_, Option<i64>>(0),
    )
    .unwrap()
}

fn brain(db_path: &str, args: &[&str]) -> std::process::Output {
    // `--json` is global and selects JSON output, which every read assertion
    // parses; passing it unconditionally covers every call site below.
    let mut cmd_args: Vec<&str> = vec!["--db", db_path, "--json"];
    cmd_args.extend_from_slice(args);
    brain_command().args(&cmd_args).output().unwrap()
}

/// Assert the error JSON of an unresolvable `--repo`. `brain` prints errors as
/// JSON on stdout (`main.rs`), so this parses rather than substring-matching:
/// a regression that reclassified the miss as `DATABASE_ERROR` would still
/// exit non-zero and still echo the token inside the sqlite message, and a
/// `contains()` check would pass right through it.
fn assert_repo_not_found_json(stdout: &[u8], reference: &str) {
    let raw = String::from_utf8_lossy(stdout);
    let v: serde_json::Value = serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("error output must be JSON on stdout ({e}), got: {raw}"));
    assert_eq!(v["code"], "NOT_FOUND", "wrong error code, got: {v}");
    assert_eq!(v["error"], "repo not found", "wrong error label, got: {v}");
    assert_eq!(
        v["detail"],
        format!("no repo matching '{reference}' (tried id, then name)"),
        "detail must name the value that failed to resolve, got: {v}"
    );
}

#[test]
fn task_create_with_repo_by_name_sets_repo_id() {
    let (_dir, db_path, democli_id, _example_id) = setup_repo_test_db();
    let out = brain(
        &db_path,
        &[
            "task",
            "create",
            "--title",
            "Wire the repo flag",
            "--created-by",
            "Puck",
            "--repo",
            "democli",
        ],
    );
    assert!(
        out.status.success(),
        "create --repo democli should succeed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let task_id = v["task_id"].as_i64().unwrap();
    assert_eq!(read_repo_id(&db_path, task_id), Some(democli_id));
}

#[test]
fn task_create_with_repo_by_id_sets_repo_id() {
    let (_dir, db_path, _democli_id, example_id) = setup_repo_test_db();
    let out = brain(
        &db_path,
        &[
            "task",
            "create",
            "--title",
            "Numeric reference",
            "--created-by",
            "Puck",
            "--repo",
            &example_id.to_string(),
        ],
    );
    assert!(
        out.status.success(),
        "create --repo {example_id} should succeed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let task_id = v["task_id"].as_i64().unwrap();
    assert_eq!(read_repo_id(&db_path, task_id), Some(example_id));
}

#[test]
fn task_create_without_repo_leaves_repo_id_null() {
    // Pin: the flag is opt-in. `task_create`'s INSERT names `repo_id`
    // unconditionally, binding `None` as SQL NULL — omitting `--repo` must
    // leave the column NULL rather than inventing an association.
    let (_dir, db_path, _democli_id, _example_id) = setup_repo_test_db();
    let out = brain(
        &db_path,
        &[
            "task",
            "create",
            "--title",
            "No repo",
            "--created-by",
            "Puck",
        ],
    );
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(read_repo_id(&db_path, v["task_id"].as_i64().unwrap()), None);
}

#[test]
fn task_update_sets_repo_by_name() {
    let (_dir, db_path, democli_id, _example_id) = setup_repo_test_db();
    let create = brain(
        &db_path,
        &[
            "task",
            "create",
            "--title",
            "Adopt me",
            "--created-by",
            "Puck",
        ],
    );
    let v: serde_json::Value = serde_json::from_slice(&create.stdout).unwrap();
    let task_id = v["task_id"].as_i64().unwrap();
    assert_eq!(read_repo_id(&db_path, task_id), None);

    let out = brain(
        &db_path,
        &["task", "update", &task_id.to_string(), "--repo", "democli"],
    );
    assert!(
        out.status.success(),
        "update --repo democli should succeed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(read_repo_id(&db_path, task_id), Some(democli_id));
}

#[test]
fn task_update_repo_none_nulls_the_association() {
    // Mirrors `brain repo update --project none`. The literal is checked
    // before the resolver runs, so `none` never gets looked up as a repo name.
    let (_dir, db_path, democli_id, _example_id) = setup_repo_test_db();
    let create = brain(
        &db_path,
        &[
            "task",
            "create",
            "--title",
            "Detach me",
            "--created-by",
            "Puck",
            "--repo",
            "democli",
        ],
    );
    let v: serde_json::Value = serde_json::from_slice(&create.stdout).unwrap();
    let task_id = v["task_id"].as_i64().unwrap();
    assert_eq!(read_repo_id(&db_path, task_id), Some(democli_id));

    let out = brain(
        &db_path,
        &["task", "update", &task_id.to_string(), "--repo", "none"],
    );
    assert!(
        out.status.success(),
        "update --repo none should succeed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        read_repo_id(&db_path, task_id),
        None,
        "--repo none must null repo_id"
    );
}

#[test]
fn task_update_repo_leaves_other_fields_alone() {
    // The repo branch appends to the same dynamic SET list every other field
    // uses; an off-by-one in the placeholder numbering would land the repo id
    // in someone else's column.
    let (_dir, db_path, democli_id, _example_id) = setup_repo_test_db();
    let create = brain(
        &db_path,
        &[
            "task",
            "create",
            "--title",
            "Multi-field update",
            "--created-by",
            "Puck",
        ],
    );
    let v: serde_json::Value = serde_json::from_slice(&create.stdout).unwrap();
    let task_id = v["task_id"].as_i64().unwrap();

    let out = brain(
        &db_path,
        &[
            "task",
            "update",
            &task_id.to_string(),
            "--status",
            "in_progress",
            "--priority",
            "high",
            "--repo",
            "democli",
        ],
    );
    assert!(out.status.success());

    let show = brain(&db_path, &["task", "get", &task_id.to_string()]);
    let sv: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(sv["status"], "in_progress");
    assert_eq!(sv["priority"], "high");
    assert_eq!(read_repo_id(&db_path, task_id), Some(democli_id));
}

#[test]
fn task_list_filters_by_repo() {
    let (_dir, db_path, _democli_id, _example_id) = setup_repo_test_db();
    for (title, repo) in [
        ("On democli", Some("democli")),
        ("On example", Some("example")),
        ("On nothing", None),
    ] {
        let mut args = vec!["task", "create", "--title", title, "--created-by", "Puck"];
        if let Some(r) = repo {
            args.push("--repo");
            args.push(r);
        }
        assert!(brain(&db_path, &args).status.success());
    }

    let out = brain(&db_path, &["task", "list", "--repo", "democli"]);
    assert!(
        out.status.success(),
        "list --repo democli should succeed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1, "expected exactly the democli task, got {v}");
    assert_eq!(arr[0]["title"], "On democli");

    // Unfiltered still returns all three — the filter is not leaking.
    let all = brain(&db_path, &["task", "list"]);
    let av: serde_json::Value = serde_json::from_slice(&all.stdout).unwrap();
    assert_eq!(av.as_array().unwrap().len(), 3);
}

#[test]
fn task_list_filters_by_repo_id() {
    let (_dir, db_path, _democli_id, example_id) = setup_repo_test_db();
    assert!(
        brain(
            &db_path,
            &[
                "task",
                "create",
                "--title",
                "On example",
                "--created-by",
                "Puck",
                "--repo",
                "example",
            ],
        )
        .status
        .success()
    );

    let out = brain(
        &db_path,
        &["task", "list", "--repo", &example_id.to_string()],
    );
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["title"], "On example");
}

#[test]
fn task_create_unresolvable_repo_is_a_hard_error_naming_the_value() {
    // The constraint that keeps this column from refilling with NULLs: a
    // `--repo` that matches nothing must fail loudly, and the message must
    // name the token so the caller can see the typo.
    let (_dir, db_path, _democli_id, _example_id) = setup_repo_test_db();
    let out = brain(
        &db_path,
        &[
            "task",
            "create",
            "--title",
            "Bad repo",
            "--created-by",
            "Puck",
            "--repo",
            "ghost-repo",
        ],
    );
    assert!(
        !out.status.success(),
        "create with an unresolvable --repo must exit non-zero"
    );
    assert_repo_not_found_json(&out.stdout, "ghost-repo");

    // And no task row was written — the resolve happens before the INSERT.
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0, "a rejected --repo must not create a task");
}

#[test]
fn task_update_unresolvable_repo_is_a_hard_error_and_writes_nothing() {
    let (_dir, db_path, democli_id, _example_id) = setup_repo_test_db();
    let create = brain(
        &db_path,
        &[
            "task",
            "create",
            "--title",
            "Keep my repo",
            "--created-by",
            "Puck",
            "--repo",
            "democli",
        ],
    );
    let v: serde_json::Value = serde_json::from_slice(&create.stdout).unwrap();
    let task_id = v["task_id"].as_i64().unwrap();

    let out = brain(
        &db_path,
        &[
            "task",
            "update",
            &task_id.to_string(),
            "--status",
            "done",
            "--repo",
            "ghost-repo",
        ],
    );
    assert!(
        !out.status.success(),
        "update with an unresolvable --repo must exit non-zero"
    );
    assert_repo_not_found_json(&out.stdout, "ghost-repo");

    // The rest of the update went with it — the resolve precedes the UPDATE,
    // so a bad --repo does not half-apply the other flags.
    let show = brain(&db_path, &["task", "get", &task_id.to_string()]);
    let sv: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(sv["status"], "open");
    assert_eq!(read_repo_id(&db_path, task_id), Some(democli_id));
}

#[test]
fn task_list_unresolvable_repo_is_a_hard_error_not_an_empty_list() {
    // An empty array here would read as "no tasks on that repo" and hide the
    // typo — the exact failure mode that left repo_id unadopted.
    let (_dir, db_path, _democli_id, _example_id) = setup_repo_test_db();
    let out = brain(&db_path, &["task", "list", "--repo", "ghost-repo"]);
    assert!(
        !out.status.success(),
        "list with an unresolvable --repo must exit non-zero, not return []"
    );
    assert_repo_not_found_json(&out.stdout, "ghost-repo");
}

#[test]
fn task_list_repo_and_tree_are_mutually_exclusive() {
    // Same rule as --parent-id: `task_list_tree` has no repo filter, so
    // accepting both would drop the filter silently.
    let (_dir, db_path, _democli_id, _example_id) = setup_repo_test_db();
    let out = brain(&db_path, &["task", "list", "--repo", "democli", "--tree"]);
    assert!(
        !out.status.success(),
        "--repo and --tree must be mutually exclusive"
    );
}

#[test]
fn task_create_repo_prefers_id_over_name() {
    // The resolver's documented order: id first, name fallback. A repo
    // *named* with the digits of another repo's id would otherwise be
    // ambiguous. `repos.name` has a CHECK rejecting purely-numeric names, so
    // the strongest available check is that a numeric argument lands on the
    // row with that id.
    let (_dir, db_path, democli_id, example_id) = setup_repo_test_db();
    let out = brain(
        &db_path,
        &[
            "task",
            "create",
            "--title",
            "Numeric resolves by id",
            "--created-by",
            "Puck",
            "--repo",
            &democli_id.to_string(),
        ],
    );
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let landed = read_repo_id(&db_path, v["task_id"].as_i64().unwrap());
    assert_eq!(landed, Some(democli_id));
    assert_ne!(landed, Some(example_id));
}

// ============================================================================
// `--parent-id` on `task update`
//
// These tests pin re-parenting after create: set, clear with the `none` literal
// (mirroring `--repo none`), preserve on omission, a hard error on a
// nonexistent or cycle-forming parent (self-parenting is the trivial cycle),
// and that `--tree` still renders correctly after a reparent.
// ============================================================================

fn read_parent_id(db_path: &str, task_id: i64) -> Option<i64> {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.query_row(
        "SELECT parent_id FROM tasks WHERE id = ?1",
        [task_id],
        |row| row.get::<_, Option<i64>>(0),
    )
    .unwrap()
}

#[test]
fn task_update_sets_parent_id() {
    let (_dir, db_path) = setup_test_db();
    let parent_id = create_task(&db_path, "Parent");
    let orphan_id = create_task(&db_path, "Filed before the structure was known");
    assert_eq!(read_parent_id(&db_path, orphan_id), None);

    let out = brain(
        &db_path,
        &[
            "task",
            "update",
            &orphan_id.to_string(),
            "--parent-id",
            &parent_id.to_string(),
        ],
    );
    assert!(
        out.status.success(),
        "update --parent-id should succeed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(read_parent_id(&db_path, orphan_id), Some(parent_id));
}

#[test]
fn task_update_parent_id_none_clears_it() {
    // Mirrors `task_update_repo_none_nulls_the_association`. The literal is
    // checked before the resolver runs, so `none` never gets looked up as a
    // task id.
    let (_dir, db_path) = setup_test_db();
    let parent_id = create_task(&db_path, "Parent");
    let child_id = create_child_task(&db_path, "Child", parent_id);
    assert_eq!(read_parent_id(&db_path, child_id), Some(parent_id));

    let out = brain(
        &db_path,
        &[
            "task",
            "update",
            &child_id.to_string(),
            "--parent-id",
            "none",
        ],
    );
    assert!(
        out.status.success(),
        "update --parent-id none should succeed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        read_parent_id(&db_path, child_id),
        None,
        "--parent-id none must null parent_id"
    );

    // The parent's subtask summary no longer lists the cleared child.
    let show = brain(&db_path, &["task", "get", &parent_id.to_string()]);
    let sv: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    let subtask_ids: Vec<i64> = sv["subtasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_i64().unwrap())
        .collect();
    assert!(!subtask_ids.contains(&child_id));
}

#[test]
fn task_update_omitting_parent_id_preserves_existing_value() {
    // Starts from a task that ALREADY has a parent — asserting NULL after an
    // update that started with no parent would pass regardless of whether
    // omission actually preserves anything.
    let (_dir, db_path) = setup_test_db();
    let parent_id = create_task(&db_path, "Parent");
    let child_id = create_child_task(&db_path, "Child", parent_id);

    let out = brain(
        &db_path,
        &[
            "task",
            "update",
            &child_id.to_string(),
            "--status",
            "in_progress",
        ],
    );
    assert!(out.status.success());
    assert_eq!(
        read_parent_id(&db_path, child_id),
        Some(parent_id),
        "omitting --parent-id must preserve the existing value"
    );
}

#[test]
fn task_update_parent_id_nonexistent_is_hard_error_and_writes_nothing() {
    let (_dir, db_path) = setup_test_db();
    let task_id = create_task(&db_path, "Keep me open");

    let out = brain(
        &db_path,
        &[
            "task",
            "update",
            &task_id.to_string(),
            "--status",
            "done",
            "--parent-id",
            "9999",
        ],
    );
    assert!(
        !out.status.success(),
        "update with a nonexistent --parent-id must exit non-zero"
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["code"], "NOT_FOUND", "wrong error code, got: {v}");

    // The rest of the update went with it — status must not have half-applied.
    let show = brain(&db_path, &["task", "get", &task_id.to_string()]);
    let sv: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(sv["status"], "open");
    assert_eq!(read_parent_id(&db_path, task_id), None);
}

#[test]
fn task_update_parent_id_non_numeric_non_none_is_a_hard_error_and_writes_nothing() {
    // A value that is neither the `none` literal nor a parseable task id.
    // Same posture as `--repo`: anything that fails to resolve is a hard
    // error, never a silent no-op.
    let (_dir, db_path) = setup_test_db();
    let task_id = create_task(&db_path, "Keep me open too");

    let out = brain(
        &db_path,
        &[
            "task",
            "update",
            &task_id.to_string(),
            "--status",
            "done",
            "--parent-id",
            "not-a-number",
        ],
    );
    assert!(
        !out.status.success(),
        "update with a non-numeric, non-none --parent-id must exit non-zero"
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        v["code"], "CONSTRAINT_VIOLATION",
        "wrong error code, got: {v}"
    );

    let show = brain(&db_path, &["task", "get", &task_id.to_string()]);
    let sv: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(sv["status"], "open");
    assert_eq!(read_parent_id(&db_path, task_id), None);
}

#[test]
fn task_update_parent_id_self_parent_is_rejected() {
    let (_dir, db_path) = setup_test_db();
    let task_id = create_task(&db_path, "Solo task");

    let out = brain(
        &db_path,
        &[
            "task",
            "update",
            &task_id.to_string(),
            "--parent-id",
            &task_id.to_string(),
        ],
    );
    assert!(!out.status.success(), "self-parenting must exit non-zero");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["code"], "CYCLIC_PARENT", "wrong error code, got: {v}");
    assert_eq!(read_parent_id(&db_path, task_id), None);
}

#[test]
fn task_update_parent_id_cycle_is_rejected() {
    // A -> B (B's parent is A), then attempt B -> A (A's parent is B).
    let (_dir, db_path) = setup_test_db();
    let a_id = create_task(&db_path, "Task A");
    let b_id = create_child_task(&db_path, "Task B", a_id);

    let out = brain(
        &db_path,
        &[
            "task",
            "update",
            &a_id.to_string(),
            "--parent-id",
            &b_id.to_string(),
        ],
    );
    assert!(!out.status.success(), "a cycle must exit non-zero");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["code"], "CYCLIC_PARENT", "wrong error code, got: {v}");

    // Rejected before any write — neither task's parent_id moved.
    assert_eq!(read_parent_id(&db_path, a_id), None);
    assert_eq!(read_parent_id(&db_path, b_id), Some(a_id));
}

#[test]
fn task_list_tree_renders_correctly_after_reparent() {
    // The consumer `--parent-id` most needs to stay correct for: a task
    // filed as a root and later reparented under an umbrella must show up
    // nested under it, not still listed as its own root.
    let (_dir, db_path) = setup_test_db();
    let umbrella_id = create_task(&db_path, "Umbrella");
    let filed_early_id = create_task(&db_path, "Filed before the umbrella existed");

    let out = brain(
        &db_path,
        &[
            "task",
            "update",
            &filed_early_id.to_string(),
            "--parent-id",
            &umbrella_id.to_string(),
        ],
    );
    assert!(out.status.success());

    let tree = brain(&db_path, &["task", "list", "--tree"]);
    assert!(tree.status.success());
    let tv: serde_json::Value = serde_json::from_slice(&tree.stdout).unwrap();
    let roots = tv.as_array().unwrap();

    assert_eq!(roots.len(), 1, "reparented task must no longer be a root");
    assert_eq!(roots[0]["id"].as_i64().unwrap(), umbrella_id);
    let children = roots[0]["children"].as_array().unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0]["id"].as_i64().unwrap(), filed_early_id);
}
