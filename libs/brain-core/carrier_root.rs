//! `carrier_roots` domain API: `register` and the queries behind `carrier root
//! list` and `carrier list`.
//!
//! `register` returns a JSON object ack and `list` a JSON array of rows, as
//! `repos.rs` and `group.rs` do.
//!
//! ⛔ **Identity is `(repo_id, name)`, not `(project_id, name)`.** A project can
//! hold several repos, each with a primary checkout named `main`, which would
//! all collide and read each other's carriers. `project` appears in output as
//! information only; nothing keys on it.
//!
//! ⛔ `main` is never registered automatically: the CLI (`cmd/brain/main.rs`)
//! calls [`carrier_root_register`] only when asked to. This module only makes
//! the call idempotent.

use crate::db::Database;
use crate::error::BrainError;
use serde_json::json;

/// Upsert the root `(repo_id, name)` with `path`. The identity is never `path`
/// (a repo can move) or `project_id`. A second call for the same `(repo_id,
/// name)` updates `path` and `last_seen`, keeps `first_seen` and adds no row.
/// One `INSERT ... ON CONFLICT DO UPDATE`, so concurrent registrations of one
/// root cannot make two rows.
pub fn carrier_root_register(
    db: &Database,
    repo_id: i64,
    name: &str,
    path: &str,
) -> Result<String, BrainError> {
    let id: i64 = db.conn.query_row(
        "INSERT INTO carrier_roots (repo_id, name, path, first_seen, last_seen)
         VALUES (?1, ?2, ?3, datetime('now'), datetime('now'))
         ON CONFLICT(repo_id, name) DO UPDATE SET
             path = excluded.path,
             last_seen = datetime('now')
         RETURNING id",
        rusqlite::params![repo_id, name, path],
        |row| row.get(0),
    )?;

    Ok(serde_json::to_string(&json!({ "carrier_root_id": id, "status": "ok" })).unwrap())
}

/// List every registered carrier root across all projects and repos, with no
/// filter. `repo`, `project_id` and `project` are joined in as information.
/// `repos.project_id` is nullable, so this is a `LEFT JOIN`: such a root renders
/// `project: null` rather than dropping out.
pub fn carrier_root_list(db: &Database) -> Result<String, BrainError> {
    let mut stmt = db.conn.prepare(
        "SELECT cr.id, cr.repo_id, r.name, r.project_id, p.name,
                cr.name, cr.path, cr.first_seen, cr.last_seen
         FROM carrier_roots cr
         JOIN repos r ON r.id = cr.repo_id
         LEFT JOIN projects p ON p.id = r.project_id
         ORDER BY cr.id ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(json!({
            "id": row.get::<_, i64>(0)?,
            "repo_id": row.get::<_, i64>(1)?,
            "repo": row.get::<_, String>(2)?,
            "project_id": row.get::<_, Option<i64>>(3)?,
            "project": row.get::<_, Option<String>>(4)?,
            "name": row.get::<_, String>(5)?,
            "path": row.get::<_, String>(6)?,
            "first_seen": row.get::<_, String>(7)?,
            "last_seen": row.get::<_, String>(8)?,
        }))
    })?;
    let results: Vec<serde_json::Value> = rows.collect::<Result<Vec<_>, _>>()?;
    Ok(serde_json::to_string(&results).unwrap())
}

