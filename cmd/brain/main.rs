// ─── Crate-level lint carve-outs ────────────────────────────────────────────
// The crate is held to the workspace's strict clippy set except for the
// specific lints below, rather than opted out of the set as a whole.
//
// ⭐ These are `expect`, not `allow`, and that is the point. `expect` emits
// `unfulfilled_lint_expectation` the moment its lint stops firing anywhere in
// the crate — so each carve-out DELETES ITSELF from the gate as soon as its
// last instance is fixed, and the exemption cannot rot into a permanent
// `allow` nobody notices. ⛔ Do not "simplify" these to `#[allow]`: that loses
// the self-retiring property AND trips `allow_attributes`.
//
// ⚠ Cargo cannot express this in the manifest. `[lints] workspace = true` and
// a crate-level `[lints.clippy]` table are mutually exclusive — it is a hard
// manifest parse error, not a warning — which is why it lives here.
#![expect(clippy::unreachable, reason = "these lints still fire in this crate")]

use clap::Parser;
use std::process;

mod compact;
use compact::Shape;

use brain_core::activity;
use brain_core::carrier_file;
use brain_core::carrier_root;
use brain_core::carrier_session_binding;
use brain_core::cwd_resolve;
use brain_core::db::Database;
use brain_core::error::BrainError;
use brain_core::init;
use brain_core::project;
use brain_core::repos;
use brain_core::search;
use brain_core::task;
use brain_core::types::*;

#[derive(Parser)]
#[command(
    name = "brain",
    about = "CLI for the shared task tracker",
    // R-22: the exit statuses a caller can branch on. Status 3 is a locked contract that puck's
    // hooks read; the wording of the other lines is free.
    after_help = "Exit status:\n  \
        0  success\n  \
        1  any failure or refusal (the error object is on stdout; `brain init` writes it to stderr)\n  \
        2  usage error\n  \
        3  DATABASE_NOT_FOUND: the database path has no directory entry; run `brain init`",
    // `brain --version` returns `<semver> (<git SHA>)`: the semver comes from Cargo.toml at
    // compile time, and `build.rs` captures the SHA and exposes it as `BRAIN_GIT_SHA`.
    version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("BRAIN_GIT_SHA"), ")")
)]
struct Cli {
    /// Path to the SQLite database (overrides BRAIN_DB_PATH and `[database].path` in brain.toml)
    #[arg(long, global = true)]
    db: Option<String>,

