//! The ONE cwd to project/repo resolution walk.
//!
//! `brain project resolve` and `brain carrier root show` are two views of the
//! same lookup: the first wants the enclosing project, the second the full
//! carrier-root identity. Both call [`resolve_root`]. A second walk would drift,
//! and the failure is a session silently resolving to the wrong project.
//!
//! Two choices:
//!   1. The repository is found through `git` and then prefix-matched against
//!      `repos.path`, never by matching `cwd` directly: a linked worktree can
//!      live outside its repository.
//!   2. `cwd` is optional and defaults to the process working directory.
//!
//! **Name derivation**: `name` is `main` when `git rev-parse --git-dir` equals
//! `--git-common-dir` (true only in the primary checkout), else the worktree's
//! directory basename. Nothing keys on path shape.
//!
//! ⛔ **`main` is RESERVED for the primary checkout.** A linked worktree whose
//! directory is named `main` also gets `name = "main"` here, and would collide
//! with the primary checkout on `(repo_id, "main")`. The carrier-root call
//! sites refuse it with [`reject_worktree_named_main`]; `project resolve` does
//! not, since worktree names do not matter to it.
//!
//! There is one source of truth and no fallback chain: git, then the
//! `repos`/`projects` tables. A cwd outside any git repository is
//! [`BrainError::NotInGitRepo`].

use crate::db::Database;
use crate::error::BrainError;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The result of the walk for a `cwd`. `project resolve` and `carrier root show`
/// each print a subset of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRoot {
    pub project_id: i64,
    pub project: String,
    pub repo_id: i64,
    pub repo: String,
    /// The CURRENT worktree's root, which in a linked worktree differs from the
    /// repo's primary checkout.
    pub path: String,
    /// `"main"` for the primary checkout, else the worktree's directory
    /// basename. A linked worktree named `main` also yields `"main"`; see
    /// [`reject_worktree_named_main`].
    pub name: String,
    pub is_linked_worktree: bool,
}

/// Resolve `cwd` (or the process working directory when `None`) to its
/// enclosing project and carrier-root identity. The ONE cwd walk — see
/// module doc.
pub fn resolve_root(db: &Database, cwd: Option<&str>) -> Result<ResolvedRoot, BrainError> {
    let cwd_path: PathBuf = match cwd {
        Some(p) => PathBuf::from(p),
        None => std::env::current_dir().map_err(|e| BrainError::GitError {
            command: "current_dir".to_string(),
            message: e.to_string(),
        })?,
    };

    let git = git_context(&cwd_path)?;
    let repo = find_repo_by_root(db, &git.repo_root)?;
    let project_id = repo
        .project_id
        .ok_or_else(|| BrainError::ConstraintViolation {
            description: format!(
                "repo '{}' (id {}) has no project_id set; cannot resolve a project for this cwd",
                repo.name, repo.id
            ),
        })?;
    let project = project_name(db, project_id)?;

    Ok(ResolvedRoot {
        project_id,
        project,
        repo_id: repo.id,
        repo: repo.name,
        path: git.worktree_path,
        name: git.name,
        is_linked_worktree: git.is_linked_worktree,
    })
}

/// Reject a LINKED worktree named `main`, a name reserved for the primary
/// checkout. `carrier root show` and `register` call it (`cmd/brain/main.rs`);
/// [`resolve_root`] does not.
pub fn reject_worktree_named_main(resolved: &ResolvedRoot) -> Result<(), BrainError> {
    if resolved.is_linked_worktree && resolved.name == "main" {
        return Err(BrainError::LinkedWorktreeNamedMain {
            path: resolved.path.clone(),
        });
    }
    Ok(())
}

/// The git-derived half of the walk — no database involved.
struct GitContext {
    /// The primary checkout's absolute root path — what gets
    /// prefix-matched against `repos.path`. Identical to `worktree_path`
    /// for a primary checkout; differs for a linked worktree.
    repo_root: String,
    /// The current worktree's own absolute root (`--show-toplevel`).
    worktree_path: String,
    name: String,
    is_linked_worktree: bool,
}

const GIT_REV_PARSE_CMD: &str =
    "git rev-parse --path-format=absolute --git-dir --git-common-dir --show-toplevel";

