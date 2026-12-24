use serde_json::json;

#[derive(Debug)]
pub enum BrainError {
    NotFound {
        entity: &'static str,
        id: i64,
    },
    /// A lookup by `<name-or-id>` found nothing. Carries the reference verbatim
    /// so the message names what the caller typed (`NotFound` holds only an
    /// `i64`). Shares the `NOT_FOUND` code.
    NotFoundRef {
        entity: &'static str,
        reference: String,
    },
    DatabaseError {
        message: String,
    },
    ConstraintViolation {
        description: String,
    },
    ConnectionFailed {
        path: String,
        message: String,
    },
    /// The brain config file (`~/.config/puck/brain.toml`) was missing,
    /// unreadable or malformed. `path` names the exact path tried: there is no
    /// fallback.
    ConfigError {
        path: String,
        message: String,
    },
    /// `CLAUDE_CODE_SESSION_ID` was unset or empty when a `brain file` command
    /// needed the transaction name.
    SessionIdMissing,
    /// The session id cannot be a git ref name or path component (contains `/`,
    /// `..` or whitespace).
    InvalidSessionId {
        id: String,
    },
    /// A write verb with no transaction open for this session. Fails closed:
    /// otherwise a write would land somewhere unmanaged.
    NoOpenTransaction {
        session_id: String,
    },
    /// `brain file add` targeted a path that already exists in the transaction's
    /// worktree.
    AlreadyExists {
        path: String,
    },
    /// `brain file update` or `delete` targeted a path that does not exist in the
    /// transaction's worktree.
    FileNotFound {
        path: String,
    },
    /// A relative path that would escape the transaction's worktree (absolute,
    /// `..`, a `.git` component, or a symlink).
    PathEscapesRoot {
        path: String,
    },
    /// A `git` subprocess exited non-zero or failed to spawn. `command` names
    /// what ran; `message` carries stderr or the spawn failure verbatim.
    GitError {
        command: String,
        message: String,
    },
    /// A close could not land after `MAX_MERGE_ATTEMPTS` replays because the
    /// target branch kept moving. The row and worktree stay open for a retry.
    MergeFailed {
        session_id: String,
        message: String,
    },
    /// A filesystem operation on a `brain file` write path failed.
    IoError {
        path: String,
        message: String,
    },
    /// A write targets a path `git check-ignore` reports as ignored. It would be
    /// written but never staged, so it is refused at write time instead of
    /// ending as `committed: false` at `end`.
    PathIgnored {
        path: String,
    },
    /// The primary checkout is on a different branch from the one recorded at
    /// `begin`. `git merge` merges into whatever is checked out, so proceeding
    /// would merge into the wrong branch.
    TargetBranchChanged {
        session_id: String,
        expected: String,
        actual: String,
    },
    /// `brain file begin` in detached HEAD: `git rev-parse --abbrev-ref HEAD`
    /// returns the literal `"HEAD"`, which is no branch to merge into.
    DetachedHead,
    /// The transaction's `worktree_path` is not a directory at `end`. Without
    /// this check the caller sees a raw `GIT_ERROR` from a failed spawn, with no
    /// hint that `brain file abort` is the way out.
    WorktreeUnavailable {
        session_id: String,
        worktree_path: String,
    },
    /// `task update --parent-id` would make `task_id` its own ancestor
    /// (including `parent_id == task_id`). Rejected before any write: tree
    /// listing and the subtask summary depend on an acyclic `parent_id` chain.
    CyclicParent {
        task_id: i64,
        parent_id: i64,
    },
    /// The cwd (`--cwd` or the process working directory) is not in a git
    /// repository, so `cwd_resolve::resolve_root` has nothing to match.
    /// `detail` carries git's stderr verbatim: a bare repo, or a git older than
    /// 2.31 (no `--path-format`), also lands here and the generic wording would
    /// mislead.
    NotInGitRepo {
        cwd: String,
        detail: String,
    },
    /// The cwd is a LINKED worktree named `main`, a name reserved for the
    /// primary checkout: the two would collide on `(repo_id, "main")`, one row
    /// with nothing recording which won. Raised by `carrier root show` and
    /// `register` only; `project resolve` does not care about worktree names.
    LinkedWorktreeNamedMain {
        path: String,
    },
    /// A `repo` or root `name` that cannot be a `carriers/<repo>-<name>/`
    /// segment: empty, containing a path separator (which could escape
    /// `carriers/`), containing whitespace (it also reaches a branch name), or
    /// `.`/`..`. `kind` is `"repo"` or `"name"`.
    InvalidCarrierRootComponent {
        kind: &'static str,
        value: String,
    },
    /// `carrier write` or `carrier root register --session-id` needs
    /// `carrier_session_bindings`, which this database lacks. Named and loud:
    /// falling back to cwd-only resolution could misfile the carrier.
    CarrierBindingsTableMissing,
    /// `carrier write` fell back to the cwd (no session binding) and resolved a
    /// root with no `carrier_roots` row. `registered_roots` holds `(name,
    /// path)` pairs for what IS registered under `repo`, so the message shows
    /// where writes are landing.
    ///
    /// ⚠ This path runs only for a session with no launch-root binding, so
    /// `path` is usually a worktree the session moved into, not its launch root.
    /// The message must never give a copy-pasteable command registering `path`:
    /// that would make the wrong root resolvable and recreate the misfile. The
    /// command uses a PLACEHOLDER, conditioned on "only if this session was
    /// launched in" that root.
    ///
    /// ⚠ The bind (`--session-id`) is PERMANENT (first write wins, no unbind),
    /// so the message offers the no-state option first (re-run the write from
    /// the launch root) and the bind second, as a deliberate choice.
    CarrierRootNotRegistered {
        path: String,
        repo: String,
        name: String,
        registered_roots: Vec<(String, String)>,
    },
    /// R-4 — `brain init` refused or failed (every case but a behind database and a
    /// configuration error). Rendered on stderr, not stdout, by `init` alone.
    InitRefused {
        detail: String,
    },
    /// R-4 — `brain init` or `brain migrate` found a recognised brain database that is not
    /// current: it is older than this brain supports.
    InitBehind {
        detail: String,
    },
    /// R-19, R-21 — the resolved database path has no directory entry (`symlink_metadata`
    /// returned `NotFound`). Exit status 3; the only variant that has it. `path` is the
    /// resolved string as given, `resolved` the absolute path that was examined and would be
    /// opened. `missing_dir` is set when the path's parent directory does not exist.
    DatabaseNotFound {
        path: String,
        resolved: String,
        missing_dir: Option<String>,
    },
}