    /// Emit raw JSON instead of the default compact format. The command's
    /// result is printed unchanged, not re-serialized or reformatted.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(clap::Subcommand)]
enum Commands {
    /// Task management operations
    Task {
        #[command(subcommand)]
        action: TaskAction,
    },
    /// Activity log operations
    Activity {
        #[command(subcommand)]
        action: ActivityAction,
    },
    /// Project management operations
    Project {
        #[command(subcommand)]
        action: ProjectAction,
    },
    /// Repo management operations
    Repo {
        #[command(subcommand)]
        action: RepoAction,
    },
    /// Carrier store operations. `root` registers and resolves carrier
    /// ROOTS: a carrier root is a Puck root, the primary checkout (`main`)
    /// or a linked worktree a Puck session actually started in.
    /// `get`/`write`/`list` operate on the dated carrier-FILE series stored
    /// under each root.
    Carrier {
        #[command(subcommand)]
        action: CarrierAction,
    },
    /// Check the resolved database's schema version; no migration is pending.
    ///
    /// Reports the version and writes nothing. A database older than this
    /// brain supports is refused and left unchanged.
    // Do not add a `--consolidation` flag or a `brain consolidate` subcommand: a one-shot data
    // migration with hardcoded project ids can silently rewrite the wrong rows.
    Migrate,
    /// Unified stateless search over tasks (title + description, ALL
    /// statuses) and the contents of the `*.md` files under the docs root.
    /// Sectioned output `{"tasks": [...], "docs": [...]}`; `--tasks-only` /
    /// `--docs-only` each suppress the other section. No index, no cache:
    /// both are read again on every invocation.
    Search {
        /// Search terms. Quote multi-word phrases (`brain search "foo bar"`).
        terms: String,
        /// Only search tasks; the "docs" key is omitted entirely.
        #[arg(long, conflicts_with = "docs_only")]
        tasks_only: bool,
        /// Only search `*.md` files; the "tasks" key is omitted entirely.
        #[arg(long)]
        docs_only: bool,
        /// Override the docs root to search. Resolution order: this flag,
        /// then the BRAIN_DOCS_ROOT env var, then [search].docs_root in
        /// ~/.config/puck/brain.toml, then the database's parent directory.
        #[arg(long)]
        docs_root: Option<String>,
    },
    /// Session-scoped `brain file` write-transaction surface: `begin`, `add`,
    /// `update`, `delete`, `end`, plus `abort` (the last-resort recovery path
    /// when a close leaves the row pointing at a worktree that no longer
    /// resolves). The transaction name is the calling session's
    /// `CLAUDE_CODE_SESSION_ID`; there is no flag to override it and no
    /// argument to name a transaction on the write verbs, since a session can
    /// have at most one open at a time. `begin` with one already open
    /// implicitly closes it first (checkpoint).
    /// The brain repo root is `[file].root`
    /// in `~/.config/puck/brain.toml` and nothing else: no flag, no
    /// environment variable and no fallback.
    File {
        #[command(subcommand)]
        action: FileAction,
    },
    /// Create the database at a missing path
    // Handled in `main` before `run`, which refuses a missing database.
    Init,
}

#[derive(clap::Subcommand)]
enum FileAction {
    /// Open this session's write transaction (cuts a short-lived git
    /// worktree from the brain repo's currently checked-out branch). If one
    /// is already open for this session, it is implicitly closed first
    /// (commit + merge, then open new) — this is what makes mid-session
    /// checkpointing a single call.
    Begin {
        /// Commit message for every commit THIS transaction ever produces —
        /// the explicit `end`, an implicit checkpoint close performed by a
        /// later `begin`, and every retry replay. Captured once,
        /// here, so the message exists no matter how the transaction
        /// closes. Not validated for format or content.
        #[arg(long)]
        message: String,
    },
    /// Write a NEW file into the open transaction's worktree — ordinarily by
    /// taking a file that already exists on disk and reproducing it in
    /// brain byte for byte (`--file`); `--content` remains for the shorter
    /// case of composing a body inline. Errors if the path already exists
    /// (use `update`) or if no transaction is open.
    Add {
        /// Destination path, relative to the brain repo root — the same
        /// regardless of whether the content comes from `--file` or
        /// `--content`.
        #[arg(value_name = "DEST")]
        path: String,
        #[command(flatten)]
        content: FileContentArg,
    },
    /// Overwrite an EXISTING file in the open transaction's worktree, from
    /// a local file (`--file`) or inline text (`--content`) — see `add`.
    /// Errors if the path does not exist (use `add`) or if no transaction
    /// is open. Concurrent updates to the same path are last-writer-wins by
    /// design.
    Update {
        /// Destination path, relative to the brain repo root — the same
        /// regardless of whether the content comes from `--file` or
        /// `--content`.
        #[arg(value_name = "DEST")]
        path: String,
        #[command(flatten)]
        content: FileContentArg,
    },
    /// Remove an existing file from the open transaction's worktree. Errors
    /// if the path does not exist or if no transaction is open.
    Delete {
        /// Path relative to the brain repo root.
        path: String,
    },
    /// Commit the open transaction's accumulated writes and merge them into
    /// the brain repo's currently checked-out branch. Errors if no
    /// transaction is open.
    End,
    /// Last-resort recovery: clear the open transaction's row and
    /// best-effort remove/prune its worktree and branch, discarding
    /// whatever it held — regardless of what state they are in. None of
    /// `begin`/`end`'s own failure handling is a substitute for a way out
    /// when the row itself ends up pointing at a worktree that no longer
    /// resolves. Errors if no transaction is open.
    Abort,
}

/// Content source for `file add`/`update`. Exactly one of `--file` or
/// `--content` is required — clap's `ArgGroup` rejects both omitted and both
/// supplied before either handler runs. `--file` is the primary route: a
/// local path read byte-for-byte with `std::fs::read_to_string`, so a caller
/// handing brain a file that already exists gets it reproduced exactly,
/// with no shell in between. `--content` stays for short bodies composed
/// inline and is the one existing callers already use — its failure mode is
/// why `--file` exists: `--content "$(cat f)"` passes through command
/// substitution, which is POSIX-defined to strip every trailing newline
/// before the string ever reaches this process, so brain faithfully writes
/// content that was already truncated by the shell. `--file` sidesteps that
/// class entirely by never crossing the shell as a value.
#[derive(Debug, clap::Args)]
#[group(required = true, multiple = false)]
struct FileContentArg {
    /// A local file to read and reproduce exactly. No normalisation of any
    /// kind — no appended trailing newline, no line-ending translation.
    #[arg(long, value_name = "PATH")]
    file: Option<String>,
    /// Inline content, composed in place. Crossing the shell as a
    /// command-substitution argument silently strips trailing newlines
    /// — prefer `--file` for anything that must land byte-exact.
    #[arg(long)]
    content: Option<String>,
}

impl FileContentArg {
    /// Resolves to the exact string that will be written. `--content` is
    /// returned as given (already a `String`, already in memory). `--file`
    /// is read from disk here, at the CLI boundary, so `brain_core::file_tx`
    /// itself needs no change — it already just takes a `String` and writes
    /// it (confirmed by reading `write_file` before making this change).
    fn resolve(self) -> Result<String, BrainError> {
        match (self.file, self.content) {
            (Some(path), None) => read_local_file(&path),
            (None, Some(content)) => Ok(content),
            _ => unreachable!("clap ArgGroup invariant: exactly one of file/content is Some"),
        }
    }
}

/// Reads a local file's exact bytes as a UTF-8 string — no trailing-newline
/// append, no line-ending translation, no trimming (all three are forbidden).
/// Fails closed and names `path` on any read error: missing, unreadable, or a
/// directory all surface here as `std::fs::read_to_string`'s own `io::Error`,
/// folded into `BrainError::IoError` the same way `carrier write --file`
/// already folds its own read failures — same shape, same code, deliberately
/// not reinvented for this second call site.
///
/// Non-UTF-8 content is a DECIDED refusal, not inherited silently: a file
/// that is not valid UTF-8 is REJECTED here (`read_to_string` itself fails
/// on invalid UTF-8, with message "stream did not contain valid UTF-8") —
/// never lossily converted. `brain_core::file_tx::add`/`update` take `&str`,
/// so widening the core to accept raw bytes was the alternative; rejected
/// because brain's write path, storage and every existing caller already
/// assume text content, and a silent lossy conversion on the rare non-UTF-8
/// input would be the exact "reports success, content differs" defect this
/// task exists to close. The trade-off named here: this shares `IO_ERROR`
/// with "missing" and "is a directory" rather than a distinct code, so a
/// caller cannot programmatically distinguish "not UTF-8" from those without
/// reading `detail`'s text — acceptable while all three cases correctly name
/// the path and the message text does distinguish them; split it out if a
/// caller ever needs to branch on which.
fn read_local_file(path: &str) -> Result<String, BrainError> {
    std::fs::read_to_string(path).map_err(|e| BrainError::IoError {
        path: path.to_string(),
        message: e.to_string(),
    })
}

/// Accepts a task ID as either positional or `--id`, so `brain task get/update --id N` works
/// as well as the positional form.
#[derive(Debug, clap::Args)]
#[group(required = true, multiple = false)]
struct TaskIdArg {
    #[arg(value_name = "ID")]
    positional: Option<TaskId>,
    #[arg(long = "id")]
    flag: Option<TaskId>,
}

impl TaskIdArg {
    fn value(self) -> TaskId {
        match (self.positional, self.flag) {
            (Some(id), None) | (None, Some(id)) => id,
            _ => unreachable!("clap ArgGroup invariant: exactly one of positional/flag is Some"),
        }
    }
}

/// CLI-facing enum for `task list --priority`. Adds an `Unset` variant on top
/// of the domain `Priority` values so a triage pass can select the NULL
/// bucket directly.
/// `Priority` itself stays off `clap::ValueEnum` (parsed via `FromStr`, per
/// `create`/`update --priority`) — this wrapper is scoped to the list filter,
/// as a narrow CLI-facing enum with a `to_core` projector, rather than
/// coupling brain-core to clap. `--help` renders its possible values from this
/// type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
#[value(rename_all = "snake_case")]
enum PriorityFilterArg {
    Low,
    Medium,
    High,
    Urgent,
    Unset,
}

impl PriorityFilterArg {
    fn to_core(self) -> task::PriorityFilter {
        match self {
            PriorityFilterArg::Low => task::PriorityFilter::Value(Priority::Low),
            PriorityFilterArg::Medium => task::PriorityFilter::Value(Priority::Medium),
            PriorityFilterArg::High => task::PriorityFilter::Value(Priority::High),
            PriorityFilterArg::Urgent => task::PriorityFilter::Value(Priority::Urgent),
            PriorityFilterArg::Unset => task::PriorityFilter::Unset,
        }
    }
}

/// Output format for list commands
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
enum OutputFormat {
    #[default]
    Json,
    Table,
}

#[derive(clap::Subcommand)]
enum TaskAction {
    /// Create a new task
    #[command(alias = "add")]
    Create {
        #[arg(long)]
        title: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        assigned_to: Option<Agent>,
        #[arg(long)]
        priority: Option<Priority>,
        #[arg(long, alias = "project")]
        project_id: Option<ProjectId>,
        #[arg(long)]
        parent_id: Option<TaskId>,
        #[arg(long, default_value = "Puck")]
        created_by: String,
        /// Repo this task belongs to, by name or id (id tried first, name
        /// fallback — same as `brain repo show`). A value that resolves to no
        /// repo is an error, not a silent NULL. Run `brain repo list` for names.
        #[arg(long, value_name = "NAME_OR_ID")]
        repo: Option<String>,
    },
    /// Update an existing task
    Update {
        /// Task ID (positional or --id)
        #[command(flatten)]
        id: TaskIdArg,
        #[arg(long)]
        status: Option<TaskStatus>,
        #[arg(long)]
        assigned_to: Option<Agent>,
        #[arg(long)]
        priority: Option<Priority>,
        /// New title. When omitted, the existing title is preserved.
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long, alias = "project")]
        project_id: Option<ProjectId>,
        /// Repo this task belongs to, by name or id — or the literal `none`
        /// to clear the association (mirrors `brain repo update --project none`).
        /// Anything else must resolve to a repo or the update fails.
        #[arg(long, value_name = "NAME_OR_ID")]
        repo: Option<String>,
        /// New parent task id — or the literal `none` to clear parentage
        /// (mirrors `--repo none`). Anything else must resolve to an
        /// existing task and must not make this task its own ancestor
        /// (self-parenting included), or the update fails without writing.
        #[arg(long, value_name = "ID_OR_NONE")]
        parent_id: Option<String>,
    },
    /// Get a task by ID
    #[command(visible_alias = "show")]
    Get {
        /// Task ID (positional or --id)
        #[command(flatten)]
        id: TaskIdArg,
    },
    /// List tasks with optional filters
    List {
        #[arg(long)]
        status: Option<TaskStatus>,
        #[arg(long)]
        assigned_to: Option<Agent>,
        #[arg(long, alias = "project")]
        project_id: Option<ProjectId>,
        /// Filter by direct children of this parent task ID
        #[arg(long, conflicts_with = "tree")]
        parent_id: Option<TaskId>,
        /// Filter by priority. Use `unset` to find rows with no priority set.
        #[arg(long)]
        priority: Option<PriorityFilterArg>,
        /// Filter by repo, by name or id. Not supported under `--tree`
        /// (mirrors `--parent-id`), which cannot apply filters.
        #[arg(long, value_name = "NAME_OR_ID", conflicts_with = "tree")]
        repo: Option<String>,
        /// Filter by group, by name or id. An unresolvable value is
        /// a hard error, not an empty list, as for `--repo`. Not supported
        /// under `--tree`, for the same reason as `--repo`.
        #[arg(long, value_name = "NAME_OR_ID", conflicts_with = "tree")]
        group: Option<String>,
        /// Display tasks as an indented parent/child tree
        #[arg(long, conflicts_with = "parent_id")]
        tree: bool,
        /// Output format: json (default) or table
        #[arg(long, default_value = "json")]
        format: OutputFormat,
    },
}

