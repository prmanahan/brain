//! `brain file` transaction surface: `brain` owns the git mechanics of writing
//! files into a repository that every session shares.
//!
//! ## Model
//!
//! A session opens a **transaction** (a short-lived git worktree cut from the
//! currently checked-out branch), writes accumulate there as plain file edits,
//! and closing it commits them as ONE commit, fast-forward merges that into the
//! branch and removes the worktree.
//!
//! **The transaction's name IS the session id**: no identifier to allocate, and
//! "one open transaction per session" follows from `session_id` being the
//! table's PRIMARY KEY.
//!
//! ⚠ **A dispatched subagent inherits its parent's `CLAUDE_CODE_SESSION_ID`
//! verbatim**, so it SHARES its parent's open transaction: a subagent's `begin`
//! checkpoints (commits and merges) the parent's in-flight work, and its `end`
//! closes the parent's transaction, with no signal to the parent that either
//! happened. No report says who opened a transaction: every `brain` invocation
//! is its own process, so a pid cannot tell a subagent from a later call by the
//! same session.
//!
//! `begin` doubles as checkpoint: if a transaction is already open for this
//! session it **closes it first** (commit and merge) and then opens a new one.
//! A no-op instead could silently grow one transaction without end. An explicit
//! `end` is only needed once, at session end.
//!
//! The write verbs (`add`/`update`/`delete`) take no transaction argument.
//! **No open transaction is an error, never an implicit begin**: otherwise a
//! write would land somewhere unmanaged.
//!
//! `add` errors if the path already exists; `update` and `delete` error if it
//! does not. The check is against the **worktree**, not `main`, so a file can
//! flip between add-able and update-only because a checkpoint happened in
//! between, and two sessions can both `add` the same new path; the collision is
//! resolved at close time by the retry below.
//!
//! ## Conflict retry
//!
//! **Last writer wins, deliberately**: all three write verbs are re-applied
//! mechanically on retry, `update` included.
//!
//! At close time the transaction's base is compared with the current tip of the
//! target branch (see "Target branch pinning").
//!
//! * **Base == target tip**: `git merge --ff-only` must succeed unless
//!   something is wrong with the checkout (dirty tree, hook, lock). If it fails,
//!   the tip is read again: unchanged means a real failure, surfaced verbatim
//!   (retrying would loop and then report the wrong cause); moved means a
//!   concurrent close landed between the check and the merge, which takes the
//!   replay path below.
//! * **Base != target tip**: `--ff-only` cannot succeed. A FRESH worktree and
//!   branch are cut under a new name from the current tip, and the
//!   transaction's own diff is replayed onto it (`git checkout <old-tip> --
//!   <paths>` for added and modified files, `git rm` for deleted ones), never a
//!   content-level 3-way merge. The OLD worktree and branch are discarded
//!   (best-effort) only after the replay is committed and the DB row points at
//!   it: destroying the only reference to the work before its replacement
//!   exists would turn a failed `worktree_add` into data loss. Bounded at
//!   `MAX_MERGE_ATTEMPTS`; a persistent race leaves the transaction open and
//!   inspectable, never retried forever or discarded silently.
//!
//! **Resuming after a failed close**: a close can fail after committing and
//! leave the row open. If the next call finds nothing new to stage,
//! `start_point_sha` (recorded at `begin`) tells three cases apart: (1) the
//! branch tip still equals it: the transaction never wrote anything, safe to
//! discard; (2) the tip moved and is not reachable from the target: the merge
//! never landed, so retry with that commit; (3) the tip moved and is reachable
//! from the target: the merge landed and only cleanup failed, so report
//! `committed: true`, because the write is already in `main`'s history.
//!
//! **`brain file abort`** is the way out when the row points at a worktree that
//! no longer resolves. It clears the row and best-effort prunes the worktree and
//! branch whatever state they are in.
//!
//! ## Target branch pinning
//!
//! `target_branch`, recorded at `begin`, is used for every merge and diff for
//! the rest of the transaction's life. Never re-derive it from whatever
//! `brain_root` has checked out: a plain `git merge` merges into the current
//! branch, so a switch mid-transaction would merge into the wrong one. If the
//! checkout has moved off `target_branch` by close time, close refuses with
//! `TargetBranchChanged`.
//!
//! ## Path safety
//!
//! An absolute path, a `..` component or a `.git` component is rejected
//! (`validate_relative_path`). Every component of the resolved path is checked
//! with `symlink_metadata`, and any symlink is rejected, dangling or not
//! (`reject_symlink_components`): `Path::exists()` reports `false` for a
//! dangling link, and `fs::write` through one creates the file at the link's
//! target. A path `git check-ignore` reports as ignored is rejected too: it
//! would be written but never staged, so it could never reach `main`. That
//! check cannot block deleting a committed file, because `git check-ignore`
//! skips tracked paths.
//!
//! This surface is callable by every session, so its blast radius should be the
//! repository it manages and nothing else.
//!
//! There is no session-end hook and no orphan sweeper.
//!
//! ## Worktree location
//!
//! Worktrees are cut under `<brain_root>/.worktrees/`, which `brain search`
//! skips, so an in-flight transaction is never indexed.

use crate::db::Database;
use crate::error::BrainError;
use rusqlite::OptionalExtension;
use serde::Serialize;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// Directory under the brain root where transaction worktrees are cut.
/// Already pruned by `search::SKIP_DIRS`.
const WORKTREE_SUBDIR: &str = ".worktrees";

/// Branch and worktree-directory name prefix, so a stray listing is
/// self-explanatory.
const BRANCH_PREFIX: &str = "file-tx-";

/// Max total merge attempts per close (initial + retries) before reporting
/// failure instead of looping on a persistent race. Collisions are expected to
/// be rare; this is not tuned against a measured rate.
const MAX_MERGE_ATTEMPTS: u32 = 3;

/// The `max_attempts` value `end` passes to `close_transaction` (tests inject
/// smaller ones to force exhaustion). Such a close creates retry attempts
/// `1..END_CLOSE_MAX_ATTEMPTS`, so `abort`'s branch sweep uses the same range.
/// One shared constant, so that a change at `end`'s call site cannot leave the
/// sweep covering too little with no signal.
const END_CLOSE_MAX_ATTEMPTS: u32 = MAX_MERGE_ATTEMPTS;

// ---------------------------------------------------------------------
// Session id
// ---------------------------------------------------------------------

/// Reads the session id from `CLAUDE_CODE_SESSION_ID`. There is deliberately no
/// CLI flag to override it: the transaction name IS the session id. Errors
/// rather than operating with no identity.
pub fn resolve_session_id() -> Result<String, BrainError> {
    let raw = std::env::var("CLAUDE_CODE_SESSION_ID").map_err(|_| BrainError::SessionIdMissing)?;
    validate_session_id(&raw)?;
    Ok(raw)
}

/// Like [`resolve_session_id`], but a missing or malformed session id is `None`
/// rather than an error. For `carrier write` and `carrier get`, where the id
/// only chooses between a session-recorded root and the cwd. `brain file` uses
/// the strict form, where a bad id must fail loudly. A malformed id can have no
/// recorded binding (`carrier root register --session-id` validates with the
/// same [`validate_session_id`]), so falling through to cwd hides nothing.
pub fn resolve_session_id_opt() -> Option<String> {
    resolve_session_id().ok()
}

/// The session id becomes part of both a filesystem path and a git ref name, so
/// reject anything that would make either meaningless or unsafe.
///
/// `pub` because `brain carrier root register --session-id` applies the same
/// rule before binding, so a value refused as `CLAUDE_CODE_SESSION_ID` is never
/// accepted as a binding key.
pub fn validate_session_id(id: &str) -> Result<(), BrainError> {
    if id.is_empty() || id.contains('/') || id.contains("..") || id.chars().any(char::is_whitespace)
    {
        return Err(BrainError::InvalidSessionId { id: id.to_string() });
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Transaction state (the `brain_file_transactions` row)
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct TransactionRow {
    pub session_id: String,
    pub worktree_path: String,
    pub start_point_sha: String,
    /// Kept apart from `start_point_sha` because the two answer different
    /// questions at close time; see `upsert_transaction`.
    pub worktree_base_sha: String,
    pub target_branch: String,
    pub opened_at: String,
    /// The message every commit of this transaction uses: the explicit `end`,
    /// an implicit checkpoint close by a later `begin`, and every retry replay.
    /// Stored at `begin` so that it is there however the transaction closes.
    pub commit_message: String,
}

fn get_transaction(
    conn: &rusqlite::Connection,
    session_id: &str,
) -> Result<Option<TransactionRow>, BrainError> {
    conn.query_row(
        "SELECT session_id, worktree_path, start_point_sha, worktree_base_sha, target_branch,
                opened_at, commit_message
         FROM brain_file_transactions WHERE session_id = ?1",
        [session_id],
        |row| {
            Ok(TransactionRow {
                session_id: row.get(0)?,
                worktree_path: row.get(1)?,
                start_point_sha: row.get(2)?,
                worktree_base_sha: row.get(3)?,
                target_branch: row.get(4)?,
                opened_at: row.get(5)?,
                commit_message: row.get(6)?,
            })
        },
    )
    .optional()
    .map_err(BrainError::from)
}

/// Upsert on `session_id` (PRIMARY KEY), so a second `begin` can never create a
/// second row (`begin` closes and deletes first; this is the second layer).
/// Also used mid-retry to point the row at the worktree that now holds the
/// transaction's committed state.
///
/// `start_point_sha` is written once, at `begin`: it answers "did this
/// transaction ever commit anything" (case 1 in `close_transaction`).
/// `worktree_base_sha` is rewritten to each retry's cut point: it answers "what
/// should `files_changed` be diffed against for the worktree the row points at
/// now" (case 3). Diffing a retry worktree against the original start would
/// report every unrelated change the target gained in between.
#[allow(
    clippy::too_many_arguments,
    reason = "six real, independent columns; a struct would only move the same count elsewhere"
)]
fn upsert_transaction(
    conn: &rusqlite::Connection,
    session_id: &str,
    worktree_path: &str,
    start_point_sha: &str,
    worktree_base_sha: &str,
    target_branch: &str,
    commit_message: &str,
) -> Result<(), BrainError> {
    conn.execute(
        "INSERT INTO brain_file_transactions
            (session_id, worktree_path, start_point_sha, worktree_base_sha, target_branch,
             commit_message)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(session_id) DO UPDATE SET
            worktree_path = excluded.worktree_path,
            start_point_sha = excluded.start_point_sha,
            worktree_base_sha = excluded.worktree_base_sha,
            target_branch = excluded.target_branch,
            commit_message = excluded.commit_message,
            opened_at = datetime('now')",
        rusqlite::params![
            session_id,
            worktree_path,
            start_point_sha,
            worktree_base_sha,
            target_branch,
            commit_message
        ],
    )?;
    Ok(())
}

