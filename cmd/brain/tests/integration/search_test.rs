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

//! Integration tests for `brain search <terms>`.
//!
//! All fixtures are temp DBs / temp dirs — never a live database.

use super::common::brain_command;

/// Temp DB with just the `tasks` table (matches `task_test.rs`'s fixture
/// shape) — enough for `brain task create/update` and `brain search`.
fn setup_test_db() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db").to_str().unwrap().to_string();

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE tasks (
             id INTEGER PRIMARY KEY, parent_id INTEGER, title TEXT NOT NULL,
             description TEXT, status TEXT NOT NULL DEFAULT 'open', priority TEXT,
             assigned_to TEXT, created_by TEXT NOT NULL, due_date TEXT,
             created_at TEXT NOT NULL DEFAULT (datetime('now')),
             updated_at TEXT NOT NULL DEFAULT (datetime('now')),
             completed_at TEXT, project_id INTEGER,
             -- `task_create`'s INSERT names `repo_id` unconditionally.
             -- Bare INTEGER, no `REFERENCES repos(id)`: there is no `repos`
             -- table here and the CLI runs with `PRAGMA foreign_keys = ON`.
             repo_id INTEGER
         );",
    )
    .unwrap();
    drop(conn);
    (dir, db_path)
}

fn create_task(db_path: &str, title: &str, description: Option<&str>) -> i64 {
    let mut args = vec![
        "--db",
        db_path,
        // `task create` is a write ack and compact by default;
        // this helper parses stdout as JSON, so opt back in.
        "--json",
        "task",
        "create",
        "--title",
        title,
        "--created-by",
        "Puck",
    ];
    if let Some(d) = description {
        args.push("--description");
        args.push(d);
    }
    let out = brain_command().args(&args).output().unwrap();
    assert!(
        out.status.success(),
        "task create failed; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    v["task_id"].as_i64().unwrap()
}

fn update_task_status(db_path: &str, id: i64, status: &str) {
    let id_str = id.to_string();
    let out = brain_command()
        .args([
            "--db", db_path, "--json", "task", "update", &id_str, "--status", status,
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "task update failed; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn run_search(db_path: &str, docs_root: Option<&str>, args: &[&str]) -> std::process::Output {
    // `search` is a read command; `--json` selects the JSON output
    // that every assertion below parses.
    let mut full: Vec<&str> = vec!["--db", db_path, "--json", "search"];
    full.extend_from_slice(args);
    if let Some(root) = docs_root {
        full.push("--docs-root");
        full.push(root);
    }
    brain_command().args(&full).output().unwrap()
}

fn parse_json(out: &std::process::Output) -> serde_json::Value {
    assert!(
        out.status.success(),
        "search command failed; stdout: {}; stderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

// ── one invocation returns both matching tasks and matching
// brain/ files ─────────────────────────────────────────────────────────

#[test]
fn search_returns_both_tasks_and_docs_in_one_invocation() {
    let (_db_dir, db_path) = setup_test_db();
    create_task(&db_path, "lantern rollout plan", None);

    let docs_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        docs_dir.path().join("note.md"),
        "# Note\n\nThis references lantern directly.\n",
    )
    .unwrap();

    let out = run_search(
        &db_path,
        Some(docs_dir.path().to_str().unwrap()),
        &["lantern"],
    );
    let v = parse_json(&out);

    let tasks = v["tasks"].as_array().expect("tasks key must be present");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["title"], "lantern rollout plan");

    let docs = v["docs"].as_array().expect("docs key must be present");
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0]["path"], "note.md");
}

// ── a term matching only a task DESCRIPTION (not its title) is
// found ─────────────────────────────────────────────────────────────────

#[test]
fn search_finds_task_matching_only_description() {
    let (_db_dir, db_path) = setup_test_db();
    create_task(
        &db_path,
        "Quarterly planning",
        Some("mentions onlydesc123 in the body of the description"),
    );
    create_task(&db_path, "Unrelated task", Some("nothing relevant here"));

    // --tasks-only: docs section never runs, so no --docs-root needed.
    let out = run_search(&db_path, None, &["onlydesc123", "--tasks-only"]);
    let v = parse_json(&out);

    let tasks = v["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["title"], "Quarterly planning");
    assert!(
        v.get("docs").is_none(),
        "--tasks-only must omit the docs key"
    );
}

// ── a term matching only file BODY text (no frontmatter) is
// found ──────────────────────────────────────────────────────────────────

#[test]
fn search_finds_doc_matching_only_body_text() {
    let (_db_dir, db_path) = setup_test_db();
    let docs_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        docs_dir.path().join("plain.md"),
        "# Plain\n\nThe body mentions bodytermxyz here.\n",
    )
    .unwrap();

    let out = run_search(
        &db_path,
        Some(docs_dir.path().to_str().unwrap()),
        &["bodytermxyz", "--docs-only"],
    );
    let v = parse_json(&out);

    assert!(
        v.get("tasks").is_none(),
        "--docs-only must omit the tasks key"
    );
    let docs = v["docs"].as_array().unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0]["path"], "plain.md");
    assert_eq!(docs[0]["snippet_source"], "matched_excerpt");
    assert!(
        docs[0]["snippet"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("bodytermxyz")
    );
}