#[derive(clap::Subcommand)]
enum ActivityAction {
    /// Log an activity entry
    Log {
        #[arg(long)]
        actor: String,
        #[arg(long)]
        action: String,
        #[arg(long)]
        task_id: Option<TaskId>,
        #[arg(long)]
        target_type: Option<String>,
        #[arg(long)]
        target_id: Option<i64>,
        #[arg(long)]
        summary: Option<String>,
    },
    /// List activity log entries with optional filters
    List {
        #[arg(long)]
        actor: Option<String>,
        #[arg(long)]
        task_id: Option<TaskId>,
        #[arg(long)]
        target_type: Option<String>,
        #[arg(long, default_value = "20")]
        limit: u32,
    },
}

#[derive(clap::Subcommand)]
enum ProjectAction {
    /// Create a new project
    #[command(alias = "add")]
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        description: Option<String>,
        /// Filesystem path to the project root
        #[arg(long)]
        path: Option<String>,
    },
    /// List projects with optional filters
    List {
        #[arg(long)]
        status: Option<ProjectStatus>,
    },
    /// Update an existing project
    Update {
        /// Project ID (positional)
        #[arg(value_name = "ID")]
        id: ProjectId,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        status: Option<ProjectStatus>,
        /// Filesystem path to the project root
        #[arg(long)]
        path: Option<String>,
    },
    /// Resolve `--cwd` (or the process working directory) to its enclosing
    /// project. One per tree — always the same project from anywhere under
    /// it, worktrees included. Uses the same directory walk as
    /// `carrier root show`, so the two agree about which project a given
    /// directory belongs to.
    Resolve {
        #[arg(long)]
        cwd: Option<String>,
    },
}

#[derive(clap::Subcommand)]
enum RepoAction {
    /// Register a new repo
    Add {
        #[arg(long)]
        name: String,
        #[arg(long)]
        path: String,
        /// Optional project FK; omit to leave project_id NULL
        #[arg(long)]
        project: Option<i64>,
        /// Remote URL (git@… or https://…)
        #[arg(long)]
        remote: Option<String>,
        /// Visibility: public | private (default=private)
        #[arg(long)]
        visibility: Option<String>,
        /// Default branch (default=main)
        #[arg(long = "default-branch")]
        default_branch: Option<String>,
    },
    /// List repos, optionally filtered by project and/or visibility
    List {
        #[arg(long)]
        project: Option<i64>,
        #[arg(long)]
        visibility: Option<String>,
    },
    /// Show a single repo by name-or-id (id tried first, name fallback)
    Show {
        #[arg(value_name = "NAME_OR_ID")]
        name_or_id: String,
    },
    /// Update mutable fields on a repo; no flags = no-op exit 0
    Update {
        #[arg(value_name = "NAME_OR_ID")]
        name_or_id: String,
        #[arg(long)]
        path: Option<String>,
        #[arg(long)]
        remote: Option<String>,
        #[arg(long)]
        visibility: Option<String>,
        #[arg(long = "default-branch")]
        default_branch: Option<String>,
        /// Project id OR the literal `none` (nulls the FK)
        #[arg(long)]
        project: Option<String>,
    },
    /// Remove a repo; refuses if tasks reference it unless --force
    Remove {
        #[arg(value_name = "NAME_OR_ID")]
        name_or_id: String,
        /// Force removal; nulls task.repo_id on referencing tasks
        #[arg(long)]
        force: bool,
    },
}

// Retention is not enforced: this surface has no delete verb, and `brain file delete` reaches
// `carriers/**` (see `libs/brain-core/carrier_file.rs`). A plain `//` comment, not `///`, so
// it never renders into `--help`. `cmd/brain/tests/integration/carrier_test.rs` checks that
// no delete verb appears anywhere under `carrier`.
/// `brain carrier` subcommands. `root` registers/resolves carrier roots;
/// `get`/`write`/`list` operate on the carrier-file series stored under a
/// root.
#[derive(clap::Subcommand)]
enum CarrierAction {
    /// Carrier-root registration and lookup.
    Root {
        #[command(subcommand)]
        action: CarrierRootAction,
    },
    /// The newest carrier for a root. `--repo`/`--name` must be given
    /// TOGETHER or BOTH omitted. When both are omitted, the root is the one
    /// this session was bound to at start, else the one resolved from the
    /// working directory. A registered root with no carriers yet returns an
    /// explicit empty JSON object (`{}`), never an error.
    Get {
        #[arg(long, requires = "name")]
        repo: Option<String>,
        #[arg(long, requires = "repo")]
        name: Option<String>,
    },
    /// Append a new carrier snapshot to the caller's own root: the one this
    /// session was bound to at start, else the one resolved from the working
    /// directory. The root must be registered. `--file` supplies a BODY AND
    /// NOTHING ELSE: its basename, extension and any date or sequence encoded
    /// in it are not parsed, not validated against, and not carried through.
    /// Brain stamps the date from its own clock and computes the next
    /// sequence — a second carrier the same day is `-002`, never a
    /// replacement. Commits through its own write transaction, independent of
    /// any transaction the caller may already have open.
    Write {
        /// Path to a local file whose contents become the carrier body.
        #[arg(long)]
        file: String,
    },
    /// Enumerate the carrier-FILE series (not roots — see `root
    /// list` for that). `--repo`/`--name` are INDEPENDENT optional
    /// filters, unlike `get`'s paired ones: omitting `--name` covers every
    /// root of the named repo; omitting `--repo` too covers every root of
    /// every repo. When both are given, the series is
    /// read directly from disk without requiring the root be currently
    /// registered in `carrier_roots` — same "identity found by the key,
    /// not by registration" property `get` has.
    List {
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        name: Option<String>,
    },
}

/// `brain carrier root` subcommands.
#[derive(clap::Subcommand)]
enum CarrierRootAction {
    /// Resolve `--cwd` (or the process working directory) to its carrier
    /// root identity: `main` for a repo's primary checkout, the worktree
    /// basename otherwise. Uses the same directory walk as `project resolve`.
    /// A hand-cut feature worktree is indistinguishable from a Puck root here
    /// BY DESIGN; `register`'s row is what separates them, not this lookup.
    Show {
        #[arg(long)]
        cwd: Option<String>,
    },
    /// Register (or refresh) the carrier root at `--cwd` (or the process
    /// working directory). Idempotent — intended to be called once per
    /// session, at session start. `main` is registered only when a Puck
    /// session actually starts there; nothing auto-registers it.
    ///
    /// `--session-id`, if given, additionally BINDS that session id to the
    /// registered root (first-bind-wins). Optional and independent of the
    /// registration itself: an operator running this by hand, or a caller not
    /// tracking session identity, gets the plain registration-only behaviour.
    /// A session-start hook passes the SessionStart payload's own
    /// `session_id` here, and ONLY when `source` is `startup`, `resume`, or
    /// `fork`.
    Register {
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long = "session-id")]
        session_id: Option<String>,
    },
    /// List every registered carrier root, across all projects.
    List,
}