impl BrainError {
    /// The process exit status this error ends a non-`init` command with (R-19, R-23). Every
    /// variant but [`BrainError::DatabaseNotFound`] is 1.
    pub fn exit_status(&self) -> i32 {
        match self {
            BrainError::DatabaseNotFound { .. } => 3,
            BrainError::NotFound { .. }
            | BrainError::NotFoundRef { .. }
            | BrainError::DatabaseError { .. }
            | BrainError::ConstraintViolation { .. }
            | BrainError::ConnectionFailed { .. }
            | BrainError::ConfigError { .. }
            | BrainError::SessionIdMissing
            | BrainError::InvalidSessionId { .. }
            | BrainError::NoOpenTransaction { .. }
            | BrainError::AlreadyExists { .. }
            | BrainError::FileNotFound { .. }
            | BrainError::PathEscapesRoot { .. }
            | BrainError::GitError { .. }
            | BrainError::MergeFailed { .. }
            | BrainError::IoError { .. }
            | BrainError::PathIgnored { .. }
            | BrainError::TargetBranchChanged { .. }
            | BrainError::DetachedHead
            | BrainError::WorktreeUnavailable { .. }
            | BrainError::CyclicParent { .. }
            | BrainError::NotInGitRepo { .. }
            | BrainError::LinkedWorktreeNamedMain { .. }
            | BrainError::InvalidCarrierRootComponent { .. }
            | BrainError::CarrierBindingsTableMissing
            | BrainError::CarrierRootNotRegistered { .. }
            | BrainError::InitRefused { .. }
            | BrainError::InitBehind { .. } => 1,
        }
    }