// ── a matched file with YAML `description:` frontmatter shows
// that description; one without shows an excerpt ────────────────────────

#[test]
fn search_docs_shows_frontmatter_description_and_excerpt_fallback() {
    let (_db_dir, db_path) = setup_test_db();
    let docs_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        docs_dir.path().join("with-frontmatter.md"),
        "---\ndescription: Custom description text\n---\n\n# Doc\n\nBody mentions doctermabc.\n",
    )
    .unwrap();
    std::fs::write(
        docs_dir.path().join("without-frontmatter.md"),
        "# Doc\n\nThis body text has doctermabc in it.\n",
    )
    .unwrap();

    let out = run_search(
        &db_path,
        Some(docs_dir.path().to_str().unwrap()),
        &["doctermabc", "--docs-only"],
    );
    let v = parse_json(&out);
    let docs = v["docs"].as_array().unwrap();
    assert_eq!(docs.len(), 2);

    let with_fm = docs
        .iter()
        .find(|d| d["path"] == "with-frontmatter.md")
        .expect("with-frontmatter.md must be present");
    assert_eq!(with_fm["snippet"], "Custom description text");
    assert_eq!(with_fm["snippet_source"], "frontmatter_description");

    let without_fm = docs
        .iter()
        .find(|d| d["path"] == "without-frontmatter.md")
        .expect("without-frontmatter.md must be present");
    assert_eq!(without_fm["snippet_source"], "matched_excerpt");
    assert!(
        without_fm["snippet"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("doctermabc")
    );
}

// ── --tasks-only and --docs-only each suppress the other
// section ────────────────────────────────────────────────────────────────

#[test]
fn search_tasks_only_and_docs_only_each_suppress_the_other_section() {
    let (_db_dir, db_path) = setup_test_db();
    create_task(&db_path, "suppresstest task", None);

    let docs_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        docs_dir.path().join("doc.md"),
        "mentions suppresstest in the body\n",
    )
    .unwrap();
    let docs_root = docs_dir.path().to_str().unwrap();

    let tasks_only_out = run_search(&db_path, Some(docs_root), &["suppresstest", "--tasks-only"]);
    let tasks_only_v = parse_json(&tasks_only_out);
    assert!(tasks_only_v.get("tasks").is_some());
    assert!(tasks_only_v.get("docs").is_none());

    let docs_only_out = run_search(&db_path, Some(docs_root), &["suppresstest", "--docs-only"]);
    let docs_only_v = parse_json(&docs_only_out);
    assert!(docs_only_v.get("docs").is_some());
    assert!(docs_only_v.get("tasks").is_none());
}

#[test]
fn search_tasks_only_and_docs_only_together_is_rejected_by_clap() {
    let (_db_dir, db_path) = setup_test_db();
    let out = run_search(&db_path, None, &["anything", "--tasks-only", "--docs-only"]);
    assert!(
        !out.status.success(),
        "clap's conflicts_with should reject --tasks-only + --docs-only together"
    );
}

// ── search covers ALL task statuses, verified with a done task ──

#[test]
fn search_finds_done_task() {
    let (_db_dir, db_path) = setup_test_db();
    let id = create_task(&db_path, "archival term xyz", None);
    update_task_status(&db_path, id, "done");

    let out = run_search(&db_path, None, &["archival", "--tasks-only"]);
    let v = parse_json(&out);
    let tasks = v["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["title"], "archival term xyz");
    assert_eq!(tasks[0]["status"], "done");
}

// ── Bonus: default docs-root resolution (parent of --db path) ──────────

#[test]
fn search_docs_root_defaults_to_db_path_parent_when_flag_omitted() {
    let (db_dir, db_path) = setup_test_db();
    // Sibling .md file in the same directory as test.db — the fallback
    // docs root is the parent directory of the resolved db path.
    std::fs::write(
        db_dir.path().join("sibling.md"),
        "mentions defaultroottermxyz in the body\n",
    )
    .unwrap();

    // No --docs-root flag at all.
    let out = run_search(&db_path, None, &["defaultroottermxyz", "--docs-only"]);
    let v = parse_json(&out);
    let docs = v["docs"].as_array().unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0]["path"], "sibling.md");
}

// ── Empty terms is a fail-loud constraint violation, not a whole-corpus
// dump ────────────────────────────────────────────────────────────────────

#[test]
fn search_rejects_empty_terms() {
    let (_db_dir, db_path) = setup_test_db();
    let out = run_search(&db_path, None, &[""]);
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("CONSTRAINT_VIOLATION"), "got: {stdout}");
}
