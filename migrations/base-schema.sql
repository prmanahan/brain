CREATE TABLE schema_migrations (
  version INTEGER PRIMARY KEY,
  description TEXT NOT NULL,
  applied_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE projects (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL UNIQUE,
  description TEXT,
  status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','paused','completed','archived')),
  created_at TEXT NOT NULL DEFAULT (datetime('now')),
  updated_at TEXT NOT NULL DEFAULT (datetime('now'))
, path TEXT);

CREATE TABLE activity_log (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  actor TEXT NOT NULL,
  action TEXT NOT NULL,
  task_id INTEGER REFERENCES tasks(id),
  target_type TEXT,
  target_id INTEGER,
  summary TEXT,
  created_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE "tasks" (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    parent_id INTEGER REFERENCES "tasks"(id),
                    title TEXT NOT NULL,
                    description TEXT,
                    status TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open','in_progress','blocked','done','cancelled','backlog')),
                    priority TEXT CHECK(priority IN ('low','medium','high','urgent')),
                    assigned_to TEXT,
                    created_by TEXT NOT NULL,
                    due_date TEXT,
                    created_at TEXT NOT NULL DEFAULT (datetime('now')),
                    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
                    completed_at TEXT
                , project_id INTEGER REFERENCES projects(id), repo_id INTEGER REFERENCES repos(id) ON DELETE SET NULL);

CREATE TABLE repos (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id INTEGER REFERENCES projects(id) ON DELETE SET NULL,
    name TEXT NOT NULL UNIQUE CHECK (name GLOB '*[^0-9]*'),
    path TEXT NOT NULL,
    remote_url TEXT,
    visibility TEXT NOT NULL DEFAULT 'private'
        CHECK (visibility IN ('public', 'private')),
    default_branch TEXT NOT NULL DEFAULT 'main',
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE brain_file_transactions (
    session_id       TEXT PRIMARY KEY,
    worktree_path    TEXT NOT NULL,
    start_point_sha  TEXT NOT NULL,
    worktree_base_sha TEXT NOT NULL,
    target_branch    TEXT NOT NULL,
    opened_at        TEXT NOT NULL DEFAULT (datetime('now'))
, commit_message TEXT NOT NULL
    DEFAULT 'brain file tx: message not recorded') STRICT;

CREATE TABLE groups (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL UNIQUE CHECK (name GLOB '*[^0-9]*'),
    description TEXT NOT NULL CHECK (length(trim(description)) > 0),
    created_at  TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at  TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;

CREATE TABLE task_groups (
    task_id    INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    group_id   INTEGER NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (task_id, group_id)
) STRICT;

CREATE TABLE carrier_roots (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    repo_id     INTEGER NOT NULL REFERENCES repos(id) ON DELETE CASCADE,
    name        TEXT NOT NULL CHECK (name GLOB '*[^0-9]*'),
    path        TEXT NOT NULL,
    first_seen  TEXT NOT NULL DEFAULT (datetime('now')),
    last_seen   TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(repo_id, name)
) STRICT;

CREATE TABLE carrier_session_bindings (
    session_id      TEXT NOT NULL PRIMARY KEY,
    carrier_root_id INTEGER NOT NULL REFERENCES carrier_roots(id) ON DELETE CASCADE,
    bound_at        TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;

CREATE INDEX idx_projects_status ON projects(status);

CREATE INDEX idx_activity_log_actor ON activity_log(actor);

CREATE INDEX idx_activity_log_target ON activity_log(target_type, target_id);

CREATE INDEX idx_activity_log_created_at ON activity_log(created_at);

CREATE INDEX idx_tasks_status ON tasks(status);

CREATE INDEX idx_tasks_project_id ON tasks(project_id);

CREATE INDEX idx_task_groups_group_id ON task_groups(group_id);