    pub fn to_json(&self) -> String {
        let value = match self {
            BrainError::NotFound { entity, id } => json!({
                "error": format!("{entity} not found"),
                "code": "NOT_FOUND",
                "detail": format!("no {entity} with id {id}")
            }),
            BrainError::NotFoundRef { entity, reference } => json!({
                "error": format!("{entity} not found"),
                "code": "NOT_FOUND",
                "detail": format!("no {entity} matching '{reference}' (tried id, then name)")
            }),
            BrainError::DatabaseError { message } => json!({
                "error": "database error",
                "code": "DATABASE_ERROR",
                "detail": message
            }),
            BrainError::ConstraintViolation { description } => json!({
                "error": "constraint violation",
                "code": "CONSTRAINT_VIOLATION",
                "detail": description
            }),
            BrainError::ConnectionFailed { path, message } => json!({
                "error": "connection failed",
                "code": "CONNECTION_FAILED",
                "detail": format!("{path}: {message}")
            }),
            BrainError::ConfigError { path, message } => json!({
                "error": "config error",
                "code": "CONFIG_ERROR",
                "detail": format!("{path}: {message}")
            }),
            BrainError::SessionIdMissing => json!({
                "error": "session id missing",
                "code": "SESSION_ID_MISSING",
                "detail": "CLAUDE_CODE_SESSION_ID is not set (or is empty)"
            }),
            BrainError::InvalidSessionId { id } => json!({
                "error": "invalid session id",
                "code": "INVALID_SESSION_ID",
                "detail": format!("session id '{id}' contains '/', '..', or whitespace")
            }),
            BrainError::NoOpenTransaction { session_id } => json!({
                "error": "no open transaction",
                "code": "NO_OPEN_TRANSACTION",
                "detail": format!(
                    "session '{session_id}' has no open `brain file` transaction; call \
                     `brain file begin` first. A dispatched subagent shares its parent's \
                     session id by design, so this is also what you see if another process \
                     in this session already called `begin` or `end` — your work may already \
                     be committed; check the target branch's recent history before \
                     re-running `begin`"
                )
            }),
            BrainError::AlreadyExists { path } => json!({
                "error": "path already exists",
                "code": "ALREADY_EXISTS",
                "detail": format!("'{path}' already exists in the open transaction's worktree; use `brain file update`")
            }),
            BrainError::FileNotFound { path } => json!({
                "error": "path not found",
                "code": "FILE_NOT_FOUND",
                "detail": format!("'{path}' does not exist in the open transaction's worktree")
            }),
            BrainError::PathEscapesRoot { path } => json!({
                "error": "path escapes root",
                "code": "PATH_ESCAPES_ROOT",
                "detail": format!("'{path}' would resolve outside the transaction's worktree root")
            }),
            BrainError::GitError { command, message } => json!({
                "error": "git command failed",
                "code": "GIT_ERROR",
                "detail": format!("{command}: {message}")
            }),
            BrainError::MergeFailed {
                session_id,
                message,
            } => json!({
                "error": "merge failed",
                "code": "MERGE_FAILED",
                "detail": format!("session '{session_id}': {message}")
            }),
            BrainError::IoError { path, message } => json!({
                "error": "io error",
                "code": "IO_ERROR",
                "detail": format!("{path}: {message}")
            }),
            BrainError::PathIgnored { path } => json!({
                "error": "path ignored",
                "code": "PATH_IGNORED",
                "detail": format!("'{path}' is gitignored in the transaction's worktree and could never be committed")
            }),
            BrainError::TargetBranchChanged {
                session_id,
                expected,
                actual,
            } => json!({
                "error": "target branch changed",
                "code": "TARGET_BRANCH_CHANGED",
                "detail": format!("session '{session_id}': primary checkout was on '{expected}' at begin, now on '{actual}'; refusing to merge into the wrong branch")
            }),
            BrainError::DetachedHead => json!({
                "error": "detached head",
                "code": "DETACHED_HEAD",
                "detail": "the brain repo's primary checkout is in detached HEAD state; `brain file begin` needs a real branch to merge into"
            }),
            BrainError::WorktreeUnavailable {
                session_id,
                worktree_path,
            } => json!({
                "error": "worktree unavailable",
                "code": "WORKTREE_UNAVAILABLE",
                "detail": format!(
                    "session '{session_id}': worktree '{worktree_path}' does not exist; \
                     run `brain file abort` to clear this transaction and start over"
                )
            }),
            BrainError::CyclicParent { task_id, parent_id } => json!({
                "error": "cyclic parent",
                "code": "CYCLIC_PARENT",
                "detail": format!(
                    "setting task {task_id}'s parent to {parent_id} would make {task_id} its own ancestor"
                )
            }),
            BrainError::NotInGitRepo { cwd, detail } => json!({
                "error": "not a git repository",
                "code": "NOT_IN_GIT_REPO",
                "detail": format!("'{cwd}' is not inside any git repository (git: {detail})")
            }),
            BrainError::LinkedWorktreeNamedMain { path } => json!({
                "error": "linked worktree named main",
                "code": "LINKED_WORKTREE_NAMED_MAIN",
                "detail": format!(
                    "'{path}' is a linked worktree whose own directory is named 'main', which is \
                     reserved for the primary checkout; rename the worktree (its directory and/or \
                     its `claude --worktree` name) and retry"
                )
            }),
            BrainError::InvalidCarrierRootComponent { kind, value } => json!({
                "error": "invalid carrier root component",
                "code": "INVALID_CARRIER_ROOT_COMPONENT",
                "detail": format!(
                    "{kind} '{value}' cannot be used to build a carrier root path: it must be \
                     non-empty, contain no '/' or whitespace, and not be '.' or '..'"
                )
            }),
            BrainError::CarrierBindingsTableMissing => json!({
                "error": "carrier bindings table missing",
                "code": "CARRIER_BINDINGS_TABLE_MISSING",
                "detail": format!(
                    "the database is older than this brain supports: it has no \
                     carrier_session_bindings table; nothing was written. {}",
                    crate::init::START_NEW_DATABASE
                )
            }),
            BrainError::CarrierRootNotRegistered {
                path,
                repo,
                name,
                registered_roots,
            } => {
                let registered = if registered_roots.is_empty() {
                    "none".to_string()
                } else {
                    registered_roots
                        .iter()
                        .map(|(root_name, root_path)| format!("{root_name} ({root_path})"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                json!({
                    "error": "carrier root not registered",
                    "code": "CARRIER_ROOT_NOT_REGISTERED",
                    "detail": format!(
                        "no carrier_roots row for repo '{repo}' root '{name}' (path '{path}'); \
                         nothing was written. Registered roots for '{repo}': {registered} — check \
                         whether one of THOSE paths is where this session actually started. \
                         Recovery, IN ORDER: (1) re-run this write from inside the root this \
                         session was actually launched in — if that root is already registered \
                         (the common case), nothing else is needed, no state changes. (2) only if \
                         you want THIS SESSION's writes to resolve there PERMANENTLY, bind it once \
                         — first-write-wins, no unbind path, so use it deliberately, not as a \
                         reflex: `brain carrier root register --cwd <the root this session was \
                         launched in> --session-id \"$CLAUDE_CODE_SESSION_ID\"`, run from inside \
                         that root. Never register cwd '{path}' itself — it is commonly a worktree \
                         entered mid-session (EnterWorktree, or a plain `cd`), and registering it \
                         does not fix a misfiled carrier, it recreates the misfile this refusal \
                         exists to prevent."
                    )
                })
            }
            BrainError::InitRefused { detail } => json!({
                "error": "init refused",
                "code": "INIT_REFUSED",
                "detail": detail
            }),
            BrainError::InitBehind { detail } => json!({
                "error": "database behind",
                "code": "INIT_BEHIND",
                "detail": detail
            }),
            BrainError::DatabaseNotFound {
                path,
                resolved,
                missing_dir,
            } => {
                let detail = match missing_dir {
                    Some(dir) => format!(
                        "{path}: no database there (looked at {resolved}); the directory {dir} \
                         does not exist: create it, then run `brain init`"
                    ),
                    None => format!(
                        "{path}: no database there (looked at {resolved}); run `brain init` to \
                         create it"
                    ),
                };
                json!({
                    "error": "database not found",
                    "code": "DATABASE_NOT_FOUND",
                    "detail": detail
                })
            }
        };
        serde_json::to_string(&value).unwrap()
    }
}

impl From<rusqlite::Error> for BrainError {
    fn from(err: rusqlite::Error) -> Self {
        BrainError::DatabaseError {
            message: err.to_string(),
        }
    }
}

impl std::fmt::Display for BrainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_json())
    }
}

