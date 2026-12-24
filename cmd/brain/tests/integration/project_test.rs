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
         CREATE TABLE projects (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             name TEXT NOT NULL UNIQUE,
             description TEXT,
             path TEXT,
             status TEXT NOT NULL DEFAULT 'active'
                 CHECK(status IN ('active','paused','completed','archived')),
             created_at TEXT NOT NULL DEFAULT (datetime('now')),
             updated_at TEXT NOT NULL DEFAULT (datetime('now'))
         );",
    )
    .unwrap();
    drop(conn);
    (dir, db_path)
}

#[test]
fn project_create_returns_id() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "project", "create", "--name", "widget",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["project_id"], 1);
}

#[test]
fn project_create_with_description() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "project",
            "create",
            "--name",
            "democli",
            "--description",
            "Brain CLI tool",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(v["project_id"].as_i64().unwrap() > 0);
}

#[test]
fn project_add_is_alias_for_project_create() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "project", "add", "--name", "widget",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "project add should succeed: {:?}",
        output
    );
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["project_id"], 1);
}

#[test]
fn project_list_returns_array() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args(["--db", &db_path, "project", "create", "--name", "widget"])
        .output()
        .unwrap();
    brain_command()
        .args(["--db", &db_path, "project", "create", "--name", "democli"])
        .output()
        .unwrap();
    let output = brain_command()
        .args(["--db", &db_path, "--json", "project", "list"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2);
}

#[test]
fn project_list_filters_by_status() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args(["--db", &db_path, "project", "create", "--name", "widget"])
        .output()
        .unwrap();
    brain_command()
        .args(["--db", &db_path, "project", "create", "--name", "democli"])
        .output()
        .unwrap();
    brain_command()
        .args([
            "--db", &db_path, "project", "update", "1", "--status", "archived",
        ])
        .output()
        .unwrap();
    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "project", "list", "--status", "active",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(v[0]["name"], "democli");
}

#[test]
fn project_update_changes_status() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args(["--db", &db_path, "project", "create", "--name", "widget"])
        .output()
        .unwrap();
    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "project", "update", "1", "--status", "paused",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["project_id"], 1);
    assert_eq!(v["status"], "paused");
}

#[test]
fn project_update_not_found_returns_error() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db", &db_path, "--json", "project", "update", "999", "--status", "paused",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["code"], "NOT_FOUND");
}

#[test]
fn invalid_project_status_rejected_by_parser() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "project",
            "update",
            "1",
            "--status",
            "unknown_status",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
}

#[test]
fn project_create_with_path() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "project",
            "create",
            "--name",
            "widget",
            "--path",
            "/home/example/projects/widget",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["project_id"], 1);

    // Verify path is stored by listing
    let list_output = brain_command()
        .args(["--db", &db_path, "--json", "project", "list"])
        .output()
        .unwrap();
    assert!(list_output.status.success());
    let list: serde_json::Value = serde_json::from_slice(&list_output.stdout).unwrap();
    assert_eq!(list[0]["path"], "/home/example/projects/widget");
}

#[test]
fn project_create_without_path() {
    let (_dir, db_path) = setup_test_db();
    let output = brain_command()
        .args(["--db", &db_path, "project", "create", "--name", "democli"])
        .output()
        .unwrap();
    assert!(output.status.success());

    let list_output = brain_command()
        .args(["--db", &db_path, "--json", "project", "list"])
        .output()
        .unwrap();
    assert!(list_output.status.success());
    let list: serde_json::Value = serde_json::from_slice(&list_output.stdout).unwrap();
    assert!(list[0]["path"].is_null());
}

#[test]
fn project_update_path() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args(["--db", &db_path, "project", "create", "--name", "widget"])
        .output()
        .unwrap();

    let output = brain_command()
        .args([
            "--db",
            &db_path,
            "project",
            "update",
            "1",
            "--path",
            "/home/example/projects/widget",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());

    let list_output = brain_command()
        .args(["--db", &db_path, "--json", "project", "list"])
        .output()
        .unwrap();
    assert!(list_output.status.success());
    let list: serde_json::Value = serde_json::from_slice(&list_output.stdout).unwrap();
    assert_eq!(list[0]["path"], "/home/example/projects/widget");
}

#[test]
fn project_list_includes_path() {
    let (_dir, db_path) = setup_test_db();
    brain_command()
        .args([
            "--db",
            &db_path,
            "project",
            "create",
            "--name",
            "widget",
            "--path",
            "/some/path",
        ])
        .output()
        .unwrap();
    brain_command()
        .args(["--db", &db_path, "project", "create", "--name", "democli"])
        .output()
        .unwrap();

    let output = brain_command()
        .args(["--db", &db_path, "--json", "project", "list"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let list: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 2);

    // Both items have a "path" key (one with value, one null)
    for item in list.as_array().unwrap() {
        assert!(item.get("path").is_some(), "path key must be present");
    }
    // Find widget by name and verify path
    let widget = list
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "widget")
        .unwrap();
    assert_eq!(widget["path"], "/some/path");
    // Find democli and verify null
    let democli = list
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "democli")
        .unwrap();
    assert!(democli["path"].is_null());
}
