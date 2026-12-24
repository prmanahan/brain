// ─── Test-helper lint carve-out ──────────────────────────────────────────
// The root clippy.toml gives test code a looser bar (allow-unwrap-in-tests and
// friends), but that only reaches code inside `#[test]` functions. Helpers such
// as `fn setup()` are not covered. `expect` not `allow`, so each entry leaves
// the gate when its last use does.
#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "test helpers outside #[test] bodies aren't covered by clippy.toml's allow-*-in-tests"
)]

//! Integration tests for `brain repo` subcommands.
//!
//! Route: the setup helper creates the database with `brain init` and seeds one project.

use super::common::{brain_command, init_db};

/// Build an initialized temp database and seed a `platform` project, with id 6 so tests can
/// reference `--project 6` directly. Tests that need more projects insert them.
fn setup_test_db() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db").to_str().unwrap().to_string();

    init_db(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();

    // Seed a baseline project so repo rows have a real FK target. Project
    // id is explicit (6) so tests can reference `--project 6` directly.
    conn.execute(
        "INSERT INTO projects (id, name, description, path)
         VALUES (6, 'platform', 'Puck Platform', '/tmp/platform')",
        [],
    )
    .unwrap();

    drop(conn);
    (dir, db_path)
}

/// Run `brain` with the standard `--db <path>` prefix plus the provided
/// args. Returns the raw `Output` so tests can inspect stdout/stderr/exit.
fn brain(db_path: &str, args: &[&str]) -> std::process::Output {
    // `--json` selects JSON output, which every assertion here parses.
    let mut cmd_args: Vec<&str> = vec!["--db", db_path, "--json"];
    cmd_args.extend_from_slice(args);
    brain_command().args(&cmd_args).output().unwrap()
}

/// Helper: add a repo, return the `repo_id`. Panics on failure (makes the
/// calling test fail with a clear message rather than obscure JSON parse).
fn add_repo(db_path: &str, name: &str, path: &str) -> i64 {
    let out = brain(
        db_path,
        &[
            "repo",
            "add",
            "--name",
            name,
            "--path",
            path,
            "--project",
            "6",
        ],
    );
    assert!(
        out.status.success(),
        "repo add failed for name={name}: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    v["repo_id"].as_i64().unwrap()
}

// ============================================================================
// Scenario: Register a new repo for an existing project
// ============================================================================

#[test]
fn repo_add_returns_id() {
    let (_dir, db_path) = setup_test_db();
    let out = brain(
        &db_path,
        &[
            "repo",
            "add",
            "--name",
            "democli",
            "--path",
            "/home/example/repos/democli",
            "--project",
            "6",
            "--remote",
            "git@github.com:example/democli.git",
            "--visibility",
            "private",
        ],
    );
    assert!(
        out.status.success(),
        "repo add should succeed: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        v["repo_id"].as_i64().unwrap() > 0,
        "repo_id must be a positive integer, got {v:?}"
    );
}

#[test]
fn repo_add_minimal_fields_uses_defaults() {
    // `brain repo`: visibility default `private`, default_branch
    // default `main`. Only --name and --path are required; --project is
    // optional (the FK is nullable).
    let (_dir, db_path) = setup_test_db();
    let out = brain(
        &db_path,
        &["repo", "add", "--name", "lone-repo", "--path", "/tmp/lone"],
    );
    assert!(
        out.status.success(),
        "minimal repo add should succeed: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );

    // Verify defaults landed via show.
    let show = brain(&db_path, &["repo", "show", "lone-repo"]);
    assert!(show.status.success());
    let v: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(
        v["visibility"], "private",
        "visibility default must be private"
    );
    assert_eq!(
        v["default_branch"], "main",
        "default_branch default must be main"
    );
    assert!(
        v["project_id"].is_null(),
        "project_id should be NULL when --project omitted"
    );
}

#[test]
fn repo_add_shows_in_list_filtered_by_project() {
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "democli", "/home/example/repos/democli");
    let out = brain(&db_path, &["repo", "list", "--project", "6"]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let arr = v.as_array().expect("list output must be array");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["name"], "democli");
}

// ============================================================================
// Scenario: `brain repo update` partial field change
// ============================================================================

#[test]
fn repo_update_visibility_only_changes_that_field() {
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "democli", "/tmp/democli");

    // Capture all fields before.
    let before = brain(&db_path, &["repo", "show", "democli"]);
    let before_v: serde_json::Value = serde_json::from_slice(&before.stdout).unwrap();
    assert_eq!(before_v["visibility"], "private");

    // Update only visibility.
    let out = brain(
        &db_path,
        &["repo", "update", "democli", "--visibility", "public"],
    );
    assert!(
        out.status.success(),
        "update should succeed: stderr={:?}",
        String::from_utf8_lossy(&out.stderr),
    );

    // Re-show; all non-visibility fields unchanged.
    let after = brain(&db_path, &["repo", "show", "democli"]);
    let after_v: serde_json::Value = serde_json::from_slice(&after.stdout).unwrap();
    assert_eq!(after_v["visibility"], "public");
    assert_eq!(after_v["name"], before_v["name"]);
    assert_eq!(after_v["path"], before_v["path"]);
    assert_eq!(after_v["remote_url"], before_v["remote_url"]);
    assert_eq!(after_v["default_branch"], before_v["default_branch"]);
    assert_eq!(after_v["project_id"], before_v["project_id"]);
}