impl std::error::Error for BrainError {}

#[cfg(test)]
mod tests {
    use super::*;

    // R-23: only `DATABASE_NOT_FOUND` maps to exit status 3; every other variant maps to 1.
    // The compiler enforces only the match arms: `exit_status` and `witness` are exhaustive
    // matches with no wildcard, so a new `BrainError` variant fails to compile until each names
    // it. `every_variant` (the sample list the loop checks) is kept by hand; nothing fails if a
    // new variant is left out of it, so add it there when the match arms gain it.
    #[test]
    fn only_database_not_found_maps_to_exit_status_3() {
        fn witness(e: &BrainError) {
            match e {
                BrainError::NotFound { .. }
                | BrainError::NotFoundRef { .. }
                | BrainError::DatabaseError { .. }
                | BrainError::ConstraintViolation { .. }
                | BrainError::ConnectionFailed { .. }
                | BrainError::ConfigError { .. }
                | BrainError::SessionIdMissing
                | BrainError::InvalidSessionId { .. }
                | BrainError::NoOpenTransaction { .. }
                | BrainError::AlreadyExists { .. }
                | BrainError::FileNotFound { .. }
                | BrainError::PathEscapesRoot { .. }
                | BrainError::GitError { .. }
                | BrainError::MergeFailed { .. }
                | BrainError::IoError { .. }
                | BrainError::PathIgnored { .. }
                | BrainError::TargetBranchChanged { .. }
                | BrainError::DetachedHead
                | BrainError::WorktreeUnavailable { .. }
                | BrainError::CyclicParent { .. }
                | BrainError::NotInGitRepo { .. }
                | BrainError::LinkedWorktreeNamedMain { .. }
                | BrainError::InvalidCarrierRootComponent { .. }
                | BrainError::CarrierBindingsTableMissing
                | BrainError::CarrierRootNotRegistered { .. }
                | BrainError::InitRefused { .. }
                | BrainError::InitBehind { .. }
                | BrainError::DatabaseNotFound { .. } => {}
            }
        }
        let s = || "x".to_string();
        let every_variant = vec![
            BrainError::NotFound {
                entity: "task",
                id: 1,
            },
            BrainError::NotFoundRef {
                entity: "repo",
                reference: s(),
            },
            BrainError::DatabaseError { message: s() },
            BrainError::ConstraintViolation { description: s() },
            BrainError::ConnectionFailed {
                path: s(),
                message: s(),
            },
            BrainError::ConfigError {
                path: s(),
                message: s(),
            },
            BrainError::SessionIdMissing,
            BrainError::InvalidSessionId { id: s() },
            BrainError::NoOpenTransaction { session_id: s() },
            BrainError::AlreadyExists { path: s() },
            BrainError::FileNotFound { path: s() },
            BrainError::PathEscapesRoot { path: s() },
            BrainError::GitError {
                command: s(),
                message: s(),
            },
            BrainError::MergeFailed {
                session_id: s(),
                message: s(),
            },
            BrainError::IoError {
                path: s(),
                message: s(),
            },
            BrainError::PathIgnored { path: s() },
            BrainError::TargetBranchChanged {
                session_id: s(),
                expected: s(),
                actual: s(),
            },
            BrainError::DetachedHead,
            BrainError::WorktreeUnavailable {
                session_id: s(),
                worktree_path: s(),
            },
            BrainError::CyclicParent {
                task_id: 1,
                parent_id: 2,
            },
            BrainError::NotInGitRepo {
                cwd: s(),
                detail: s(),
            },
            BrainError::LinkedWorktreeNamedMain { path: s() },
            BrainError::InvalidCarrierRootComponent {
                kind: "repo",
                value: s(),
            },
            BrainError::CarrierBindingsTableMissing,
            BrainError::CarrierRootNotRegistered {
                path: s(),
                repo: s(),
                name: s(),
                registered_roots: vec![],
            },
            BrainError::InitRefused { detail: s() },
            BrainError::InitBehind { detail: s() },
            BrainError::DatabaseNotFound {
                path: s(),
                resolved: s(),
                missing_dir: None,
            },
            BrainError::DatabaseNotFound {
                path: s(),
                resolved: s(),
                missing_dir: Some(s()),
            },
        ];
        for e in &every_variant {
            witness(e);
            let want = if matches!(e, BrainError::DatabaseNotFound { .. }) {
                3
            } else {
                1
            };
            assert_eq!(e.exit_status(), want, "{e:?}");
        }
        let v: serde_json::Value = serde_json::from_str(
            &BrainError::DatabaseNotFound {
                path: s(),
                resolved: s(),
                missing_dir: None,
            }
            .to_json(),
        )
        .unwrap();
        assert_eq!(v["code"], "DATABASE_NOT_FOUND");
    }