/// Render a JSON task-list array as a human-readable table.
///
/// Columns are sized to their widest value so output stays aligned regardless
/// of task titles or status strings. A PARENT column is included (after ID,
/// before TITLE) when any returned task has a non-null parent_id.
fn render_task_table(json: &str) -> Result<String, BrainError> {
    let tasks: Vec<serde_json::Value> =
        serde_json::from_str(json).map_err(|e| BrainError::DatabaseError {
            message: e.to_string(),
        })?;

    if tasks.is_empty() {
        return Ok("No tasks found.".to_string());
    }

    // Helpers that extract a displayable string from a value, treating null as "-"
    let get = |v: &serde_json::Value, key: &str| -> String {
        match v.get(key) {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(serde_json::Value::Number(n)) => n.to_string(),
            Some(serde_json::Value::Null) | None => "-".to_string(),
            Some(other) => other.to_string(),
        }
    };

    // Determine whether any task has a non-null parent_id
    let show_parent = tasks
        .iter()
        .any(|t| t.get("parent_id").is_some_and(|v| !v.is_null()));

    // Column widths — seed with header lengths
    let mut w_id = 2usize; // "ID"
    let mut w_parent = 6usize; // "PARENT"
    let mut w_title = 5usize; // "TITLE"
    let mut w_status = 6usize; // "STATUS"
    let mut w_priority = 8usize; // "PRIORITY"
    let mut w_assigned = 8usize; // "ASSIGNED"

    for t in &tasks {
        w_id = w_id.max(get(t, "id").len());
        if show_parent {
            w_parent = w_parent.max(get(t, "parent_id").len());
        }
        w_title = w_title.max(get(t, "title").len());
        w_status = w_status.max(get(t, "status").len());
        w_priority = w_priority.max(get(t, "priority").len());
        w_assigned = w_assigned.max(get(t, "assigned_to").len());
    }

    // Build separator and rows, conditionally including PARENT column
    let sep = if show_parent {
        format!(
            "+-{}-+-{}-+-{}-+-{}-+-{}-+-{}-+",
            "-".repeat(w_id),
            "-".repeat(w_parent),
            "-".repeat(w_title),
            "-".repeat(w_status),
            "-".repeat(w_priority),
            "-".repeat(w_assigned),
        )
    } else {
        format!(
            "+-{}-+-{}-+-{}-+-{}-+-{}-+",
            "-".repeat(w_id),
            "-".repeat(w_title),
            "-".repeat(w_status),
            "-".repeat(w_priority),
            "-".repeat(w_assigned),
        )
    };

    let mut out = String::new();
    out.push_str(&sep);
    out.push('\n');

    if show_parent {
        out.push_str(&format!(
            "| {:<w_id$} | {:<w_parent$} | {:<w_title$} | {:<w_status$} | {:<w_priority$} | {:<w_assigned$} |",
            "ID", "PARENT", "TITLE", "STATUS", "PRIORITY", "ASSIGNED",
            w_id = w_id,
            w_parent = w_parent,
            w_title = w_title,
            w_status = w_status,
            w_priority = w_priority,
            w_assigned = w_assigned,
        ));
    } else {
        out.push_str(&format!(
            "| {:<w_id$} | {:<w_title$} | {:<w_status$} | {:<w_priority$} | {:<w_assigned$} |",
            "ID",
            "TITLE",
            "STATUS",
            "PRIORITY",
            "ASSIGNED",
            w_id = w_id,
            w_title = w_title,
            w_status = w_status,
            w_priority = w_priority,
            w_assigned = w_assigned,
        ));
    }
    out.push('\n');
    out.push_str(&sep);
    out.push('\n');

    for t in &tasks {
        if show_parent {
            out.push_str(&format!(
                "| {:<w_id$} | {:<w_parent$} | {:<w_title$} | {:<w_status$} | {:<w_priority$} | {:<w_assigned$} |",
                get(t, "id"),
                get(t, "parent_id"),
                get(t, "title"),
                get(t, "status"),
                get(t, "priority"),
                get(t, "assigned_to"),
                w_id = w_id,
                w_parent = w_parent,
                w_title = w_title,
                w_status = w_status,
                w_priority = w_priority,
                w_assigned = w_assigned,
            ));
        } else {
            out.push_str(&format!(
                "| {:<w_id$} | {:<w_title$} | {:<w_status$} | {:<w_priority$} | {:<w_assigned$} |",
                get(t, "id"),
                get(t, "title"),
                get(t, "status"),
                get(t, "priority"),
                get(t, "assigned_to"),
                w_id = w_id,
                w_title = w_title,
                w_status = w_status,
                w_priority = w_priority,
                w_assigned = w_assigned,
            ));
        }
        out.push('\n');
    }
    out.push_str(&sep);

    Ok(out)
}

/// Render a JSON tree array (from task_list_tree) as an indented table.
///
/// Top-level tasks are shown at root. Children are shown with `└─` prefix
/// and 2-space indentation per level. The PARENT column is omitted in tree
/// mode because hierarchy is conveyed visually.
fn render_task_tree_table(json: &str) -> Result<String, BrainError> {
    // Flatten tree into (indent_level, task_value) pairs for display
    let roots: Vec<serde_json::Value> =
        serde_json::from_str(json).map_err(|e| BrainError::DatabaseError {
            message: e.to_string(),
        })?;

    if roots.is_empty() {
        return Ok("No tasks found.".to_string());
    }

    let get = |v: &serde_json::Value, key: &str| -> String {
        match v.get(key) {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(serde_json::Value::Number(n)) => n.to_string(),
            Some(serde_json::Value::Null) | None => "-".to_string(),
            Some(other) => other.to_string(),
        }
    };

    // Build flat rows: (display_title_with_indent, id, status, priority, assigned)
    struct Row {
        id: String,
        title: String,
        status: String,
        priority: String,
        assigned: String,
    }

    let mut rows: Vec<Row> = Vec::new();

    for root in &roots {
        rows.push(Row {
            id: get(root, "id"),
            title: get(root, "title"),
            status: get(root, "status"),
            priority: get(root, "priority"),
            assigned: get(root, "assigned_to"),
        });
        if let Some(children) = root["children"].as_array() {
            for child in children {
                rows.push(Row {
                    id: get(child, "id"),
                    title: format!("  └─ {}", get(child, "title")),
                    status: get(child, "status"),
                    priority: get(child, "priority"),
                    assigned: get(child, "assigned_to"),
                });
            }
        }
    }

    let mut w_id = 2usize;
    let mut w_title = 5usize;
    let mut w_status = 6usize;
    let mut w_priority = 8usize;
    let mut w_assigned = 8usize;

    for r in &rows {
        w_id = w_id.max(r.id.len());
        w_title = w_title.max(r.title.len());
        w_status = w_status.max(r.status.len());
        w_priority = w_priority.max(r.priority.len());
        w_assigned = w_assigned.max(r.assigned.len());
    }

    let sep = format!(
        "+-{}-+-{}-+-{}-+-{}-+-{}-+",
        "-".repeat(w_id),
        "-".repeat(w_title),
        "-".repeat(w_status),
        "-".repeat(w_priority),
        "-".repeat(w_assigned),
    );

    let mut out = String::new();
    out.push_str(&sep);
    out.push('\n');
    out.push_str(&format!(
        "| {:<w_id$} | {:<w_title$} | {:<w_status$} | {:<w_priority$} | {:<w_assigned$} |",
        "ID",
        "TITLE",
        "STATUS",
        "PRIORITY",
        "ASSIGNED",
        w_id = w_id,
        w_title = w_title,
        w_status = w_status,
        w_priority = w_priority,
        w_assigned = w_assigned,
    ));
    out.push('\n');
    out.push_str(&sep);
    out.push('\n');

    for r in &rows {
        out.push_str(&format!(
            "| {:<w_id$} | {:<w_title$} | {:<w_status$} | {:<w_priority$} | {:<w_assigned$} |",
            r.id,
            r.title,
            r.status,
            r.priority,
            r.assigned,
            w_id = w_id,
            w_title = w_title,
            w_status = w_status,
            w_priority = w_priority,
            w_assigned = w_assigned,
        ));
        out.push('\n');
    }
    out.push_str(&sep);

    Ok(out)
}