// ============================================================================
// Scenario: `brain repo update` with no mutable flags is a no-op
// ============================================================================

#[test]
fn repo_update_no_flags_is_noop_exits_zero() {
    // Capture updated_at before and after — a correct no-op impl must NOT
    // bump the timestamp. Without this, a bogus impl that runs
    // `UPDATE ... SET updated_at = datetime('now')` would pass the test
    // (exit 0, no other column changed).
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "democli", "/tmp/democli");

    let before = brain(&db_path, &["repo", "show", "democli"]);
    let before_v: serde_json::Value = serde_json::from_slice(&before.stdout).unwrap();
    let before_updated = before_v["updated_at"].as_str().unwrap().to_string();

    // Sleep briefly so `datetime('now')` would produce a different value if
    // the impl wrongly runs an UPDATE. SQLite CURRENT_TIMESTAMP resolution
    // is 1 second, so wait slightly longer than that.
    std::thread::sleep(std::time::Duration::from_millis(1100));

    let out = brain(&db_path, &["repo", "update", "democli"]);
    assert!(out.status.success(), "no-op update must exit 0");

    let after = brain(&db_path, &["repo", "show", "democli"]);
    let after_v: serde_json::Value = serde_json::from_slice(&after.stdout).unwrap();
    let after_updated = after_v["updated_at"].as_str().unwrap();

    assert_eq!(
        before_updated, after_updated,
        "no-op update must NOT bump updated_at (got before={before_updated}, after={after_updated})"
    );
}

// ============================================================================
// Scenario: `brain repo show` name-vs-id lookup
// ============================================================================

#[test]
fn repo_show_by_numeric_id() {
    let (_dir, db_path) = setup_test_db();
    let id = add_repo(&db_path, "democli", "/tmp/democli");
    let id_str = id.to_string();

    let out = brain(&db_path, &["repo", "show", &id_str]);
    assert!(
        out.status.success(),
        "show by numeric id should succeed: stderr={:?}",
        String::from_utf8_lossy(&out.stderr),
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["name"], "democli");
    assert_eq!(v["id"].as_i64().unwrap(), id);
}

#[test]
fn repo_show_by_name() {
    let (_dir, db_path) = setup_test_db();
    let id = add_repo(&db_path, "democli", "/tmp/democli");

    let out = brain(&db_path, &["repo", "show", "democli"]);
    assert!(
        out.status.success(),
        "show by name should succeed: stderr={:?}",
        String::from_utf8_lossy(&out.stderr),
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["name"], "democli");
    assert_eq!(v["id"].as_i64().unwrap(), id);
}

#[test]
fn repo_show_numeric_argument_is_id_first() {
    // A numeric argument SHALL be tried as id first; on miss, SHALL be tried as
    // name.
    //
    // The purely-numeric CHECK prevents us from creating a repo named `"1"`,
    // but we can still prove id-first semantics: create repo A with id=1
    // and repo B with a name that starts with a digit but isn't purely
    // numeric (passes the CHECK). Then `show 1` must return A (by id),
    // never B (by prefix match).
    let (_dir, db_path) = setup_test_db();
    let id_a = add_repo(&db_path, "alpha", "/tmp/alpha");
    add_repo(&db_path, "1a", "/tmp/1a"); // legal name — not purely numeric

    let id_str = id_a.to_string();
    let out = brain(&db_path, &["repo", "show", &id_str]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        v["name"], "alpha",
        "numeric argument must resolve by id first, not as a name prefix"
    );
}

