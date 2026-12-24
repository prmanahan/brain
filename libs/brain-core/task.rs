use crate::db::Database;
use crate::error::BrainError;
use crate::types::*;
use serde_json::json;

/// Create a task. `repo` is a `<name-or-id>` reference resolved by
/// `repos::resolve_repo_id`. An unresolvable one is a hard error, never a silent
/// NULL.
#[allow(clippy::too_many_arguments)]
pub fn task_create(
    db: &Database,
    title: String,
    description: Option<String>,
    assigned_to: Option<Agent>,
    priority: Option<Priority>,
    project_id: Option<ProjectId>,
    parent_id: Option<TaskId>,
    created_by: String,
    repo: Option<String>,
) -> Result<String, BrainError> {
    // Resolve before the INSERT so a bad `--repo` costs no write.
    let repo_id = match &repo {
        Some(r) => Some(crate::repos::resolve_repo_id(db, r)?),
        None => None,
    };

    // Static column list, `params![]` bindings: the arity is checked at
    // compile time rather than by hand-rolled placeholder arithmetic.
    // `repo_id` is named unconditionally — `None` binds as SQL NULL, so the
    // flag stays opt-in without a conditional column list.
    let id = db.conn.query_row(
        "INSERT INTO tasks
             (title, description, assigned_to, priority, project_id,
              parent_id, created_by, repo_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         RETURNING id",
        rusqlite::params![
            title,
            description,
            assigned_to.map(|a| a.0),
            priority.map(|p| p.to_string()),
            project_id.map(|p| p.0),
            parent_id.map(|p| p.0),
            created_by,
            repo_id,
        ],
        |row| row.get::<_, i64>(0),
    )?;

    Ok(serde_json::to_string(&json!({ "task_id": id })).unwrap())
}

/// Whether `target_id` appears in the ancestor chain starting at
/// `start_parent_id`: `task_update`'s `--parent-id` cycle guard, which also
/// catches self-parenting.
///
/// A visited set bounds the walk, so a cycle already in the data ends it instead
/// of looping.
fn parent_chain_contains(
    db: &Database,
    start_parent_id: i64,
    target_id: i64,
) -> Result<bool, BrainError> {
    let mut current = Some(start_parent_id);
    let mut visited = std::collections::HashSet::new();
    while let Some(node) = current {
        if node == target_id {
            return Ok(true);
        }
        if !visited.insert(node) {
            break; // revisited node: a pre-existing cycle elsewhere in the data, not through target_id
        }
        current =
            match db
                .conn
                .query_row("SELECT parent_id FROM tasks WHERE id = ?1", [node], |row| {
                    row.get::<_, Option<i64>>(0)
                }) {
                Ok(parent) => parent,
                Err(rusqlite::Error::QueryReturnedNoRows) => None,
                Err(e) => return Err(BrainError::from(e)),
            };
    }
    Ok(false)
}

/// Update a task. Each `Option` parameter sets the column when `Some` and
/// preserves it when `None`.
///
/// `repo` and `parent_id` can be cleared with the literal `"none"`, as `brain
/// repo update --project none` does. Any other value must resolve (a
/// `<name-or-id>` for `repo`, a task id for `parent_id`) or nothing is written.
/// `parent_id` also refuses a value that would make `id` its own ancestor (see
/// [`parent_chain_contains`]).
#[allow(clippy::too_many_arguments)]
pub fn task_update(
    db: &Database,
    id: TaskId,
    status: Option<TaskStatus>,
    assigned_to: Option<Agent>,
    priority: Option<Priority>,
    title: Option<String>,
    description: Option<String>,
    project_id: Option<ProjectId>,
    repo: Option<String>,
    parent_id: Option<String>,
) -> Result<String, BrainError> {
    let mut sets = vec!["updated_at = datetime('now')".to_string()];
    let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

    let is_done = status.as_ref().is_some_and(|s| *s == TaskStatus::Done);

    if let Some(s) = &status {
        params.push(Box::new(s.to_string()));
        sets.push(format!("status = ?{}", params.len()));
    }
    if let Some(a) = &assigned_to {
        params.push(Box::new(a.0.clone()));
        sets.push(format!("assigned_to = ?{}", params.len()));
    }
    if let Some(p) = &priority {
        params.push(Box::new(p.to_string()));
        sets.push(format!("priority = ?{}", params.len()));
    }
    if let Some(t) = &title {
        params.push(Box::new(t.clone()));
        sets.push(format!("title = ?{}", params.len()));
    }
    if let Some(d) = &description {
        params.push(Box::new(d.clone()));
        sets.push(format!("description = ?{}", params.len()));
    }
    if let Some(pid) = &project_id {
        params.push(Box::new(pid.0));
        sets.push(format!("project_id = ?{}", params.len()));
    }
    if let Some(r) = &repo {
        // Check the `none` literal *before* resolving — otherwise the
        // clear-the-association path would be routed into the resolver and
        // hard-error on a repo that is not supposed to exist.
        if r == "none" {
            sets.push("repo_id = NULL".to_string());
        } else {
            let rid = crate::repos::resolve_repo_id(db, r)?;
            params.push(Box::new(rid));
            sets.push(format!("repo_id = ?{}", params.len()));
        }
    }
    if let Some(p) = &parent_id {
        // Same `none`-before-resolve ordering as `repo` above.
        if p == "none" {
            sets.push("parent_id = NULL".to_string());
        } else {
            // Reuse `TaskId::from_str`'s validation (positive integer) rather
            // than hand-rolling the same check.
            let pid: TaskId = p
                .parse()
                .map_err(|description| BrainError::ConstraintViolation { description })?;
            // Resolve before writing: a missing parent is a hard error, never a
            // dangling reference.
            let exists: bool =
                db.conn
                    .query_row("SELECT COUNT(*) FROM tasks WHERE id = ?1", [pid.0], |row| {
                        row.get::<_, i64>(0)
                    })?
                    > 0;
            if !exists {
                return Err(BrainError::NotFound {
                    entity: "task",
                    id: pid.0,
                });
            }
            if parent_chain_contains(db, pid.0, id.0)? {
                return Err(BrainError::CyclicParent {
                    task_id: id.0,
                    parent_id: pid.0,
                });
            }
            params.push(Box::new(pid.0));
            sets.push(format!("parent_id = ?{}", params.len()));
        }
    }
    if is_done {
        sets.push("completed_at = datetime('now')".to_string());
    }

    params.push(Box::new(id.0));
    let sql = format!(
        "UPDATE tasks SET {} WHERE id = ?{}",
        sets.join(", "),
        params.len()
    );

    let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    let rows = db.conn.execute(&sql, param_refs.as_slice())?;

    if rows == 0 {
        return Err(BrainError::NotFound {
            entity: "task",
            id: id.0,
        });
    }

    let final_status = if let Some(s) = status {
        s.to_string()
    } else {
        db.conn
            .query_row("SELECT status FROM tasks WHERE id = ?1", [id.0], |row| {
                row.get(0)
            })?
    };

    Ok(serde_json::to_string(&json!({
        "task_id": id.0,
        "status": final_status
    }))
    .unwrap())
}

pub fn task_get(db: &Database, id: TaskId) -> Result<String, BrainError> {
    let result = db.conn.query_row(
        "SELECT tasks.id, tasks.parent_id, tasks.title, tasks.description, tasks.status,
                tasks.priority, tasks.assigned_to, tasks.created_by, tasks.due_date,
                tasks.created_at, tasks.updated_at, tasks.completed_at, tasks.project_id,
                repos.name
         FROM tasks
         LEFT JOIN repos ON repos.id = tasks.repo_id
         WHERE tasks.id = ?1",
        [id.0],
        |row| {
            Ok(json!({
                "id": row.get::<_, i64>(0)?,
                "parent_id": row.get::<_, Option<i64>>(1)?,
                "title": row.get::<_, String>(2)?,
                "description": row.get::<_, Option<String>>(3)?,
                "status": row.get::<_, String>(4)?,
                "priority": row.get::<_, Option<String>>(5)?,
                "assigned_to": row.get::<_, Option<String>>(6)?,
                "created_by": row.get::<_, String>(7)?,
                "due_date": row.get::<_, Option<String>>(8)?,
                "created_at": row.get::<_, String>(9)?,
                "updated_at": row.get::<_, String>(10)?,
                "completed_at": row.get::<_, Option<String>>(11)?,
                "project_id": row.get::<_, Option<i64>>(12)?,
                // The repo by NAME, which is what `--repo` accepts and `repo
                // show`/`repo list` print.
                "repo": row.get::<_, Option<String>>(13)?,
            }))
        },
    );

    match result {
        Ok(mut v) => {
            // Fetch direct children and attach as subtask summary
            let mut stmt = db.conn.prepare(
                "SELECT id, title, status FROM tasks WHERE parent_id = ?1 ORDER BY id ASC",
            )?;
            let subtasks: Vec<serde_json::Value> = stmt
                .query_map([id.0], |row| {
                    Ok(json!({
                        "id": row.get::<_, i64>(0)?,
                        "title": row.get::<_, String>(1)?,
                        "status": row.get::<_, String>(2)?,
                    }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            v["subtasks"] = json!(subtasks);

            // Groups by name, on this single-record read only; `task list
            // --group X` answers which tasks are in a group.
            let mut group_stmt = db.conn.prepare(
                "SELECT groups.name FROM task_groups
                 JOIN groups ON groups.id = task_groups.group_id
                 WHERE task_groups.task_id = ?1
                 ORDER BY groups.name ASC",
            )?;
            let groups: Vec<String> = group_stmt
                .query_map([id.0], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            v["groups"] = json!(groups);

            Ok(serde_json::to_string(&v).unwrap())
        }
        Err(rusqlite::Error::QueryReturnedNoRows) => Err(BrainError::NotFound {
            entity: "task",
            id: id.0,
        }),
        Err(e) => Err(BrainError::from(e)),
    }
}

/// `task list --priority` filter: `Value` matches that priority, `Unset` matches
/// a NULL `priority`, which a triage pass needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriorityFilter {
    Value(Priority),
    Unset,
}

/// List tasks. `repo` and `group` are `<name-or-id>` references that must
/// resolve, so an empty result always means "no tasks there", never a typo.
///
/// Every filter composes with AND. Neither `repo` nor `group` composes with
/// `--tree`: `task_list_tree` cannot filter by them, so the CLI refuses the
/// combination (`conflicts_with`) rather than drop them silently.
#[allow(clippy::too_many_arguments)]
pub fn task_list(
    db: &Database,
    status: Option<&TaskStatus>,
    assigned_to: Option<&Agent>,
    project_id: Option<&ProjectId>,
    parent_id: Option<&TaskId>,
    priority: Option<&PriorityFilter>,
    repo: Option<&str>,
    group: Option<&str>,
) -> Result<String, BrainError> {
    // Validate parent exists when filtering by parent_id
    if let Some(pid) = parent_id {
        let exists: bool =
            db.conn
                .query_row("SELECT COUNT(*) FROM tasks WHERE id = ?1", [pid.0], |row| {
                    row.get::<_, i64>(0)
                })?
                > 0;
        if !exists {
            return Err(BrainError::NotFound {
                entity: "task",
                id: pid.0,
            });
        }
    }

    // `repos.name` is joined in as `repo`. `tasks` and `repos` share `id`,
    // `project_id`, `created_at` and `updated_at`, so those are qualified with
    // `tasks.`.
    let mut sql = String::from(
        "SELECT tasks.id, tasks.parent_id, tasks.title, tasks.description, tasks.status,
                tasks.priority, tasks.assigned_to, tasks.created_by, tasks.due_date,
                tasks.created_at, tasks.updated_at, tasks.completed_at, tasks.project_id,
                repos.name
         FROM tasks
         LEFT JOIN repos ON repos.id = tasks.repo_id
         WHERE 1=1",
    );
    let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

    if let Some(s) = status {
        params.push(Box::new(s.to_string()));
        sql.push_str(&format!(" AND status = ?{}", params.len()));
    }
    if let Some(a) = assigned_to {
        params.push(Box::new(a.0.clone()));
        sql.push_str(&format!(" AND assigned_to = ?{}", params.len()));
    }
    if let Some(p) = project_id {
        params.push(Box::new(p.0));
        sql.push_str(&format!(" AND tasks.project_id = ?{}", params.len()));
    }
    if let Some(pid) = parent_id {
        params.push(Box::new(pid.0));
        sql.push_str(&format!(" AND parent_id = ?{}", params.len()));
    } else {
        // Default: no parent_id filter — return all tasks
    }

    if let Some(p) = priority {
        match p {
            PriorityFilter::Value(v) => {
                params.push(Box::new(v.to_string()));
                sql.push_str(&format!(" AND priority = ?{}", params.len()));
            }
            PriorityFilter::Unset => {
                sql.push_str(" AND priority IS NULL");
            }
        }
    }

    if let Some(r) = repo {
        let rid = crate::repos::resolve_repo_id(db, r)?;
        params.push(Box::new(rid));
        sql.push_str(&format!(" AND tasks.repo_id = ?{}", params.len()));
    }

    if let Some(g) = group {
        let gid = crate::group::resolve_group_id(db, g)?;
        params.push(Box::new(gid));
        sql.push_str(&format!(
            " AND tasks.id IN (SELECT task_id FROM task_groups WHERE group_id = ?{})",
            params.len()
        ));
    }

    // Default sort: priority descending, then id. Unset rows sort last
    // (`--priority unset` finds them). `task_list_tree` stays on id order, since
    // priority reordering does not help a hierarchy.
    sql.push_str(
        " ORDER BY CASE priority \
            WHEN 'urgent' THEN 0 \
            WHEN 'high' THEN 1 \
            WHEN 'medium' THEN 2 \
            WHEN 'low' THEN 3 \
            ELSE 4 \
          END ASC, tasks.id ASC",
    );

    let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    let mut stmt = db.conn.prepare(&sql)?;
    let rows = stmt.query_map(param_refs.as_slice(), |row| {
        Ok(json!({
            "id": row.get::<_, i64>(0)?,
            "parent_id": row.get::<_, Option<i64>>(1)?,
            "title": row.get::<_, String>(2)?,
            "description": row.get::<_, Option<String>>(3)?,
            "status": row.get::<_, String>(4)?,
            "priority": row.get::<_, Option<String>>(5)?,
            "assigned_to": row.get::<_, Option<String>>(6)?,
            "created_by": row.get::<_, String>(7)?,
            "due_date": row.get::<_, Option<String>>(8)?,
            "created_at": row.get::<_, String>(9)?,
            "updated_at": row.get::<_, String>(10)?,
            "completed_at": row.get::<_, Option<String>>(11)?,
            "project_id": row.get::<_, Option<i64>>(12)?,
            "repo": row.get::<_, Option<String>>(13)?,
        }))
    })?;

    let results: Vec<serde_json::Value> = rows.collect::<Result<Vec<_>, _>>()?;
    Ok(serde_json::to_string(&results).unwrap())
}

/// Fetch tasks as a nested tree.
///
/// All tasks matching the filters are fetched. Those with no parent form the top
/// level, with their children nested under them; depth is two levels. A child
/// whose parent is filtered out is moved to the top level, with no marker.
///
/// Returns a JSON array of task objects, each with a `"children"` array.
pub fn task_list_tree(
    db: &Database,
    status: Option<&TaskStatus>,
    assigned_to: Option<&Agent>,
    project_id: Option<&ProjectId>,
) -> Result<String, BrainError> {
    // Fetch all matching tasks (unfiltered by parent_id), with `repos.name` as
    // `repo` as in `task_list`; hence the `tasks.` qualification.
    let mut sql = String::from(
        "SELECT tasks.id, tasks.parent_id, tasks.title, tasks.description, tasks.status,
                tasks.priority, tasks.assigned_to, tasks.created_by, tasks.due_date,
                tasks.created_at, tasks.updated_at, tasks.completed_at, tasks.project_id,
                repos.name
         FROM tasks
         LEFT JOIN repos ON repos.id = tasks.repo_id
         WHERE 1=1",
    );
    let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

    if let Some(s) = status {
        params.push(Box::new(s.to_string()));
        sql.push_str(&format!(" AND status = ?{}", params.len()));
    }
    if let Some(a) = assigned_to {
        params.push(Box::new(a.0.clone()));
        sql.push_str(&format!(" AND assigned_to = ?{}", params.len()));
    }
    if let Some(p) = project_id {
        params.push(Box::new(p.0));
        sql.push_str(&format!(" AND tasks.project_id = ?{}", params.len()));
    }

    sql.push_str(" ORDER BY tasks.id ASC");

    let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    let mut stmt = db.conn.prepare(&sql)?;
    let rows = stmt.query_map(param_refs.as_slice(), |row| {
        Ok(json!({
            "id": row.get::<_, i64>(0)?,
            "parent_id": row.get::<_, Option<i64>>(1)?,
            "title": row.get::<_, String>(2)?,
            "description": row.get::<_, Option<String>>(3)?,
            "status": row.get::<_, String>(4)?,
            "priority": row.get::<_, Option<String>>(5)?,
            "assigned_to": row.get::<_, Option<String>>(6)?,
            "created_by": row.get::<_, String>(7)?,
            "due_date": row.get::<_, Option<String>>(8)?,
            "created_at": row.get::<_, String>(9)?,
            "updated_at": row.get::<_, String>(10)?,
            "completed_at": row.get::<_, Option<String>>(11)?,
            "project_id": row.get::<_, Option<i64>>(12)?,
            "repo": row.get::<_, Option<String>>(13)?,
        }))
    })?;

    let all_tasks: Vec<serde_json::Value> = rows.collect::<Result<Vec<_>, _>>()?;

    // Collect the set of IDs present in the result for parent lookup
    let id_set: std::collections::HashSet<i64> =
        all_tasks.iter().filter_map(|t| t["id"].as_i64()).collect();

    // Separate roots from children
    let mut roots: Vec<serde_json::Value> = Vec::new();
    let mut children_map: std::collections::HashMap<i64, Vec<serde_json::Value>> =
        std::collections::HashMap::new();

    for mut task in all_tasks {
        let parent_id_val = task["parent_id"].as_i64();
        match parent_id_val {
            None => {
                task["children"] = json!([]);
                roots.push(task);
            }
            Some(pid) if id_set.contains(&pid) => {
                // Parent is in the result set — nest under it
                children_map.entry(pid).or_default().push(task);
            }
            Some(_) => {
                // Parent not in result set (filtered out) — promote to root
                task["children"] = json!([]);
                roots.push(task);
            }
        }
    }

    // Attach children to their parents
    for root in &mut roots {
        let root_id = root["id"].as_i64().unwrap_or(0);
        if let Some(children) = children_map.remove(&root_id) {
            root["children"] = json!(children);
        }
    }

    // Tasks nested deeper than two levels are left out of the result.

    Ok(serde_json::to_string(&roots).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;

    fn test_db() -> Database {
        let db = Database::in_memory().unwrap();
        db.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS tasks (
                    id INTEGER PRIMARY KEY,
                    parent_id INTEGER,
                    title TEXT NOT NULL,
                    description TEXT,
                    status TEXT NOT NULL DEFAULT 'open',
                    priority TEXT,
                    assigned_to TEXT,
                    created_by TEXT NOT NULL,
                    due_date TEXT,
                    created_at TEXT NOT NULL DEFAULT (datetime('now')),
                    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
                    completed_at TEXT,
                    project_id INTEGER,
                    -- Declared bare, without the production
                    -- `REFERENCES repos(id) ON DELETE SET NULL`: `Database`
                    -- opens with `PRAGMA foreign_keys = ON`, and the empty
                    -- `repos` table below has no CHECK/FK constraints of its
                    -- own to violate — the real FK is exercised in
                    -- `schema_test.rs`.
                    repo_id INTEGER
                );
                -- `task_get`/`task_list`/`task_list_tree` now LEFT
                -- JOIN `repos`, and `task_get` also joins `task_groups` +
                -- `groups` for its `groups` line. SQLite validates every
                -- table reference at PREPARE time regardless of whether a
                -- LEFT JOIN would ever match a row, so these three tables
                -- must exist even though these unit tests never populate
                -- them — omitting one is `no such table`, not an empty
                -- result.
                CREATE TABLE IF NOT EXISTS repos (
                    id INTEGER PRIMARY KEY,
                    name TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS groups (
                    id INTEGER PRIMARY KEY,
                    name TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS task_groups (
                    task_id INTEGER NOT NULL,
                    group_id INTEGER NOT NULL
                );",
            )
            .unwrap();
        db
    }

    #[test]
    fn task_create_returns_id() {
        let db = test_db();
        let result = task_create(
            &db,
            "Build brain CLI".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v["task_id"], 1);
    }

    #[test]
    fn task_create_with_all_fields() {
        let db = test_db();
        let result = task_create(
            &db,
            "Build brain CLI".to_string(),
            Some("Detailed description".to_string()),
            Some(Agent("Rune".to_string())),
            Some(Priority::High),
            Some(ProjectId(1)),
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert!(v["task_id"].as_i64().unwrap() > 0);
    }

    #[test]
    fn task_update_changes_status() {
        let db = test_db();
        task_create(
            &db,
            "Test task".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let result = task_update(
            &db,
            TaskId(1),
            Some(TaskStatus::InProgress),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v["task_id"], 1);
        assert_eq!(v["status"], "in_progress");
    }

    #[test]
    fn task_update_sets_completed_at_when_done() {
        let db = test_db();
        task_create(
            &db,
            "Test task".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        task_update(
            &db,
            TaskId(1),
            Some(TaskStatus::Done),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let result = task_get(&db, TaskId(1)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert!(v["completed_at"].as_str().is_some());
    }

    #[test]
    fn task_update_not_found() {
        let db = test_db();
        let result = task_update(
            &db,
            TaskId(999),
            Some(TaskStatus::Done),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        assert!(result.is_err());
        let json = result.unwrap_err().to_json();
        assert!(json.contains("NOT_FOUND"));
    }

    #[test]
    fn task_update_changes_description() {
        let db = test_db();
        task_create(
            &db,
            "Test task".to_string(),
            Some("original description".to_string()),
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        task_update(
            &db,
            TaskId(1),
            None,
            None,
            None,
            None,
            Some("updated description".to_string()),
            None,
            None,
            None,
        )
        .unwrap();
        let result = task_get(&db, TaskId(1)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v["description"], "updated description");
    }

    #[test]
    fn task_update_preserves_description_when_updating_other_fields() {
        let db = test_db();
        task_create(
            &db,
            "Test task".to_string(),
            Some("keep this description".to_string()),
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        // Update status only — description must not be nulled
        task_update(
            &db,
            TaskId(1),
            Some(TaskStatus::InProgress),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let result = task_get(&db, TaskId(1)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v["description"], "keep this description");
        assert_eq!(v["status"], "in_progress");
    }

    #[test]
    fn task_get_returns_full_record() {
        let db = test_db();
        task_create(
            &db,
            "Test task".to_string(),
            Some("A description".to_string()),
            Some(Agent("Rune".to_string())),
            Some(Priority::High),
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let result = task_get(&db, TaskId(1)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v["id"], 1);
        assert_eq!(v["title"], "Test task");
        assert_eq!(v["description"], "A description");
        assert_eq!(v["assigned_to"], "Rune");
        assert_eq!(v["priority"], "high");
        assert_eq!(v["status"], "open");
        assert_eq!(v["created_by"], "Puck");
    }

    #[test]
    fn task_get_not_found() {
        let db = test_db();
        let result = task_get(&db, TaskId(999));
        assert!(result.is_err());
    }

    #[test]
    fn task_list_returns_all() {
        let db = test_db();
        task_create(
            &db,
            "Task 1".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        task_create(
            &db,
            "Task 2".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let result = task_list(&db, None, None, None, None, None, None, None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 2);
    }

    #[test]
    fn task_list_filters_by_status() {
        let db = test_db();
        task_create(
            &db,
            "Task 1".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        task_create(
            &db,
            "Task 2".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        task_update(
            &db,
            TaskId(1),
            Some(TaskStatus::Done),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let result = task_list(
            &db,
            Some(&TaskStatus::Open),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 1);
        assert_eq!(v[0]["title"], "Task 2");
    }

    #[test]
    fn task_list_filters_by_assigned_to() {
        let db = test_db();
        task_create(
            &db,
            "Task 1".to_string(),
            None,
            Some(Agent("Rune".to_string())),
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        task_create(
            &db,
            "Task 2".to_string(),
            None,
            Some(Agent("Sage".to_string())),
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let result = task_list(
            &db,
            None,
            Some(&Agent("Rune".to_string())),
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 1);
        assert_eq!(v[0]["assigned_to"], "Rune");
    }

    #[test]
    fn task_update_sets_project_id() {
        let db = test_db();
        task_create(
            &db,
            "Test task".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        task_update(
            &db,
            TaskId(1),
            None,
            None,
            None,
            None,
            None,
            Some(ProjectId(42)),
            None,
            None,
        )
        .unwrap();
        let result = task_get(&db, TaskId(1)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v["project_id"], 42);
    }

    #[test]
    fn task_list_filters_by_project_id() {
        let db = test_db();
        task_create(
            &db,
            "Task 1".to_string(),
            None,
            None,
            None,
            Some(ProjectId(1)),
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        task_create(
            &db,
            "Task 2".to_string(),
            None,
            None,
            None,
            Some(ProjectId(2)),
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let result =
            task_list(&db, None, None, Some(&ProjectId(1)), None, None, None, None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 1);
    }

    // ──────────────────────────────────────────────────────────
    // --priority filter
    // ──────────────────────────────────────────────────────────

    #[test]
    fn task_list_filters_by_priority_value() {
        let db = test_db();
        task_create(
            &db,
            "High task".to_string(),
            None,
            None,
            Some(Priority::High),
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        task_create(
            &db,
            "Low task".to_string(),
            None,
            None,
            Some(Priority::Low),
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let result = task_list(
            &db,
            None,
            None,
            None,
            None,
            Some(&PriorityFilter::Value(Priority::High)),
            None,
            None,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["title"], "High task");
    }

    #[test]
    fn task_list_filters_by_priority_composes_with_status_and_project_id() {
        let db = test_db();
        // Matches all three filters.
        task_create(
            &db,
            "Task A".to_string(),
            None,
            None,
            Some(Priority::High),
            Some(ProjectId(1)),
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        // Wrong project — excluded.
        task_create(
            &db,
            "Task B".to_string(),
            None,
            None,
            Some(Priority::High),
            Some(ProjectId(2)),
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        // Right priority + project, but marked done — excluded by status.
        task_create(
            &db,
            "Task C".to_string(),
            None,
            None,
            Some(Priority::High),
            Some(ProjectId(1)),
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        task_update(
            &db,
            TaskId(3),
            Some(TaskStatus::Done),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        // Wrong priority — excluded.
        task_create(
            &db,
            "Task D".to_string(),
            None,
            None,
            Some(Priority::Low),
            Some(ProjectId(1)),
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();

        let result = task_list(
            &db,
            Some(&TaskStatus::Open),
            None,
            Some(&ProjectId(1)),
            None,
            Some(&PriorityFilter::Value(Priority::High)),
            None,
            None,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["title"], "Task A");
    }

    #[test]
    fn task_list_filters_by_priority_unset_selects_null_rows() {
        let db = test_db();
        task_create(
            &db,
            "Has priority".to_string(),
            None,
            None,
            Some(Priority::Medium),
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        task_create(
            &db,
            "No priority".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();

        let result = task_list(
            &db,
            None,
            None,
            None,
            None,
            Some(&PriorityFilter::Unset),
            None,
            None,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["title"], "No priority");
        assert!(arr[0]["priority"].is_null());
    }

    #[test]
    fn task_list_default_orders_by_priority_desc_then_id() {
        let db = test_db();
        // Insert in an order that only a priority-aware sort untangles.
        task_create(
            &db,
            "Low task".to_string(),
            None,
            None,
            Some(Priority::Low),
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap(); // id 1
        task_create(
            &db,
            "Urgent task".to_string(),
            None,
            None,
            Some(Priority::Urgent),
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap(); // id 2
        task_create(
            &db,
            "No priority task".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap(); // id 3
        task_create(
            &db,
            "High task".to_string(),
            None,
            None,
            Some(Priority::High),
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap(); // id 4
        task_create(
            &db,
            "Medium task".to_string(),
            None,
            None,
            Some(Priority::Medium),
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap(); // id 5

        let result = task_list(&db, None, None, None, None, None, None, None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v.as_array().unwrap();
        let titles: Vec<&str> = arr.iter().map(|t| t["title"].as_str().unwrap()).collect();
        assert_eq!(
            titles,
            vec![
                "Urgent task",
                "High task",
                "Medium task",
                "Low task",
                "No priority task",
            ]
        );
    }

    // ──────────────────────────────────────────────────────────
    // --parent-id filter
    // ──────────────────────────────────────────────────────────

    fn create_parent_child_hierarchy(db: &Database) -> (i64, i64, i64, i64) {
        // Returns (parent_id, child1_id, child2_id, child3_id)
        let parent_json = task_create(
            db,
            "Parent task".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let parent_v: serde_json::Value = serde_json::from_str(&parent_json).unwrap();
        let parent_id = parent_v["task_id"].as_i64().unwrap();

        let c1 = task_create(
            db,
            "Child 1".to_string(),
            None,
            None,
            None,
            None,
            Some(TaskId(parent_id)),
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let c1_v: serde_json::Value = serde_json::from_str(&c1).unwrap();

        let c2 = task_create(
            db,
            "Child 2".to_string(),
            None,
            None,
            None,
            None,
            Some(TaskId(parent_id)),
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let c2_v: serde_json::Value = serde_json::from_str(&c2).unwrap();

        let c3 = task_create(
            db,
            "Child 3".to_string(),
            None,
            None,
            None,
            None,
            Some(TaskId(parent_id)),
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let c3_v: serde_json::Value = serde_json::from_str(&c3).unwrap();

        (
            parent_id,
            c1_v["task_id"].as_i64().unwrap(),
            c2_v["task_id"].as_i64().unwrap(),
            c3_v["task_id"].as_i64().unwrap(),
        )
    }

    #[test]
    fn task_list_parent_id_returns_direct_children() {
        let db = test_db();
        let (parent_id, c1, c2, c3) = create_parent_child_hierarchy(&db);

        let result = task_list(
            &db,
            None,
            None,
            None,
            Some(&TaskId(parent_id)),
            None,
            None,
            None,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v.as_array().unwrap();

        assert_eq!(arr.len(), 3);
        let ids: Vec<i64> = arr.iter().map(|t| t["id"].as_i64().unwrap()).collect();
        assert!(ids.contains(&c1));
        assert!(ids.contains(&c2));
        assert!(ids.contains(&c3));
        // Parent itself should not be in results
        assert!(!ids.contains(&parent_id));
    }

    #[test]
    fn task_list_parent_id_empty_when_no_children() {
        let db = test_db();
        let (_, c1, _, _) = create_parent_child_hierarchy(&db);
        // c1 has no children
        let result = task_list(&db, None, None, None, Some(&TaskId(c1)), None, None, None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 0);
    }

    #[test]
    fn task_list_parent_id_not_found_returns_error() {
        let db = test_db();
        let result = task_list(&db, None, None, None, Some(&TaskId(9999)), None, None, None);
        assert!(result.is_err());
        let json = result.unwrap_err().to_json();
        assert!(json.contains("NOT_FOUND"));
    }

    #[test]
    fn task_list_parent_id_composes_with_status_filter() {
        let db = test_db();
        let (parent_id, c1, c2, _c3) = create_parent_child_hierarchy(&db);
        // Set c1 to in_progress, c2 to done, c3 stays open
        task_update(
            &db,
            TaskId(c1),
            Some(TaskStatus::InProgress),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        task_update(
            &db,
            TaskId(c2),
            Some(TaskStatus::Done),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();

        // Filter children of parent with status=open should return only c3
        let result = task_list(
            &db,
            Some(&TaskStatus::Open),
            None,
            None,
            Some(&TaskId(parent_id)),
            None,
            None,
            None,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["title"], "Child 3");
    }

    // ──────────────────────────────────────────────────────────
    // --tree view
    // ──────────────────────────────────────────────────────────

    #[test]
    fn task_list_tree_shows_two_level_hierarchy() {
        let db = test_db();
        let (parent_id, c1, c2, c3) = create_parent_child_hierarchy(&db);

        let result = task_list_tree(&db, None, None, None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v.as_array().unwrap();

        // Only the root (parent) at top level
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["id"].as_i64().unwrap(), parent_id);

        let children = arr[0]["children"].as_array().unwrap();
        assert_eq!(children.len(), 3);
        let child_ids: Vec<i64> = children.iter().map(|t| t["id"].as_i64().unwrap()).collect();
        assert!(child_ids.contains(&c1));
        assert!(child_ids.contains(&c2));
        assert!(child_ids.contains(&c3));
    }

    #[test]
    fn task_list_tree_empty_when_no_tasks() {
        let db = test_db();
        let result = task_list_tree(&db, None, None, None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 0);
    }

    #[test]
    fn task_list_tree_status_filter_excludes_non_matching_children() {
        let db = test_db();
        let (parent_id, c1, _c2, _c3) = create_parent_child_hierarchy(&db);
        // Set parent and c1 to in_progress; c2, c3 stay open
        task_update(
            &db,
            TaskId(parent_id),
            Some(TaskStatus::InProgress),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        task_update(
            &db,
            TaskId(c1),
            Some(TaskStatus::InProgress),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();

        // Filter by in_progress: parent + c1 should appear, c2+c3 filtered out
        let result = task_list_tree(&db, Some(&TaskStatus::InProgress), None, None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v.as_array().unwrap();

        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["id"].as_i64().unwrap(), parent_id);

        let children = arr[0]["children"].as_array().unwrap();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0]["id"].as_i64().unwrap(), c1);
    }

    #[test]
    fn task_list_tree_root_tasks_have_empty_children_array() {
        let db = test_db();
        task_create(
            &db,
            "Solo task".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();

        let result = task_list_tree(&db, None, None, None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v.as_array().unwrap();

        assert_eq!(arr.len(), 1);
        assert!(arr[0]["children"].is_array());
        assert_eq!(arr[0]["children"].as_array().unwrap().len(), 0);
    }

    // ──────────────────────────────────────────────────────────
    // Subtask summary in task_get
    // ──────────────────────────────────────────────────────────

    #[test]
    fn task_get_includes_subtasks_array() {
        let db = test_db();
        let (parent_id, c1, c2, c3) = create_parent_child_hierarchy(&db);

        let result = task_get(&db, TaskId(parent_id)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();

        let subtasks = v["subtasks"].as_array().expect("subtasks must be an array");
        assert_eq!(subtasks.len(), 3);

        let ids: Vec<i64> = subtasks.iter().map(|t| t["id"].as_i64().unwrap()).collect();
        assert!(ids.contains(&c1));
        assert!(ids.contains(&c2));
        assert!(ids.contains(&c3));

        // Verify required fields
        for st in subtasks {
            assert!(st["id"].is_number());
            assert!(st["title"].is_string());
            assert!(st["status"].is_string());
        }
    }

    #[test]
    fn task_get_subtasks_empty_when_no_children() {
        let db = test_db();
        let (_, c1, _, _) = create_parent_child_hierarchy(&db);

        let result = task_get(&db, TaskId(c1)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();

        let subtasks = v["subtasks"].as_array().expect("subtasks must be an array");
        assert_eq!(subtasks.len(), 0);
    }

    #[test]
    fn task_get_subtasks_ordered_by_id_ascending() {
        let db = test_db();
        let (parent_id, c1, c2, c3) = create_parent_child_hierarchy(&db);

        let result = task_get(&db, TaskId(parent_id)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let subtasks = v["subtasks"].as_array().unwrap();

        let ids: Vec<i64> = subtasks.iter().map(|t| t["id"].as_i64().unwrap()).collect();
        assert_eq!(ids, vec![c1, c2, c3]);
    }

    // ──────────────────────────────────────────────────────────
    // `task_update --parent-id`
    // ──────────────────────────────────────────────────────────

    #[test]
    fn task_update_sets_parent_id() {
        let db = test_db();
        let (parent_id, _c1, _c2, _c3) = create_parent_child_hierarchy(&db);
        // A fourth, unrelated root task — this is the one we reparent.
        let orphan = task_create(
            &db,
            "Orphan task".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let orphan_id = serde_json::from_str::<serde_json::Value>(&orphan).unwrap()["task_id"]
            .as_i64()
            .unwrap();

        task_update(
            &db,
            TaskId(orphan_id),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(parent_id.to_string()),
        )
        .unwrap();

        let result = task_get(&db, TaskId(orphan_id)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v["parent_id"], parent_id);
    }

    #[test]
    fn task_update_parent_id_none_clears_it() {
        let db = test_db();
        let (parent_id, c1, _c2, _c3) = create_parent_child_hierarchy(&db);

        task_update(
            &db,
            TaskId(c1),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some("none".to_string()),
        )
        .unwrap();

        let result = task_get(&db, TaskId(c1)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert!(v["parent_id"].is_null());

        // The rest of the hierarchy is untouched.
        let parent_result = task_get(&db, TaskId(parent_id)).unwrap();
        let parent_v: serde_json::Value = serde_json::from_str(&parent_result).unwrap();
        let subtask_ids: Vec<i64> = parent_v["subtasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_i64().unwrap())
            .collect();
        assert!(!subtask_ids.contains(&c1));
    }

    #[test]
    fn task_update_omitting_parent_id_preserves_existing_value() {
        // Starts from a task that ALREADY has a parent — a fixture that
        // begins with no parent and asserts NULL afterward would pass
        // whether or not omission actually preserves anything.
        let db = test_db();
        let (parent_id, c1, _c2, _c3) = create_parent_child_hierarchy(&db);

        task_update(
            &db,
            TaskId(c1),
            Some(TaskStatus::InProgress),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();

        let result = task_get(&db, TaskId(c1)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(v["parent_id"], parent_id);
        assert_eq!(v["status"], "in_progress");
    }

    #[test]
    fn task_update_parent_id_nonexistent_is_hard_error() {
        let db = test_db();
        let (_, c1, _, _) = create_parent_child_hierarchy(&db);

        let result = task_update(
            &db,
            TaskId(c1),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some("9999".to_string()),
        );
        assert!(result.is_err());
        let json = result.unwrap_err().to_json();
        assert!(json.contains("NOT_FOUND"));
    }

    #[test]
    fn task_update_parent_id_self_parent_is_rejected() {
        let db = test_db();
        let (parent_id, _, _, _) = create_parent_child_hierarchy(&db);

        let result = task_update(
            &db,
            TaskId(parent_id),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(parent_id.to_string()),
        );
        assert!(result.is_err());
        let json = result.unwrap_err().to_json();
        assert!(json.contains("CYCLIC_PARENT"), "got: {json}");

        // Rejected before any write — the task's parent_id is unchanged.
        let get_result = task_get(&db, TaskId(parent_id)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&get_result).unwrap();
        assert!(v["parent_id"].is_null());
    }

    #[test]
    fn task_update_parent_id_cycle_is_rejected() {
        // A -> B (B's parent is A), then attempt B -> A (A's parent is B).
        // Walking A's would-be new parent (B) upward reaches A itself.
        let db = test_db();
        let a = task_create(
            &db,
            "Task A".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let a_id = serde_json::from_str::<serde_json::Value>(&a).unwrap()["task_id"]
            .as_i64()
            .unwrap();

        let b = task_create(
            &db,
            "Task B".to_string(),
            None,
            None,
            None,
            None,
            Some(TaskId(a_id)),
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let b_id = serde_json::from_str::<serde_json::Value>(&b).unwrap()["task_id"]
            .as_i64()
            .unwrap();

        let result = task_update(
            &db,
            TaskId(a_id),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(b_id.to_string()),
        );
        assert!(result.is_err());
        let json = result.unwrap_err().to_json();
        assert!(json.contains("CYCLIC_PARENT"), "got: {json}");

        // Rejected before any write — A is still root, B's parent is still A.
        let a_result = task_get(&db, TaskId(a_id)).unwrap();
        let a_v: serde_json::Value = serde_json::from_str(&a_result).unwrap();
        assert!(a_v["parent_id"].is_null());

        let b_result = task_get(&db, TaskId(b_id)).unwrap();
        let b_v: serde_json::Value = serde_json::from_str(&b_result).unwrap();
        assert_eq!(b_v["parent_id"], a_id);
    }

    // ──────────────────────────────────────────────────────────
    // `task list --group` filter
    // ──────────────────────────────────────────────────────────

    /// `test_db()` already has `tasks`; the group filter tests need the real `groups` and
    /// `task_groups` too, taken from the base schema.
    fn add_groups_schema(db: &Database) {
        // `test_db()` creates empty stubs of both tables; drop them first.
        db.conn
            .execute_batch("DROP TABLE IF EXISTS task_groups; DROP TABLE IF EXISTS groups;")
            .unwrap();
        crate::schema_test::create_tables(db, &["groups", "task_groups"]);
    }

    #[test]
    fn task_list_filters_by_group() {
        let db = test_db();
        add_groups_schema(&db);
        let t1 = task_create(
            &db,
            "In the group".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let t1_id = serde_json::from_str::<serde_json::Value>(&t1).unwrap()["task_id"]
            .as_i64()
            .unwrap();
        task_create(
            &db,
            "Not in the group".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();

        crate::group::group_create(&db, "friction-work".to_string(), "desc".to_string()).unwrap();
        crate::group::group_add_task(&db, "friction-work", t1_id).unwrap();

        let result = task_list(
            &db,
            None,
            None,
            None,
            None,
            None,
            None,
            Some("friction-work"),
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["title"], "In the group");
    }

    #[test]
    fn task_list_filters_by_group_unresolvable_is_hard_error_not_empty_list() {
        // As for --repo: an empty array would hide the typo.
        let db = test_db();
        add_groups_schema(&db);
        let result = task_list(&db, None, None, None, None, None, None, Some("ghost-group"));
        assert!(result.is_err(), "unresolvable --group must be a hard error");
        let json = result.unwrap_err().to_json();
        assert!(json.contains("NOT_FOUND"));
        assert!(json.contains("ghost-group"));
    }

    #[test]
    fn task_list_filters_by_group_composes_with_status() {
        let db = test_db();
        add_groups_schema(&db);
        let t1 = task_create(
            &db,
            "Open, in group".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let t1_id = serde_json::from_str::<serde_json::Value>(&t1).unwrap()["task_id"]
            .as_i64()
            .unwrap();
        let t2 = task_create(
            &db,
            "Done, in group".to_string(),
            None,
            None,
            None,
            None,
            None,
            "Puck".to_string(),
            None,
        )
        .unwrap();
        let t2_id = serde_json::from_str::<serde_json::Value>(&t2).unwrap()["task_id"]
            .as_i64()
            .unwrap();
        task_update(
            &db,
            TaskId(t2_id),
            Some(TaskStatus::Done),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();

        crate::group::group_create(&db, "friction-work".to_string(), "desc".to_string()).unwrap();
        crate::group::group_add_task(&db, "friction-work", t1_id).unwrap();
        crate::group::group_add_task(&db, "friction-work", t2_id).unwrap();

        let result = task_list(
            &db,
            Some(&TaskStatus::Open),
            None,
            None,
            None,
            None,
            None,
            Some("friction-work"),
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["title"], "Open, in group");
    }
}
