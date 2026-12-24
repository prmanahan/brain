//! `carrier_session_bindings` domain API: [`bind_session`] records a session's
//! LAUNCH root (first one wins) and [`resolve_bound_root`] is what `carrier
//! write` and `carrier get` consult before falling back to the cwd.
//!
//! ⛔ **Distinct from `carrier_root.rs`.** `carrier_roots` answers "does this
//! root exist"; this table answers "which root did THIS SESSION launch in". A
//! session that moves into another registered worktree must still write to its
//! launch root. Resolving from the cwd would file the carrier under the new
//! worktree with no error, and the next session in the launch root would never
//! read it.
//!
//! Two callers write it, both through `brain carrier root register
//! --session-id`. A session-start hook does it automatically for a launch,
//! including a resume or a fork (a fork has a new session id). And
//! `CARRIER_ROOT_NOT_REGISTERED` offers it for running by hand, which is right
//! only from the directory THIS session was launched in, never from whatever
//! directory triggered the refusal (often a worktree entered mid-session): the
//! first bind wins, so a wrong one is permanent.

use crate::carrier_root;
use crate::db::Database;
use crate::error::BrainError;
use rusqlite::OptionalExtension;
use serde::Serialize;

/// A root resolved through a session binding: `repo_id` for the write path's
/// FK, `repo` and `name` for the `carriers/<repo>-<name>/` segment. Narrower
/// than `cwd_resolve::ResolvedRoot`: no `git` is involved, so there is no path
/// or worktree flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundRoot {
    pub repo_id: i64,
    pub repo: String,
    pub name: String,
}

/// Outcome of [`bind_session`].
#[derive(Debug, Clone, Serialize)]
pub struct SessionBindingReport {
    /// The `carrier_roots` id this session is bound to — on a first bind,
    /// the id passed in; on a later call for the same session, the
    /// PRE-EXISTING id, which may differ from what THIS call asked for. A
    /// caller that cares whether its own request took effect compares this
    /// against the id it passed to [`bind_session`].
    pub carrier_root_id: i64,
    /// `true` only when THIS call created the binding row — never true on a
    /// call that found one already there, even if the pre-existing binding
    /// happens to name the same root (a resumed session re-registering its
    /// own launch root is a no-op confirmation, not a fresh bind).
    pub newly_bound: bool,
}

