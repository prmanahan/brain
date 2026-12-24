//! `groups` domain API: many-to-many task classification beside parent/child
//! composition.
//!
//! The CLI reaches only [`resolve_group_id`], for `task list --group`. No verb
//! reaches the membership writers ([`group_create`], [`group_add_task`],
//! [`group_remove_task`]); the tests in `task.rs` seed membership through them.
//!
//! Mutations return `{"group_id": N, "status": "..."}`-style JSON.
//!
//! ⛔ [`group_add_task`] MUST NEVER auto-create a missing group. A name or id
//! that does not resolve is a hard error through [`resolve_group_id`], as
//! `resolve_repo_id` does for `--repo`. Do not add a `--create-if-missing` flag:
//! creating a group as its own act ([`group_create`]) is what keeps the
//! namespace free of near-duplicates and misspellings, with no fuzzy matching.
//!
//! ⛔ No default group, ever. Nothing creates a `groups` row as a side effect.

use crate::db::Database;
use crate::error::BrainError;
use serde_json::json;

/// Resolve a `<name-or-id>` argument to a `groups.id`.
///
/// A numeric argument is tried as an id, then as a name (`groups.name` has a
/// CHECK rejecting purely numeric names, so that finds nothing); any other as a
/// name. Returns `BrainError::NotFoundRef { entity: "group", reference }` when
/// no row matches. This is the only resolution path, for membership and for
/// `task::task_list`'s `--group` filter; none tolerates or creates an unknown
/// reference.
pub fn resolve_group_id(db: &Database, name_or_id: &str) -> Result<i64, BrainError> {
    if let Ok(parsed_id) = name_or_id.parse::<i64>() {
        let by_id: rusqlite::Result<i64> =
            db.conn
                .query_row("SELECT id FROM groups WHERE id = ?1", [parsed_id], |row| {
                    row.get(0)
                });
        match by_id {
            Ok(id) => return Ok(id),
            Err(rusqlite::Error::QueryReturnedNoRows) => { /* fall through */ }
            Err(e) => return Err(BrainError::from(e)),
        }
    }

    let by_name: rusqlite::Result<i64> = db.conn.query_row(
        "SELECT id FROM groups WHERE name = ?1",
        [name_or_id],
        |row| row.get(0),
    );
    match by_name {
        Ok(id) => Ok(id),
        Err(rusqlite::Error::QueryReturnedNoRows) => Err(BrainError::NotFoundRef {
            entity: "group",
            reference: name_or_id.to_string(),
        }),
        Err(e) => Err(BrainError::from(e)),
    }
}

/// Create a group. `description` is required and non-blank: the schema CHECK
/// enforces it, so a caller bypassing this function is refused too.
pub fn group_create(
    db: &Database,
    name: String,
    description: String,
) -> Result<String, BrainError> {
    let id = db.conn.query_row(
        "INSERT INTO groups (name, description) VALUES (?1, ?2) RETURNING id",
        rusqlite::params![name, description],
        |row| row.get::<_, i64>(0),
    )?;

    Ok(serde_json::to_string(&json!({ "group_id": id, "status": "ok" })).unwrap())
}

/// Add a task to a group. An unresolvable `group` (`<name-or-id>`) is a hard
/// error and nothing is created (see the module doc). `task_id` must reference an
/// existing task, checked separately. Idempotent: adding a member again changes
/// nothing and still succeeds.
pub fn group_add_task(db: &Database, group: &str, task_id: i64) -> Result<String, BrainError> {
    // Resolve BEFORE touching task_groups — the one place this function
    // must never fall through to a create.
    let group_id = resolve_group_id(db, group)?;

    let task_exists: bool = db.conn.query_row(
        "SELECT COUNT(*) FROM tasks WHERE id = ?1",
        [task_id],
        |row| row.get::<_, i64>(0),
    )? > 0;
    if !task_exists {
        return Err(BrainError::NotFound {
            entity: "task",
            id: task_id,
        });
    }

    db.conn.execute(
        "INSERT OR IGNORE INTO task_groups (task_id, group_id) VALUES (?1, ?2)",
        rusqlite::params![task_id, group_id],
    )?;

    Ok(serde_json::to_string(&json!({
        "task_id": task_id,
        "group_id": group_id,
        "status": "ok",
    }))
    .unwrap())
}