/// Whether a `carrier_roots` row exists for `(repo_id, name)`. `carrier write`,
/// when it falls back to the cwd, refuses a root nobody has registered.
pub fn is_registered(db: &Database, repo_id: i64, name: &str) -> Result<bool, BrainError> {
    let count: i64 = db.conn.query_row(
        "SELECT COUNT(*) FROM carrier_roots WHERE repo_id = ?1 AND name = ?2",
        rusqlite::params![repo_id, name],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

/// `(name, path)` for every registered root under `repo_id`, ordered by name.
/// The `CARRIER_ROOT_NOT_REGISTERED` refusal shows each PATH, so a reader can
/// tell whether any matches where the session was launched.
///
/// A separate narrow query rather than a wider [`carrier_root_identities`],
/// which backs `carrier list`'s name-only output.
pub fn carrier_root_paths_for_repo(
    db: &Database,
    repo_id: i64,
) -> Result<Vec<(String, String)>, BrainError> {
    let mut stmt = db
        .conn
        .prepare("SELECT name, path FROM carrier_roots WHERE repo_id = ?1 ORDER BY name ASC")?;
    let rows = stmt.query_map([repo_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// A repo's `name` by id, the reverse of `repos::resolve_repo_id`. The storage
/// layout's `<repo>-<name>` directory needs the name, never an id.
pub fn repo_name_by_id(db: &Database, repo_id: i64) -> Result<String, BrainError> {
    db.conn
        .query_row("SELECT name FROM repos WHERE id = ?1", [repo_id], |row| {
            row.get(0)
        })
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => BrainError::NotFound {
                entity: "repo",
                id: repo_id,
            },
            other => other.into(),
        })
}

/// `(repo_name, root_name)` pairs of registered roots, filtered by `repo_id`
/// and `name` independently (unlike `carrier get`, which takes both or
/// neither). The only way `carrier list` can find which series to walk: the
/// directory names are computed, never parsed (see `carrier_file.rs`).
///
/// Full scan and filter in Rust: the table holds a handful of rows.
pub fn carrier_root_identities(
    db: &Database,
    repo_id: Option<i64>,
    name: Option<&str>,
) -> Result<Vec<(String, String)>, BrainError> {
    let mut stmt = db.conn.prepare(
        "SELECT r.name, cr.name, cr.repo_id
         FROM carrier_roots cr
         JOIN repos r ON r.id = cr.repo_id
         ORDER BY r.name ASC, cr.name ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;

    let mut out = Vec::new();
    for row in rows {
        let (repo_name, root_name, row_repo_id) = row?;
        if repo_id.is_some_and(|want| want != row_repo_id) {
            continue;
        }
        if name.is_some_and(|want| want != root_name) {
            continue;
        }
        out.push((repo_name, root_name));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema_test::create_tables;

    fn test_db() -> Database {
        let db = Database::in_memory().unwrap();
        db.conn
            .execute_batch(
                "CREATE TABLE projects (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL UNIQUE
                );
                CREATE TABLE repos (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    project_id INTEGER,
                    name TEXT NOT NULL UNIQUE
                );",
            )
            .unwrap();
        create_tables(&db, &["carrier_roots"]);
        db
    }

    fn seed_project(db: &Database, id: i64, name: &str) {
        db.conn
            .execute(
                "INSERT INTO projects (id, name) VALUES (?1, ?2)",
                rusqlite::params![id, name],
            )
            .unwrap();
    }

    fn seed_repo(db: &Database, id: i64, name: &str, project_id: Option<i64>) {
        db.conn
            .execute(
                "INSERT INTO repos (id, name, project_id) VALUES (?1, ?2, ?3)",
                rusqlite::params![id, name, project_id],
            )
            .unwrap();
    }

    fn row_count(db: &Database) -> i64 {
        db.conn
            .query_row("SELECT COUNT(*) FROM carrier_roots", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn register_creates_a_row() {
        let db = test_db();
        seed_project(&db, 1, "acme");
        seed_repo(&db, 1, "acme", Some(1));

        let result = carrier_root_register(&db, 1, "main", "/repo/acme").unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v["status"], "ok");
        assert_eq!(row_count(&db), 1);
    }

    /// Two registrations of one root give one row with a later `last_seen`. The
    /// row count and the advancing timestamp tell an upsert from an insert that
    /// failed quietly.
    #[test]
    fn register_is_idempotent_and_advances_last_seen() {
        let db = test_db();
        seed_project(&db, 1, "acme");
        seed_repo(&db, 1, "acme", Some(1));

        carrier_root_register(&db, 1, "main", "/repo/acme").unwrap();
        let first_seen: String = db
            .conn
            .query_row(
                "SELECT first_seen FROM carrier_roots WHERE repo_id = 1 AND name = 'main'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let last_seen_1: String = db
            .conn
            .query_row(
                "SELECT last_seen FROM carrier_roots WHERE repo_id = 1 AND name = 'main'",
                [],
                |r| r.get(0),
            )
            .unwrap();

        // `datetime('now')` has second granularity: sleep past a boundary so the
        // second call gets a later timestamp.
        std::thread::sleep(std::time::Duration::from_millis(1100));

        carrier_root_register(&db, 1, "main", "/repo/acme").unwrap();

        assert_eq!(
            row_count(&db),
            1,
            "a second register of the same (repo, name) must not insert a second row"
        );

        let first_seen_after: String = db
            .conn
            .query_row(
                "SELECT first_seen FROM carrier_roots WHERE repo_id = 1 AND name = 'main'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let last_seen_2: String = db
            .conn
            .query_row(
                "SELECT last_seen FROM carrier_roots WHERE repo_id = 1 AND name = 'main'",
                [],
                |r| r.get(0),
            )
            .unwrap();

        assert_eq!(
            first_seen, first_seen_after,
            "first_seen must not move on a re-register"
        );
        assert!(
            last_seen_2 > last_seen_1,
            "last_seen must advance on a re-register: {last_seen_1} -> {last_seen_2}"
        );
    }

    #[test]
    fn register_refreshes_path_on_reregister() {
        let db = test_db();
        seed_project(&db, 1, "acme");
        seed_repo(&db, 1, "acme", Some(1));

        carrier_root_register(&db, 1, "main", "/old/path").unwrap();
        carrier_root_register(&db, 1, "main", "/new/path").unwrap();

        let path: String = db
            .conn
            .query_row(
                "SELECT path FROM carrier_roots WHERE repo_id = 1 AND name = 'main'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(path, "/new/path");
    }

    #[test]
    fn distinct_names_under_one_repo_produce_distinct_rows() {
        let db = test_db();
        seed_project(&db, 1, "acme");
        seed_repo(&db, 1, "acme", Some(1));

        carrier_root_register(&db, 1, "main", "/repo/acme").unwrap();
        carrier_root_register(
            &db,
            1,
            "feature-x",
            "/repo/acme/.claude/worktrees/feature-x",
        )
        .unwrap();

        assert_eq!(row_count(&db), 2);
    }

    /// A project with two repos, each with a primary checkout named `main`,
    /// gives two distinct rows.
    #[test]
    fn two_repos_in_one_project_produce_distinct_rows() {
        let db = test_db();
        seed_project(&db, 9, "example");
        seed_repo(&db, 1, "example-core", Some(9));
        seed_repo(&db, 2, "example.dev", Some(9));

        carrier_root_register(&db, 1, "main", "/repo/example-core").unwrap();
        carrier_root_register(&db, 2, "main", "/repo/example.dev").unwrap();

        assert_eq!(
            row_count(&db),
            2,
            "two different repos under one project must produce two distinct carrier_roots rows"
        );

        let result = carrier_root_list(&db).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let rows = v.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let repo_ids: std::collections::BTreeSet<i64> = rows
            .iter()
            .map(|r| r["repo_id"].as_i64().unwrap())
            .collect();
        assert_eq!(repo_ids, std::collections::BTreeSet::from([1, 2]));
        // Both rows carry the SAME project, so a project-keyed identity
        // would have collided here.
        for row in rows {
            assert_eq!(row["project"], "example");
            assert_eq!(row["project_id"], 9);
            assert_eq!(row["name"], "main");
        }
    }

    #[test]
    fn list_returns_all_roots() {
        let db = test_db();
        seed_project(&db, 1, "acme");
        seed_project(&db, 2, "beta");
        seed_repo(&db, 1, "acme", Some(1));
        seed_repo(&db, 2, "beta", Some(2));

        carrier_root_register(&db, 1, "main", "/repo/acme").unwrap();
        carrier_root_register(&db, 2, "main", "/repo/beta").unwrap();

        let result = carrier_root_list(&db).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 2);
    }

    #[test]
    fn list_surfaces_project_as_informational_field() {
        let db = test_db();
        seed_project(&db, 1, "acme");
        seed_repo(&db, 1, "acme", Some(1));
        carrier_root_register(&db, 1, "main", "/repo/acme").unwrap();

        let result = carrier_root_list(&db).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v[0]["repo_id"], 1);
        assert_eq!(v[0]["repo"], "acme");
        assert_eq!(v[0]["project_id"], 1);
        assert_eq!(v[0]["project"], "acme");
    }

    /// `repos.project_id` is nullable — a repo whose project link was later
    /// cleared (`brain repo update --project none`) must still list, with
    /// `project`/`project_id` rendering `null` rather than dropping the row
    /// (LEFT JOIN, not INNER JOIN).
    #[test]
    fn list_renders_null_project_when_repo_has_none() {
        let db = test_db();
        seed_repo(&db, 1, "orphan-repo", None);
        carrier_root_register(&db, 1, "main", "/repo/orphan").unwrap();

        let result = carrier_root_list(&db).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v[0]["repo"], "orphan-repo");
        assert!(v[0]["project_id"].is_null());
        assert!(v[0]["project"].is_null());
    }

    #[test]
    fn list_empty_returns_empty_array() {
        let db = test_db();
        let result = carrier_root_list(&db).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 0);
    }

    // ------------------------------------------------------------------
    // repo_name_by_id / carrier_root_identities
    // ------------------------------------------------------------------

    #[test]
    fn repo_name_by_id_returns_the_stored_name() {
        let db = test_db();
        seed_repo(&db, 1, "acme", None);
        assert_eq!(repo_name_by_id(&db, 1).unwrap(), "acme");
    }

    #[test]
    fn repo_name_by_id_unknown_id_is_not_found() {
        let db = test_db();
        let err = repo_name_by_id(&db, 999).unwrap_err();
        assert!(matches!(
            err,
            BrainError::NotFound {
                entity: "repo",
                id: 999
            }
        ));
    }

    fn seed_two_roots(db: &Database) -> (i64, i64) {
        seed_project(db, 9, "example");
        seed_repo(db, 1, "example-core", Some(9));
        seed_repo(db, 2, "example.dev", Some(9));
        carrier_root_register(db, 1, "main", "/repo/example-core").unwrap();
        carrier_root_register(db, 2, "main", "/repo/example.dev").unwrap();
        carrier_root_register(
            db,
            1,
            "feature-x",
            "/repo/example-core/.claude/worktrees/feature-x",
        )
        .unwrap();
        (1, 2)
    }

    #[test]
    fn identities_with_neither_filter_returns_every_root() {
        let db = test_db();
        seed_two_roots(&db);
        let mut got = carrier_root_identities(&db, None, None).unwrap();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("example-core".to_string(), "feature-x".to_string()),
                ("example-core".to_string(), "main".to_string()),
                ("example.dev".to_string(), "main".to_string()),
            ]
        );
    }

    #[test]
    fn identities_filtered_by_repo_only_returns_that_repos_roots() {
        let db = test_db();
        let (repo_a, _repo_b) = seed_two_roots(&db);
        let mut got = carrier_root_identities(&db, Some(repo_a), None).unwrap();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("example-core".to_string(), "feature-x".to_string()),
                ("example-core".to_string(), "main".to_string()),
            ]
        );
    }

    #[test]
    fn identities_filtered_by_name_only_returns_that_name_across_repos() {
        let db = test_db();
        seed_two_roots(&db);
        let mut got = carrier_root_identities(&db, None, Some("main")).unwrap();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("example-core".to_string(), "main".to_string()),
                ("example.dev".to_string(), "main".to_string()),
            ]
        );
    }

    #[test]
    fn identities_filtered_by_both_returns_the_one_exact_root() {
        let db = test_db();
        let (repo_a, _repo_b) = seed_two_roots(&db);
        let got = carrier_root_identities(&db, Some(repo_a), Some("feature-x")).unwrap();
        assert_eq!(
            got,
            vec![("example-core".to_string(), "feature-x".to_string())]
        );
    }

    #[test]
    fn identities_empty_when_nothing_registered() {
        let db = test_db();
        assert_eq!(carrier_root_identities(&db, None, None).unwrap(), vec![]);
    }

    // ------------------------------------------------------------------
    // is_registered
    // ------------------------------------------------------------------

    #[test]
    fn is_registered_true_after_register() {
        let db = test_db();
        seed_project(&db, 1, "acme");
        seed_repo(&db, 1, "acme", Some(1));
        carrier_root_register(&db, 1, "main", "/repo/acme").unwrap();

        assert!(is_registered(&db, 1, "main").unwrap());
    }

    #[test]
    fn is_registered_false_when_never_registered() {
        let db = test_db();
        seed_project(&db, 1, "acme");
        seed_repo(&db, 1, "acme", Some(1));

        assert!(!is_registered(&db, 1, "main").unwrap());
    }

    #[test]
    fn is_registered_is_keyed_on_both_repo_id_and_name() {
        let db = test_db();
        seed_project(&db, 9, "example");
        seed_repo(&db, 1, "example-core", Some(9));
        seed_repo(&db, 2, "example.dev", Some(9));
        carrier_root_register(&db, 1, "main", "/repo/example-core").unwrap();

        assert!(is_registered(&db, 1, "main").unwrap());
        assert!(
            !is_registered(&db, 2, "main").unwrap(),
            "a different repo_id with the SAME name must not read as registered"
        );
        assert!(
            !is_registered(&db, 1, "feature-x").unwrap(),
            "the same repo_id with a DIFFERENT name must not read as registered"
        );
    }

    #[test]
    fn carrier_root_paths_for_repo_empty_when_none_registered() {
        let db = test_db();
        seed_project(&db, 1, "acme");
        seed_repo(&db, 1, "acme", Some(1));

        assert_eq!(carrier_root_paths_for_repo(&db, 1).unwrap(), vec![]);
    }

    #[test]
    fn carrier_root_paths_for_repo_returns_name_path_pairs_ordered_by_name() {
        let db = test_db();
        seed_project(&db, 1, "acme");
        seed_repo(&db, 1, "acme", Some(1));
        carrier_root_register(&db, 1, "main", "/repo/acme").unwrap();
        carrier_root_register(&db, 1, "feature-x", "/repo/acme-wt/feature-x").unwrap();

        assert_eq!(
            carrier_root_paths_for_repo(&db, 1).unwrap(),
            vec![
                (
                    "feature-x".to_string(),
                    "/repo/acme-wt/feature-x".to_string()
                ),
                ("main".to_string(), "/repo/acme".to_string()),
            ]
        );
    }

    #[test]
    fn carrier_root_paths_for_repo_is_keyed_on_repo_id_not_shared_across_repos() {
        let db = test_db();
        seed_project(&db, 9, "example");
        seed_repo(&db, 1, "example-core", Some(9));
        seed_repo(&db, 2, "example.dev", Some(9));
        carrier_root_register(&db, 1, "main", "/repo/example-core").unwrap();
        carrier_root_register(&db, 2, "main", "/repo/example.dev").unwrap();

        assert_eq!(
            carrier_root_paths_for_repo(&db, 1).unwrap(),
            vec![("main".to_string(), "/repo/example-core".to_string())]
        );
        assert_eq!(
            carrier_root_paths_for_repo(&db, 2).unwrap(),
            vec![("main".to_string(), "/repo/example.dev".to_string())]
        );
    }
}
