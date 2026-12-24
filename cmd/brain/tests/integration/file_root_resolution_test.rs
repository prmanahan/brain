// `clippy.toml`'s `allow-*-in-tests` settings only reach code inside `#[test]`
// fn bodies, not the helper fns in this file.
#![expect(
    clippy::unwrap_used,
    reason = "fixture helpers outside #[test] bodies aren't covered by clippy.toml's \
              allow-*-in-tests; a broken fixture should panic loudly at setup, \
              not swallow the error"
)]

//! `brain file` must resolve its repo root from `[file].root` in
//! `~/.config/puck/brain.toml` ONLY, never by deriving it from
//! `BRAIN_DB_PATH`'s parent directory.
//!
//! ⛔ The hazard: with `BRAIN_DB_PATH` pointing at a db file inside an
//! unrelated git repo, a db-path-derived root would make `brain file begin`
//! cut a transaction worktree — and eventually commit and fast-forward-merge —
//! INSIDE THAT REPO, with no error or warning. The shape that reaches it is
//! `BRAIN_DOCS_ROOT` unset and a config carrying `[database]` only. This file
//! drives the real compiled `brain` binary end to end (never a real docs
//! repository — every repo here is a throwaway `tempfile::tempdir()`),
//! reproducing that exact shape.
//!
//! ⛔ Does NOT use `common::file_cmd` — that helper structurally pins
//! `BRAIN_DOCS_ROOT` to sandbox `brain search`'s resolution chain, which
//! `brain file` does not consult (`resolve_docs_root` serves search; `brain
//! file` has its own, independent chain). Using `file_cmd` here would silently
//! never reach the branch under test.

use super::common::{BrainCommand, brain_command};
use crate::common;

use common::init_brain_repo;

fn brain_cmd() -> BrainCommand {
    brain_command()
}

fn write_config(home: &std::path::Path, body: &str) {
    let config_dir = home.join(".config/puck");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(config_dir.join("brain.toml"), body).unwrap();
}

fn worktree_dir_exists(repo: &std::path::Path, session: &str) -> bool {
    repo.join(".worktrees")
        .join(format!("file-tx-{session}"))
        .exists()
}

/// ⛔ `BRAIN_DB_PATH` points inside a real, unrelated git repo (the "decoy")
/// and the ambient config carries only a `[database]` section. `begin` must
/// refuse and cut no worktree. A failure here must be that `begin` SUCCEEDED
/// and the worktree WAS created, not an apparatus problem: a red for the wrong
/// reason proves nothing.
#[test]
fn decoy_repo_via_brain_db_path_is_refused_not_cut_into() {
    let (decoy, decoy_db_path) = init_brain_repo();
    let home = tempfile::tempdir().unwrap();
    // The shape: [database] present, no [file] section. `[database].path` is
    // never read here since --db wins, but `BrainConfig.database` is a required
    // field to parse at all.
    write_config(
        home.path(),
        "[database]\npath = \"/unused/because/--db/wins\"\n",
    );

    let session = "decoy-repro";
    let out = brain_cmd()
        .args([
            "--db",
            decoy_db_path.as_str(),
            "file",
            "begin",
            "--message",
            "test commit message",
        ])
        .env("HOME", home.path())
        .env("BRAIN_DB_PATH", &decoy_db_path)
        .env_remove("BRAIN_DOCS_ROOT")
        .env("CLAUDE_CODE_SESSION_ID", session)
        .output()
        .unwrap();

    assert!(
        !out.status.success(),
        "brain file begin must refuse when no [file].root is configured; stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        !worktree_dir_exists(decoy.path(), session),
        "SAFETY: no worktree may ever be cut into the decoy repo; stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// Positive control on the zero above: the SAME decoy shape, but with a
/// correctly configured `[file].root` pointing at a deliberately DIFFERENT
/// sandbox repo, must succeed and cut its worktree into the CONFIGURED repo,
/// never the decoy. Without this, a broken apparatus (e.g. `begin` refusing
/// unconditionally) and working root resolution would look identical from the
/// test above alone.
#[test]
fn configured_file_root_resolves_and_is_used_instead_of_db_path() {
    let (decoy, decoy_db_path) = init_brain_repo();
    let (configured, _configured_db_path) = init_brain_repo();
    let home = tempfile::tempdir().unwrap();
    write_config(
        home.path(),
        &format!(
            "[database]\npath = \"/unused/because/--db/wins\"\n\n[file]\nroot = \"{}\"\n",
            configured.path().display()
        ),
    );

    let session = "configured-root";
    let out = brain_cmd()
        .args([
            "--db",
            decoy_db_path.as_str(),
            "file",
            "begin",
            "--message",
            "test commit message",
        ])
        .env("HOME", home.path())
        .env("BRAIN_DB_PATH", &decoy_db_path)
        .env_remove("BRAIN_DOCS_ROOT")
        .env("CLAUDE_CODE_SESSION_ID", session)
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "expected begin to succeed against the configured root; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        worktree_dir_exists(configured.path(), session),
        "worktree must be cut into the CONFIGURED root, not the decoy"
    );
    assert!(
        !worktree_dir_exists(decoy.path(), session),
        "worktree must NOT be cut into the decoy repo"
    );
}
