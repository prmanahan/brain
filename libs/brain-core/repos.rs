//! `repos` domain API: the five operations behind `brain repo`.
//!
//! JSON output shapes follow `project.rs` and `task.rs`: mutations return
//! `{"repo_id": N, "status": "..."}`, `list` an array of full rows ordered by id,
//! `show` one full row. A no-op `update` returns the same shape as a real one; a
//! caller detects it by `updated_at` from `show`.
//!
//! CHECK, UNIQUE and FK violations surface as `BrainError::DatabaseError`.

use crate::db::Database;
use crate::error::BrainError;
use serde_json::json;

/// Resolve a `<name-or-id>` argument to a `repos.id`.
///
/// A numeric argument is tried as an id first and then as a name (the CHECK on
/// `repos.name` rejects purely numeric names, so that second step finds
/// nothing); any other is tried as a name only.
///
/// Returns `BrainError::NotFoundRef { entity: "repo", reference }` when no row
/// matches, naming the token the caller typed.
///
/// Public because it is the one repo `<name-or-id>` resolver: `brain task
/// --repo` uses it too.
pub fn resolve_repo_id(db: &Database, name_or_id: &str) -> Result<i64, BrainError> {
    if let Ok(parsed_id) = name_or_id.parse::<i64>() {
        // Try id first.
        let by_id: rusqlite::Result<i64> =
            db.conn
                .query_row("SELECT id FROM repos WHERE id = ?1", [parsed_id], |row| {
                    row.get(0)
                });
        match by_id {
            Ok(id) => return Ok(id),
            Err(rusqlite::Error::QueryReturnedNoRows) => { /* fall through */ }
            Err(e) => return Err(BrainError::from(e)),
        }
    }

    // Fall through: try by name.
    let by_name: rusqlite::Result<i64> = db.conn.query_row(
        "SELECT id FROM repos WHERE name = ?1",
        [name_or_id],
        |row| row.get(0),
    );
    match by_name {
        Ok(id) => Ok(id),
        Err(rusqlite::Error::QueryReturnedNoRows) => Err(BrainError::NotFoundRef {
            entity: "repo",
            reference: name_or_id.to_string(),
        }),
        Err(e) => Err(BrainError::from(e)),
    }
}

/// Insert a new repo row. Returns `{"repo_id": N, "status": "ok"}`.
pub fn repo_add(
    db: &Database,
    name: String,
    path: String,
    project_id: Option<i64>,
    remote_url: Option<String>,
    visibility: Option<String>,
    default_branch: Option<String>,
) -> Result<String, BrainError> {
    // The DB CHECK/UNIQUE constraints handle validation; we only apply
    // explicit defaults here so the return value / round-trip is consistent
    // regardless of whether the caller supplied the flag.
    let visibility = visibility.unwrap_or_else(|| "private".to_string());
    let default_branch = default_branch.unwrap_or_else(|| "main".to_string());

    let id = db.conn.query_row(
        "INSERT INTO repos (name, path, project_id, remote_url, visibility, default_branch)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) RETURNING id",
        rusqlite::params![
            name,
            path,
            project_id,
            remote_url,
            visibility,
            default_branch
        ],
        |row| row.get::<_, i64>(0),
    )?;

    Ok(serde_json::to_string(&json!({ "repo_id": id, "status": "ok" })).unwrap())
}

/// List repos, optionally filtered by project and/or visibility, as a JSON array
/// of full rows.
pub fn repo_list(
    db: &Database,
    project_id: Option<i64>,
    visibility: Option<String>,
) -> Result<String, BrainError> {
    let mut sql = String::from(
        "SELECT id, project_id, name, path, remote_url, visibility,
                default_branch, created_at, updated_at
         FROM repos WHERE 1=1",
    );
    let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

    if let Some(pid) = project_id {
        params.push(Box::new(pid));
        sql.push_str(&format!(" AND project_id = ?{}", params.len()));
    }
    if let Some(v) = &visibility {
        params.push(Box::new(v.clone()));
        sql.push_str(&format!(" AND visibility = ?{}", params.len()));
    }

    sql.push_str(" ORDER BY id ASC");

    let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    let mut stmt = db.conn.prepare(&sql)?;
    let rows = stmt.query_map(param_refs.as_slice(), |row| {
        Ok(json!({
            "id": row.get::<_, i64>(0)?,
            "project_id": row.get::<_, Option<i64>>(1)?,
            "name": row.get::<_, String>(2)?,
            "path": row.get::<_, String>(3)?,
            "remote_url": row.get::<_, Option<String>>(4)?,
            "visibility": row.get::<_, String>(5)?,
            "default_branch": row.get::<_, String>(6)?,
            "created_at": row.get::<_, String>(7)?,
            "updated_at": row.get::<_, String>(8)?,
        }))
    })?;

    let results: Vec<serde_json::Value> = rows.collect::<Result<Vec<_>, _>>()?;
    Ok(serde_json::to_string(&results).unwrap())
}