/// Remove a task from a group. An unresolvable `group` is a hard error. Removing
/// a non-member succeeds; `removed` in the response says whether a row was
/// deleted.
pub fn group_remove_task(db: &Database, group: &str, task_id: i64) -> Result<String, BrainError> {
    let group_id = resolve_group_id(db, group)?;

    let rows = db.conn.execute(
        "DELETE FROM task_groups WHERE task_id = ?1 AND group_id = ?2",
        rusqlite::params![task_id, group_id],
    )?;

    Ok(serde_json::to_string(&json!({
        "task_id": task_id,
        "group_id": group_id,
        "removed": rows > 0,
    }))
    .unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema_test::create_tables;

    fn test_db() -> Database {
        let db = Database::in_memory().unwrap();
        db.conn
            .execute_batch(
                "CREATE TABLE tasks (
                    id INTEGER PRIMARY KEY,
                    title TEXT NOT NULL,
                    created_by TEXT NOT NULL
                );",
            )
            .unwrap();
        create_tables(&db, &["groups", "task_groups"]);
        db
    }

    fn seed_task(db: &Database, id: i64, title: &str) {
        db.conn
            .execute(
                "INSERT INTO tasks (id, title, created_by) VALUES (?1, ?2, 'Puck')",
                rusqlite::params![id, title],
            )
            .unwrap();
    }

    fn create_group(db: &Database, name: &str, description: &str) -> i64 {
        let result = group_create(db, name.to_string(), description.to_string()).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        v["group_id"].as_i64().unwrap()
    }

    // ------------------------------------------------------------------
    // create
    // ------------------------------------------------------------------

    #[test]
    fn group_create_returns_id() {
        let db = test_db();
        let result = group_create(
            &db,
            "friction-work".to_string(),
            "cross-cutting friction reduction pass".to_string(),
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v["group_id"], 1);
        assert_eq!(v["status"], "ok");
    }

    #[test]
    fn group_create_duplicate_name_refused() {
        let db = test_db();
        create_group(&db, "friction-work", "first description");
        let result = group_create(
            &db,
            "friction-work".to_string(),
            "a different description".to_string(),
        );
        assert!(result.is_err(), "duplicate group name must be refused");
    }

    #[test]
    fn group_create_empty_description_refused() {
        let db = test_db();
        let result = group_create(&db, "friction-work".to_string(), String::new());
        assert!(result.is_err(), "empty description must be refused");
    }

    #[test]
    fn group_create_whitespace_only_description_refused() {
        let db = test_db();
        let result = group_create(&db, "friction-work".to_string(), "   ".to_string());
        assert!(
            result.is_err(),
            "whitespace-only description must be refused"
        );
    }

    // ------------------------------------------------------------------
    // add-task / remove-task
    // ------------------------------------------------------------------

    #[test]
    fn group_add_task_success() {
        let db = test_db();
        seed_task(&db, 1, "t1");
        create_group(&db, "friction-work", "desc");
        let result = group_add_task(&db, "friction-work", 1).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v["status"], "ok");

        let count: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM task_groups WHERE task_id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    /// A group name that does not resolve is a hard error AND creates NO row in
    /// `groups`; the row count is what proves it.
    #[test]
    fn group_add_task_to_nonexistent_group_is_refused_and_creates_nothing() {
        let db = test_db();
        seed_task(&db, 1, "t1");

        let result = group_add_task(&db, "ghost-group", 1);
        assert!(
            result.is_err(),
            "add-task against an unresolvable group must be refused"
        );
        let json = result.unwrap_err().to_json();
        assert!(json.contains("NOT_FOUND"));
        assert!(json.contains("ghost-group"));

        let groups_count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM groups", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            groups_count, 0,
            "add-task must NEVER auto-create the missing group"
        );
        let membership_count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM task_groups", [], |r| r.get(0))
            .unwrap();
        assert_eq!(membership_count, 0, "no membership row either");
    }

    #[test]
    fn group_add_task_nonexistent_task_is_hard_error() {
        let db = test_db();
        create_group(&db, "friction-work", "desc");
        let result = group_add_task(&db, "friction-work", 9999);
        assert!(result.is_err());
        let json = result.unwrap_err().to_json();
        assert!(json.contains("NOT_FOUND"));

        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM task_groups", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn group_add_task_is_idempotent_on_repeat() {
        let db = test_db();
        seed_task(&db, 1, "t1");
        create_group(&db, "friction-work", "desc");
        group_add_task(&db, "friction-work", 1).unwrap();
        let result = group_add_task(&db, "friction-work", 1);
        assert!(
            result.is_ok(),
            "re-adding an existing member must not error"
        );

        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM task_groups", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1, "must not duplicate the membership row");
    }

    #[test]
    fn group_remove_task_success() {
        let db = test_db();
        seed_task(&db, 1, "t1");
        create_group(&db, "friction-work", "desc");
        group_add_task(&db, "friction-work", 1).unwrap();

        let result = group_remove_task(&db, "friction-work", 1).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v["removed"], true);

        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM task_groups", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn group_remove_task_not_a_member_is_not_an_error() {
        let db = test_db();
        seed_task(&db, 1, "t1");
        create_group(&db, "friction-work", "desc");

        let result = group_remove_task(&db, "friction-work", 1).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v["removed"], false);
    }

    #[test]
    fn group_remove_task_unresolvable_group_is_hard_error() {
        let db = test_db();
        seed_task(&db, 1, "t1");
        let result = group_remove_task(&db, "ghost-group", 1);
        assert!(result.is_err());
        let json = result.unwrap_err().to_json();
        assert!(json.contains("NOT_FOUND"));
    }

    #[test]
    fn task_can_belong_to_two_groups_at_once() {
        let db = test_db();
        seed_task(&db, 1, "t1");
        create_group(&db, "friction-work", "desc a");
        create_group(&db, "onboarding", "desc b");

        group_add_task(&db, "friction-work", 1).unwrap();
        group_add_task(&db, "onboarding", 1).unwrap();

        let count: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM task_groups WHERE task_id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 2, "task must belong to both groups simultaneously");

        // Removing from one leaves the other intact.
        group_remove_task(&db, "friction-work", 1).unwrap();
        let remaining: Vec<i64> = {
            let mut stmt = db
                .conn
                .prepare("SELECT group_id FROM task_groups WHERE task_id = 1")
                .unwrap();
            stmt.query_map([], |r| r.get::<_, i64>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert_eq!(remaining.len(), 1);
    }
}
