//! Characterization pin: R-25 — `task list --group` and the group information `task get` prints.
//!
//! The fixture is `brain init`, then rows inserted by SQL. Expected:
//!   `task list --group pin-group`   -> exit 0, ids [1, 2]
//!   `task list --group 7`           -> exit 0, ids [1, 2]
//!   `task list --group nonesuch`    -> exit 1, `{"code":"NOT_FOUND","error":"group not found",
//!                                      "detail":"no group matching 'nonesuch' (tried id, then name)"}`
//!   `task list --group pin-group --tree` -> exit 2, clap: "the argument '--group <NAME_OR_ID>'
//!                                      cannot be used with '--tree'"
//!   `task get 1 --json`             -> exit 0, `"groups":["pin-group"]`
//!   `task get 1` (compact)          -> exit 0, a line `groups: 1 item(s)`

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helper functions outside #[test] itself; root clippy.toml's \
              allow-*-in-tests carve-outs don't reach them"
)]

use super::common::{brain_command, init_db};
use std::path::Path;

/// Spawn `brain` with the database-selecting environment cleared and HOME in the fixture's temp
/// dir (the database file's parent), so no run can reach a real database.
fn spawn(db: &str, full: &[&str]) -> std::process::Output {
    let home = Path::new(db).parent().unwrap();
    brain_command()
        .env_remove("BRAIN_DB_PATH")
        .env_remove("BRAIN_DOCS_ROOT")
        .env("HOME", home)
        .args(full)
        .output()
        .unwrap()
}

fn brain(db: &str, args: &[&str]) -> std::process::Output {
    let mut full = vec!["--db", db, "--json"];
    full.extend_from_slice(args);
    spawn(db, &full)
}

fn brain_compact(db: &str, args: &[&str]) -> std::process::Output {
    let mut full = vec!["--db", db];
    full.extend_from_slice(args);
    spawn(db, &full)
}

/// Tasks 1 and 2 are members of group 7 `pin-group`; task 3 is a member of group 8 only.
fn fixture() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir
        .path()
        .join("group-pin.db")
        .to_str()
        .unwrap()
        .to_string();
    init_db(&db);
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "INSERT INTO tasks (id, title, created_by) VALUES
             (1, 'alpha member', 't'), (2, 'beta member', 't'), (3, 'gamma outsider', 't');
         INSERT INTO groups (id, name, description) VALUES
             (7, 'pin-group', 'a seeded group'), (8, 'other-group', 'another group');
         INSERT INTO task_groups (task_id, group_id) VALUES (1, 7), (2, 7), (3, 8);",
    )
    .unwrap();
    drop(conn);
    (dir, db)
}

fn listed_ids(out: &std::process::Output) -> Vec<i64> {
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout not JSON ({e}): {}",
            String::from_utf8_lossy(&out.stdout)
        )
    });
    v.as_array()
        .expect("task list --json is an array")
        .iter()
        .map(|t| t["id"].as_i64().unwrap())
        .collect()
}

// R-25: Given tasks 1,2 in `pin-group` and task 3 elsewhere,
// When `task list --group pin-group` runs, Then exactly the member tasks 1 and 2 are listed.
#[test]
fn task_list_group_by_name_lists_only_member_tasks() {
    let (_d, db) = fixture();
    let out = brain(&db, &["task", "list", "--group", "pin-group"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(listed_ids(&out), vec![1, 2]);
}

// R-25: When `task list --group 7` runs (the id of `pin-group`), Then it lists the same tasks.
#[test]
fn task_list_group_by_id_lists_the_same_member_tasks() {
    let (_d, db) = fixture();
    let out = brain(&db, &["task", "list", "--group", "7"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(listed_ids(&out), vec![1, 2]);
}

// R-25: When `--group` names no group, Then exit 1 with `NOT_FOUND`.
#[test]
fn task_list_group_unresolvable_name_exits_1_not_found() {
    let (_d, db) = fixture();
    let out = brain(&db, &["task", "list", "--group", "nonesuch"]);
    assert_eq!(out.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["code"], "NOT_FOUND");
    assert_eq!(v["error"], "group not found");
    assert_eq!(
        v["detail"],
        "no group matching 'nonesuch' (tried id, then name)"
    );
}

// R-25: When `--group` is combined with `--tree`, Then it is a usage error, exit 2.
#[test]
fn task_list_group_with_tree_is_a_usage_error() {
    let (_d, db) = fixture();
    let out = brain(&db, &["task", "list", "--group", "pin-group", "--tree"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("the argument '--group <NAME_OR_ID>' cannot be used with '--tree'"),
        "stderr: {stderr}"
    );
}

// R-25: When `task get` runs on a member task, Then it prints the group, in JSON and in the
// compact default.
#[test]
fn task_get_member_prints_its_group() {
    let (_d, db) = fixture();
    let out = brain(&db, &["task", "get", "1"]);
    assert_eq!(out.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["groups"], serde_json::json!(["pin-group"]));

    let compact = brain_compact(&db, &["task", "get", "1"]);
    assert_eq!(compact.status.code(), Some(0));
    let text = String::from_utf8(compact.stdout).unwrap();
    assert!(
        text.lines().any(|l| l == "groups: 1 item(s)"),
        "compact `task get 1` has no `groups: 1 item(s)` line: {text}"
    );
}