/// Show one repo by name or id (id first), as a single full-row JSON object.
pub fn repo_show(db: &Database, name_or_id: String) -> Result<String, BrainError> {
    let id = resolve_repo_id(db, &name_or_id)?;

    let row = db.conn.query_row(
        "SELECT id, project_id, name, path, remote_url, visibility,
                default_branch, created_at, updated_at
         FROM repos WHERE id = ?1",
        [id],
        |row| {
            Ok(json!({
                "id": row.get::<_, i64>(0)?,
                "project_id": row.get::<_, Option<i64>>(1)?,
                "name": row.get::<_, String>(2)?,
                "path": row.get::<_, String>(3)?,
                "remote_url": row.get::<_, Option<String>>(4)?,
                "visibility": row.get::<_, String>(5)?,
                "default_branch": row.get::<_, String>(6)?,
                "created_at": row.get::<_, String>(7)?,
                "updated_at": row.get::<_, String>(8)?,
            }))
        },
    )?;

    Ok(serde_json::to_string(&row).unwrap())
}

/// Update mutable fields on a repo. `project` accepts either an integer id
/// or the literal string `"none"` (nulls the FK). Calling with no mutable
/// fields set is a no-op that exits 0 without bumping `updated_at`.
#[allow(clippy::too_many_arguments)]
pub fn repo_update(
    db: &Database,
    name_or_id: String,
    path: Option<String>,
    remote_url: Option<String>,
    visibility: Option<String>,
    default_branch: Option<String>,
    project: Option<String>,
) -> Result<String, BrainError> {
    // No-op fast path: no mutable flags → exit 0 without touching the DB.
    // Bypassing the UPDATE here is load-bearing: the
    // `repo_update_no_flags_is_noop_exits_zero` test sleeps 1.1s and fails
    // on any UPDATE that writes `updated_at = datetime('now')`.
    //
    // Repo must still exist — callers of an update-by-name on a nonexistent
    // repo expect a failure regardless of whether they passed mutable flags.
    let id = resolve_repo_id(db, &name_or_id)?;

    if path.is_none()
        && remote_url.is_none()
        && visibility.is_none()
        && default_branch.is_none()
        && project.is_none()
    {
        // No-op shape mirrors the non-noop success path and matches
        // project_update / task_update convention: `{"<entity>_id", "status"}`.
        // No "noop" flag — an updated_at comparison by the caller distinguishes
        // the no-op from a real update.
        return Ok(serde_json::to_string(&json!({
            "repo_id": id,
            "status": "ok"
        }))
        .unwrap());
    }

    let mut sets = vec!["updated_at = datetime('now')".to_string()];
    let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

    if let Some(p) = &path {
        params.push(Box::new(p.clone()));
        sets.push(format!("path = ?{}", params.len()));
    }
    if let Some(r) = &remote_url {
        params.push(Box::new(r.clone()));
        sets.push(format!("remote_url = ?{}", params.len()));
    }
    if let Some(v) = &visibility {
        params.push(Box::new(v.clone()));
        sets.push(format!("visibility = ?{}", params.len()));
    }
    if let Some(b) = &default_branch {
        params.push(Box::new(b.clone()));
        sets.push(format!("default_branch = ?{}", params.len()));
    }
    if let Some(pr) = &project {
        if pr == "none" {
            // Null the FK.
            sets.push("project_id = NULL".to_string());
        } else {
            let pid: i64 = pr
                .parse::<i64>()
                .map_err(|e| BrainError::ConstraintViolation {
                    description: format!(
                        "--project must be an integer id or the literal 'none': {e}"
                    ),
                })?;
            params.push(Box::new(pid));
            sets.push(format!("project_id = ?{}", params.len()));
        }
    }

    params.push(Box::new(id));
    let sql = format!(
        "UPDATE repos SET {} WHERE id = ?{}",
        sets.join(", "),
        params.len()
    );

    let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    let rows = db.conn.execute(&sql, param_refs.as_slice())?;

    if rows == 0 {
        return Err(BrainError::NotFound { entity: "repo", id });
    }

    Ok(serde_json::to_string(&json!({
        "repo_id": id,
        "status": "ok"
    }))
    .unwrap())
}

/// Remove a repo. Without `--force`, refuses while any `tasks.repo_id`
/// references it. With `--force`, the FK's `ON DELETE SET NULL` nulls those
/// references.
pub fn repo_remove(db: &Database, name_or_id: String, force: bool) -> Result<String, BrainError> {
    let id = resolve_repo_id(db, &name_or_id)?;

    if !force {
        // Collect referencing task ids. If non-empty, refuse.
        let mut stmt = db
            .conn
            .prepare("SELECT id FROM tasks WHERE repo_id = ?1 ORDER BY id ASC")?;
        let task_ids: Vec<i64> = stmt
            .query_map([id], |row| row.get::<_, i64>(0))?
            .collect::<Result<Vec<_>, _>>()?;

        if !task_ids.is_empty() {
            let ids = task_ids
                .iter()
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(BrainError::ConstraintViolation {
                description: format!(
                    "cannot remove repo {id}: referenced by task(s) {ids}; use --force to null the FKs"
                ),
            });
        }
    }

    // --force path: with `PRAGMA foreign_keys = ON`, `ON DELETE SET NULL` on
    // `tasks.repo_id` makes one DELETE null the references. See
    // `migrations/base-schema.sql`.
    let rows = db.conn.execute("DELETE FROM repos WHERE id = ?1", [id])?;

    if rows == 0 {
        return Err(BrainError::NotFound { entity: "repo", id });
    }

    Ok(serde_json::to_string(&json!({
        "repo_id": id,
        "status": "removed"
    }))
    .unwrap())
}