// ─── The per-command output-shape classification table ──────────────────
//
// Every command's compact `Shape`, declared here rather than derived from
// `run()`'s output. This is an EXHAUSTIVE match over `(Commands, inner
// Action)` with no `_ =>` wildcard arm anywhere in it — a new subcommand
// added later fails to COMPILE here rather than silently falling through to
// a default shape.
//
// One rule describes the whole surface, reads and write acks alike: default
// compact, `--json` for JSON, errors compact with the `!ERROR:` prefix.
//
// `Shape::Passthrough` is legitimate for two reasons on a command (see the
// `Shape` enum doc): `--format table` already produced final table text
// inside `run()` (`task list`), and `init` renders its own output. Every
// other command, read or write, renders through `compact::render` by
// default.
//
// Column lists are declared once, here, next to the classification they
// belong to. Take a write ack's list from a real `--json` run, not from a doc
// comment: `json!()`-macro handlers are exact by construction (the macro's
// key set IS the JSON key set), but a `#[derive(Serialize)]` struct (the
// `file_tx` reports, `MigrateReport`) carries no such guarantee once a
// `#[serde(rename)]` or `skip_serializing_if` is possible.
// `render_record` looks up each declared column BY NAME on the parsed
// object — column ORDER below is a display choice only, never a
// correctness dependency.
//
// The exhaustive match (no `_ =>` arm) is the compile-time guard, and
// `compact_default_write_acks_test::every_write_ack_is_compact_not_json_by_default`
// (integration tests) drives the write-ack commands from the built binary
// and asserts each prints compact text, not JSON.

const TASK_LIST_COLUMNS: &[&str] = &[
    "id",
    "status",
    "priority",
    "assigned_to",
    "repo",
    "project_id",
    "parent_id",
    "title",
];
// `depth` is synthetic (injected by `compact::render_tree`, not a JSON
// field) — `task_list_tree` caps at 2 levels, so it is only ever 0 or 1.
const TASK_TREE_COLUMNS: &[&str] = &[
    "depth",
    "id",
    "status",
    "priority",
    "assigned_to",
    "repo",
    "title",
];
// `groups` (comma-joined by JSON-array rendering into "N item(s)" — see
// module doc) and `subtasks` (same) summarize rather than nest; `title`
// then `description` last, longest field trailing per the single-record
// convention.
const TASK_GET_COLUMNS: &[&str] = &[
    "id",
    "status",
    "priority",
    "assigned_to",
    "repo",
    "project_id",
    "parent_id",
    "due_date",
    "created_at",
    "updated_at",
    "completed_at",
    "groups",
    "subtasks",
    "title",
    "description",
];

const ACTIVITY_LIST_COLUMNS: &[&str] = &[
    "id",
    "actor",
    "action",
    "task_id",
    "target_type",
    "target_id",
    "created_at",
    "summary",
];

const PROJECT_LIST_COLUMNS: &[&str] = &[
    "id",
    "name",
    "status",
    "path",
    "created_at",
    "updated_at",
    "description",
];

const REPO_LIST_COLUMNS: &[&str] = &[
    "id",
    "project_id",
    "name",
    "visibility",
    "default_branch",
    "created_at",
    "updated_at",
    "remote_url",
    "path",
];
const REPO_SHOW_COLUMNS: &[&str] = REPO_LIST_COLUMNS;

// Identity is (repo_id, name) — project_id/project are informational only, joined in by
// `carrier_root::carrier_root_list`: a project can hold several repos, so keying on the
// project would collide.
const CARRIER_ROOT_LIST_COLUMNS: &[&str] = &[
    "id",
    "repo_id",
    "repo",
    "project_id",
    "project",
    "name",
    "path",
    "first_seen",
    "last_seen",
];

// ─── Write-ack columns ──────────────────────────────────────────────────────
// See the classification-table comment above for how these are derived.

const TASK_CREATE_COLUMNS: &[&str] = &["task_id"];
const TASK_UPDATE_COLUMNS: &[&str] = &["task_id", "status"];

const ACTIVITY_LOG_COLUMNS: &[&str] = &["activity_id"];

const PROJECT_CREATE_COLUMNS: &[&str] = &["project_id"];
const PROJECT_UPDATE_COLUMNS: &[&str] = &["project_id", "status"];
const PROJECT_RESOLVE_COLUMNS: &[&str] = &["project_id", "project"];

// `carrier root show`'s full ResolvedRoot projection.
const CARRIER_ROOT_SHOW_COLUMNS: &[&str] = &[
    "project_id",
    "project",
    "repo_id",
    "repo",
    "path",
    "name",
    "is_linked_worktree",
];
// The last two are present only when `--session-id` was given (declared-but-absent renders
// `nil`, see `field_or_nil` in `compact.rs`).
const CARRIER_ROOT_REGISTER_COLUMNS: &[&str] = &[
    "carrier_root_id",
    "status",
    "session_bound_root_id",
    "session_newly_bound",
];

// `body` is deliberately OMITTED from `CARRIER_GET_COLUMNS` —
// unlike a `Shape::List` row, `Shape::Record` labels every field on its own
// line, so there is no row-width invariant at risk (compact.rs's
// `record_omits_undeclared_fields` is the exact precedent: a declared column
// list may leave fields out of the compact view without those fields
// vanishing from `--json`, which still serializes the whole struct). A
// multi-KB carrier body collapsed by the compact renderer's control-character
// sanitizer into one space-joined line is unreadable in the DEFAULT output;
// `--json` is how a caller gets the real body back.
const CARRIER_GET_COLUMNS: &[&str] = &["repo", "name", "date", "sequence", "path"];
const CARRIER_WRITE_COLUMNS: &[&str] = &[
    "repo",
    "name",
    "path",
    "committed",
    "merge_commit_sha",
    "resolved_by",
];
const CARRIER_LIST_COLUMNS: &[&str] = &["repo", "name", "date", "sequence", "path"];

// `repo add`/`repo update`/`repo remove` share this shape; only the
// `status` VALUE differs ("ok" vs "removed"), never the column set —
// including `repo update`'s no-mutable-flags fast path, which returns the
// identical two-field ack.
const REPO_ACK_COLUMNS: &[&str] = &["repo_id", "status"];

// `BeginReport`'s `implicit_close: Option<EndReport>` is a nested object
// (present only when a prior open transaction was implicitly closed first)
// — the module's documented rare object-value fallback, exercised here for
// real rather than hypothetically.
const FILE_BEGIN_COLUMNS: &[&str] = &["session_id", "worktree_path", "implicit_close"];
// `file add`/`file update`/`file delete` all return `WriteReport`.
const FILE_WRITE_COLUMNS: &[&str] = &["session_id", "path", "operation"];
const FILE_END_COLUMNS: &[&str] = &[
    "session_id",
    "committed",
    "merge_commit_sha",
    "retried",
    "files_changed",
];
const FILE_ABORT_COLUMNS: &[&str] = &["session_id", "worktree_path"];

// `MigrateReport`'s fields, in declared order. `migrate_test.rs` holds this list equal to the
// keys `--json migrate` emits, so a field added to the report without a column fails.
const MIGRATE_COLUMNS: &[&str] = &["outcome", "schema_version", "applied"];