#[test]
fn repo_show_not_found_errors() {
    let (_dir, db_path) = setup_test_db();
    let out = brain(&db_path, &["repo", "show", "does-not-exist"]);
    assert!(
        !out.status.success(),
        "show on missing repo must exit non-zero"
    );
    // The `<name-or-id>` resolver reports `NotFoundRef`, not `NotFound { id: 0 }`.
    // The user-visible text is pinned here: the message must name the token the
    // caller typed, and the machine-readable code must stay NOT_FOUND.
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"], "repo not found");
    assert_eq!(v["code"], "NOT_FOUND");
    assert_eq!(
        v["detail"],
        "no repo matching 'does-not-exist' (tried id, then name)"
    );
}

// ============================================================================
// Scenario: List repos for a consolidated project
// ============================================================================

#[test]
fn repo_list_all_three_consolidated_repos() {
    // List repos for a consolidated project: the platform project (id 6) has
    // repos: democli, gadget, report-runner.
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "democli", "/tmp/democli");
    add_repo(&db_path, "gadget", "/tmp/gadget");
    add_repo(&db_path, "report-runner", "/tmp/report-runner");

    let out = brain(&db_path, &["repo", "list", "--project", "6"]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let arr = v.as_array().expect("list output must be array");
    assert_eq!(arr.len(), 3);

    let names: Vec<&str> = arr.iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"democli"));
    assert!(names.contains(&"gadget"));
    assert!(names.contains(&"report-runner"));

    // Each entry has the expected shape.
    for entry in arr {
        for field in [
            "id",
            "name",
            "path",
            "project_id",
            "remote_url",
            "visibility",
            "default_branch",
        ] {
            assert!(
                entry.get(field).is_some(),
                "list entry missing field {field}: {entry:?}"
            );
        }
    }
}

#[test]
fn repo_list_no_filter_returns_all() {
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "r1", "/tmp/r1");
    add_repo(&db_path, "r2", "/tmp/r2");

    let out = brain(&db_path, &["repo", "list"]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2);
}

#[test]
fn repo_list_visibility_filter_public() {
    let (_dir, db_path) = setup_test_db();
    // Two private (default) and one public.
    add_repo(&db_path, "priv-a", "/tmp/priva");
    add_repo(&db_path, "priv-b", "/tmp/privb");
    let out = brain(
        &db_path,
        &[
            "repo",
            "add",
            "--name",
            "pub-c",
            "--path",
            "/tmp/pubc",
            "--project",
            "6",
            "--visibility",
            "public",
        ],
    );
    assert!(out.status.success());

    let out = brain(&db_path, &["repo", "list", "--visibility", "public"]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["name"], "pub-c");
}

#[test]
fn repo_list_visibility_filter_private() {
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "priv-a", "/tmp/priva");
    let out = brain(
        &db_path,
        &[
            "repo",
            "add",
            "--name",
            "pub-c",
            "--path",
            "/tmp/pubc",
            "--project",
            "6",
            "--visibility",
            "public",
        ],
    );
    assert!(out.status.success());

    let out = brain(&db_path, &["repo", "list", "--visibility", "private"]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["name"], "priv-a");
}

// ============================================================================
// Scenario: Repo removal with linked tasks — refuse and --force branches
// ============================================================================

/// Direct-DB helper: insert a task with a repo_id by SQL, so these tests do not
/// depend on `brain task create --repo`.
fn insert_task_linked_to_repo(db_path: &str, task_id: i64, title: &str, repo_id: i64) {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.execute(
        "INSERT INTO tasks (id, title, created_by, project_id, repo_id)
         VALUES (?1, ?2, 'Puck', 6, ?3)",
        rusqlite::params![task_id, title, repo_id],
    )
    .unwrap();
}

#[test]
fn repo_remove_refuses_when_tasks_reference() {
    let (_dir, db_path) = setup_test_db();
    let repo_id = add_repo(&db_path, "gadget", "/tmp/gadget");
    insert_task_linked_to_repo(&db_path, 1, "task referencing gadget", repo_id);

    let out = brain(&db_path, &["repo", "remove", "gadget"]);
    assert!(
        !out.status.success(),
        "remove without --force must fail when tasks reference the repo"
    );

    // Stderr (or err-shaped stdout) should mention the task id. We check
    // both streams because brain CLI prints errors to stdout per its
    // convention (see main.rs main()).
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        combined.contains('1'),
        "error output should mention the referencing task id: got {combined}"
    );

    // Repo row still present.
    let show = brain(&db_path, &["repo", "show", "gadget"]);
    assert!(
        show.status.success(),
        "repo row must still exist after refused remove"
    );
}