    #[test]
    fn not_found_serializes_to_json() {
        let err = BrainError::NotFound {
            entity: "task",
            id: 99,
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["error"], "task not found");
        assert_eq!(v["code"], "NOT_FOUND");
        assert_eq!(v["detail"], "no task with id 99");
    }

    #[test]
    fn not_found_ref_names_the_failing_reference() {
        let err = BrainError::NotFoundRef {
            entity: "repo",
            reference: "ghost-repo".to_string(),
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["error"], "repo not found");
        assert_eq!(v["code"], "NOT_FOUND");
        assert_eq!(
            v["detail"],
            "no repo matching 'ghost-repo' (tried id, then name)"
        );
    }

    #[test]
    fn constraint_violation_serializes_to_json() {
        let err = BrainError::ConstraintViolation {
            description: "foreign key violation on project_id".to_string(),
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["error"], "constraint violation");
        assert_eq!(v["code"], "CONSTRAINT_VIOLATION");
        assert_eq!(v["detail"], "foreign key violation on project_id");
    }

    #[test]
    fn connection_failed_serializes_to_json() {
        let err = BrainError::ConnectionFailed {
            path: "/bad/path.db".to_string(),
            message: "unable to open database file".to_string(),
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["error"], "connection failed");
        assert_eq!(v["code"], "CONNECTION_FAILED");
        assert!(v["detail"].as_str().unwrap().contains("/bad/path.db"));
    }

