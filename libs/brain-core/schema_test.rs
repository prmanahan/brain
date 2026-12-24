//! How the finished schema behaves (constraints, defaults, cascades, foreign keys), on databases
//! built from `migrations/base-schema.sql`, and the fixture helper other test modules use to take
//! single tables from it.

use crate::db::Database;
use crate::init::BASE_SCHEMA;

/// Create the named tables, with their indexes, exactly as the base schema declares them.
pub(crate) fn create_tables(db: &Database, tables: &[&str]) {
    for table in tables {
        let header = format!("CREATE TABLE {table} (");
        let index_on = format!(" ON {table}(");
        let wanted: Vec<&str> = BASE_SCHEMA
            .split(";\n\n")
            .filter(|s| {
                s.starts_with(&header) || s.starts_with("CREATE INDEX") && s.contains(&index_on)
            })
            .collect();
        assert!(
            wanted.iter().any(|s| s.starts_with(&header)),
            "base schema has no table {table}"
        );
        for statement in wanted {
            db.conn.execute_batch(statement).unwrap();
        }
    }
}

/// The whole base schema.
fn db() -> Database {
    let db = Database::in_memory().unwrap();
    db.conn.execute_batch(BASE_SCHEMA).unwrap();
    db
}

/// One project, repo, carrier root, task and group, each with id 1.
fn seeded() -> Database {
    let db = db();
    db.conn
        .execute_batch(
            "INSERT INTO projects (id, name) VALUES (1, 'p1');
             INSERT INTO repos (id, project_id, name, path) VALUES (1, 1, 'acme', '/tmp/acme');
             INSERT INTO carrier_roots (id, repo_id, name, path) VALUES (1, 1, 'main', '/tmp/r');
             INSERT INTO tasks (id, title, created_by) VALUES (1, 't', 'a');
             INSERT INTO groups (id, name, description) VALUES (1, 'g1', 'desc');",
        )
        .unwrap();
    db
}

#[track_caller]
fn rejects(db: &Database, sql: &str, constraint: &str) {
    let err = db.conn.execute(sql, []).expect_err(sql).to_string();
    assert!(err.contains(constraint), "{sql}: {err}");
}

#[track_caller]
fn accepts(db: &Database, sql: &str) {
    db.conn.execute(sql, []).expect(sql);
}

fn count(db: &Database, sql: &str) -> i64 {
    db.conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn text(db: &Database, sql: &str) -> Option<String> {
    db.conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn the_base_schema_seeds_no_rows() {
    let db = db();
    for table in [
        "schema_migrations",
        "projects",
        "activity_log",
        "tasks",
        "repos",
        "brain_file_transactions",
        "groups",
        "task_groups",
        "carrier_roots",
        "carrier_session_bindings",
    ] {
        assert_eq!(
            count(&db, &format!("SELECT count(*) FROM {table}")),
            0,
            "{table}"
        );
    }
}

#[test]
fn repos_constraints_and_defaults() {
    let db = seeded();
    let insert = "INSERT INTO repos (name, path, visibility) VALUES";
    rejects(&db, &format!("{insert} ('r', '/tmp/r', 'green')"), "CHECK");
    accepts(&db, &format!("{insert} ('pub', '/tmp/a', 'public')"));
    accepts(&db, &format!("{insert} ('priv', '/tmp/b', 'private')"));
    let bare = "INSERT INTO repos (name, path) VALUES";
    rejects(&db, &format!("{bare} ('42', '/tmp/42')"), "CHECK");
    accepts(&db, &format!("{bare} ('42a', '/tmp/42a')"));
    rejects(&db, &format!("{bare} ('42a', '/tmp/other')"), "UNIQUE");
    // Two repos may share a path: a bare clone and a worktree, say.
    accepts(&db, &format!("{bare} ('twin', '/tmp/42a')"));
    let column = |c: &str| text(&db, &format!("SELECT {c} FROM repos WHERE name = '42a'"));
    assert_eq!(column("visibility").as_deref(), Some("private"));
    assert_eq!(column("default_branch").as_deref(), Some("main"));
    for stamp in ["created_at", "updated_at"] {
        assert!(column(stamp).is_some_and(|v| !v.is_empty()), "{stamp}");
    }
}

#[test]
fn task_repo_id_is_nullable_checked_and_independent_of_the_task_project() {
    let db = seeded();
    let insert = "INSERT INTO tasks (title, created_by, project_id, repo_id) VALUES";
    rejects(&db, &format!("{insert} ('t', 'a', 1, 9999)"), "FOREIGN KEY");
    accepts(&db, &format!("{insert} ('t', 'a', 1, NULL)"));
    // A task's project need not be its repo's project.
    accepts(&db, "INSERT INTO projects (id, name) VALUES (2, 'p2')");
    accepts(&db, &format!("{insert} ('t', 'a', 2, 1)"));
}

#[test]
fn deleting_a_project_leaves_its_repo_with_no_project() {
    let db = db();
    db.conn
        .execute_batch(
            "INSERT INTO projects (id, name) VALUES (42, 'gone');
             INSERT INTO repos (project_id, name, path) VALUES (42, 'r1', '/tmp/r1');
             DELETE FROM projects WHERE id = 42;",
        )
        .unwrap();
    assert_eq!(
        count(&db, "SELECT count(*) FROM repos WHERE project_id IS NULL"),
        1
    );
}

#[test]
fn brain_file_transactions_constraints() {
    let db = db();
    let columns = [
        "session_id",
        "worktree_path",
        "start_point_sha",
        "worktree_base_sha",
        "target_branch",
        "commit_message",
    ];
    let insert = |values: [&str; 6]| {
        format!(
            "INSERT INTO brain_file_transactions ({}) VALUES ({})",
            columns.join(", "),
            values.join(", ")
        )
    };
    let good = ["'s1'", "'/tmp/wt'", "'abc'", "'abc'", "'main'", "'msg'"];
    accepts(&db, &insert(good));
    // The key is the session id alone: a second transaction elsewhere is still a duplicate.
    let mut elsewhere = good;
    elsewhere[1] = "'/tmp/wt2'";
    rejects(&db, &insert(elsewhere), "UNIQUE");
    accepts(
        &db,
        &format!(
            "INSERT INTO brain_file_transactions ({}) VALUES ('s3', '/tmp/wt', 'abc', 'abc', 'main')",
            columns[..5].join(", ")
        ),
    );
    assert_eq!(
        text(
            &db,
            "SELECT commit_message FROM brain_file_transactions WHERE session_id = 's3'"
        )
        .as_deref(),
        Some("brain file tx: message not recorded")
    );
    for (i, column) in columns.iter().enumerate().skip(1) {
        let mut values = good;
        values[0] = "'s2'";
        values[i] = "NULL";
        rejects(
            &db,
            &insert(values),
            &format!("NOT NULL constraint failed: brain_file_transactions.{column}"),
        );
    }
    // STRICT: a blob is not coerced into a TEXT column.
    let mut blob = good;
    blob[0] = "x'00'";
    rejects(&db, &insert(blob), "cannot store BLOB");
}

#[test]
fn groups_constraints() {
    let db = seeded();
    let insert = "INSERT INTO groups (name, description) VALUES";
    rejects(&db, &format!("{insert} ('g1', 'd')"), "UNIQUE");
    rejects(&db, &format!("{insert} ('42', 'd')"), "CHECK");
    rejects(&db, &format!("{insert} ('a', '')"), "CHECK");
    rejects(&db, &format!("{insert} ('b', '   ')"), "CHECK");
    rejects(&db, "INSERT INTO groups (name) VALUES ('c')", "NOT NULL");
}

#[test]
fn task_groups_keys_and_cascade() {
    let db = seeded();
    let insert = "INSERT INTO task_groups (task_id, group_id) VALUES";
    rejects(&db, &format!("{insert} (9999, 1)"), "FOREIGN KEY");
    rejects(&db, &format!("{insert} (1, 9999)"), "FOREIGN KEY");
    accepts(&db, &format!("{insert} (1, 1)"));
    rejects(&db, &format!("{insert} (1, 1)"), "UNIQUE");
    accepts(&db, "DELETE FROM groups WHERE id = 1");
    assert_eq!(count(&db, "SELECT count(*) FROM task_groups"), 0);
    assert_eq!(count(&db, "SELECT count(*) FROM tasks"), 1);
    // The primary key leads on task_id, so listing by group needs its own index.
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM sqlite_master WHERE type = 'index' \
             AND name = 'idx_task_groups_group_id'"
        ),
        1
    );
}