#[test]
fn repo_remove_force_nulls_referencing_task_repo_ids() {
    let (_dir, db_path) = setup_test_db();
    let repo_id = add_repo(&db_path, "gadget", "/tmp/gadget");
    insert_task_linked_to_repo(&db_path, 1, "task referencing gadget", repo_id);

    let out = brain(&db_path, &["repo", "remove", "gadget", "--force"]);
    assert!(
        out.status.success(),
        "remove --force must succeed: stderr={:?}",
        String::from_utf8_lossy(&out.stderr),
    );

    // Repo gone.
    let show = brain(&db_path, &["repo", "show", "gadget"]);
    assert!(!show.status.success(), "repo must be gone after --force");

    // Task still exists but its repo_id is now NULL.
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let repo_id_after: Option<i64> = conn
        .query_row("SELECT repo_id FROM tasks WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert!(
        repo_id_after.is_none(),
        "task.repo_id must be NULL after --force remove; got {repo_id_after:?}"
    );
}

#[test]
fn repo_remove_without_tasks_succeeds() {
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "lonely", "/tmp/lonely");
    let out = brain(&db_path, &["repo", "remove", "lonely"]);
    assert!(
        out.status.success(),
        "remove on unreferenced repo must succeed: stderr={:?}",
        String::from_utf8_lossy(&out.stderr),
    );

    // Gone.
    let show = brain(&db_path, &["repo", "show", "lonely"]);
    assert!(!show.status.success());
}

// ============================================================================
// Purely-numeric name rejected by DB CHECK; CLI surfaces error clearly
// ============================================================================

#[test]
fn repo_add_purely_numeric_name_rejected() {
    let (_dir, db_path) = setup_test_db();
    let out = brain(
        &db_path,
        &[
            "repo",
            "add",
            "--name",
            "42",
            "--path",
            "/tmp/42",
            "--project",
            "6",
        ],
    );
    assert!(
        !out.status.success(),
        "purely-numeric name must be rejected (CHECK constraint)"
    );
}

#[test]
fn repo_add_alphanumeric_name_accepted() {
    // Contrast: `42a` is NOT purely numeric and must succeed.
    let (_dir, db_path) = setup_test_db();
    let out = brain(
        &db_path,
        &[
            "repo",
            "add",
            "--name",
            "42a",
            "--path",
            "/tmp/42a",
            "--project",
            "6",
        ],
    );
    assert!(
        out.status.success(),
        "alphanumeric name must pass the CHECK: stderr={:?}",
        String::from_utf8_lossy(&out.stderr),
    );
}

// ============================================================================
// Unique name collision reported clearly
// ============================================================================

#[test]
fn repo_add_duplicate_name_rejected() {
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "democli", "/tmp/democli-a");
    let out = brain(
        &db_path,
        &[
            "repo",
            "add",
            "--name",
            "democli",
            "--path",
            "/tmp/democli-b",
            "--project",
            "6",
        ],
    );
    assert!(
        !out.status.success(),
        "duplicate repos.name must be rejected (UNIQUE constraint)"
    );
}

// ============================================================================
// Visibility CHECK enforced — CLI rejects `--visibility bad`
// ============================================================================

#[test]
fn repo_add_invalid_visibility_rejected() {
    // Mirrors `invalid_status_rejected_by_parser` in task_test.rs — clap
    // should reject an invalid enum value at parse time.
    let (_dir, db_path) = setup_test_db();
    let out = brain(
        &db_path,
        &[
            "repo",
            "add",
            "--name",
            "r",
            "--path",
            "/tmp/r",
            "--project",
            "6",
            "--visibility",
            "bad",
        ],
    );
    assert!(!out.status.success(), "--visibility bad must be rejected");
}

#[test]
fn repo_update_invalid_visibility_rejected() {
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "democli", "/tmp/democli");
    let out = brain(
        &db_path,
        &["repo", "update", "democli", "--visibility", "bad"],
    );
    assert!(!out.status.success());
}

// ============================================================================
// `--project none` nulls the FK
// ============================================================================