/// Whether `carrier_session_bindings` exists; a database with `carrier_roots`
/// but not this table is possible. The two callers react differently: `carrier
/// write` fails loudly (`cmd/brain/main.rs`'s `CarrierBindingsTableMissing`),
/// because silently skipping session-first resolution would misfile the write,
/// while `carrier get` falls back silently to cwd resolution, because a read
/// must never fail a session.
pub fn table_exists(db: &Database) -> Result<bool, BrainError> {
    let count: i64 = db.conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='carrier_session_bindings'",
        [],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

/// First-bind-wins insert of `(session_id, carrier_root_id)`. A later call for
/// the same session, whatever root it names, does nothing.
///
/// ⛔ **Two statements, not one `RETURNING` upsert**: `ON CONFLICT DO NOTHING
/// RETURNING` returns no row on conflict, which would surface as
/// `QueryReturnedNoRows` instead of "already bound". `execute()`'s row count (1
/// on insert, 0 on conflict) is what makes `newly_bound` accurate; a no-op
/// `DO UPDATE` would count as a change every time.
pub fn bind_session(
    db: &Database,
    session_id: &str,
    carrier_root_id: i64,
) -> Result<SessionBindingReport, BrainError> {
    let rows_inserted = db.conn.execute(
        "INSERT INTO carrier_session_bindings (session_id, carrier_root_id)
         VALUES (?1, ?2)
         ON CONFLICT(session_id) DO NOTHING",
        rusqlite::params![session_id, carrier_root_id],
    )?;
    let bound_carrier_root_id: i64 = db.conn.query_row(
        "SELECT carrier_root_id FROM carrier_session_bindings WHERE session_id = ?1",
        [session_id],
        |row| row.get(0),
    )?;
    Ok(SessionBindingReport {
        carrier_root_id: bound_carrier_root_id,
        newly_bound: rows_inserted > 0,
    })
}

/// `carrier_root_register` and `bind_session` in ONE TRANSACTION, so a failed
/// bind (`SQLITE_BUSY`, say) cannot leave the root row committed while the call
/// reports failure. Returns the register ack with `session_bound_root_id` and
/// `session_newly_bound` added.
pub fn register_and_bind(
    db: &Database,
    repo_id: i64,
    name: &str,
    path: &str,
    session_id: &str,
) -> Result<serde_json::Value, BrainError> {
    db.conn.execute_batch("BEGIN IMMEDIATE")?;
    let result: Result<serde_json::Value, BrainError> = (|| {
        let register_json = carrier_root::carrier_root_register(db, repo_id, name, path)?;
        let mut ack: serde_json::Value =
            serde_json::from_str(&register_json).map_err(|e| BrainError::DatabaseError {
                message: format!("failed to parse register ack: {e}"),
            })?;
        let carrier_root_id = ack
            .get("carrier_root_id")
            .and_then(serde_json::Value::as_i64)
            .ok_or_else(|| BrainError::DatabaseError {
                message: "register ack missing carrier_root_id".to_string(),
            })?;
        let binding = bind_session(db, session_id, carrier_root_id)?;
        let obj = ack
            .as_object_mut()
            .ok_or_else(|| BrainError::DatabaseError {
                message: "register ack was not a JSON object".to_string(),
            })?;
        obj.insert(
            "session_bound_root_id".to_string(),
            serde_json::json!(binding.carrier_root_id),
        );
        obj.insert(
            "session_newly_bound".to_string(),
            serde_json::json!(binding.newly_bound),
        );
        Ok(ack)
    })();
    match &result {
        Ok(_) => db.conn.execute_batch("COMMIT")?,
        Err(_) => {
            // Best-effort rollback; if THIS also fails, surface the
            // original error rather than the rollback failure.
            let _ = db.conn.execute_batch("ROLLBACK");
        }
    }
    result
}

/// The root `session_id` is bound to, or `None` if it has no binding (the usual
/// case). A missing table is a raw `DatabaseError`, not `None`; check
/// [`table_exists`] first if the difference matters.
pub fn resolve_bound_root(
    db: &Database,
    session_id: &str,
) -> Result<Option<BoundRoot>, BrainError> {
    db.conn
        .query_row(
            "SELECT cr.repo_id, r.name, cr.name
             FROM carrier_session_bindings csb
             JOIN carrier_roots cr ON cr.id = csb.carrier_root_id
             JOIN repos r ON r.id = cr.repo_id
             WHERE csb.session_id = ?1",
            [session_id],
            |row| {
                Ok(BoundRoot {
                    repo_id: row.get(0)?,
                    repo: row.get(1)?,
                    name: row.get(2)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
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
        create_tables(&db, &["carrier_roots", "carrier_session_bindings"]);
        db
    }

    fn seed_repo(db: &Database, id: i64, name: &str) {
        db.conn
            .execute(
                "INSERT INTO repos (id, name) VALUES (?1, ?2)",
                rusqlite::params![id, name],
            )
            .unwrap();
    }

    fn seed_carrier_root(db: &Database, id: i64, repo_id: i64, name: &str) {
        db.conn
            .execute(
                "INSERT INTO carrier_roots (id, repo_id, name, path) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![id, repo_id, name, format!("/repo/{name}")],
            )
            .unwrap();
    }

    fn binding_count(db: &Database) -> i64 {
        db.conn
            .query_row("SELECT COUNT(*) FROM carrier_session_bindings", [], |r| {
                r.get(0)
            })
            .unwrap()
    }

    // ------------------------------------------------------------------
    // table_exists
    // ------------------------------------------------------------------

    #[test]
    fn table_exists_true_when_present() {
        let db = test_db();
        assert!(table_exists(&db).unwrap());
    }

    #[test]
    fn table_exists_false_when_absent() {
        let db = Database::in_memory().unwrap();
        db.conn
            .execute_batch(
                "CREATE TABLE projects (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE);
                 CREATE TABLE repos (id INTEGER PRIMARY KEY AUTOINCREMENT, project_id INTEGER, name TEXT NOT NULL UNIQUE);",
            )
            .unwrap();
        create_tables(&db, &["carrier_roots"]);
        // Deliberately without carrier_session_bindings.
        assert!(!table_exists(&db).unwrap());
    }

    // ------------------------------------------------------------------
    // bind_session — first-wins
    // ------------------------------------------------------------------

    #[test]
    fn first_bind_creates_the_row_and_reports_newly_bound() {
        let db = test_db();
        seed_repo(&db, 1, "acme");
        seed_carrier_root(&db, 10, 1, "main");

        let report = bind_session(&db, "sess-1", 10).unwrap();
        assert_eq!(report.carrier_root_id, 10);
        assert!(report.newly_bound);
        assert_eq!(binding_count(&db), 1);
    }

    /// A second bind for the same session does not change the recorded root.
    /// This one repeats the same root, as a resume does.
    #[test]
    fn second_bind_for_the_same_session_and_root_is_a_noop_not_newly_bound() {
        let db = test_db();
        seed_repo(&db, 1, "acme");
        seed_carrier_root(&db, 10, 1, "main");

        bind_session(&db, "sess-1", 10).unwrap();
        let second = bind_session(&db, "sess-1", 10).unwrap();

        assert_eq!(second.carrier_root_id, 10);
        assert!(
            !second.newly_bound,
            "a re-bind confirming the SAME root must not report newly_bound"
        );
        assert_eq!(binding_count(&db), 1);
    }

    /// A bind to a DIFFERENT root for the same session does not move it.
    #[test]
    fn second_bind_to_a_different_root_does_not_move_the_binding() {
        let db = test_db();
        seed_repo(&db, 1, "acme");
        seed_carrier_root(&db, 10, 1, "main");
        seed_carrier_root(&db, 20, 1, "feature-x");

        bind_session(&db, "sess-1", 10).unwrap();
        let second = bind_session(&db, "sess-1", 20).unwrap();

        assert_eq!(
            second.carrier_root_id, 10,
            "must report the PRE-EXISTING binding, not the one just requested"
        );
        assert!(!second.newly_bound);
        assert_eq!(binding_count(&db), 1);

        let bound = resolve_bound_root(&db, "sess-1").unwrap().unwrap();
        assert_eq!(bound.name, "main", "the launch root must still be main");
    }

    #[test]
    fn distinct_sessions_bind_independently() {
        let db = test_db();
        seed_repo(&db, 1, "acme");
        seed_carrier_root(&db, 10, 1, "main");
        seed_carrier_root(&db, 20, 1, "feature-x");

        bind_session(&db, "sess-1", 10).unwrap();
        bind_session(&db, "sess-2", 20).unwrap();

        assert_eq!(binding_count(&db), 2);
        assert_eq!(
            resolve_bound_root(&db, "sess-1").unwrap().unwrap().name,
            "main"
        );
        assert_eq!(
            resolve_bound_root(&db, "sess-2").unwrap().unwrap().name,
            "feature-x"
        );
    }

    // ------------------------------------------------------------------
    // resolve_bound_root
    // ------------------------------------------------------------------

    #[test]
    fn resolve_bound_root_none_when_never_bound() {
        let db = test_db();
        assert_eq!(resolve_bound_root(&db, "no-such-session").unwrap(), None);
    }

    #[test]
    fn resolve_bound_root_joins_through_to_repo_id_repo_and_name() {
        let db = test_db();
        seed_repo(&db, 1, "acme");
        seed_carrier_root(&db, 10, 1, "main");
        bind_session(&db, "sess-1", 10).unwrap();

        let bound = resolve_bound_root(&db, "sess-1").unwrap().unwrap();
        assert_eq!(bound.repo_id, 1);
        assert_eq!(bound.repo, "acme");
        assert_eq!(bound.name, "main");
    }

    /// The bound root resolves whatever the cwd is: the cwd never enters this
    /// function.
    #[test]
    fn resolve_bound_root_is_independent_of_which_root_is_asked_about() {
        let db = test_db();
        seed_repo(&db, 1, "acme");
        seed_carrier_root(&db, 10, 1, "main");
        seed_carrier_root(&db, 20, 1, "task-worktree");
        bind_session(&db, "sess-1", 10).unwrap();

        // A session bound to `main` resolves to `main` regardless of
        // anything about `task-worktree` — this function takes no cwd
        // input at all, so there is nothing for a "current worktree" to
        // influence.
        let bound = resolve_bound_root(&db, "sess-1").unwrap().unwrap();
        assert_eq!(bound.name, "main");
    }
}