    #[test]
    fn config_error_serializes_to_json_and_names_the_path() {
        let err = BrainError::ConfigError {
            path: "/home/x/.config/puck/brain.toml".to_string(),
            message: "No such file or directory (os error 2)".to_string(),
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["error"], "config error");
        assert_eq!(v["code"], "CONFIG_ERROR");
        assert!(
            v["detail"]
                .as_str()
                .unwrap()
                .contains("/home/x/.config/puck/brain.toml")
        );
    }

    /// A message rule, not a state rule: a dispatched
    /// subagent sharing its parent's session id is intended, so a stale
    /// `NO_OPEN_TRANSACTION` (the parent's `begin`/`end` already ran) is an
    /// ordinary sequence, not a rare one. The message must name that
    /// possibility rather than just repeating "call begin first".
    #[test]
    fn no_open_transaction_names_the_shared_session_id_possibility() {
        let err = BrainError::NoOpenTransaction {
            session_id: "s1".to_string(),
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["code"], "NO_OPEN_TRANSACTION");
        let detail = v["detail"].as_str().unwrap();
        assert!(
            detail.contains("already called") && detail.contains("already be committed"),
            "detail must point at the shared-session-id case, got: {detail}"
        );
    }

    #[test]
    fn worktree_unavailable_names_abort_as_the_way_out() {
        let err = BrainError::WorktreeUnavailable {
            session_id: "s1".to_string(),
            worktree_path: "/tmp/gone".to_string(),
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["error"], "worktree unavailable");
        assert_eq!(v["code"], "WORKTREE_UNAVAILABLE");
        let detail = v["detail"].as_str().unwrap();
        assert!(detail.contains("/tmp/gone"));
        assert!(detail.contains("brain file abort"));
    }

    #[test]
    fn cyclic_parent_serializes_to_json() {
        let err = BrainError::CyclicParent {
            task_id: 42,
            parent_id: 7,
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["error"], "cyclic parent");
        assert_eq!(v["code"], "CYCLIC_PARENT");
        assert_eq!(
            v["detail"],
            "setting task 42's parent to 7 would make 42 its own ancestor"
        );
    }

    #[test]
    fn not_in_git_repo_serializes_to_json_and_names_the_cwd_and_git_detail() {
        let err = BrainError::NotInGitRepo {
            cwd: "/tmp/not-a-repo".to_string(),
            detail: "fatal: this operation must be run in a work tree".to_string(),
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["error"], "not a git repository");
        assert_eq!(v["code"], "NOT_IN_GIT_REPO");
        let detail = v["detail"].as_str().unwrap();
        assert!(detail.contains("/tmp/not-a-repo"));
        assert!(
            detail.contains("must be run in a work tree"),
            "git's own stderr must be carried through, not just the cwd: {detail}"
        );
    }

