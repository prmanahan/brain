//! `task list --group`: a group with no members, and a task in two groups (R-25).
//!
//! The fixture is `brain init`, then rows inserted by SQL. Expected, with a temp `--db`,
//! a temp HOME and `BRAIN_DB_PATH` unset:
//!   `--json task list --group empty-group` -> exit 0, stdout `[]\n`
//!   `--json task list --group 9`           -> exit 0, stdout `[]\n`
//!   `task list --group empty-group`        -> exit 0, stdout the compact header line only
//!   `--json task list --group group-a`     -> exit 0, task ids [1, 2]
//!   `--json task list --group group-b`     -> exit 0, task ids [1]
//!   `--json task list --group 8`           -> exit 0, task ids [1]

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helper functions outside #[test] itself; root clippy.toml's \
              allow-*-in-tests carve-outs don't reach them"
)]

use super::common::{brain_command, init_db};
use std::path::Path;

/// The compact `task list` header, which is all that prints when the listing is empty.
const COMPACT_HEADER: &str =
    "id\tstatus\tpriority\tassigned_to\trepo\tproject_id\tparent_id\ttitle\n";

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

/// Task 1 is a member of both `group-a` (7) and `group-b` (8); task 2 of `group-a` only; task 3 of
/// none; `empty-group` (9) has no members.
fn fixture() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir
        .path()
        .join("group-list.db")
        .to_str()
        .unwrap()
        .to_string();
    init_db(&db);
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "INSERT INTO tasks (id, title, created_by) VALUES
             (1, 'alpha both', 't'), (2, 'beta only-a', 't'), (3, 'gamma unfiled', 't');
         INSERT INTO groups (id, name, description) VALUES
             (7, 'group-a', 'first'), (8, 'group-b', 'second'), (9, 'empty-group', 'no members');
         INSERT INTO task_groups (task_id, group_id) VALUES (1, 7), (1, 8), (2, 7);",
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

// R-25: Given an existing group with no members,
// When `task list --group empty-group` (by name) or `--group 9` (by id) runs,
// Then it exits 0 and lists nothing — `[]` in JSON, the header line only in compact form.
#[test]
fn task_list_group_with_no_members_exits_0_and_lists_nothing() {
    let (_d, db) = fixture();

    let by_name = brain(&db, &["task", "list", "--group", "empty-group"]);
    assert_eq!(by_name.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&by_name.stdout), "[]\n");

    let by_id = brain(&db, &["task", "list", "--group", "9"]);
    assert_eq!(by_id.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&by_id.stdout), "[]\n");

    let compact = brain_compact(&db, &["task", "list", "--group", "empty-group"]);
    assert_eq!(compact.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&compact.stdout), COMPACT_HEADER);
}

// R-25: Given task 1 is a member of both group-a and group-b,
// When each group is listed, Then task 1 appears under both, alongside only its own group's other
// members (task 2 under group-a), and the unfiled task 3 appears under neither.
#[test]
fn a_task_in_two_groups_is_listed_under_both() {
    let (_d, db) = fixture();

    let a = brain(&db, &["task", "list", "--group", "group-a"]);
    assert_eq!(a.status.code(), Some(0));
    assert_eq!(listed_ids(&a), vec![1, 2]);

    let b = brain(&db, &["task", "list", "--group", "group-b"]);
    assert_eq!(b.status.code(), Some(0));
    assert_eq!(listed_ids(&b), vec![1]);

    let b_by_id = brain(&db, &["task", "list", "--group", "8"]);
    assert_eq!(b_by_id.status.code(), Some(0));
    assert_eq!(listed_ids(&b_by_id), vec![1]);
}