fn delete_transaction(conn: &rusqlite::Connection, session_id: &str) -> Result<(), BrainError> {
    conn.execute(
        "DELETE FROM brain_file_transactions WHERE session_id = ?1",
        [session_id],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------
// git process helpers
// ---------------------------------------------------------------------

fn git(repo: &Path, args: &[&str]) -> Result<String, BrainError> {
    let output = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .map_err(|e| BrainError::GitError {
            command: format!("git {}", args.join(" ")),
            message: format!("failed to spawn: {e}"),
        })?;
    if !output.status.success() {
        return Err(BrainError::GitError {
            command: format!("git {} (in {})", args.join(" "), repo.display()),
            message: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// `git diff --cached --quiet` answers with its exit code (0 = no staged diff,
/// 1 = staged diff), so it cannot go through `git()`, which would report
/// "differences exist" as an error.
fn has_staged_changes(worktree: &Path) -> Result<bool, BrainError> {
    let status = Command::new("git")
        .current_dir(worktree)
        .args(["diff", "--cached", "--quiet"])
        .status()
        .map_err(|e| BrainError::GitError {
            command: "git diff --cached --quiet".to_string(),
            message: e.to_string(),
        })?;
    Ok(!status.success())
}

/// `git check-ignore` also answers with its exit code (0 = the path IS ignored,
/// 1 = not ignored).
fn is_gitignored(worktree: &Path, rel_path: &str) -> Result<bool, BrainError> {
    let status = Command::new("git")
        .current_dir(worktree)
        .args(["check-ignore", "-q", "--", rel_path])
        .status()
        .map_err(|e| BrainError::GitError {
            command: "git check-ignore".to_string(),
            message: e.to_string(),
        })?;
    Ok(status.success())
}

fn path_str(p: &Path) -> Result<&str, BrainError> {
    p.to_str().ok_or_else(|| BrainError::GitError {
        command: "path conversion".to_string(),
        message: format!("path is not valid UTF-8: {}", p.display()),
    })
}

fn worktree_path_for(brain_root: &Path, session_id: &str) -> PathBuf {
    brain_root
        .join(WORKTREE_SUBDIR)
        .join(format!("{BRANCH_PREFIX}{session_id}"))
}

fn branch_name(session_id: &str) -> String {
    format!("{BRANCH_PREFIX}{session_id}")
}

/// Name of both a retry attempt's worktree directory and its branch. They are
/// identical so `close_transaction` can recover the branch from the worktree
/// path's file name. `abort` does not trust that and asks git
/// (`branch_for_worktree`).
fn retry_name(session_id: &str, attempt: u32) -> String {
    format!("{BRANCH_PREFIX}{session_id}-retry{attempt}")
}

fn retry_worktree_path(brain_root: &Path, session_id: &str, attempt: u32) -> PathBuf {
    brain_root
        .join(WORKTREE_SUBDIR)
        .join(retry_name(session_id, attempt))
}

/// The branch checked out in `brain_root`'s primary worktree, or the literal
/// `"HEAD"` when detached. Never treat that as a branch name: `begin` rejects it
/// (`BrainError::DetachedHead`) and `close_transaction` takes `target` from the
/// row (see "Target branch pinning" in the module doc).
fn current_branch(brain_root: &Path) -> Result<String, BrainError> {
    git(brain_root, &["rev-parse", "--abbrev-ref", "HEAD"])
}

fn rev_parse(repo: &Path, rev: &str) -> Result<String, BrainError> {
    git(repo, &["rev-parse", rev])
}

/// The first thing `begin` does: confirm `root` is an existing git repository
/// before touching the transaction row or the filesystem. It is a sanity check,
/// NOT a check that `root` is any particular repository. It gives a named error
/// instead of an incidental git one a few calls later, and gives a library
/// caller the guarantee the CLI's root resolution gives.
fn ensure_git_repo(root: &Path) -> Result<(), BrainError> {
    git(root, &["rev-parse", "--git-dir"]).map(|_| ())
}

fn merge_base(repo: &Path, a: &str, b: &str) -> Result<String, BrainError> {
    git(repo, &["merge-base", a, b])
}

/// `-B`, not `-b`: branch names here are deterministic (session id, or session
/// id plus attempt), and `-b` fails if the branch exists, so any leftover branch
/// would block `brain file` for that session for good. `-B` resets it, which is
/// enough for a branch with no registered worktree.
///
/// `-B` still REFUSES a branch checked out in a REGISTERED worktree. That state
/// is reachable: close and retry cleanup discard the old worktree and then the
/// branch, ignoring errors, and `git branch -D` cannot delete a checked-out
/// branch, so if the first call fails the second does too, while `end` deletes
/// the row anyway. `abort` needs a row and `git worktree prune` only clears a
/// registration whose directory is gone. `begin`'s prologue handles it: at that
/// point there is no row for this session, so anything at its deterministic
/// path or branch name is an orphan and is force-removed.
fn worktree_add(
    brain_root: &Path,
    worktree: &Path,
    branch: &str,
    start_point: &str,
) -> Result<(), BrainError> {
    if let Some(parent) = worktree.parent() {
        std::fs::create_dir_all(parent).map_err(|e| BrainError::IoError {
            path: parent.display().to_string(),
            message: e.to_string(),
        })?;
    }
    git(
        brain_root,
        &[
            "worktree",
            "add",
            "-B",
            branch,
            path_str(worktree)?,
            start_point,
        ],
    )?;
    Ok(())
}

fn worktree_remove_force(brain_root: &Path, worktree: &Path) -> Result<(), BrainError> {
    git(
        brain_root,
        &["worktree", "remove", "--force", path_str(worktree)?],
    )?;
    Ok(())
}

fn branch_delete_force(brain_root: &Path, branch: &str) -> Result<(), BrainError> {
    git(brain_root, &["branch", "-D", branch])?;
    Ok(())
}

/// Asks git (`git worktree list --porcelain`) which branch is checked out at
/// `worktree`, instead of trusting that the directory name equals the branch
/// name. Used only by `abort`, which must cope with a state where that already
/// does not hold.
///
/// Compares CANONICALIZED paths: git reports symlink-resolved paths (on macOS
/// `/private/var/...` for `/var/...`), so a lexical comparison would never
/// match there.
fn branch_for_worktree(brain_root: &Path, worktree: &Path) -> Result<Option<String>, BrainError> {
    let target = worktree.canonicalize().map_err(|e| BrainError::IoError {
        path: worktree.display().to_string(),
        message: e.to_string(),
    })?;
    let list = git(brain_root, &["worktree", "list", "--porcelain"])?;
    let mut current_path: Option<PathBuf> = None;
    for line in list.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            current_path = Path::new(p).canonicalize().ok();
        } else if let Some(b) = line.strip_prefix("branch refs/heads/")
            && current_path.as_deref() == Some(target.as_path())
        {
            return Ok(Some(b.to_string()));
        }
    }
    Ok(None)
}

/// Stage everything in `worktree` and commit if anything is staged. `Ok(None)`
/// is not an error: nothing was written, or all of it is gitignored, or a prior
/// attempt already committed it. `close_transaction` tells those apart.
fn commit_all(worktree: &Path, message: &str) -> Result<Option<String>, BrainError> {
    git(worktree, &["add", "-A"])?;
    if !has_staged_changes(worktree)? {
        return Ok(None);
    }
    git(worktree, &["commit", "-m", message])?;
    let sha = git(worktree, &["rev-parse", "HEAD"])?;
    Ok(Some(sha))
}

#[derive(Debug, Clone)]
enum ChangeStatus {
    AddedOrModified,
    Deleted,
}

/// The paths this transaction touched: `worktree`'s HEAD against
/// `target_branch` (or a raw SHA) from their merge base (`target...HEAD`),
/// whatever else happened on the target since.
///
/// `-z` is load-bearing: without it git C-quotes a path containing non-ASCII,
/// backslash, quote, tab or newline bytes, and a later `git rm
/// --ignore-unmatch` on the quoted text exits 0 without touching the real file.
/// `--no-renames` keeps single-path A/M/D records; a rename record has two paths.
fn diff_against(
    worktree: &Path,
    target_branch: &str,
) -> Result<Vec<(ChangeStatus, String)>, BrainError> {
    let raw = git(
        worktree,
        &[
            "diff",
            "-z",
            "--no-renames",
            "--name-status",
            &format!("{target_branch}...HEAD"),
        ],
    )?;
    let mut fields = raw.split('\0').filter(|f| !f.is_empty());
    let mut out = Vec::new();
    while let Some(status) = fields.next() {
        let Some(path) = fields.next() else { break };
        let change = if status.starts_with('D') {
            ChangeStatus::Deleted
        } else {
            ChangeStatus::AddedOrModified
        };
        out.push((change, path.to_string()));
    }
    Ok(out)
}

/// Re-apply `changes` onto `new_worktree`, taking added and modified content
/// from `old_tip`. `old_tip` is a commit SHA, not a branch, because the branch
/// may already be gone while the commit stays reachable until GC. Both
/// operations pass `--` before paths, so a path starting with `-` is not read as
/// an option.
///
/// A deletion checks existence with `symlink_metadata` instead of using
/// `--ignore-unmatch`, which would also swallow a path that failed to match.
fn replay_changes(
    new_worktree: &Path,
    old_tip: &str,
    changes: &[(ChangeStatus, String)],
) -> Result<(), BrainError> {
    let added_or_modified: Vec<&str> = changes
        .iter()
        .filter(|(c, _)| matches!(c, ChangeStatus::AddedOrModified))
        .map(|(_, p)| p.as_str())
        .collect();
    if !added_or_modified.is_empty() {
        let mut args: Vec<&str> = vec!["checkout", old_tip, "--"];
        args.extend(added_or_modified);
        git(new_worktree, &args)?;
    }
    for (status, path) in changes {
        if matches!(status, ChangeStatus::Deleted) {
            let full = new_worktree.join(path);
            if full.symlink_metadata().is_ok() {
                git(new_worktree, &["rm", "-f", "--", path])?;
            }
            // else: already absent in the new base — the deletion is
            // already satisfied, nothing to do.
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Close (shared by `end` and `begin`'s implicit close)
// ---------------------------------------------------------------------

#[derive(Debug)]
struct CloseOutcome {
    committed: bool,
    merge_commit_sha: Option<String>,
    retried: bool,
    files_changed: Vec<String>,
}

/// Commit the transaction's accumulated writes and land them on
/// `row.target_branch`. On any error, the row is left exactly where this
/// call last put it (its own initial `worktree_path`, or a retry worktree
/// this call already confirmed holds a real, committed replay) — the
/// caller (`end`) propagates the error WITHOUT deleting the row, so a
/// transaction that cannot be closed stays open and inspectable rather
/// than being silently discarded.
fn close_transaction(
    db: &Database,
    brain_root: &Path,
    row: &TransactionRow,
    max_attempts: u32,
) -> Result<CloseOutcome, BrainError> {
    let session_id = row.session_id.as_str();
    let start_point_sha = row.start_point_sha.as_str();
    let worktree_base_sha = row.worktree_base_sha.as_str();
    let target = row.target_branch.as_str();

    let mut worktree = PathBuf::from(&row.worktree_path);
    let mut branch = worktree
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .ok_or_else(|| BrainError::GitError {
            command: "resolve branch from worktree path".to_string(),
            message: format!("worktree path has no file name: {}", worktree.display()),
        })?;

    // The message captured at `begin`, used for the `--ff-only` merge below and
    // for every retry replay's commit.
    let commit_message = row.commit_message.as_str();

    // Refuse to act against the wrong branch before anything else (see "Target
    // branch pinning" in the module doc).
    let actual = current_branch(brain_root)?;
    if actual != target {
        return Err(BrainError::TargetBranchChanged {
            session_id: session_id.to_string(),
            expected: target.to_string(),
            actual,
        });
    }

    // Probe existence first: otherwise a missing worktree surfaces as a raw
    // `GIT_ERROR` from a failed spawn, with nothing saying that
    // `brain file abort` is the way out.
    if !worktree.is_dir() {
        return Err(BrainError::WorktreeUnavailable {
            session_id: session_id.to_string(),
            worktree_path: worktree.display().to_string(),
        });
    }

    if commit_all(&worktree, commit_message)?.is_none() {
        // Nothing new got staged. Tell the three cases apart using
        // `start_point_sha` and `target` (module doc, "Resuming after a failed
        // close").
        let branch_tip = rev_parse(&worktree, "HEAD")?;

        if branch_tip == start_point_sha {
            // Case 1: this transaction never wrote anything, ever.
            worktree_remove_force(brain_root, &worktree)?;
            branch_delete_force(brain_root, &branch)?;
            return Ok(CloseOutcome {
                committed: false,
                merge_commit_sha: None,
                retried: false,
                files_changed: vec![],
            });
        }

        let already_merged = merge_base(brain_root, target, &branch_tip)? == branch_tip;
        if already_merged {
            // Case 3: an earlier attempt's merge landed and only its cleanup
            // failed. Report that: the write is already in `target`'s history.
            let target_tip = rev_parse(brain_root, target)?;
            // `worktree_base_sha`, not `start_point_sha`: this worktree may be a
            // retry cut from a later point (see `upsert_transaction`).
            let files_changed = diff_against(&worktree, worktree_base_sha)?
                .into_iter()
                .map(|(_, p)| p)
                .collect();
            let _ = worktree_remove_force(brain_root, &worktree);
            let _ = branch_delete_force(brain_root, &branch);
            return Ok(CloseOutcome {
                committed: true,
                merge_commit_sha: Some(target_tip),
                retried: false,
                files_changed,
            });
        }
        // Case 2: committed but not yet merged — fall through into the
        // retry loop below to resume against `branch_tip`.
    }

    let mut retried = false;
    let mut attempt: u32 = 0;

    loop {
        attempt += 1;

        let actual = current_branch(brain_root)?;
        if actual != target {
            return Err(BrainError::TargetBranchChanged {
                session_id: session_id.to_string(),
                expected: target.to_string(),
                actual,
            });
        }

        let target_tip = rev_parse(brain_root, target)?;
        let base = merge_base(brain_root, target, &branch)?;
        let changes = diff_against(&worktree, target)?;

        if base == target_tip {
            match git(brain_root, &["merge", "--ff-only", &branch]) {
                Ok(_) => {
                    let merge_sha = rev_parse(brain_root, target)?;
                    worktree_remove_force(brain_root, &worktree)?;
                    branch_delete_force(brain_root, &branch)?;
                    return Ok(CloseOutcome {
                        committed: true,
                        merge_commit_sha: Some(merge_sha),
                        retried,
                        files_changed: changes.into_iter().map(|(_, p)| p).collect(),
                    });
                }
                Err(e) => {
                    // Did the target move between the snapshot above and this
                    // attempt (a concurrent close), or is this a real problem
                    // (dirty checkout, hook, lock)? Only the former falls
                    // through to the replay path below.
                    let fresh_tip = rev_parse(brain_root, target)?;
                    if fresh_tip == target_tip {
                        return Err(e);
                    }
                    // else: target moved — fall through, same handling as
                    // `base != target_tip` below.
                }
            }
        }

        if attempt >= max_attempts {
            return Err(BrainError::MergeFailed {
                session_id: session_id.to_string(),
                message: format!(
                    "target branch '{target}' moved on every one of {max_attempts} \
                     attempts; transaction left open in worktree {} for a later retry",
                    worktree.display()
                ),
            });
        }

        // Target moved. Replay this transaction's own diff onto a fresh
        // worktree and branch under a new name (never a content-level 3-way
        // merge), and discard the old ones only once the new one holds a
        // committed replay, so a failed `worktree_add` loses nothing.
        retried = true;
        let old_tip = rev_parse(&worktree, "HEAD")?;
        let old_worktree = worktree.clone();
        let old_branch = branch.clone();
        let new_branch = retry_name(session_id, attempt);
        let new_worktree = retry_worktree_path(brain_root, session_id, attempt);

        // Same cleanup as `begin`'s prologue: the row does not point at
        // `new_worktree` until the upsert below, so anything already at this
        // deterministic retry path or branch name is an orphan. Without this, a
        // directory left registered there makes every later close fail the same
        // way, because `begin` only cleans the primary path.
        let _ = git(brain_root, &["worktree", "prune"]);
        if new_worktree.exists() {
            let _ = worktree_remove_force(brain_root, &new_worktree);
        }

        worktree_add(brain_root, &new_worktree, &new_branch, target)?;
        replay_changes(&new_worktree, &old_tip, &changes)?;
        commit_all(&new_worktree, commit_message)?;

        // The replay is committed on the new worktree BEFORE the row moves or
        // the old worktree is touched, so a failure up to here changes nothing.
        // `worktree_base_sha` becomes `target`; `start_point_sha` is passed
        // through unchanged (see `upsert_transaction`).
        upsert_transaction(
            &db.conn,
            session_id,
            path_str(&new_worktree)?,
            start_point_sha,
            target,
            target,
            commit_message,
        )?;

        // Best-effort from here: the row points at the complete new worktree, so
        // failing to remove the old one only leaves a harmless orphan.
        let _ = worktree_remove_force(brain_root, &old_worktree);
        let _ = branch_delete_force(brain_root, &old_branch);

        worktree = new_worktree;
        branch = new_branch;
    }
}

// ---------------------------------------------------------------------
// Public reports
// ---------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct EndReport {
    pub session_id: String,
    /// `false` only when the transaction closed with nothing written — an
    /// honest no-op, not a fabricated empty commit.
    pub committed: bool,
    pub merge_commit_sha: Option<String>,
    /// `true` if the target branch moved during close and the mechanical
    /// replay path ran at least once.
    pub retried: bool,
    pub files_changed: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct BeginReport {
    pub session_id: String,
    pub worktree_path: String,
    /// `Some(..)` when a previously open transaction for this session was
    /// closed before the new one was opened.
    pub implicit_close: Option<EndReport>,
}

#[derive(Debug, Serialize)]
pub struct WriteReport {
    pub session_id: String,
    pub path: String,
    pub operation: &'static str,
}

#[derive(Debug, Serialize)]
pub struct AbortReport {
    pub session_id: String,
    pub worktree_path: String,
}

// ---------------------------------------------------------------------
// begin / end
// ---------------------------------------------------------------------

pub fn end(db: &Database, brain_root: &Path, session_id: &str) -> Result<EndReport, BrainError> {
    let row =
        get_transaction(&db.conn, session_id)?.ok_or_else(|| BrainError::NoOpenTransaction {
            session_id: session_id.to_string(),
        })?;

    // Propagates on failure WITHOUT deleting the row (see `close_transaction`).
    // `END_CLOSE_MAX_ATTEMPTS`, because `abort`'s branch sweep depends on it.
    let outcome = close_transaction(db, brain_root, &row, END_CLOSE_MAX_ATTEMPTS)?;

    delete_transaction(&db.conn, session_id)?;

    Ok(EndReport {
        session_id: session_id.to_string(),
        committed: outcome.committed,
        merge_commit_sha: outcome.merge_commit_sha,
        retried: outcome.retried,
        files_changed: outcome.files_changed,
    })
}

pub fn begin(
    db: &Database,
    brain_root: &Path,
    session_id: &str,
    commit_message: &str,
) -> Result<BeginReport, BrainError> {
    // Refuse before anything else, including the implicit close below, which
    // would otherwise act on a misconfigured root with a row left by a correctly
    // configured call and fail confusingly inside `close_transaction`.
    ensure_git_repo(brain_root)?;

    let implicit_close = if get_transaction(&db.conn, session_id)?.is_some() {
        Some(end(db, brain_root, session_id)?)
    } else {
        None
    };

    let branch = branch_name(session_id);
    let worktree = worktree_path_for(brain_root, session_id);
    let target = current_branch(brain_root)?;
    if target == "HEAD" {
        return Err(BrainError::DetachedHead);
    }
    let start_point_sha = rev_parse(brain_root, &target)?;

    // There is no row for this session here, and only a row makes a worktree or
    // branch live, so anything still at `worktree` or `branch` is an orphan and
    // removing it cannot discard work. `prune` clears a registration whose
    // directory is gone; a directory still present (failed cleanup) needs the
    // forced removal below before `-B` can proceed.
    let _ = git(brain_root, &["worktree", "prune"]);
    if worktree.exists() {
        let _ = worktree_remove_force(brain_root, &worktree);
    }

    worktree_add(brain_root, &worktree, &branch, &target)?;
    upsert_transaction(
        &db.conn,
        session_id,
        path_str(&worktree)?,
        &start_point_sha,
        &start_point_sha,
        &target,
        commit_message,
    )?;

    Ok(BeginReport {
        session_id: session_id.to_string(),
        worktree_path: worktree.display().to_string(),
        implicit_close,
    })
}

/// Last-resort recovery for a row that points at a worktree that no longer
/// resolves (a retry's `worktree_add` failed, or cleanup after a merge did).
/// Clears the row and best-effort removes the worktree and branch in whatever
/// state they are: no cleanup failure may block the command whose job is
/// getting unstuck.
pub fn abort(
    db: &Database,
    brain_root: &Path,
    session_id: &str,
) -> Result<AbortReport, BrainError> {
    let row =
        get_transaction(&db.conn, session_id)?.ok_or_else(|| BrainError::NoOpenTransaction {
            session_id: session_id.to_string(),
        })?;
    let worktree = PathBuf::from(&row.worktree_path);

    if let Ok(Some(branch)) = branch_for_worktree(brain_root, &worktree) {
        let _ = worktree_remove_force(brain_root, &worktree);
        let _ = branch_delete_force(brain_root, &branch);
    }
    let _ = git(brain_root, &["worktree", "prune"]);

    // Every branch name this module can create for this session is
    // deterministic, so delete them all, whatever `row.worktree_path` points at;
    // this covers failures across several retries. `END_CLOSE_MAX_ATTEMPTS`:
    // the range must match what `end` passes to `close_transaction`.
    let _ = branch_delete_force(brain_root, &branch_name(session_id));
    for attempt in 1..END_CLOSE_MAX_ATTEMPTS {
        let _ = branch_delete_force(brain_root, &retry_name(session_id, attempt));
    }

    delete_transaction(&db.conn, session_id)?;

    Ok(AbortReport {
        session_id: session_id.to_string(),
        worktree_path: row.worktree_path,
    })
}

// ---------------------------------------------------------------------
// add / update / delete
// ---------------------------------------------------------------------

/// A `.` component is tolerated (harmless); anything that could reach
/// outside the worktree or into its git internals is rejected outright.
/// Symlink and gitignore defenses live in `resolve_write_path`, which runs
/// after this.
fn validate_relative_path(rel_path: &str) -> Result<(), BrainError> {
    if rel_path.is_empty() {
        return Err(BrainError::PathEscapesRoot {
            path: rel_path.to_string(),
        });
    }
    let p = Path::new(rel_path);
    if p.is_absolute() {
        return Err(BrainError::PathEscapesRoot {
            path: rel_path.to_string(),
        });
    }
    for component in p.components() {
        match component {
            Component::Normal(part) if part == ".git" => {
                return Err(BrainError::PathEscapesRoot {
                    path: rel_path.to_string(),
                });
            }
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(BrainError::PathEscapesRoot {
                    path: rel_path.to_string(),
                });
            }
        }
    }
    Ok(())
}

/// Rejects if ANY component of `worktree.join(rel_path)` that exists is a
/// symlink, dangling or not. `symlink_metadata` does not follow links, so a
/// dangling one is caught; `Path::exists()` reports `false` for it, and
/// `fs::write` through it creates the file at the link's target.
fn reject_symlink_components(worktree: &Path, rel_path: &str) -> Result<(), BrainError> {
    let mut current = worktree.to_path_buf();
    for component in Path::new(rel_path).components() {
        current.push(component);
        if current
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return Err(BrainError::PathEscapesRoot {
                path: rel_path.to_string(),
            });
        }
    }
    Ok(())
}

/// `symlink_metadata`, not `exists()`, as in `reject_symlink_components`; a
/// second, independent layer. A dangling link is then returned as the existing
/// ancestor, and `.canonicalize()` on it fails instead of succeeding against an
/// in-worktree parent.
fn first_existing_ancestor(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    loop {
        if current.symlink_metadata().is_ok() {
            return current;
        }
        match current.parent() {
            Some(parent) => current = parent.to_path_buf(),
            None => return current,
        }
    }
}

fn resolve_write_path(
    db: &Database,
    brain_root: &Path,
    session_id: &str,
    rel_path: &str,
) -> Result<PathBuf, BrainError> {
    let row =
        get_transaction(&db.conn, session_id)?.ok_or_else(|| BrainError::NoOpenTransaction {
            session_id: session_id.to_string(),
        })?;
    validate_relative_path(rel_path)?;

    let worktree = PathBuf::from(&row.worktree_path);

    // Defence in depth: confirm the row's worktree is one this `brain_root`
    // manages before writing into it. A lexical consistency check, not the
    // symlink-escape defence: that is `reject_symlink_components` and the
    // ancestor canonicalisation below, which guard the caller's `rel_path`.
    let expected_prefix = brain_root.join(WORKTREE_SUBDIR);
    if !worktree.starts_with(&expected_prefix) {
        return Err(BrainError::PathEscapesRoot {
            path: row.worktree_path.clone(),
        });
    }

    reject_symlink_components(&worktree, rel_path)?;

    let worktree_canon = worktree.canonicalize().map_err(|e| BrainError::IoError {
        path: worktree.display().to_string(),
        message: e.to_string(),
    })?;

    let candidate = worktree.join(rel_path);
    let existing_ancestor = first_existing_ancestor(&candidate);
    let ancestor_canon = existing_ancestor
        .canonicalize()
        .map_err(|e| BrainError::IoError {
            path: existing_ancestor.display().to_string(),
            message: e.to_string(),
        })?;
    if !ancestor_canon.starts_with(&worktree_canon) {
        return Err(BrainError::PathEscapesRoot {
            path: rel_path.to_string(),
        });
    }

    // Shared by add, update and delete: `git check-ignore` without `--no-index`
    // skips tracked paths, so this can only fire for an untracked one (a new
    // file, or one added earlier in this transaction), never block deleting a
    // committed file.
    if is_gitignored(&worktree, rel_path)? {
        return Err(BrainError::PathIgnored {
            path: rel_path.to_string(),
        });
    }

    Ok(candidate)
}

fn write_file(path: &Path, content: &str) -> Result<(), BrainError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| BrainError::IoError {
            path: parent.display().to_string(),
            message: e.to_string(),
        })?;
    }
    std::fs::write(path, content).map_err(|e| BrainError::IoError {
        path: path.display().to_string(),
        message: e.to_string(),
    })
}

pub fn add(
    db: &Database,
    brain_root: &Path,
    session_id: &str,
    rel_path: &str,
    content: &str,
) -> Result<WriteReport, BrainError> {
    let full = resolve_write_path(db, brain_root, session_id, rel_path)?;
    if full.symlink_metadata().is_ok() {
        return Err(BrainError::AlreadyExists {
            path: rel_path.to_string(),
        });
    }
    write_file(&full, content)?;
    Ok(WriteReport {
        session_id: session_id.to_string(),
        path: rel_path.to_string(),
        operation: "add",
    })
}

pub fn update(
    db: &Database,
    brain_root: &Path,
    session_id: &str,
    rel_path: &str,
    content: &str,
) -> Result<WriteReport, BrainError> {
    let full = resolve_write_path(db, brain_root, session_id, rel_path)?;
    if full.symlink_metadata().is_err() {
        return Err(BrainError::FileNotFound {
            path: rel_path.to_string(),
        });
    }
    write_file(&full, content)?;
    Ok(WriteReport {
        session_id: session_id.to_string(),
        path: rel_path.to_string(),
        operation: "update",
    })
}

pub fn delete(
    db: &Database,
    brain_root: &Path,
    session_id: &str,
    rel_path: &str,
) -> Result<WriteReport, BrainError> {
    let full = resolve_write_path(db, brain_root, session_id, rel_path)?;
    if full.symlink_metadata().is_err() {
        return Err(BrainError::FileNotFound {
            path: rel_path.to_string(),
        });
    }
    std::fs::remove_file(&full).map_err(|e| BrainError::IoError {
        path: full.display().to_string(),
        message: e.to_string(),
    })?;
    Ok(WriteReport {
        session_id: session_id.to_string(),
        path: rel_path.to_string(),
        operation: "delete",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;

    /// Builds a throwaway git repo — NEVER touches the real content repository. Every
    /// test in this module operates entirely inside a `tempfile::tempdir()`
    /// that is destroyed on drop. `commit.gpgsign=false` is set repo-local
    /// so a global signing config cannot hang the suite; `user.email` /
    /// `user.name` are required for `git commit` to succeed at all.
    fn init_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let status = StdCommand::new("git")
                .current_dir(dir.path())
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.path().join("README.md"), "seed\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "seed"]);
        dir
    }

    fn migrated_db() -> Database {
        let db = Database::in_memory().unwrap();
        crate::schema_test::create_tables(&db, &["brain_file_transactions"]);
        db
    }

    // ------------------------------------------------------------------
    // Transaction state primitives
    // ------------------------------------------------------------------

    #[test]
    fn t4_open_read_back_and_close() {
        let db = migrated_db();
        upsert_transaction(
            &db.conn,
            "s1",
            "/tmp/wt-s1",
            "abc123",
            "abc123",
            "main",
            "test commit message",
        )
        .unwrap();

        let row = get_transaction(&db.conn, "s1")
            .unwrap()
            .expect("row must exist");
        assert_eq!(row.session_id, "s1");
        assert_eq!(row.worktree_path, "/tmp/wt-s1");
        assert_eq!(row.start_point_sha, "abc123");
        assert_eq!(row.worktree_base_sha, "abc123");
        assert_eq!(row.target_branch, "main");
        assert_eq!(row.commit_message, "test commit message");

        delete_transaction(&db.conn, "s1").unwrap();
        assert!(get_transaction(&db.conn, "s1").unwrap().is_none());
    }

    #[test]
    fn t4_second_begin_for_same_session_does_not_create_a_second_row() {
        let db = migrated_db();
        upsert_transaction(
            &db.conn,
            "s1",
            "/tmp/wt-a",
            "abc123",
            "abc123",
            "main",
            "first message",
        )
        .unwrap();
        upsert_transaction(
            &db.conn,
            "s1",
            "/tmp/wt-b",
            "def456",
            "def456",
            "main",
            "second message",
        )
        .unwrap();

        let count: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM brain_file_transactions WHERE session_id = 's1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "must be exactly one row for session s1");

        let row = get_transaction(&db.conn, "s1").unwrap().unwrap();
        assert_eq!(row.worktree_path, "/tmp/wt-b", "second write must win");
        assert_eq!(row.commit_message, "second message");
    }

    // ------------------------------------------------------------------
    // Safety net: every integration point below must stay inside a
    // sandboxed temp repo. A positive control, not an assumption.
    // ------------------------------------------------------------------

    fn assert_sandboxed(worktree_path: &str, repo: &tempfile::TempDir) {
        let repo_canon = repo.path().canonicalize().unwrap();
        let wt = Path::new(worktree_path).canonicalize().unwrap();
        assert!(
            wt.starts_with(&repo_canon),
            "worktree path {worktree_path} must be inside the sandboxed temp repo {}",
            repo.path().display()
        );
    }

    // ------------------------------------------------------------------
    // `begin` refuses a root that is not a git repository, however the caller
    // obtained it.
    // ------------------------------------------------------------------

    #[test]
    fn begin_refuses_when_brain_root_is_not_a_git_repository() {
        let db = migrated_db();
        let not_a_repo = tempfile::tempdir().unwrap();
        std::fs::write(not_a_repo.path().join("README.md"), "not a repo\n").unwrap();

        let result = begin(
            &db,
            not_a_repo.path(),
            "s-not-a-repo",
            "test commit message",
        );
        assert!(
            result.is_err(),
            "begin must refuse a root with no .git at all"
        );
        assert!(
            !not_a_repo.path().join(".worktrees").exists(),
            "no worktree may be cut when the root isn't a git repository"
        );
    }

    // ------------------------------------------------------------------
    // begin / end
    // ------------------------------------------------------------------

    #[test]
    fn t5_begin_twice_with_a_write_between_produces_one_commit_one_open_transaction_one_worktree() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t5-write";

        let first = begin(&db, repo.path(), session, "test commit message").unwrap();
        assert_sandboxed(&first.worktree_path, &repo);
        assert!(first.implicit_close.is_none());

        add(&db, repo.path(), session, "note.md", "hello\n").unwrap();

        let second = begin(&db, repo.path(), session, "test commit message").unwrap();
        let close = second
            .implicit_close
            .expect("second begin must implicitly close the first");
        assert!(
            close.committed,
            "the write between begins must produce a commit"
        );
        assert_eq!(close.files_changed, vec!["note.md".to_string()]);

        // Exactly one open transaction row, naming the SECOND worktree.
        let row = get_transaction(&db.conn, session)
            .unwrap()
            .expect("row must exist");
        assert_eq!(row.worktree_path, second.worktree_path);

        // Exactly one worktree registered with git (plus the primary checkout).
        let list = git(repo.path(), &["worktree", "list", "--porcelain"]).unwrap();
        let worktree_count = list.lines().filter(|l| l.starts_with("worktree ")).count();
        assert_eq!(
            worktree_count, 2,
            "primary checkout + exactly one transaction worktree"
        );

        // main advanced by exactly the one commit from the write.
        let log = git(repo.path(), &["log", "--oneline", "main"]).unwrap();
        assert_eq!(
            log.lines().count(),
            2,
            "seed commit + one transaction commit"
        );
    }

    /// With nothing written between two `begin`s there is no commit at all: no
    /// empty commit is fabricated.
    #[test]
    fn t5_begin_twice_with_no_write_between_produces_zero_commits() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t5-empty";

        begin(&db, repo.path(), session, "test commit message").unwrap();
        let second = begin(&db, repo.path(), session, "test commit message").unwrap();
        let close = second
            .implicit_close
            .expect("second begin must still attempt an implicit close");
        assert!(!close.committed, "no write happened; nothing to commit");

        let row = get_transaction(&db.conn, session)
            .unwrap()
            .expect("row must exist");
        assert_eq!(row.worktree_path, second.worktree_path);

        let list = git(repo.path(), &["worktree", "list", "--porcelain"]).unwrap();
        let worktree_count = list.lines().filter(|l| l.starts_with("worktree ")).count();
        assert_eq!(
            worktree_count, 2,
            "primary checkout + exactly one transaction worktree"
        );

        let log = git(repo.path(), &["log", "--oneline", "main"]).unwrap();
        assert_eq!(
            log.lines().count(),
            1,
            "only the seed commit; no empty commit fabricated"
        );
    }

    #[test]
    fn t5_end_leaves_zero_worktrees_and_zero_rows() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t5-end";

        begin(&db, repo.path(), session, "test commit message").unwrap();
        add(&db, repo.path(), session, "note.md", "hello\n").unwrap();
        let report = end(&db, repo.path(), session).unwrap();
        assert!(report.committed);

        assert!(get_transaction(&db.conn, session).unwrap().is_none());
        let list = git(repo.path(), &["worktree", "list", "--porcelain"]).unwrap();
        let worktree_count = list.lines().filter(|l| l.starts_with("worktree ")).count();
        assert_eq!(worktree_count, 1, "only the primary checkout remains");

        assert!(
            repo.path().join("note.md").exists(),
            "the write must be in main after end"
        );
    }

    /// An `end` that fails after committing (here a dirty primary checkout
    /// blocks `--ff-only`) must not be discarded on resume: finding nothing new
    /// to stage does not mean the transaction never wrote anything.
    #[test]
    fn end_resumes_after_an_apparatus_failure_instead_of_discarding_committed_work() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "resume-after-apparatus-failure";

        begin(&db, repo.path(), session, "test commit message").unwrap();
        add(
            &db,
            repo.path(),
            session,
            "shared.md",
            "from the transaction\n",
        )
        .unwrap();

        // Manufacture an APPARATUS failure (not a content race): an
        // UNTRACKED file already sitting at the same path in the primary
        // checkout blocks the fast-forward's checkout step, even though
        // `base == target_tip` and a bare fast-forward is structurally
        // possible.
        std::fs::write(repo.path().join("shared.md"), "untracked collision\n").unwrap();

        let first = end(&db, repo.path(), session);
        assert!(
            first.is_err(),
            "setup check: the untracked-file collision must block the first close"
        );
        assert!(
            get_transaction(&db.conn, session).unwrap().is_some(),
            "the transaction must still be open — not silently discarded"
        );

        // Fix the apparatus problem (remove the colliding untracked file)
        // and resume.
        std::fs::remove_file(repo.path().join("shared.md")).unwrap();

        let second = end(&db, repo.path(), session).unwrap();
        assert!(
            second.committed,
            "resume must land the ALREADY-COMMITTED work, not report a no-op"
        );

        let content = std::fs::read_to_string(repo.path().join("shared.md")).unwrap();
        assert_eq!(
            content, "from the transaction\n",
            "the committed-but-not-yet-merged content must survive the resume"
        );
        assert!(get_transaction(&db.conn, session).unwrap().is_none());
    }

    /// Case 3 of the resume split: the merge already landed but cleanup failed,
    /// so a resumed `end` must report `committed: true`. Built by hand against
    /// `close_transaction`: commit and fast-forward as a successful close would,
    /// leaving worktree, branch and row in place.
    #[test]
    fn end_resume_after_merge_already_landed_reports_committed_true() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "resume-after-merge-landed";

        begin(&db, repo.path(), session, "test commit message").unwrap();
        add(&db, repo.path(), session, "shared.md", "landed\n").unwrap();

        let row = get_transaction(&db.conn, session).unwrap().unwrap();
        let worktree = PathBuf::from(&row.worktree_path);
        let branch = branch_name(session);

        // Simulate a close whose merge succeeded but whose cleanup did
        // not run: commit the worktree and fast-forward main by hand,
        // WITHOUT removing the worktree or branch or clearing the row.
        git(&worktree, &["add", "-A"]).unwrap();
        git(&worktree, &["commit", "-q", "-m", "landed"]).unwrap();
        git(repo.path(), &["merge", "--ff-only", &branch]).unwrap();
        assert!(
            repo.path().join("shared.md").exists(),
            "setup check: the merge must have actually landed on main"
        );

        let outcome = close_transaction(&db, repo.path(), &row, END_CLOSE_MAX_ATTEMPTS).unwrap();
        assert!(
            outcome.committed,
            "an already-landed merge must report committed: true, not a false-negative no-op"
        );
        assert_eq!(outcome.files_changed, vec!["shared.md".to_string()]);
    }

    /// Case 3 on a retry worktree: `files_changed` must be diffed from the
    /// retry's own cut point, not `start_point_sha`, or it takes in unrelated
    /// changes the target gained. Reachable when the retry loop's removal of the
    /// old worktree fails after the merge (it uses `?`), leaving the row on the
    /// already-merged retry worktree. The state is built by hand, with
    /// `worktree_base_sha` set as the retry loop sets it.
    #[test]
    fn end_resume_after_retry_already_merged_reports_only_this_transactions_own_files() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "resume-after-retry-merged";

        let start_point_sha = rev_parse(repo.path(), "main").unwrap();

        // A different session's write, landing on target while this
        // transaction was still open. Must NOT appear in files_changed.
        std::fs::write(repo.path().join("other.md"), "unrelated\n").unwrap();
        git(repo.path(), &["add", "-A"]).unwrap();
        git(
            repo.path(),
            &["commit", "-q", "-m", "unrelated concurrent write"],
        )
        .unwrap();
        let retry_cut_point = rev_parse(repo.path(), "main").unwrap();
        assert_ne!(
            retry_cut_point, start_point_sha,
            "setup check: target must have moved past the original start point"
        );

        // The retry loop's own replay, done by hand: a fresh worktree cut
        // from the NEW target tip, holding only this transaction's write.
        let retry_branch = format!("{}-retry1", branch_name(session));
        let retry_worktree = repo.path().join(".worktrees").join(&retry_branch);
        worktree_add(
            repo.path(),
            &retry_worktree,
            &retry_branch,
            &retry_cut_point,
        )
        .unwrap();
        std::fs::write(retry_worktree.join("mine.md"), "this transaction's write\n").unwrap();
        commit_all(&retry_worktree, "brain file tx: retry replay").unwrap();

        // Merge succeeds; cleanup does not run. Point the row at the retry
        // worktree with `worktree_base_sha` = the retry's own cut point,
        // `start_point_sha` left at its ORIGINAL, unchanged value.
        git(repo.path(), &["merge", "--ff-only", &retry_branch]).unwrap();
        upsert_transaction(
            &db.conn,
            session,
            path_str(&retry_worktree).unwrap(),
            &start_point_sha,
            &retry_cut_point,
            "main",
            "brain file tx: retry replay",
        )
        .unwrap();

        let row = get_transaction(&db.conn, session).unwrap().unwrap();
        let outcome = close_transaction(&db, repo.path(), &row, END_CLOSE_MAX_ATTEMPTS).unwrap();

        assert!(outcome.committed, "the retry's merge already landed");
        assert_eq!(
            outcome.files_changed,
            vec!["mine.md".to_string()],
            "files_changed must be this transaction's OWN diff from its \
             retry's own cut point, not everything target gained since the \
             transaction's original start"
        );
    }

    #[test]
    fn merge_failed_after_exhausting_attempts_leaves_row_and_worktree_intact() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "exhaust-retries";

        begin(&db, repo.path(), session, "test commit message").unwrap();
        add(&db, repo.path(), session, "shared.md", "from tx\n").unwrap();

        // Target moved relative to the transaction's start point.
        std::fs::write(repo.path().join("shared.md"), "from main\n").unwrap();
        git(repo.path(), &["add", "-A"]).unwrap();
        git(repo.path(), &["commit", "-q", "-m", "concurrent"]).unwrap();

        let row = get_transaction(&db.conn, session).unwrap().unwrap();
        let worktree_before = row.worktree_path.clone();

        // max_attempts=1: the loop's exhaustion check fires on attempt 1,
        // before any replay runs — this is what makes the "row and
        // worktree survive exhaustion" contract testable deterministically
        // without needing to inject a real race on every single attempt.
        let result = close_transaction(&db, repo.path(), &row, 1);
        assert!(result.is_err());
        assert!(matches!(
            result.unwrap_err(),
            BrainError::MergeFailed { .. }
        ));

        let row_after = get_transaction(&db.conn, session)
            .unwrap()
            .expect("row must survive exhaustion");
        assert_eq!(row_after.worktree_path, worktree_before);
        assert!(
            Path::new(&worktree_before).exists(),
            "worktree must survive exhaustion"
        );
    }

    #[test]
    fn close_refuses_when_primary_checkout_switched_branches() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "branch-switch";

        begin(&db, repo.path(), session, "test commit message").unwrap();
        add(&db, repo.path(), session, "note.md", "x\n").unwrap();

        git(repo.path(), &["checkout", "-q", "-b", "other"]).unwrap();

        let err = end(&db, repo.path(), session).unwrap_err();
        assert!(matches!(err, BrainError::TargetBranchChanged { .. }));

        // The transaction must still be open — refusing is not discarding.
        assert!(get_transaction(&db.conn, session).unwrap().is_some());
    }

    #[test]
    fn begin_rejects_detached_head() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "detached";

        let seed_sha = git(repo.path(), &["rev-parse", "main"]).unwrap();
        git(repo.path(), &["checkout", "-q", &seed_sha]).unwrap();

        let err = begin(&db, repo.path(), session, "test commit message").unwrap_err();
        assert!(matches!(err, BrainError::DetachedHead));
        assert!(get_transaction(&db.conn, session).unwrap().is_none());
    }

    // ------------------------------------------------------------------
    // brain file abort
    // ------------------------------------------------------------------

    #[test]
    fn abort_clears_row_and_prunes_worktree_even_with_uncommitted_writes() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "abort-me";

        let begin_report = begin(&db, repo.path(), session, "test commit message").unwrap();
        add(&db, repo.path(), session, "note.md", "x\n").unwrap();

        let report = abort(&db, repo.path(), session).unwrap();
        assert_eq!(report.worktree_path, begin_report.worktree_path);

        assert!(get_transaction(&db.conn, session).unwrap().is_none());
        let list = git(repo.path(), &["worktree", "list", "--porcelain"]).unwrap();
        let worktree_count = list.lines().filter(|l| l.starts_with("worktree ")).count();
        assert_eq!(worktree_count, 1, "only the primary checkout remains");

        // The write never landed anywhere — abort discards it, deliberately.
        assert!(!repo.path().join("note.md").exists());
    }

    #[test]
    fn abort_errors_with_no_transaction_open() {
        let repo = init_repo();
        let db = migrated_db();
        let err = abort(&db, repo.path(), "no-such-session").unwrap_err();
        assert!(matches!(err, BrainError::NoOpenTransaction { .. }));
    }

    /// `-B` alone recovers a leftover branch with no registered worktree (what
    /// `abort` leaves, or one planted by hand). The registered case is the next
    /// test.
    #[test]
    fn begin_recovers_when_a_same_named_branch_already_exists_with_no_row() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "wedge-demo";

        // The wedged state: the deterministic branch this session would
        // use already exists, with no worktree and nothing in the DB
        // pointing at it.
        git(repo.path(), &["branch", &branch_name(session)]).unwrap();
        assert!(get_transaction(&db.conn, session).unwrap().is_none());

        begin(&db, repo.path(), session, "test commit message")
            .expect("begin must recover from a leftover same-named branch, not brick the session");

        // Fully usable afterward, not just "begin didn't error" — write,
        // close, and confirm the write actually landed.
        add(&db, repo.path(), session, "note.md", "recovered\n").unwrap();
        end(&db, repo.path(), session).unwrap();
        assert!(repo.path().join("note.md").exists());
    }

    /// A leftover worktree that is still registered, with no row: `-B` alone
    /// does not recover it, `git branch -D` cannot delete its branch, `abort`
    /// needs a row and `prune` needs the directory gone. Built by calling
    /// `begin` and then deleting only the row, which is the same end state as a
    /// cleanup that failed while `end` deleted the row.
    #[test]
    fn begin_recovers_from_a_registered_worktree_left_behind_with_no_row() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "route-1-2-demo";

        begin(&db, repo.path(), session, "test commit message").unwrap();
        // As if `worktree_remove_force` and `branch_delete_force` had both
        // failed while `end` deleted the row: delete only the row.
        delete_transaction(&db.conn, session).unwrap();

        let list_before = git(repo.path(), &["worktree", "list", "--porcelain"]).unwrap();
        assert!(
            list_before.contains(&branch_name(session)),
            "setup check: the worktree must still be registered on the session's branch"
        );

        begin(&db, repo.path(), session, "test commit message").expect(
            "begin must recover from a REGISTERED leftover worktree with no row, not brick \
             the session",
        );

        // Fully usable afterward, not just "begin didn't error" — write,
        // close, and confirm the write actually landed.
        add(&db, repo.path(), session, "note.md", "recovered\n").unwrap();
        end(&db, repo.path(), session).unwrap();
        assert!(repo.path().join("note.md").exists());
    }

    /// `abort` also deletes every deterministic branch name the session could
    /// have produced, not only the one `branch_for_worktree` resolves: here a
    /// leftover retry-1 branch that the row does not reference.
    #[test]
    fn abort_sweeps_leftover_retry_branches_the_row_no_longer_references() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "abort-sweep";

        begin(&db, repo.path(), session, "test commit message").unwrap();
        // A retry-1 branch left behind by an earlier, unrelated failure —
        // the row (still pointing at the primary worktree) knows nothing
        // about it.
        git(repo.path(), &["branch", &retry_name(session, 1)]).unwrap();

        abort(&db, repo.path(), session).unwrap();

        let branches = git(repo.path(), &["branch", "--list"]).unwrap();
        assert!(
            !branches.contains(&retry_name(session, 1)),
            "leftover retry branch must be swept even though the row never pointed at it: {branches}"
        );
    }

    /// A worktree missing under an open transaction must give an error that
    /// points at `brain file abort`, not a raw spawn failure.
    #[test]
    fn end_reports_worktree_unavailable_and_names_abort_when_worktree_is_missing() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "missing-worktree";

        let begin_report = begin(&db, repo.path(), session, "test commit message").unwrap();
        std::fs::remove_dir_all(&begin_report.worktree_path).unwrap();

        let err = end(&db, repo.path(), session).unwrap_err();
        assert!(
            matches!(err, BrainError::WorktreeUnavailable { .. }),
            "got {err:?}"
        );
        let detail = err.to_json();
        assert!(detail.contains("brain file abort"));

        // Refusing is not discarding — the row must still be there so
        // abort has something to act on.
        assert!(get_transaction(&db.conn, session).unwrap().is_some());
    }

    // ------------------------------------------------------------------
    // add / update / delete
    // ------------------------------------------------------------------

    #[test]
    fn t6_write_verbs_error_clearly_with_no_transaction_open() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t6-no-tx";

        let add_err = add(&db, repo.path(), session, "note.md", "x").unwrap_err();
        assert!(matches!(add_err, BrainError::NoOpenTransaction { .. }));

        let update_err = update(&db, repo.path(), session, "note.md", "x").unwrap_err();
        assert!(matches!(update_err, BrainError::NoOpenTransaction { .. }));

        let delete_err = delete(&db, repo.path(), session, "note.md").unwrap_err();
        assert!(matches!(delete_err, BrainError::NoOpenTransaction { .. }));

        let end_err = end(&db, repo.path(), session).unwrap_err();
        assert!(matches!(end_err, BrainError::NoOpenTransaction { .. }));
    }

    #[test]
    fn t6_write_appears_in_worktree_not_in_main_until_end_then_in_main_after() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t6-visibility";

        let begin_report = begin(&db, repo.path(), session, "test commit message").unwrap();
        add(&db, repo.path(), session, "docs/note.md", "hello\n").unwrap();

        // In the transaction's worktree:
        assert!(
            Path::new(&begin_report.worktree_path)
                .join("docs/note.md")
                .exists()
        );
        // NOT in main yet:
        assert!(!repo.path().join("docs/note.md").exists());

        end(&db, repo.path(), session).unwrap();

        // Now in main:
        let content = std::fs::read_to_string(repo.path().join("docs/note.md")).unwrap();
        assert_eq!(content, "hello\n");
    }

    #[test]
    fn t6_add_errors_if_path_already_exists() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t6-add-exists";
        begin(&db, repo.path(), session, "test commit message").unwrap();
        add(&db, repo.path(), session, "note.md", "one\n").unwrap();

        let err = add(&db, repo.path(), session, "note.md", "two\n").unwrap_err();
        assert!(matches!(err, BrainError::AlreadyExists { .. }));
    }

    #[test]
    fn t6_update_errors_if_path_missing() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t6-update-missing";
        begin(&db, repo.path(), session, "test commit message").unwrap();

        let err = update(&db, repo.path(), session, "ghost.md", "x").unwrap_err();
        assert!(matches!(err, BrainError::FileNotFound { .. }));
    }

    #[test]
    fn t6_update_overwrites_existing_content() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t6-update";
        begin(&db, repo.path(), session, "test commit message").unwrap();
        add(&db, repo.path(), session, "note.md", "one\n").unwrap();
        update(&db, repo.path(), session, "note.md", "two\n").unwrap();
        let report = end(&db, repo.path(), session).unwrap();
        assert!(report.committed);
        let content = std::fs::read_to_string(repo.path().join("note.md")).unwrap();
        assert_eq!(content, "two\n");
    }

    #[test]
    fn t6_delete_errors_if_path_missing() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t6-delete-missing";
        begin(&db, repo.path(), session, "test commit message").unwrap();

        let err = delete(&db, repo.path(), session, "ghost.md").unwrap_err();
        assert!(matches!(err, BrainError::FileNotFound { .. }));
    }

    #[test]
    fn t6_delete_removes_file_from_main_after_end() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t6-delete";
        begin(&db, repo.path(), session, "test commit message").unwrap();
        add(&db, repo.path(), session, "note.md", "one\n").unwrap();
        end(&db, repo.path(), session).unwrap();
        assert!(repo.path().join("note.md").exists());

        begin(&db, repo.path(), session, "test commit message").unwrap();
        delete(&db, repo.path(), session, "note.md").unwrap();
        end(&db, repo.path(), session).unwrap();
        assert!(!repo.path().join("note.md").exists());
    }

    /// The bad-path table runs on all three verbs, so validation inlined into
    /// one of them cannot leave the others uncovered.
    #[test]
    fn t6_path_traversal_is_rejected_on_all_three_verbs() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t6-traversal";
        begin(&db, repo.path(), session, "test commit message").unwrap();

        for bad in [
            "../escape.md",
            "/etc/passwd",
            "../../etc/passwd",
            "sub/../../escape.md",
        ] {
            let add_err = add(&db, repo.path(), session, bad, "x").unwrap_err();
            assert!(
                matches!(add_err, BrainError::PathEscapesRoot { .. }),
                "add: expected PathEscapesRoot for {bad}, got {add_err:?}"
            );
            let update_err = update(&db, repo.path(), session, bad, "x").unwrap_err();
            assert!(
                matches!(update_err, BrainError::PathEscapesRoot { .. }),
                "update: expected PathEscapesRoot for {bad}, got {update_err:?}"
            );
            let delete_err = delete(&db, repo.path(), session, bad).unwrap_err();
            assert!(
                matches!(delete_err, BrainError::PathEscapesRoot { .. }),
                "delete: expected PathEscapesRoot for {bad}, got {delete_err:?}"
            );
        }
    }

    #[test]
    fn t6_dot_git_component_is_rejected() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t6-dotgit";
        begin(&db, repo.path(), session, "test commit message").unwrap();

        let err = add(&db, repo.path(), session, ".git/hooks/pre-commit", "x").unwrap_err();
        assert!(matches!(err, BrainError::PathEscapesRoot { .. }));
    }

    #[cfg(unix)]
    #[test]
    fn t6_symlink_escape_is_rejected() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t6-symlink";
        let begin_report = begin(&db, repo.path(), session, "test commit message").unwrap();

        // Plant a symlink INSIDE the worktree pointing OUTSIDE it, to an
        // EXISTING directory.
        let outside = tempfile::tempdir().unwrap();
        let link_path = Path::new(&begin_report.worktree_path).join("escape-link");
        std::os::unix::fs::symlink(outside.path(), &link_path).unwrap();

        let err = add(&db, repo.path(), session, "escape-link/note.md", "x").unwrap_err();
        assert!(
            matches!(err, BrainError::PathEscapesRoot { .. }),
            "got {err:?}"
        );
        assert!(
            !outside.path().join("note.md").exists(),
            "nothing must have been written outside the worktree"
        );
    }

    /// `Path::exists()` reports `false` for a dangling symlink, and `fs::write`
    /// through one creates the file at its target, so the containment check must
    /// use `symlink_metadata`.
    #[cfg(unix)]
    #[test]
    fn t6_dangling_symlink_escape_is_rejected() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t6-dangling-symlink";
        let begin_report = begin(&db, repo.path(), session, "test commit message").unwrap();

        // The link itself is the write target: `open(O_CREAT)` on a dangling
        // symlink creates the file at the link's target. A link used as an
        // intermediate component fails differently (`create_dir_all` collides
        // with it), which is not the escape pinned here.
        let outside = tempfile::tempdir().unwrap();
        let escaped_target = outside.path().join("escaped.md");
        let link_path = Path::new(&begin_report.worktree_path).join("dangling-link");
        std::os::unix::fs::symlink(&escaped_target, &link_path).unwrap();
        assert!(
            !escaped_target.exists(),
            "setup check: the symlink target must not exist"
        );

        let err = add(&db, repo.path(), session, "dangling-link", "x").unwrap_err();
        assert!(
            matches!(err, BrainError::PathEscapesRoot { .. }),
            "got {err:?}"
        );
        assert!(
            !escaped_target.exists(),
            "nothing must have been written through the dangling symlink"
        );
    }

    #[test]
    fn t6_write_to_gitignored_path_is_rejected() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t6-gitignore";
        let begin_report = begin(&db, repo.path(), session, "test commit message").unwrap();

        std::fs::write(
            Path::new(&begin_report.worktree_path).join(".gitignore"),
            "puck.db\n",
        )
        .unwrap();

        let err = add(&db, repo.path(), session, "puck.db", "not real sqlite").unwrap_err();
        assert!(matches!(err, BrainError::PathIgnored { .. }), "got {err:?}");
    }

    /// Deleting a committed file whose path is now gitignored must work: `git
    /// check-ignore` (no `--no-index`) skips tracked paths, so the shared check
    /// in `resolve_write_path` does not block it.
    #[test]
    fn t6_delete_of_tracked_but_now_ignored_path_still_succeeds() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t6-delete-tracked-then-ignored";

        begin(&db, repo.path(), session, "test commit message").unwrap();
        add(&db, repo.path(), session, "access.log", "old entry\n").unwrap();
        end(&db, repo.path(), session).unwrap();
        assert!(
            repo.path().join("access.log").exists(),
            "setup check: access.log must be tracked on main before the delete"
        );

        let begin_report = begin(&db, repo.path(), session, "test commit message").unwrap();
        std::fs::write(
            Path::new(&begin_report.worktree_path).join(".gitignore"),
            "*.log\n",
        )
        .unwrap();

        delete(&db, repo.path(), session, "access.log")
            .expect("deleting an already-tracked file must succeed even if a NEWER gitignore pattern now matches it");
        end(&db, repo.path(), session).unwrap();
        assert!(!repo.path().join("access.log").exists());
    }

    // ------------------------------------------------------------------
    // Conflict retry
    // ------------------------------------------------------------------

    /// A real concurrent write: after the transaction writes F, `main` gets a
    /// different F and an unrelated G. `end` must replay: F has the
    /// transaction's content (last writer wins) and G survives. Both are
    /// asserted separately.
    #[test]
    fn t7_concurrent_write_to_same_file_retries_and_last_writer_wins() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t7-conflict";

        begin(&db, repo.path(), session, "test commit message").unwrap();
        add(
            &db,
            repo.path(),
            session,
            "shared.md",
            "from the transaction\n",
        )
        .unwrap();

        // Simulate a concurrent session landing first: commit directly to
        // main, touching BOTH the same file (conflicting) and a different
        // file (must survive the replay untouched).
        std::fs::write(repo.path().join("shared.md"), "from main\n").unwrap();
        std::fs::write(repo.path().join("other.md"), "unrelated\n").unwrap();
        git(repo.path(), &["add", "-A"]).unwrap();
        git(
            repo.path(),
            &["commit", "-q", "-m", "concurrent session landed first"],
        )
        .unwrap();

        let report = end(&db, repo.path(), session).unwrap();

        assert!(
            report.retried,
            "target moved during close; replay must have fired"
        );
        let shared_content = std::fs::read_to_string(repo.path().join("shared.md")).unwrap();
        assert_eq!(
            shared_content, "from the transaction\n",
            "last writer wins: the transaction's content must land"
        );
        assert!(
            repo.path().join("other.md").exists(),
            "the concurrent session's unrelated file must survive — no silent wrong merge"
        );
        assert_eq!(
            std::fs::read_to_string(repo.path().join("other.md")).unwrap(),
            "unrelated\n"
        );
    }

    /// The same with a DELETE under replay and a non-ASCII filename, which `-z`
    /// exists for: without it git C-quotes `café.md` and the deletion matches
    /// nothing.
    #[test]
    fn t7_concurrent_delete_of_non_ascii_filename_survives_replay() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t7-unicode-delete";
        let filename = "docs/caf\u{e9}.md"; // "docs/café.md"

        // Seed the file into main FIRST, via its own transaction, so the
        // delete below is a real, persistent removal once committed — an
        // add-then-delete within the SAME uncommitted transaction nets to
        // nothing at all for git to track, which would prove nothing.
        begin(&db, repo.path(), session, "test commit message").unwrap();
        add(&db, repo.path(), session, filename, "will be deleted\n").unwrap();
        end(&db, repo.path(), session).unwrap();
        assert!(
            repo.path().join(filename).exists(),
            "setup check: the file must be in main before the delete transaction"
        );

        begin(&db, repo.path(), session, "test commit message").unwrap();
        delete(&db, repo.path(), session, filename).unwrap();

        // Unrelated concurrent commit on main forces the replay path.
        std::fs::write(repo.path().join("other.md"), "unrelated\n").unwrap();
        git(repo.path(), &["add", "-A"]).unwrap();
        git(repo.path(), &["commit", "-q", "-m", "concurrent"]).unwrap();

        let report = end(&db, repo.path(), session).unwrap();
        assert!(report.retried);

        assert!(
            !repo.path().join(filename).exists(),
            "the delete must survive the replay — the non-ASCII filename must not \
             have silently defeated `git rm`'s path match"
        );
    }

    /// Positive control for the retry test above: the seeded setup is a real
    /// conflict that a bare fast-forward cannot resolve, so `retried == true`
    /// there means something. Uses raw git, not `close_transaction`.
    #[test]
    fn t7_precondition_a_bare_fast_forward_would_actually_conflict() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t7-precondition";

        let begin_report = begin(&db, repo.path(), session, "test commit message").unwrap();
        add(
            &db,
            repo.path(),
            session,
            "shared.md",
            "from the transaction\n",
        )
        .unwrap();
        // Commit the transaction's own worktree, exactly as
        // `close_transaction`'s `commit_all` does — a bare `add()` alone
        // leaves the branch tip at the seed commit, which is still an
        // ancestor of anything and would make `--ff-only` below succeed
        // trivially ("Already up to date"), proving nothing.
        let worktree = Path::new(&begin_report.worktree_path);
        git(worktree, &["add", "-A"]).unwrap();
        git(worktree, &["commit", "-q", "-m", "transaction commit"]).unwrap();

        std::fs::write(repo.path().join("shared.md"), "from main\n").unwrap();
        git(repo.path(), &["add", "-A"]).unwrap();
        git(
            repo.path(),
            &["commit", "-q", "-m", "concurrent session landed first"],
        )
        .unwrap();

        let branch = branch_name(session);
        let ff_result = git(repo.path(), &["merge", "--ff-only", &branch]);
        assert!(
            ff_result.is_err(),
            "setup check: a bare fast-forward must fail here, or the retry test above proves nothing"
        );
        let _ = git(repo.path(), &["merge", "--abort"]);
    }

    // ------------------------------------------------------------------
    // An orphan at a RETRY worktree or branch path must not block every future
    // close for this session.
    // ------------------------------------------------------------------

    /// An orphan registered at `.worktrees/file-tx-<session>-retry1` with no row
    /// (left by a cleanup that failed) must not make `worktree_add` in the retry
    /// loop fail on every later close. Driven against `close_transaction`, so
    /// the orphan sits at exactly the first retry name it will use.
    #[test]
    fn close_cleans_an_orphaned_retry_worktree_before_reusing_its_path() {
        let repo = init_repo();
        let db = migrated_db();
        let session = "t306-retry-orphan";

        begin(&db, repo.path(), session, "test commit message").unwrap();
        add(
            &db,
            repo.path(),
            session,
            "shared.md",
            "from the transaction\n",
        )
        .unwrap();

        // Concurrent commit moves target, forcing `close_transaction` into
        // the retry path on attempt 1 — the same setup the retry tests use.
        std::fs::write(repo.path().join("other.md"), "unrelated\n").unwrap();
        git(repo.path(), &["add", "-A"]).unwrap();
        git(
            repo.path(),
            &["commit", "-q", "-m", "concurrent write moves target"],
        )
        .unwrap();

        // The orphan: a real, registered git worktree/branch sitting at
        // EXACTLY the retry-1 name this close is about to try to cut —
        // with no row anywhere pointing at it.
        let orphan_branch = retry_name(session, 1);
        let orphan_worktree = retry_worktree_path(repo.path(), session, 1);
        let target_tip = rev_parse(repo.path(), "main").unwrap();
        worktree_add(repo.path(), &orphan_worktree, &orphan_branch, &target_tip).unwrap();
        assert!(
            orphan_worktree.exists(),
            "setup check: the orphan worktree must exist before close runs"
        );

        let report = end(&db, repo.path(), session).unwrap();

        assert!(
            report.retried,
            "target moved; the retry path must have fired despite the orphan"
        );
        assert_eq!(
            std::fs::read_to_string(repo.path().join("shared.md")).unwrap(),
            "from the transaction\n",
            "the transaction's own write must still land after cleaning the orphan"
        );
        assert!(
            get_transaction(&db.conn, session).unwrap().is_none(),
            "a successful end must leave no open transaction row"
        );
    }
}