/// Classify `command`'s compact output shape. Exhaustive — see the module
/// comment above.
fn output_shape(command: &Commands) -> Shape {
    match command {
        Commands::Task { action } => match action {
            TaskAction::Create { .. } => Shape::Record(TASK_CREATE_COLUMNS),
            TaskAction::Update { .. } => Shape::Record(TASK_UPDATE_COLUMNS),
            TaskAction::Get { .. } => Shape::Record(TASK_GET_COLUMNS),
            TaskAction::List { tree, format, .. } => match (tree, format) {
                // `--format table` already produced final table text inside
                // `run()` — nothing left for the compact layer to do.
                (_, OutputFormat::Table) => Shape::Passthrough,
                (true, OutputFormat::Json) => Shape::Tree(TASK_TREE_COLUMNS),
                (false, OutputFormat::Json) => Shape::List(TASK_LIST_COLUMNS),
            },
        },
        Commands::Activity { action } => match action {
            ActivityAction::Log { .. } => Shape::Record(ACTIVITY_LOG_COLUMNS),
            ActivityAction::List { .. } => Shape::List(ACTIVITY_LIST_COLUMNS),
        },
        Commands::Project { action } => match action {
            ProjectAction::Create { .. } => Shape::Record(PROJECT_CREATE_COLUMNS),
            ProjectAction::Update { .. } => Shape::Record(PROJECT_UPDATE_COLUMNS),
            ProjectAction::List { .. } => Shape::List(PROJECT_LIST_COLUMNS),
            ProjectAction::Resolve { .. } => Shape::Record(PROJECT_RESOLVE_COLUMNS),
        },
        Commands::Repo { action } => match action {
            RepoAction::Add { .. } | RepoAction::Update { .. } | RepoAction::Remove { .. } => {
                Shape::Record(REPO_ACK_COLUMNS)
            }
            RepoAction::List { .. } => Shape::List(REPO_LIST_COLUMNS),
            RepoAction::Show { .. } => Shape::Record(REPO_SHOW_COLUMNS),
        },
        Commands::Carrier { action } => match action {
            CarrierAction::Root { action } => match action {
                CarrierRootAction::Show { .. } => Shape::Record(CARRIER_ROOT_SHOW_COLUMNS),
                CarrierRootAction::Register { .. } => Shape::Record(CARRIER_ROOT_REGISTER_COLUMNS),
                CarrierRootAction::List => Shape::List(CARRIER_ROOT_LIST_COLUMNS),
            },
            CarrierAction::Get { .. } => Shape::Record(CARRIER_GET_COLUMNS),
            CarrierAction::Write { .. } => Shape::Record(CARRIER_WRITE_COLUMNS),
            CarrierAction::List { .. } => Shape::List(CARRIER_LIST_COLUMNS),
        },
        Commands::Migrate => Shape::Record(MIGRATE_COLUMNS),
        Commands::Search { .. } => Shape::Search,
        // Every `brain file` verb is a write and renders compact like every other write ack:
        // session-transaction state a caller scripts against is what the compact default serves.
        Commands::File { action } => match action {
            FileAction::Begin { .. } => Shape::Record(FILE_BEGIN_COLUMNS),
            FileAction::Add { .. } | FileAction::Update { .. } | FileAction::Delete { .. } => {
                Shape::Record(FILE_WRITE_COLUMNS)
            }
            FileAction::End => Shape::Record(FILE_END_COLUMNS),
            FileAction::Abort => Shape::Record(FILE_ABORT_COLUMNS),
        },
        // `init` renders its own output in `run_init` and never reaches `compact::render`.
        Commands::Init => Shape::Passthrough,
    }
}