#[test]
fn repo_update_project_none_nulls_fk() {
    let (_dir, db_path) = setup_test_db();
    let id = add_repo(&db_path, "democli", "/tmp/democli");

    // Sanity: project_id starts at 6.
    let before = brain(&db_path, &["repo", "show", "democli"]);
    let before_v: serde_json::Value = serde_json::from_slice(&before.stdout).unwrap();
    assert_eq!(before_v["project_id"].as_i64().unwrap(), 6);

    let out = brain(
        &db_path,
        &["repo", "update", "democli", "--project", "none"],
    );
    assert!(
        out.status.success(),
        "update --project none must succeed: stderr={:?}",
        String::from_utf8_lossy(&out.stderr),
    );

    let after = brain(&db_path, &["repo", "show", "democli"]);
    let after_v: serde_json::Value = serde_json::from_slice(&after.stdout).unwrap();
    assert!(
        after_v["project_id"].is_null(),
        "project_id must be null after --project none; got {:?}",
        after_v["project_id"]
    );

    // And the repo row still exists (just with a nulled FK).
    assert_eq!(after_v["id"].as_i64().unwrap(), id);
}

#[test]
fn repo_update_project_to_other_project_changes_fk() {
    // Seed a second project so we can verify --project <n> with n != 6.
    let (_dir, db_path) = setup_test_db();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute(
        "INSERT INTO projects (id, name) VALUES (9, 'other-project')",
        [],
    )
    .unwrap();
    drop(conn);

    add_repo(&db_path, "democli", "/tmp/democli");
    let out = brain(&db_path, &["repo", "update", "democli", "--project", "9"]);
    assert!(
        out.status.success(),
        "update --project 9 must succeed: stderr={:?}",
        String::from_utf8_lossy(&out.stderr),
    );

    let after = brain(&db_path, &["repo", "show", "democli"]);
    let after_v: serde_json::Value = serde_json::from_slice(&after.stdout).unwrap();
    assert_eq!(after_v["project_id"].as_i64().unwrap(), 9);
}

// ============================================================================
// JSON output shape — show returns a single object, list returns an array,
// mutations return `{"repo_id": N, "status": "…"}`-style.
// ============================================================================

#[test]
fn repo_add_json_shape_is_single_object_with_repo_id() {
    let (_dir, db_path) = setup_test_db();
    let out = brain(
        &db_path,
        &[
            "repo",
            "add",
            "--name",
            "democli",
            "--path",
            "/tmp/democli",
            "--project",
            "6",
        ],
    );
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v.is_object(), "add output must be a JSON object");
    assert!(
        v.get("repo_id").is_some(),
        "mutation output must include `repo_id` key (mirrors task_id convention)"
    );
}

#[test]
fn repo_show_json_shape_is_single_object() {
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "democli", "/tmp/democli");
    let out = brain(&db_path, &["repo", "show", "democli"]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v.is_object(), "show output must be a single JSON object");

    // Full field inventory.
    for field in [
        "id",
        "project_id",
        "name",
        "path",
        "remote_url",
        "visibility",
        "default_branch",
        "created_at",
        "updated_at",
    ] {
        assert!(
            v.get(field).is_some(),
            "show output missing field `{field}`: {v:?}"
        );
    }
}

#[test]
fn repo_list_json_shape_is_array() {
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "democli", "/tmp/democli");
    let out = brain(&db_path, &["repo", "list"]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v.is_array(), "list output must be a JSON array");
}

// ============================================================================
// Additional update-field coverage (per §CLI — `brain repo update`)
// ============================================================================

#[test]
fn repo_update_path_changes_path_only() {
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "democli", "/tmp/old-path");
    let out = brain(
        &db_path,
        &["repo", "update", "democli", "--path", "/tmp/new-path"],
    );
    assert!(out.status.success(), "path update must succeed");
    let show = brain(&db_path, &["repo", "show", "democli"]);
    let v: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(v["path"], "/tmp/new-path");
}

#[test]
fn repo_update_remote_changes_remote_only() {
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "democli", "/tmp/democli");
    let out = brain(
        &db_path,
        &[
            "repo",
            "update",
            "democli",
            "--remote",
            "git@github.com:example/democli.git",
        ],
    );
    assert!(out.status.success());
    let show = brain(&db_path, &["repo", "show", "democli"]);
    let v: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(v["remote_url"], "git@github.com:example/democli.git");
}

#[test]
fn repo_update_default_branch_only() {
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "democli", "/tmp/democli");
    let out = brain(
        &db_path,
        &["repo", "update", "democli", "--default-branch", "develop"],
    );
    assert!(out.status.success());
    let show = brain(&db_path, &["repo", "show", "democli"]);
    let v: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(v["default_branch"], "develop");
}

