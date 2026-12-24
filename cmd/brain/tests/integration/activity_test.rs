// ─── Test-helper lint carve-out ──────────────────────────────────────────
// The root clippy.toml gives test code a looser bar (allow-unwrap-in-tests and
// friends), but that only reaches code inside `#[test]` functions. Helpers such
// as `fn setup()` are not covered. `expect` not `allow`, so each entry leaves
// the gate when its last use does.
#![expect(
    clippy::unwrap_used,
    reason = "test helpers outside #[test] bodies aren't covered by clippy.toml's allow-*-in-tests"
)]

use super::common::brain_command;

fn setup_test_db() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db").to_str().unwrap().to_string();

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE activity_log (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             actor TEXT NOT NULL,
             action TEXT NOT NULL,
             task_id INTEGER,
             target_type TEXT,
             target_id INTEGER,
             summary TEXT,
             created_at TEXT NOT NULL DEFAULT (datetime('now'))
         );",
    )
    .unwrap();
    drop(conn);
    (dir, db_path)
}

#[test]
fn activity_log_minimal_args_returns_id() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "activity",
            "log",
            "--actor",
            "Puck",
            "--action",
            "dispatched",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["activity_id"], 1);
}

#[test]
fn activity_log_full_args() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "activity",
            "log",
            "--actor",
            "Forge",
            "--action",
            "completed",
            "--task-id",
            "42",
            "--target-type",
            "task",
            "--target-id",
            "42",
            "--summary",
            "Finished all the work",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(v["activity_id"].as_i64().unwrap() > 0);
}

#[test]
fn activity_list_returns_array() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "activity",
            "log",
            "--actor",
            "Puck",
            "--action",
            "dispatched",
        ])
        .output()
        .unwrap();
    brain_command()
        .args([
            "--db",
            &db_path,
            "activity",
            "log",
            "--actor",
            "Forge",
            "--action",
            "completed",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args(["--db", &db_path, "--json", "activity", "list"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2);
}

#[test]
fn activity_list_filters_by_actor() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "activity",
            "log",
            "--actor",
            "Puck",
            "--action",
            "dispatched",
        ])
        .output()
        .unwrap();
    brain_command()
        .args([
            "--db",
            &db_path,
            "activity",
            "log",
            "--actor",
            "Forge",
            "--action",
            "completed",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "activity", "list", "--actor", "Puck",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(v[0]["actor"], "Puck");
}

#[test]
fn activity_list_respects_limit() {
    let (_dir, db_path) = setup_test_db();
    for i in 0..5 {
        brain_command()
            .args([
                "--db",
                &db_path,
                "activity",
                "log",
                "--actor",
                "Puck",
                "--action",
                &format!("action_{i}"),
            ])
            .output()
            .unwrap();
    }
    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "activity", "list", "--limit", "3",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 3);
}