/// Shell out to git and hand its stdout to [`parse_rev_parse_output`]. Kept
/// separate from parsing so malformed-output cases are unit-testable
/// without a real git subprocess.
fn git_context(cwd: &Path) -> Result<GitContext, BrainError> {
    let output = Command::new("git")
        .current_dir(cwd)
        // A `GIT_DIR` or `GIT_WORK_TREE` inherited from the caller (a git hook,
        // say) would override `--cwd`, so strip both: `--cwd` alone decides
        // which repository this resolves against.
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
            "--show-toplevel",
        ])
        .output()
        .map_err(|e| BrainError::GitError {
            command: GIT_REV_PARSE_CMD.to_string(),
            message: e.to_string(),
        })?;

    if !output.status.success() {
        // Usually `cwd` is in no git repository. A bare repo (no work tree) and
        // a git older than 2.31 (no `--path-format`) end up here too, so
        // `detail` carries git's stderr verbatim.
        return Err(BrainError::NotInGitRepo {
            cwd: cwd.display().to_string(),
            detail: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_rev_parse_output(&stdout)
}

/// Pure parse of `git rev-parse --path-format=absolute --git-dir
/// --git-common-dir --show-toplevel`'s stdout (exactly 3 lines on a
/// well-formed repo). Separated from [`git_context`] so both the
/// too-few-lines and too-many-lines malformed cases are testable without a
/// real git process.
fn parse_rev_parse_output(stdout: &str) -> Result<GitContext, BrainError> {
    let mut lines = stdout.lines();
    let (git_dir, git_common_dir, show_toplevel) = match (lines.next(), lines.next(), lines.next())
    {
        (Some(a), Some(b), Some(c)) => (a, b, c),
        _ => {
            return Err(BrainError::GitError {
                command: GIT_REV_PARSE_CMD.to_string(),
                message: format!("expected exactly 3 lines of output, got: {stdout:?}"),
            });
        }
    };

    // A repo path containing a newline emits more than three lines, and taking
    // the first three would compute everything from truncated fragments.
    if lines.next().is_some() {
        return Err(BrainError::GitError {
            command: GIT_REV_PARSE_CMD.to_string(),
            message: format!("expected exactly 3 lines of output, got: {stdout:?}"),
        });
    }

    let repo_root = match git_common_dir.strip_suffix("/.git") {
        Some(stripped) => stripped.to_string(),
        None => {
            // A submodule's `--git-common-dir` is
            // `<parent>/.git/modules/<name>`, without a `/.git` suffix, and as a
            // string it starts with `<parent>/`, so it would match the PARENT
            // repo. Falling back to the worktree's own root resolves a submodule
            // to itself. A plain repo or linked worktree never gets here.
            show_toplevel.to_string()
        }
    };

    let is_linked_worktree = git_dir != git_common_dir;
    let name = if is_linked_worktree {
        Path::new(show_toplevel)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| show_toplevel.to_string())
    } else {
        "main".to_string()
    };

    Ok(GitContext {
        repo_root,
        worktree_path: show_toplevel.to_string(),
        name,
        is_linked_worktree,
    })
}

/// A `repos` row matched by [`find_repo_by_root`].
struct ResolvedRepo {
    id: i64,
    name: String,
    project_id: Option<i64>,
}

/// The repo whose `repos.path` is the longest prefix of `repo_root`. `repos.path`
/// has no index; the table is small enough for a full scan.
///
/// `repos.path` is not normalised when written, so a trailing slash is stripped
/// on read: otherwise a nested repo stored as `/a/b/` fails to match, and its
/// cwd silently resolves to the parent repo `/a`.
fn find_repo_by_root(db: &Database, repo_root: &str) -> Result<ResolvedRepo, BrainError> {
    let mut stmt = db
        .conn
        .prepare("SELECT id, name, path, project_id FROM repos")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<i64>>(3)?,
        ))
    })?;

    let mut best: Option<(i64, String, Option<i64>, usize)> = None;
    for row in rows {
        let (id, name, path, project_id) = row?;
        let normalized = path.trim_end_matches('/');
        let is_match = repo_root == normalized || repo_root.starts_with(&format!("{normalized}/"));
        if !is_match {
            continue;
        }
        let take = match &best {
            None => true,
            Some((_, _, _, best_len)) => normalized.len() > *best_len,
        };
        if take {
            best = Some((id, name, project_id, normalized.len()));
        }
    }

    best.map(|(id, name, project_id, _)| ResolvedRepo {
        id,
        name,
        project_id,
    })
    .ok_or_else(|| BrainError::NotFoundRef {
        entity: "repo",
        reference: repo_root.to_string(),
    })
}