fn run(cli: Cli) -> Result<String, BrainError> {
    // R-19: absence is decided here, right after resolution and before any command-specific
    // precondition (session id, `[file].root`, docs root, argument checks).
    let (db_path, db_source) = Database::resolve_path_with_source(cli.db.as_deref())?;
    // Before the open: opening sets the journal mode, and `migrate` must leave a database it
    // refuses, or finds current, exactly as it was.
    if matches!(cli.command, Commands::Migrate) {
        return run_migrate(&db_path, &db_source);
    }
    let db = Database::open_existing(&db_path, &db_source)?;

    match cli.command {
        Commands::Task { action } => match action {
            TaskAction::Create {
                title,
                description,
                assigned_to,
                priority,
                project_id,
                parent_id,
                created_by,
                repo,
            } => task::task_create(
                &db,
                title,
                description,
                assigned_to,
                priority,
                project_id,
                parent_id,
                created_by,
                repo,
            ),
            TaskAction::Update {
                id,
                status,
                assigned_to,
                priority,
                title,
                description,
                project_id,
                repo,
                parent_id,
            } => task::task_update(
                &db,
                id.value(),
                status,
                assigned_to,
                priority,
                title,
                description,
                project_id,
                repo,
                parent_id,
            ),
            TaskAction::Get { id } => task::task_get(&db, id.value()),
            TaskAction::List {
                status,
                assigned_to,
                project_id,
                parent_id,
                priority,
                repo,
                group,
                tree,
                format,
            } => {
                if tree {
                    let json = task::task_list_tree(
                        &db,
                        status.as_ref(),
                        assigned_to.as_ref(),
                        project_id.as_ref(),
                    )?;
                    match format {
                        OutputFormat::Json => Ok(json),
                        OutputFormat::Table => render_task_tree_table(&json),
                    }
                } else {
                    let priority = priority.map(PriorityFilterArg::to_core);
                    let json = task::task_list(
                        &db,
                        status.as_ref(),
                        assigned_to.as_ref(),
                        project_id.as_ref(),
                        parent_id.as_ref(),
                        priority.as_ref(),
                        repo.as_deref(),
                        group.as_deref(),
                    )?;
                    match format {
                        OutputFormat::Json => Ok(json),
                        OutputFormat::Table => render_task_table(&json),
                    }
                }
            }
        },
        Commands::Activity { action } => match action {
            ActivityAction::Log {
                actor,
                action,
                task_id,
                target_type,
                target_id,
                summary,
            } => {
                activity::activity_log(&db, actor, action, task_id, target_type, target_id, summary)
            }
            ActivityAction::List {
                actor,
                task_id,
                target_type,
                limit,
            } => activity::activity_list(
                &db,
                actor.as_deref(),
                task_id.as_ref(),
                target_type.as_deref(),
                limit,
            ),
        },
        Commands::Project { action } => match action {
            ProjectAction::Create {
                name,
                description,
                path,
            } => project::project_create(&db, name, description, path),
            ProjectAction::List { status } => project::project_list(&db, status.as_ref()),
            ProjectAction::Update {
                id,
                name,
                description,
                status,
                path,
            } => project::project_update(&db, id, name, description, status, path),
            ProjectAction::Resolve { cwd } => {
                let resolved = cwd_resolve::resolve_root(&db, cwd.as_deref())?;
                to_json(&serde_json::json!({
                    "project_id": resolved.project_id,
                    "project": resolved.project,
                }))
            }
        },
        Commands::Repo { action } => match action {
            RepoAction::Add {
                name,
                path,
                project,
                remote,
                visibility,
                default_branch,
            } => repos::repo_add(&db, name, path, project, remote, visibility, default_branch),
            RepoAction::List {
                project,
                visibility,
            } => repos::repo_list(&db, project, visibility),
            RepoAction::Show { name_or_id } => repos::repo_show(&db, name_or_id),
            RepoAction::Update {
                name_or_id,
                path,
                remote,
                visibility,
                default_branch,
                project,
            } => repos::repo_update(
                &db,
                name_or_id,
                path,
                remote,
                visibility,
                default_branch,
                project,
            ),
            RepoAction::Remove { name_or_id, force } => repos::repo_remove(&db, name_or_id, force),
        },
        Commands::Carrier { action } => match action {
            CarrierAction::Root { action } => {
                match action {
                    CarrierRootAction::Show { cwd } => {
                        let resolved = cwd_resolve::resolve_root(&db, cwd.as_deref())?;
                        // `main` is reserved for the primary checkout:
                        // a linked worktree literally named `main`
                        // would otherwise collide with it on (repo_id, "main").
                        // Not enforced inside resolve_root itself: `project
                        // resolve` has no interest in worktree names and must
                        // not inherit this restriction.
                        cwd_resolve::reject_worktree_named_main(&resolved)?;
                        to_json(&serde_json::json!({
                            "project_id": resolved.project_id,
                            "project": resolved.project,
                            "repo_id": resolved.repo_id,
                            "repo": resolved.repo,
                            "path": resolved.path,
                            "name": resolved.name,
                            "is_linked_worktree": resolved.is_linked_worktree,
                        }))
                    }
                    CarrierRootAction::Register { cwd, session_id } => {
                        // BOTH checks run BEFORE the register write, in this order: validate the
                        // flag (pure input check, no DB dependency), then confirm the bindings
                        // table exists. A table check after `carrier_root_register` had committed
                        // would leave a saved root behind a call that reported total failure.
                        // Both are gated on `session_id.is_some()`; the register runs
                        // unconditionally afterward.
                        if let Some(sid) = session_id.as_deref() {
                            brain_core::file_tx::validate_session_id(sid)?;
                            if !carrier_session_binding::table_exists(&db)? {
                                return Err(BrainError::CarrierBindingsTableMissing);
                            }
                        }
                        let resolved = cwd_resolve::resolve_root(&db, cwd.as_deref())?;
                        cwd_resolve::reject_worktree_named_main(&resolved)?;
                        // Identity is (repo_id, name), not (project_id, name) —
                        // see carrier_root.rs module doc for why.
                        //
                        // Register and bind run inside ONE TRANSACTION when `--session-id` is
                        // given (see `register_and_bind`'s doc). A plain register is already
                        // atomic on its own — one `INSERT ... ON CONFLICT ... RETURNING` — so it
                        // stays on `carrier_root_register` rather than paying for a transaction
                        // it does not need.
                        let ack: serde_json::Value = if let Some(sid) = session_id.as_deref() {
                            carrier_session_binding::register_and_bind(
                                &db,
                                resolved.repo_id,
                                &resolved.name,
                                &resolved.path,
                                sid,
                            )?
                        } else {
                            let register_json = carrier_root::carrier_root_register(
                                &db,
                                resolved.repo_id,
                                &resolved.name,
                                &resolved.path,
                            )?;
                            serde_json::from_str(&register_json).map_err(|e| {
                                BrainError::DatabaseError {
                                    message: format!("failed to parse register ack: {e}"),
                                }
                            })?
                        };
                        Ok(ack.to_string())
                    }
                    CarrierRootAction::List => carrier_root::carrier_root_list(&db),
                }
            }
            CarrierAction::Get { repo, name } => {
                let brain_root = resolve_brain_root()?;
                // clap's `requires = "name"` / `requires = "repo"` on the
                // two flags (see `CarrierAction::Get`'s doc) already forbid
                // exactly one being `Some` — the only cases that reach here
                // are BOTH given or BOTH omitted.
                let (repo_name, root_name) = match (repo, name) {
                    (Some(r), Some(n)) => {
                        let repo_id = repos::resolve_repo_id(&db, &r)?;
                        (carrier_root::repo_name_by_id(&db, repo_id)?, n)
                    }
                    _ => resolve_carrier_read_identity(&db)?,
                };
                match carrier_file::carrier_get(&brain_root, &repo_name, &root_name)? {
                    Some(carrier) => to_json(&carrier),
                    // A registered root with no carriers yet is an explicit empty result,
                    // rendered as `{}`, not an error.
                    None => Ok("{}".to_string()),
                }
            }
            CarrierAction::Write { file } => {
                // Checked first, before any resolution or the file read: a database without
                // the bindings table is refused as too old, rather than silently behaving as
                // though session-first resolution did not apply (see
                // `carrier_session_binding::table_exists` for why `carrier get` chooses
                // differently).
                if !carrier_session_binding::table_exists(&db)? {
                    return Err(BrainError::CarrierBindingsTableMissing);
                }
                let brain_root = resolve_brain_root()?;
                let (repo_id, repo, name, resolved_by) = resolve_carrier_write_identity(&db)?;
                let content = std::fs::read_to_string(&file).map_err(|e| BrainError::IoError {
                    path: file.clone(),
                    message: e.to_string(),
                })?;
                to_json(&carrier_file::carrier_write(
                    &db,
                    &brain_root,
                    repo_id,
                    &repo,
                    &name,
                    &content,
                    resolved_by,
                )?)
            }
            CarrierAction::List { repo, name } => {
                let brain_root = resolve_brain_root()?;
                // Both given: read the exact root directly, without
                // requiring it be currently registered — same "identity
                // found by the key" property `Get` has. Otherwise: the
                // ONLY way to enumerate root identities is `carrier_roots`
                // (the storage layout's directory name is computed, never
                // parsed).
                let roots: Vec<(String, String)> = match (repo, name) {
                    (Some(r), Some(n)) => {
                        let repo_id = repos::resolve_repo_id(&db, &r)?;
                        vec![(carrier_root::repo_name_by_id(&db, repo_id)?, n)]
                    }
                    (repo, name) => {
                        let repo_id_filter = match &repo {
                            Some(r) => Some(repos::resolve_repo_id(&db, r)?),
                            None => None,
                        };
                        carrier_root::carrier_root_identities(&db, repo_id_filter, name.as_deref())?
                    }
                };
                let mut entries = Vec::new();
                for (repo_name, root_name) in roots {
                    entries.extend(carrier_file::carrier_list_series(
                        &brain_root,
                        &repo_name,
                        &root_name,
                    )?);
                }
                to_json(&entries)
            }
        },
        // Returned above, before the database was opened.
        Commands::Migrate => run_migrate(&db_path, &db_source),
        // `main` diverts `init` before `run`; reaching here would mean `run` already opened
        // (and created) the database, so fail closed instead of continuing.
        Commands::Init => Err(BrainError::InitRefused {
            detail: "init reached the common command path".to_string(),
        }),
        Commands::Search {
            terms,
            tasks_only,
            docs_only,
            docs_root,
        } => {
            let root = search::resolve_docs_root(docs_root.as_deref(), &db_path);
            search::run_search(&db, &root, &terms, tasks_only, docs_only)
        }
        Commands::File { action } => {
            let brain_root = resolve_brain_root()?;
            let session_id = brain_core::file_tx::resolve_session_id()?;
            match action {
                FileAction::Begin { message } => to_json(&brain_core::file_tx::begin(
                    &db,
                    &brain_root,
                    &session_id,
                    &message,
                )?),
                FileAction::Add { path, content } => to_json(&brain_core::file_tx::add(
                    &db,
                    &brain_root,
                    &session_id,
                    &path,
                    &content.resolve()?,
                )?),
                FileAction::Update { path, content } => to_json(&brain_core::file_tx::update(
                    &db,
                    &brain_root,
                    &session_id,
                    &path,
                    &content.resolve()?,
                )?),
                FileAction::Delete { path } => to_json(&brain_core::file_tx::delete(
                    &db,
                    &brain_root,
                    &session_id,
                    &path,
                )?),
                FileAction::End => {
                    to_json(&brain_core::file_tx::end(&db, &brain_root, &session_id)?)
                }
                FileAction::Abort => {
                    to_json(&brain_core::file_tx::abort(&db, &brain_root, &session_id)?)
                }
            }
        }
    }
}