    #[test]
    fn linked_worktree_named_main_serializes_to_json_and_names_the_path() {
        let err = BrainError::LinkedWorktreeNamedMain {
            path: "/repo/.claude/worktrees/main".to_string(),
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["error"], "linked worktree named main");
        assert_eq!(v["code"], "LINKED_WORKTREE_NAMED_MAIN");
        assert!(
            v["detail"]
                .as_str()
                .unwrap()
                .contains("/repo/.claude/worktrees/main")
        );
    }

    #[test]
    fn invalid_carrier_root_component_serializes_to_json_and_names_the_kind_and_value() {
        let err = BrainError::InvalidCarrierRootComponent {
            kind: "name",
            value: "../evil".to_string(),
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["error"], "invalid carrier root component");
        assert_eq!(v["code"], "INVALID_CARRIER_ROOT_COMPONENT");
        let detail = v["detail"].as_str().unwrap();
        assert!(detail.contains("name"));
        assert!(detail.contains("../evil"));
    }

    #[test]
    fn carrier_bindings_table_missing_serializes_to_json_and_says_the_database_is_old() {
        let err = BrainError::CarrierBindingsTableMissing;
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["error"], "carrier bindings table missing");
        assert_eq!(v["code"], "CARRIER_BINDINGS_TABLE_MISSING");
        assert_eq!(
            v["detail"],
            "the database is older than this brain supports: it has no carrier_session_bindings \
             table; nothing was written. To start a new database, run `brain --db <new path> init`"
        );
    }

    #[test]
    fn carrier_root_not_registered_serializes_to_json_and_names_registered_roots_with_paths() {
        let err = BrainError::CarrierRootNotRegistered {
            path: "/repo/acme/.claude/worktrees/feature-x".to_string(),
            repo: "acme".to_string(),
            name: "feature-x".to_string(),
            registered_roots: vec![
                ("main".to_string(), "/repo/acme".to_string()),
                ("example".to_string(), "/repo/acme-example".to_string()),
            ],
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["code"], "CARRIER_ROOT_NOT_REGISTERED");
        let detail = v["detail"].as_str().unwrap();
        // Must NOT hand back a copy-pasteable command that registers the
        // REJECTED path, usually a worktree the session moved into.
        assert!(
            !detail.contains("register --cwd /repo/acme/.claude/worktrees/feature-x"),
            "must not recommend registering the rejected cwd path: {detail}"
        );
        // The recovery command is a PLACEHOLDER, not the rejected path.
        assert!(
            detail.contains(
                "brain carrier root register --cwd <the root this session was launched in> \
                 --session-id"
            ),
            "got: {detail}"
        );
        // Recovery ORDERING: the no-state option (re-run from the launch root)
        // must come BEFORE the permanent bind option.
        let no_state_pos = detail
            .find("re-run this write from inside the root")
            .expect("the no-state recovery option must be present");
        let bind_pos = detail
            .find("only if you want THIS SESSION's writes to resolve there PERMANENTLY")
            .expect("the permanent-bind recovery option must be present");
        assert!(
            no_state_pos < bind_pos,
            "the no-state recovery option must come FIRST, the permanent bind SECOND: {detail}"
        );
        assert!(
            detail.contains("no unbind path"),
            "the bind's permanence must be stated, not left implicit: {detail}"
        );
        // Registered roots are named WITH their paths, not name-only.
        assert!(detail.contains("main (/repo/acme)"), "got: {detail}");
        assert!(
            detail.contains("example (/repo/acme-example)"),
            "got: {detail}"
        );
    }

    #[test]
    fn carrier_root_not_registered_with_no_registered_roots_says_none() {
        let err = BrainError::CarrierRootNotRegistered {
            path: "/repo/acme".to_string(),
            repo: "acme".to_string(),
            name: "main".to_string(),
            registered_roots: vec![],
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let detail = v["detail"].as_str().unwrap();
        assert!(
            detail.contains("Registered roots for 'acme': none"),
            "got: {detail}"
        );
    }

    #[test]
    fn database_error_serializes_to_json() {
        let err = BrainError::DatabaseError {
            message: "disk I/O error".to_string(),
        };
        let json = err.to_json();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["error"], "database error");
        assert_eq!(v["code"], "DATABASE_ERROR");
        assert_eq!(v["detail"], "disk I/O error");
    }
}