// ============================================================================
// Update by numeric id also works (parallel to show id/name resolution)
// ============================================================================

#[test]
fn repo_update_by_numeric_id() {
    let (_dir, db_path) = setup_test_db();
    let id = add_repo(&db_path, "democli", "/tmp/democli");
    let id_str = id.to_string();
    let out = brain(
        &db_path,
        &["repo", "update", &id_str, "--visibility", "public"],
    );
    assert!(
        out.status.success(),
        "update by id must succeed: stderr={:?}",
        String::from_utf8_lossy(&out.stderr),
    );
    let show = brain(&db_path, &["repo", "show", "democli"]);
    let v: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(v["visibility"], "public");
}

#[test]
fn repo_remove_by_numeric_id() {
    let (_dir, db_path) = setup_test_db();
    let id = add_repo(&db_path, "democli", "/tmp/democli");
    let id_str = id.to_string();
    let out = brain(&db_path, &["repo", "remove", &id_str]);
    assert!(out.status.success());
    let show = brain(&db_path, &["repo", "show", "democli"]);
    assert!(!show.status.success(), "repo must be gone");
}

// ============================================================================
// Update on a nonexistent repo errors clearly
// ============================================================================

#[test]
fn repo_update_nonexistent_errors() {
    let (_dir, db_path) = setup_test_db();
    let out = brain(
        &db_path,
        &["repo", "update", "ghost", "--visibility", "public"],
    );
    assert!(!out.status.success(), "update on missing repo must fail");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["code"], "NOT_FOUND");
    assert_eq!(
        v["detail"],
        "no repo matching 'ghost' (tried id, then name)"
    );
}

#[test]
fn repo_remove_nonexistent_errors() {
    let (_dir, db_path) = setup_test_db();
    let out = brain(&db_path, &["repo", "remove", "ghost"]);
    assert!(!out.status.success(), "remove on missing repo must fail");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["code"], "NOT_FOUND");
    assert_eq!(
        v["detail"],
        "no repo matching 'ghost' (tried id, then name)"
    );
}

// ============================================================================
// Pin test: multiple mutable flags in one update call all land
// ============================================================================

// Pins the dynamic SET-clause logic used by multi-field updates.
#[test]
fn repo_update_multiple_fields_in_one_call() {
    let (_dir, db_path) = setup_test_db();
    add_repo(&db_path, "democli", "/tmp/democli");

    let out = brain(
        &db_path,
        &[
            "repo",
            "update",
            "democli",
            "--visibility",
            "public",
            "--default-branch",
            "trunk",
            "--remote",
            "git@github.com:example/democli.git",
        ],
    );
    assert!(
        out.status.success(),
        "multi-field update should succeed: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );

    // Verify all three fields landed in one UPDATE.
    let show = brain(&db_path, &["repo", "show", "democli"]);
    assert!(show.status.success());
    let v: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(v["visibility"], "public", "visibility must update");
    assert_eq!(v["default_branch"], "trunk", "default_branch must update");
    assert_eq!(
        v["remote_url"], "git@github.com:example/democli.git",
        "remote_url must update"
    );
}

// ============================================================================
// Pin test: `repos.path` has no UNIQUE constraint
// ============================================================================

// Two repos may share a path (e.g., the same clone used
// by multiple logical projects). Only `repos.name` is UNIQUE. This test
// locks that invariant so a future migration adding UNIQUE(path) fails loudly.
#[test]
fn repo_add_duplicate_path_allowed() {
    let (_dir, db_path) = setup_test_db();

    // Two different names, identical paths — both must succeed.
    let id_a = add_repo(&db_path, "repo-a", "/tmp/shared");
    let id_b = add_repo(&db_path, "repo-b", "/tmp/shared");
    assert_ne!(id_a, id_b, "distinct repos must receive distinct ids");

    // List confirms both rows exist.
    let out = brain(&db_path, &["repo", "list"]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let arr = v.as_array().expect("list output must be array");

    let shared_path_rows: Vec<&serde_json::Value> =
        arr.iter().filter(|r| r["path"] == "/tmp/shared").collect();
    assert_eq!(
        shared_path_rows.len(),
        2,
        "both rows with duplicate path must be present: got {arr:?}"
    );

    let names: Vec<&str> = shared_path_rows
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"repo-a"), "repo-a must be listed");
    assert!(names.contains(&"repo-b"), "repo-b must be listed");
}