/// `carrier write`'s root-resolution policy. Two paths, checked in
/// this order:
///
///   1. `CLAUDE_CODE_SESSION_ID` names a session with a recorded
///      LAUNCH-ROOT binding — that root, REGARDLESS of cwd
///      (`resolved_by = "session"`). Resolved straight through
///      `carrier_session_bindings` -> `carrier_roots` -> `repos`; cwd and
///      git are never consulted on this path, because the whole point of a
///      binding is that a session which moved into a different worktree
///      must still resolve to where it LAUNCHED, not to where it now sits
///      (a bound session may be sitting in a cwd `cwd_resolve::resolve_root`
///      cannot even resolve at all).
///   2. Otherwise — cwd-resolved, refused (`CarrierRootNotRegistered`)
///      unless the resolved `(repo_id, name)` already has a `carrier_roots`
///      row (`resolved_by = "cwd"`). `reject_worktree_named_main` runs
///      BEFORE the registration check: a linked worktree literally named
///      `main` would otherwise find the PRIMARY checkout's registered row
///      and pass, silently writing into main's series from the worktree —
///      exactly the collision that guard exists to prevent.
///
/// A missing/malformed `CLAUDE_CODE_SESSION_ID`, or one with no recorded
/// binding, is treated identically to "no launch-root claim available" and
/// falls through to path 2 — see `file_tx::resolve_session_id_opt`'s own
/// doc for why collapsing those cases is safe. Callers MUST have already
/// confirmed `carrier_session_bindings` exists
/// (`carrier_session_binding::table_exists`) — see this function's call
/// site in `run()` for why that check stays separate: it is what lets a
/// database without the table be refused as too old before ANY other work
/// happens, rather than surfacing here as an opaque `DatabaseError`
/// mid-resolution.
fn resolve_carrier_write_identity(
    db: &Database,
) -> Result<(i64, String, String, &'static str), BrainError> {
    if let Some(session_id) = brain_core::file_tx::resolve_session_id_opt()
        && let Some(bound) = carrier_session_binding::resolve_bound_root(db, &session_id)?
    {
        return Ok((bound.repo_id, bound.repo, bound.name, "session"));
    }

    let resolved = cwd_resolve::resolve_root(db, None)?;
    cwd_resolve::reject_worktree_named_main(&resolved)?;
    if !carrier_root::is_registered(db, resolved.repo_id, &resolved.name)? {
        // With paths, not just names: the refusal message needs to show where each registered root
        // lives, so a session can tell whether one of them is where it was launched.
        let registered_roots = carrier_root::carrier_root_paths_for_repo(db, resolved.repo_id)?;
        return Err(BrainError::CarrierRootNotRegistered {
            path: resolved.path,
            repo: resolved.repo,
            name: resolved.name,
            registered_roots,
        });
    }
    Ok((resolved.repo_id, resolved.repo, resolved.name, "cwd"))
}

/// `carrier get`'s no-args root resolution: session-bound root when
/// one exists for this session, cwd otherwise — but UNLIKE
/// [`resolve_carrier_write_identity`], NEVER refused. A read writes
/// nothing, and refusing it would blind the very SessionStart hook this
/// table exists to unblock. `carrier_session_bindings` missing (DB not yet
/// migrated) degrades the same way — session resolution is skipped
/// silently rather than erroring, because a read must never fail a session
/// (mirrors the "must never fail a session" rule of puck's session-start hook).
fn resolve_carrier_read_identity(db: &Database) -> Result<(String, String), BrainError> {
    if carrier_session_binding::table_exists(db)?
        && let Some(session_id) = brain_core::file_tx::resolve_session_id_opt()
        && let Some(bound) = carrier_session_binding::resolve_bound_root(db, &session_id)?
    {
        return Ok((bound.repo, bound.name));
    }
    let resolved = cwd_resolve::resolve_root(db, None)?;
    cwd_resolve::reject_worktree_named_main(&resolved)?;
    Ok((resolved.repo, resolved.name))
}

/// Resolve `brain file`'s (and `brain carrier get`/`write`/`list`'s) shared
/// brain repo root from `[file].root` in `~/.config/puck/brain.toml` ONLY —
/// independent of `db_path` entirely, never derived from it.
/// `search::resolve_docs_root` (used by `brain search`) is deliberately NOT
/// reused here: its db-path-parent fallback tier would let `brain file` cut a
/// transaction worktree inside whatever unrelated repo `BRAIN_DB_PATH`
/// happens to point at. See `db::resolve_file_root`'s doc comment for the
/// full reasoning.
///
/// ⛔ Canonicalized, not used as resolved: `[file].root` may be a relative
/// path. `file_tx` persists `worktree_path` to the DB verbatim — a relative
/// path stored there resolves against whatever the NEXT invocation's cwd
/// happens to be, not the cwd this one had. Canonicalizing here, once, at the
/// CLI boundary, keeps every path `file_tx` and `carrier_file` ever store or
/// compare absolute.
fn resolve_brain_root() -> Result<std::path::PathBuf, BrainError> {
    let file_root = brain_core::db::resolve_file_root()?;
    std::path::Path::new(&file_root)
        .canonicalize()
        .map_err(|e| BrainError::IoError {
            path: file_root.clone(),
            message: format!("failed to resolve [file].root to an absolute path: {e}"),
        })
}

/// Serialize any `brain file` report to the same `Result<String,
/// BrainError>` shape every other command in `run()` returns.
fn to_json<T: serde::Serialize>(value: &T) -> Result<String, BrainError> {
    serde_json::to_string(value).map_err(|e| BrainError::DatabaseError {
        message: format!("failed to serialize response: {e}"),
    })
}

/// Handle `brain migrate`.
fn run_migrate(db_path: &str, db_source: &str) -> Result<String, BrainError> {
    to_json(&brain_core::migrate::run_migrate(db_path, db_source)?)
}

/// `brain init` (R-1 to R-6): the result on stdout, any refusal on stderr with stdout empty.
/// Returns the exit status.
fn run_init(cli: &Cli) -> i32 {
    match init::run_init(cli.db.as_deref()) {
        Ok(report) => {
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "outcome": report.outcome.as_str(),
                        "path": report.path,
                        "stale_temp": report.stale_temp,
                    })
                );
            } else {
                println!(
                    "{}",
                    compact::render_init(report.outcome.as_str(), &report.path, &report.stale_temp)
                );
            }
            0
        }
        Err(e) => {
            let e = BrainError::from(e);
            if cli.json {
                eprintln!("{}", e.to_json());
            } else {
                eprintln!("{}", compact::render_error(&e));
            }
            1
        }
    }
}

fn main() {
    let cli = Cli::parse();
    // Classified from a BORROW of `cli.command` before `run(cli)` consumes it by value; `--json`
    // is captured the same way. Both are read-only decisions made before the database is touched,
    // so there is no ordering hazard in taking them ahead of `run()`.
    let json_flag = cli.json;
    // `init` creates the database, so it must not go through `run`, which opens it first.
    if matches!(cli.command, Commands::Init) {
        process::exit(run_init(&cli));
    }
    let shape = output_shape(&cli.command);

    match run(cli) {
        Ok(raw) => {
            if json_flag {
                // Pure passthrough — `run()`'s string, unchanged: nothing between this branch and
                // `run()`'s return re-serializes, so `--json` output is byte for byte.
                println!("{raw}");
                return;
            }
            match compact::render(&shape, &raw) {
                Ok(rendered) => println!("{rendered}"),
                Err(e) => {
                    // A render failure here means a declared column list
                    // disagrees with the shape `run()` actually produced —
                    // a bug in this file, not a user error. Fail closed
                    // (report it, exit nonzero) rather than silently
                    // falling back to raw JSON, which would defeat the
                    // "default is compact" guarantee on exactly the
                    // command that has a defect.
                    println!("{}", compact::render_error(&e));
                    process::exit(1);
                }
            }
        }
        Err(e) => {
            if json_flag {
                println!("{}", e.to_json());
            } else {
                println!("{}", compact::render_error(&e));
            }
            process::exit(e.exit_status());
        }
    }
}