#[test]
fn carrier_roots_constraints_defaults_and_cascade() {
    let db = seeded();
    let insert = "INSERT INTO carrier_roots (repo_id, name, path) VALUES";
    rejects(&db, &format!("{insert} (1, '42', '/tmp/r')"), "CHECK");
    rejects(
        &db,
        &format!("{insert} (1, 'main', '/tmp/other')"),
        "UNIQUE",
    );
    rejects(
        &db,
        &format!("{insert} (9999, 'x', '/tmp/r')"),
        "FOREIGN KEY",
    );
    rejects(
        &db,
        "INSERT INTO carrier_roots (name, path) VALUES ('x', '/tmp/r')",
        "NOT NULL",
    );
    rejects(
        &db,
        "INSERT INTO carrier_roots (repo_id, name) VALUES (1, 'x')",
        "NOT NULL",
    );
    // Identity is the repo, not the project: two repos of one project may both have `main`.
    accepts(
        &db,
        "INSERT INTO repos (id, project_id, name, path) VALUES (2, 1, 'acme.dev', '/tmp/d')",
    );
    accepts(&db, &format!("{insert} (2, 'main', '/tmp/d')"));
    for stamp in ["first_seen", "last_seen"] {
        let value = text(
            &db,
            &format!("SELECT {stamp} FROM carrier_roots WHERE id = 1"),
        );
        assert!(value.is_some_and(|v| !v.is_empty()), "{stamp}");
    }
    accepts(&db, "DELETE FROM repos WHERE id = 1");
    assert_eq!(
        count(&db, "SELECT count(*) FROM carrier_roots WHERE repo_id = 1"),
        0
    );
}

#[test]
fn carrier_session_bindings_constraints_default_and_cascade() {
    let db = seeded();
    let insert = "INSERT INTO carrier_session_bindings (session_id, carrier_root_id) VALUES";
    rejects(&db, &format!("{insert} ('s1', 9999)"), "FOREIGN KEY");
    rejects(
        &db,
        "INSERT INTO carrier_session_bindings (session_id) VALUES ('s1')",
        "NOT NULL",
    );
    accepts(&db, &format!("{insert} ('s1', 1)"));
    // The key is the session id alone: the same session on another root is still a duplicate.
    accepts(
        &db,
        "INSERT INTO carrier_roots (id, repo_id, name, path) VALUES (2, 1, 'lane', '/tmp/l')",
    );
    rejects(&db, &format!("{insert} ('s1', 2)"), "UNIQUE");
    let bound = text(&db, "SELECT bound_at FROM carrier_session_bindings");
    assert!(bound.is_some_and(|v| !v.is_empty()));
    accepts(&db, "DELETE FROM carrier_roots WHERE id = 1");
    assert_eq!(
        count(&db, "SELECT count(*) FROM carrier_session_bindings"),
        0
    );
}