fn project_name(db: &Database, project_id: i64) -> Result<String, BrainError> {
    db.conn
        .query_row(
            "SELECT name FROM projects WHERE id = ?1",
            [project_id],
            |row| row.get(0),
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => BrainError::NotFound {
                entity: "project",
                id: project_id,
            },
            other => other.into(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// `git rev-parse --path-format=absolute` resolves symlinks — on macOS
    /// `tempfile::tempdir()` lands under `/var/...`, which is itself a
    /// symlink to `/private/var/...`, so an uncanonicalized tempdir path
    /// never string-equals what git reports back. Canonicalizing here is a
    /// test-fixture concern, not a resolver behavior: a real checkout's
    /// path under a home directory is not behind such a symlink.
    fn canonical_dir(dir: &tempfile::TempDir) -> std::path::PathBuf {
        dir.path().canonicalize().unwrap()
    }

    fn run_git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed in {}", dir.display());
    }

    /// `git init` plus one commit — a linked worktree cannot be added
    /// without HEAD existing. Pins the branch name and local identity so
    /// the test does not depend on the runner's global git config.
    fn init_repo(dir: &Path) {
        run_git(dir, &["init", "-q", "-b", "main"]);
        run_git(dir, &["config", "user.email", "test@example.com"]);
        run_git(dir, &["config", "user.name", "Test"]);
        std::fs::write(dir.join("README.md"), "test\n").unwrap();
        run_git(dir, &["add", "README.md"]);
        run_git(dir, &["commit", "-q", "-m", "init"]);
    }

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
                    name TEXT NOT NULL UNIQUE,
                    path TEXT NOT NULL
                );",
            )
            .unwrap();
        db
    }

    fn seed_project_and_repo(db: &Database, project: &str, repo_path: &str) -> i64 {
        db.conn
            .execute("INSERT INTO projects (name) VALUES (?1)", [project])
            .unwrap();
        let project_id = db.conn.last_insert_rowid();
        db.conn
            .execute(
                "INSERT INTO repos (project_id, name, path) VALUES (?1, ?2, ?3)",
                rusqlite::params![project_id, project, repo_path],
            )
            .unwrap();
        project_id
    }

    #[test]
    fn primary_checkout_resolves_to_main() {
        let repo_dir = tempfile::tempdir().unwrap();
        let repo_path = canonical_dir(&repo_dir);
        init_repo(&repo_path);

        let db = test_db();
        seed_project_and_repo(&db, "acme", repo_path.to_str().unwrap());

        let resolved = resolve_root(&db, Some(repo_path.to_str().unwrap())).unwrap();
        assert_eq!(resolved.name, "main");
        assert!(!resolved.is_linked_worktree);
        assert_eq!(resolved.project, "acme");
        assert_eq!(resolved.path, repo_path.to_str().unwrap());
    }

    /// Resolving from a SUBDIRECTORY of the primary checkout still yields `main`
    /// and the checkout root as `path`.
    #[test]
    fn subdirectory_of_primary_checkout_resolves_to_main_and_the_checkout_root() {
        let repo_dir = tempfile::tempdir().unwrap();
        let repo_path = canonical_dir(&repo_dir);
        init_repo(&repo_path);
        let subdir = repo_path.join("nested/deeper");
        std::fs::create_dir_all(&subdir).unwrap();

        let db = test_db();
        seed_project_and_repo(&db, "acme", repo_path.to_str().unwrap());

        let resolved = resolve_root(&db, Some(subdir.to_str().unwrap())).unwrap();
        assert_eq!(resolved.name, "main");
        assert!(!resolved.is_linked_worktree);
        assert_eq!(resolved.project, "acme");
        assert_eq!(
            resolved.path,
            repo_path.to_str().unwrap(),
            "path must be the checkout root, not the subdirectory cwd was in"
        );
    }

    // ── Pure parse tests (too many lines must not be silently accepted) ──

    #[test]
    fn parse_rev_parse_output_accepts_exactly_three_lines() {
        let stdout = "/repo/.git\n/repo/.git\n/repo\n";
        let ctx = parse_rev_parse_output(stdout).unwrap();
        assert_eq!(ctx.repo_root, "/repo");
        assert_eq!(ctx.worktree_path, "/repo");
        assert!(!ctx.is_linked_worktree);
        assert_eq!(ctx.name, "main");
    }

    #[test]
    fn parse_rev_parse_output_rejects_too_few_lines() {
        let stdout = "/repo/.git\n/repo/.git\n";
        let result = parse_rev_parse_output(stdout);
        assert!(matches!(result, Err(BrainError::GitError { .. })));
    }

    /// A repo path containing a newline makes `git rev-parse` emit more than
    /// three lines; that is an error, not a truncated result.
    #[test]
    fn parse_rev_parse_output_rejects_more_than_three_lines() {
        let stdout = "/repo/.git\n/repo/.git\n/repo\nunexpected/extra/line\n";
        let result = parse_rev_parse_output(stdout);
        assert!(
            matches!(result, Err(BrainError::GitError { .. })),
            "4+ lines must be a hard error, not silently truncated to the first 3"
        );
    }

    #[test]
    fn linked_worktree_resolves_to_its_basename_and_the_same_project() {
        let repo_dir = tempfile::tempdir().unwrap();
        let repo_path = canonical_dir(&repo_dir);
        init_repo(&repo_path);
        let wt_parent = tempfile::tempdir().unwrap();
        let wt_path = canonical_dir(&wt_parent).join("feature-x");
        run_git(
            &repo_path,
            &[
                "worktree",
                "add",
                wt_path.to_str().unwrap(),
                "-b",
                "feature-x",
            ],
        );

        let db = test_db();
        seed_project_and_repo(&db, "acme", repo_path.to_str().unwrap());

        let primary = resolve_root(&db, Some(repo_path.to_str().unwrap())).unwrap();
        let linked = resolve_root(&db, Some(wt_path.to_str().unwrap())).unwrap();

        assert_eq!(linked.name, "feature-x");
        assert!(linked.is_linked_worktree);
        assert_eq!(linked.path, wt_path.to_str().unwrap());
        assert_eq!(
            linked.project_id, primary.project_id,
            "both roots must resolve to the same project"
        );
        assert_eq!(linked.project, "acme");
    }

    /// A linked worktree named `main` still resolves `name = "main"` here;
    /// [`reject_worktree_named_main`] is the separate gate, tested in
    /// `cmd/brain/tests/integration/carrier_test.rs`.
    #[test]
    fn linked_worktree_literally_named_main_still_resolves_name_main() {
        let repo_dir = tempfile::tempdir().unwrap();
        let repo_path = canonical_dir(&repo_dir);
        init_repo(&repo_path);
        let wt_path = repo_path.join(".claude/worktrees/main");
        std::fs::create_dir_all(wt_path.parent().unwrap()).unwrap();
        run_git(
            &repo_path,
            &[
                "worktree",
                "add",
                wt_path.to_str().unwrap(),
                "-b",
                "main-wt",
            ],
        );

        let db = test_db();
        seed_project_and_repo(&db, "acme", repo_path.to_str().unwrap());

        let resolved = resolve_root(&db, Some(wt_path.to_str().unwrap())).unwrap();
        assert_eq!(resolved.name, "main");
        assert!(resolved.is_linked_worktree);
        assert!(reject_worktree_named_main(&resolved).is_err());
    }

    #[test]
    fn reject_worktree_named_main_allows_the_primary_checkout() {
        let resolved = ResolvedRoot {
            project_id: 1,
            project: "acme".to_string(),
            repo_id: 1,
            repo: "acme".to_string(),
            path: "/repo/acme".to_string(),
            name: "main".to_string(),
            is_linked_worktree: false,
        };
        assert!(reject_worktree_named_main(&resolved).is_ok());
    }

    #[test]
    fn reject_worktree_named_main_allows_a_differently_named_linked_worktree() {
        let resolved = ResolvedRoot {
            project_id: 1,
            project: "acme".to_string(),
            repo_id: 1,
            repo: "acme".to_string(),
            path: "/repo/acme/.claude/worktrees/feature-x".to_string(),
            name: "feature-x".to_string(),
            is_linked_worktree: true,
        };
        assert!(reject_worktree_named_main(&resolved).is_ok());
    }

    #[test]
    fn reject_worktree_named_main_rejects_a_linked_worktree_named_main() {
        let resolved = ResolvedRoot {
            project_id: 1,
            project: "acme".to_string(),
            repo_id: 1,
            repo: "acme".to_string(),
            path: "/repo/acme/.claude/worktrees/main".to_string(),
            name: "main".to_string(),
            is_linked_worktree: true,
        };
        let err = reject_worktree_named_main(&resolved).unwrap_err();
        assert!(matches!(err, BrainError::LinkedWorktreeNamedMain { .. }));
    }

    #[test]
    fn cwd_outside_any_git_repo_is_a_clean_named_error() {
        let dir = tempfile::tempdir().unwrap();
        let db = test_db();

        let result = resolve_root(&db, Some(dir.path().to_str().unwrap()));
        assert!(matches!(result, Err(BrainError::NotInGitRepo { .. })));
    }

    #[test]
    fn not_in_git_repo_error_carries_gits_own_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let db = test_db();

        let result = resolve_root(&db, Some(dir.path().to_str().unwrap()));
        match result {
            Err(BrainError::NotInGitRepo { detail, .. }) => {
                assert!(
                    !detail.is_empty(),
                    "git's stderr must be captured, not left blank"
                );
            }
            other => panic!("expected NotInGitRepo, got: {other:?}"),
        }
    }

    #[test]
    fn repo_not_registered_is_not_found() {
        let repo_dir = tempfile::tempdir().unwrap();
        init_repo(repo_dir.path());
        let db = test_db(); // no repos row seeded

        let result = resolve_root(&db, Some(repo_dir.path().to_str().unwrap()));
        assert!(result.is_err());
        let json = result.unwrap_err().to_json();
        assert!(json.contains("NOT_FOUND"), "got: {json}");
    }

    #[test]
    fn repo_with_no_project_id_is_a_constraint_violation() {
        let repo_dir = tempfile::tempdir().unwrap();
        let repo_path = canonical_dir(&repo_dir);
        init_repo(&repo_path);
        let db = test_db();
        db.conn
            .execute(
                "INSERT INTO repos (project_id, name, path) VALUES (NULL, 'orphan', ?1)",
                [repo_path.to_str().unwrap()],
            )
            .unwrap();

        let result = resolve_root(&db, Some(repo_path.to_str().unwrap()));
        assert!(result.is_err());
        let json = result.unwrap_err().to_json();
        assert!(json.contains("CONSTRAINT_VIOLATION"), "got: {json}");
    }

    #[test]
    fn defaults_to_process_cwd_when_none() {
        // The crate's own checkout is a git repo; resolving with no --cwd
        // must not error on the "not a git repo" path (it may still error
        // NOT_FOUND if no `repos` row matches — that's fine, this test only
        // pins that `None` reaches git at all rather than short-circuiting).
        let db = test_db();
        let result = resolve_root(&db, None);
        assert!(!matches!(result, Err(BrainError::NotInGitRepo { .. })));
    }

    /// Trailing-slash normalisation: with `/parent` stored clean and
    /// `/parent/nested` stored with a trailing slash, the nested repo must win.
    /// Without it the cwd falls through to `/parent`, the wrong project.
    #[test]
    fn trailing_slash_on_repos_path_does_not_defeat_the_match() {
        let parent_dir = tempfile::tempdir().unwrap();
        let parent_path = canonical_dir(&parent_dir);
        let nested_path = parent_path.join("nested");
        std::fs::create_dir_all(&nested_path).unwrap();
        init_repo(&nested_path);

        let db = test_db();
        db.conn
            .execute("INSERT INTO projects (name) VALUES ('outer')", [])
            .unwrap();
        let outer_id = db.conn.last_insert_rowid();
        db.conn
            .execute(
                "INSERT INTO repos (project_id, name, path) VALUES (?1, 'outer', ?2)",
                rusqlite::params![outer_id, parent_path.to_str().unwrap()],
            )
            .unwrap();

        db.conn
            .execute("INSERT INTO projects (name) VALUES ('nested')", [])
            .unwrap();
        let nested_id = db.conn.last_insert_rowid();
        let trailing_slash_path = format!("{}/", nested_path.to_str().unwrap());
        db.conn
            .execute(
                "INSERT INTO repos (project_id, name, path) VALUES (?1, 'nested', ?2)",
                rusqlite::params![nested_id, trailing_slash_path],
            )
            .unwrap();

        let resolved = resolve_root(&db, Some(nested_path.to_str().unwrap())).unwrap();
        assert_eq!(
            resolved.project, "nested",
            "the trailing-slash-stored nested repo must win over the clean-stored parent"
        );
    }
}
