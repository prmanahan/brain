// ─── Test-helper lint carve-out ──────────────────────────────────────────
// Same class as the carve-out on the other files in this directory: the
// root `clippy.toml`'s `allow-*-in-tests` settings only reach code inside
// `#[test]`-attributed functions, not the plain helper functions this file
// shares (`brain`, `run_git`, `setup_test_db`, ...).
#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::string_slice,
    reason = "test helper functions outside #[test] itself; root clippy.toml's \
              allow-*-in-tests carve-outs don't reach them. string_slice \
              specifically: parse_subcommand_names slices on byte offsets returned \
              by str::find against ASCII literals (\"Commands:\", \"Options:\"), which \
              always land on a valid char boundary, but the lint cannot see that. \
              expect_used: recovery_command_from \
              is a helper outside #[test], same carve-out class as the rest of this list"
)]

//! CLI-level integration tests for `brain project resolve`, `brain
//! carrier root show|register|list`, and `brain carrier get|write|list`.
//!
//! Route: create the database with `brain init`, then drive the real binary.
//!
//! `project resolve` / `carrier root show|register` all walk a REAL git
//! repository (`cwd_resolve::resolve_root` shells out to `git`), so these
//! tests build one with `git init` + a commit, exactly like
//! `libs/brain-core/cwd_resolve.rs`'s own unit tests — the difference here
//! is driving the real `brain` binary end to end (argument parsing, JSON
//! output shape, exit codes), not the resolver in isolation.
//!
//! ⛔ **`carrier get`/`write`/`list` resolve `brain_root` from `[file].root`
//! in `~/.config/puck/brain.toml` ONLY**
//! (`resolve_brain_root()` in `cmd/brain/main.rs`). Every test below that
//! touches those three verbs sandboxes `HOME` with a throwaway config
//! pointing at a THROWAWAY git repo — never a real docs repository — via
//! [`home_pointing_at`]/[`carrier_cmd`]. This mirrors
//! `cmd/brain/tests/integration/common/mod.rs::file_cmd`'s exact sandboxing discipline
//! for the identical reason: an `assert_cmd::Command` inherits the
//! launching shell's environment by default, so a test that forgot to
//! override `HOME` would silently resolve against the developer's own real
//! config and mutate the real, shared brain repo.

use super::common::{brain_command, init_db};
use std::path::{Path, PathBuf};

fn setup_test_db() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db").to_str().unwrap().to_string();

    init_db(&db_path);
    (dir, db_path)
}

fn brain(db_path: &str, args: &[&str]) -> std::process::Output {
    // `--json` selects JSON output, which every assertion here parses.
    let mut cmd_args: Vec<&str> = vec!["--db", db_path, "--json"];
    cmd_args.extend_from_slice(args);
    brain_command().args(&cmd_args).output().unwrap()
}

fn json(out: &std::process::Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout was not JSON: {e}; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn run_git(dir: &Path, args: &[&str]) {
    // `assert_cmd::Command` (imported above as `Command`, used for `brain`
    // itself) has no `.status()` — this needs the plain stdlib process
    // spawner, so it is qualified rather than shadowing the import.
    let status = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

/// `git init` plus one commit — a linked worktree cannot be added without
/// HEAD existing. Pins the branch name and local identity so the test does
/// not depend on the runner's global git config. `commit.gpgsign false` is
/// repo-local, as in `common::init_brain_repo`: `carrier write` commits
/// through these repos via `file_tx`.
fn init_repo(dir: &Path) {
    run_git(dir, &["init", "-q", "-b", "main"]);
    run_git(dir, &["config", "user.email", "test@example.com"]);
    run_git(dir, &["config", "user.name", "Test"]);
    run_git(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("README.md"), "test\n").unwrap();
    run_git(dir, &["add", "README.md"]);
    run_git(dir, &["commit", "-q", "-m", "init"]);
}

/// `git rev-parse --path-format=absolute` resolves symlinks — on macOS
/// `tempfile::tempdir()` lands under `/var/...`, itself a symlink to
/// `/private/var/...`, so an uncanonicalized tempdir path never
/// string-equals what `git` reports back. Test-fixture concern only, not
/// resolver behavior — a real checkout's path is not behind such a symlink.
fn canonical_dir(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().canonicalize().unwrap()
}

fn create_project(db_path: &str, name: &str) -> i64 {
    let out = brain(db_path, &["project", "create", "--name", name]);
    assert!(out.status.success(), "project create failed: {out:?}");
    json(&out)["project_id"].as_i64().unwrap()
}

fn add_repo(db_path: &str, name: &str, path: &str, project_id: i64) {
    let out = brain(
        db_path,
        &[
            "repo",
            "add",
            "--name",
            name,
            "--path",
            path,
            "--project",
            &project_id.to_string(),
        ],
    );
    assert!(out.status.success(), "repo add failed: {out:?}");
}

// ---------------------------------------------------------------------
// HOME sandbox for `carrier get`/`write`/`list`.
// ---------------------------------------------------------------------

/// Build a throwaway `HOME` whose `~/.config/puck/brain.toml` points
/// `[file].root` at `brain_repo` — the SAME resolution `brain file` uses
/// (`resolve_brain_root()`, `cmd/brain/main.rs`). See the module doc for
/// why this sandbox is load-bearing, not decorative.
fn home_pointing_at(brain_repo: &Path) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let config_dir = home.path().join(".config/puck");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("brain.toml"),
        format!(
            "[database]\npath = \"unused\"\n\n[file]\nroot = \"{}\"\n",
            brain_repo.display()
        ),
    )
    .unwrap();
    home
}

/// Run `brain --db <db_path> --json carrier <args...>` with `HOME`
/// sandboxed to `home` and the child process's cwd set to `cwd` (`carrier
/// write`'s exact CLI shape has no `--cwd` flag — see `CarrierAction::Write`
/// in `cmd/brain/main.rs` — so its implicit cwd resolution needs a real
/// `current_dir` on the child rather than a flag).
///
/// ⛔ **`.env_remove("CLAUDE_CODE_SESSION_ID")` is load-bearing, not
/// hygiene.** `assert_cmd::Command` inherits the launching process's full
/// environment by default — same class of hazard `home_pointing_at`'s own
/// doc comment already names for `HOME`. Every test below that means "no
/// session id in the environment" would silently test a DIFFERENT claim —
/// "a session id with no recorded binding" — if this suite ever runs FROM
/// INSIDE a real Claude Code session, where `CLAUDE_CODE_SESSION_ID` is
/// genuinely set. The two are usually indistinguishable (a fresh sandbox DB
/// has no bindings either way), which is exactly what would make the wrong
/// claim pass unnoticed.
fn carrier_cmd(db_path: &str, home: &Path, cwd: &Path, args: &[&str]) -> std::process::Output {
    let mut full: Vec<&str> = vec!["--db", db_path, "--json", "carrier"];
    full.extend_from_slice(args);
    brain_command()
        .args(&full)
        .current_dir(cwd)
        .env("HOME", home)
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .output()
        .unwrap()
}

/// [`carrier_cmd`], but with `CLAUDE_CODE_SESSION_ID` set to `session` —
/// the session-bound counterpart.
fn carrier_cmd_with_session(
    db_path: &str,
    home: &Path,
    cwd: &Path,
    session: &str,
    args: &[&str],
) -> std::process::Output {
    let mut full: Vec<&str> = vec!["--db", db_path, "--json", "carrier"];
    full.extend_from_slice(args);
    brain_command()
        .args(&full)
        .current_dir(cwd)
        .env("HOME", home)
        .env("CLAUDE_CODE_SESSION_ID", session)
        .output()
        .unwrap()
}

// ---------------------------------------------------------------------
// `project resolve` / `carrier root show`
// ---------------------------------------------------------------------

#[test]
fn project_resolve_from_primary_checkout_returns_the_project() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let out = brain(
        &db_path,
        &["project", "resolve", "--cwd", repo_path.to_str().unwrap()],
    );
    assert!(out.status.success(), "project resolve failed: {out:?}");
    let v = json(&out);
    assert_eq!(v["project_id"], project_id);
    assert_eq!(v["project"], "acme");

    drop(dir);
}

#[test]
fn project_resolve_outside_any_git_repo_is_a_clean_error() {
    let (dir, db_path) = setup_test_db();

    let not_a_repo = tempfile::tempdir().unwrap();
    let out = brain(
        &db_path,
        &[
            "project",
            "resolve",
            "--cwd",
            not_a_repo.path().to_str().unwrap(),
        ],
    );
    assert!(
        !out.status.success(),
        "must exit non-zero outside a git repo"
    );
    let v = json(&out);
    assert_eq!(v["code"], "NOT_IN_GIT_REPO", "got: {v}");

    drop(dir);
}

#[test]
fn carrier_root_show_from_primary_checkout_returns_main() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let out = brain(
        &db_path,
        &[
            "carrier",
            "root",
            "show",
            "--cwd",
            repo_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "carrier root show failed: {out:?}");
    let v = json(&out);
    assert_eq!(v["name"], "main");
    assert_eq!(v["is_linked_worktree"], false);
    assert_eq!(v["project"], "acme");
    assert_eq!(v["repo"], "acme");
    assert_eq!(v["path"], repo_path.to_str().unwrap());

    drop(dir);
}

#[test]
fn carrier_root_show_from_linked_worktree_returns_its_basename() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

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

    let out = brain(
        &db_path,
        &[
            "carrier",
            "root",
            "show",
            "--cwd",
            wt_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "carrier root show failed: {out:?}");
    let v = json(&out);
    assert_eq!(v["name"], "feature-x");
    assert_eq!(v["is_linked_worktree"], true);
    assert_eq!(v["project"], "acme");
    assert_eq!(v["path"], wt_path.to_str().unwrap());

    drop(dir);
}

// ---------------------------------------------------------------------
// `carrier root register`
// ---------------------------------------------------------------------

#[test]
fn carrier_root_register_creates_a_row() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let out = brain(
        &db_path,
        &[
            "carrier",
            "root",
            "register",
            "--cwd",
            repo_path.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "carrier root register failed: {out:?}"
    );
    let v = json(&out);
    assert_eq!(v["status"], "ok");

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let (name, repo_id_stored, path): (String, i64, String) = conn
        .query_row("SELECT name, repo_id, path FROM carrier_roots", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    let repo_id: i64 = conn
        .query_row("SELECT id FROM repos WHERE name = 'acme'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(name, "main");
    assert_eq!(repo_id_stored, repo_id);
    assert_eq!(path, repo_path.to_str().unwrap());

    drop(dir);
}

/// Drives `register` from a genuine linked worktree and asserts the STORED
/// row reflects the worktree's own identity, not the primary checkout's: a
/// name or path miswiring in the `Register` handler would not show from a
/// primary checkout.
#[test]
fn carrier_root_register_from_a_linked_worktree_stores_the_worktrees_own_identity() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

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

    let out = brain(
        &db_path,
        &[
            "carrier",
            "root",
            "register",
            "--cwd",
            wt_path.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "carrier root register failed: {out:?}"
    );

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let (name, path): (String, String) = conn
        .query_row("SELECT name, path FROM carrier_roots", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(
        name, "feature-x",
        "register must store the WORKTREE's own name, not the primary checkout's"
    );
    assert_eq!(
        path,
        wt_path.to_str().unwrap(),
        "register must store the WORKTREE's own path, not the primary checkout's"
    );

    drop(dir);
}

/// ⛔ THE guard this test exists for — a linked
/// worktree literally named `main` must be a clean named error at BOTH
/// `show` and `register`, not a silent collision with the primary
/// checkout's `(repo_id, "main")` row.
#[test]
fn linked_worktree_named_main_is_rejected_at_show_and_register() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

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

    let show = brain(
        &db_path,
        &[
            "carrier",
            "root",
            "show",
            "--cwd",
            wt_path.to_str().unwrap(),
        ],
    );
    assert!(
        !show.status.success(),
        "carrier root show must refuse a linked worktree named main"
    );
    let show_v = json(&show);
    assert_eq!(
        show_v["code"], "LINKED_WORKTREE_NAMED_MAIN",
        "got: {show_v}"
    );

    let register = brain(
        &db_path,
        &[
            "carrier",
            "root",
            "register",
            "--cwd",
            wt_path.to_str().unwrap(),
        ],
    );
    assert!(
        !register.status.success(),
        "carrier root register must refuse a linked worktree named main"
    );
    let register_v = json(&register);
    assert_eq!(
        register_v["code"], "LINKED_WORKTREE_NAMED_MAIN",
        "got: {register_v}"
    );

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let row_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM carrier_roots", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        row_count, 0,
        "the rejected register must not have written a row"
    );

    // Control: the SAME repo's primary checkout still registers cleanly —
    // proves the rejection is specific to the linked-worktree-named-main
    // case, not a blanket refusal of the name "main" everywhere.
    let primary_register = brain(
        &db_path,
        &[
            "carrier",
            "root",
            "register",
            "--cwd",
            repo_path.to_str().unwrap(),
        ],
    );
    assert!(
        primary_register.status.success(),
        "the primary checkout must still register as main: {primary_register:?}"
    );

    drop(dir);
}

/// ⛔ THE guard this test exists for: a project holding two DIFFERENT
/// primary-checkout repos, both named `main`, must register to two distinct
/// rows — the exact collision `project_id`-keyed identity produces (several
/// repos sharing one row) — driven through the real CLI end to end, not just
/// the domain function.
#[test]
fn two_repos_in_one_project_register_to_distinct_rows() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "lantern");

    let repo_a_dir = tempfile::tempdir().unwrap();
    let repo_a_path = canonical_dir(&repo_a_dir);
    init_repo(&repo_a_path);
    add_repo(
        &db_path,
        "lantern-core",
        repo_a_path.to_str().unwrap(),
        project_id,
    );

    let repo_b_dir = tempfile::tempdir().unwrap();
    let repo_b_path = canonical_dir(&repo_b_dir);
    init_repo(&repo_b_path);
    add_repo(
        &db_path,
        "lantern.dev",
        repo_b_path.to_str().unwrap(),
        project_id,
    );

    for path in [&repo_a_path, &repo_b_path] {
        let out = brain(
            &db_path,
            &[
                "carrier",
                "root",
                "register",
                "--cwd",
                path.to_str().unwrap(),
            ],
        );
        assert!(
            out.status.success(),
            "carrier root register failed: {out:?}"
        );
    }

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let row_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM carrier_roots", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        row_count, 2,
        "two different repos under one project must register to two distinct rows"
    );

    let out = brain(&db_path, &["carrier", "root", "list"]);
    assert!(out.status.success());
    let v = json(&out);
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row["name"], "main");
        assert_eq!(row["project_id"], project_id);
        assert_eq!(row["project"], "lantern");
    }

    drop(dir);
}

/// ⛔ THE guard this test exists for: "two sessions in the same root produce
/// one row with an updated last_seen" — driven through the REAL CLI (unit
/// coverage of the same claim lives in `carrier_root.rs`'s own test suite;
/// this is the end-to-end proof that `register`'s CLI wiring calls the
/// idempotent upsert, not a second, looser write path).
#[test]
fn carrier_root_register_twice_produces_one_row_with_advanced_last_seen() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let register = || {
        let out = brain(
            &db_path,
            &[
                "carrier",
                "root",
                "register",
                "--cwd",
                repo_path.to_str().unwrap(),
            ],
        );
        assert!(
            out.status.success(),
            "carrier root register failed: {out:?}"
        );
    };

    register();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let last_seen_1: String = conn
        .query_row("SELECT last_seen FROM carrier_roots", [], |r| r.get(0))
        .unwrap();

    // `datetime('now')` is second-granularity — sleep past a boundary so
    // the second call is guaranteed to observe a later timestamp.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    register();

    let row_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM carrier_roots", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        row_count, 1,
        "two registrations of the same root must produce one row, not two"
    );
    let last_seen_2: String = conn
        .query_row("SELECT last_seen FROM carrier_roots", [], |r| r.get(0))
        .unwrap();
    assert!(
        last_seen_2 > last_seen_1,
        "last_seen must advance on re-register: {last_seen_1} -> {last_seen_2}"
    );

    drop(dir);
}

// ---------------------------------------------------------------------
// `carrier root list`
// ---------------------------------------------------------------------

#[test]
fn carrier_root_list_returns_registered_roots() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let register = brain(
        &db_path,
        &[
            "carrier",
            "root",
            "register",
            "--cwd",
            repo_path.to_str().unwrap(),
        ],
    );
    assert!(register.status.success());

    let out = brain(&db_path, &["carrier", "root", "list"]);
    assert!(out.status.success(), "carrier root list failed: {out:?}");
    let v = json(&out);
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "main");
    assert_eq!(rows[0]["project_id"], project_id);

    drop(dir);
}

#[test]
fn carrier_root_list_empty_returns_empty_array() {
    let (dir, db_path) = setup_test_db();

    let out = brain(&db_path, &["carrier", "root", "list"]);
    assert!(out.status.success(), "carrier root list failed: {out:?}");
    let v = json(&out);
    assert_eq!(v.as_array().unwrap().len(), 0);

    drop(dir);
}

// ---------------------------------------------------------------------
// `carrier get`
// ---------------------------------------------------------------------

#[test]
fn carrier_get_returns_the_newest_carrier_via_cwd_default() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    let shard = brain_path.join("carriers/acme-main/2026-08");
    std::fs::create_dir_all(&shard).unwrap();
    std::fs::write(shard.join("2026-08-17-001.md"), "carrier body").unwrap();
    let home = home_pointing_at(&brain_path);

    let out = carrier_cmd(&db_path, home.path(), &repo_path, &["get"]);
    assert!(out.status.success(), "carrier get failed: {out:?}");
    let v = json(&out);
    assert_eq!(v["repo"], "acme");
    assert_eq!(v["name"], "main");
    assert_eq!(v["date"], "2026-08-17");
    assert_eq!(v["sequence"], 1);
    assert_eq!(v["body"], "carrier body");
    assert_eq!(v["path"], "carriers/acme-main/2026-08/2026-08-17-001.md");

    drop(dir);
}

#[test]
fn carrier_get_with_explicit_repo_and_name() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    let shard = brain_path.join("carriers/acme-main/2026-08");
    std::fs::create_dir_all(&shard).unwrap();
    std::fs::write(shard.join("2026-08-17-001.md"), "explicit body").unwrap();
    let home = home_pointing_at(&brain_path);

    // cwd deliberately does NOT resolve to `acme` — proves the explicit
    // flags, not the cwd walk, decided the identity.
    let elsewhere = tempfile::tempdir().unwrap();
    let out = carrier_cmd(
        &db_path,
        home.path(),
        elsewhere.path(),
        &["get", "--repo", "acme", "--name", "main"],
    );
    assert!(out.status.success(), "carrier get failed: {out:?}");
    let v = json(&out);
    assert_eq!(v["body"], "explicit body");

    drop(dir);
}

#[test]
fn carrier_get_on_a_root_with_no_carriers_returns_empty_object() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    let home = home_pointing_at(&brain_path);

    let out = carrier_cmd(&db_path, home.path(), &repo_path, &["get"]);
    assert!(out.status.success(), "carrier get failed: {out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "{}",
        "a root with no carriers must be an explicit empty result, not an error"
    );

    drop(dir);
}

/// clap's `requires` on `Get`'s two flags enforces "both or neither" at the
/// parser level (mirrors `brain search --tasks-only`/`--docs-only`'s
/// `conflicts_with` precedent for this class of paired-flag constraint) —
/// exercised end to end rather than assumed from reading the attribute.
#[test]
fn carrier_get_with_only_one_of_repo_or_name_is_a_usage_error() {
    let (dir, db_path) = setup_test_db();

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    let home = home_pointing_at(&brain_path);
    let cwd = tempfile::tempdir().unwrap();

    let out = carrier_cmd(
        &db_path,
        home.path(),
        cwd.path(),
        &["get", "--repo", "acme"],
    );
    assert!(
        !out.status.success(),
        "--repo without --name must be rejected"
    );

    let out = carrier_cmd(
        &db_path,
        home.path(),
        cwd.path(),
        &["get", "--name", "main"],
    );
    assert!(
        !out.status.success(),
        "--name without --repo must be rejected"
    );

    drop(dir);
}

#[test]
fn carrier_get_rejects_a_linked_worktree_named_main() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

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

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    let home = home_pointing_at(&brain_path);

    let out = carrier_cmd(&db_path, home.path(), &wt_path, &["get"]);
    assert!(!out.status.success());
    let v = json(&out);
    assert_eq!(v["code"], "LINKED_WORKTREE_NAMED_MAIN", "got: {v}");

    drop(dir);
}

// ---------------------------------------------------------------------
// `carrier get`: newest-first, early stop — seeded at the CLI level to prove the
// wiring, not just the library function (unit coverage of the algorithm
// itself lives in `libs/brain-core/carrier_file.rs`'s own tests).
// ---------------------------------------------------------------------

/// ⚠ **EVERY DATE HERE IS IN THE PAST AND THAT IS LOAD-BEARING.** This is the
/// one poison-pill fixture with no
/// injectable clock — it drives the real CLI, which reads
/// the local calendar date — so a plant dated in the future would be thrown
/// out by the future-date rejection before the clause this test aims at ever
/// ran, and a genuinely global-sorting implementation would pass. The plant
/// is therefore `2026-08-16-999.md` (past, and outranks the correct answer)
/// rather than the `2026-12-31-999.md` the unit tests can still use because
/// they inject a 2027 `today`.
///
/// ⚠ Wall-clock coupling, named not fixed: this fixture requires the
/// machine's calendar date to be >= 2026-08-16. True forever forward; false
/// only on a clock set backwards.
#[test]
fn carrier_get_reads_at_most_one_populated_shard_end_to_end() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    let base = brain_path.join("carriers/acme-main");
    std::fs::create_dir_all(base.join("2026-09")).unwrap(); // populated-empty shard
    std::fs::create_dir_all(base.join("2026-08")).unwrap();
    std::fs::write(base.join("2026-08/2026-08-10-002.md"), "correct answer").unwrap();
    std::fs::write(
        base.join("2026-08/2026-08-10-001.md"),
        "wrong under mtime sort",
    )
    .unwrap();
    std::fs::create_dir_all(base.join("2026-07")).unwrap();
    // Sits in July, claims mid-August: outranks the correct answer under a
    // global sort, and is refused by the shard-agreement rejection if any
    // implementation ever reaches it.
    std::fs::write(
        base.join("2026-07/2026-08-16-999.md"),
        "wrong under global sort",
    )
    .unwrap();
    let home = home_pointing_at(&brain_path);

    let out = carrier_cmd(&db_path, home.path(), &repo_path, &["get"]);
    assert!(out.status.success(), "carrier get failed: {out:?}");
    let v = json(&out);
    assert_eq!(v["date"], "2026-08-10");
    assert_eq!(v["sequence"], 2);
    assert_eq!(v["body"], "correct answer");

    drop(dir);
}

// ---------------------------------------------------------------------
// `carrier write`
// ---------------------------------------------------------------------

/// ⛔ THE guard this test exists for: with no session binding and a REGISTERED
/// cwd root, `carrier write` writes under that root. The explicit `carrier
/// root register` call below is required: an unregistered root is refused (see
/// `carrier_write_from_an_unregistered_root_is_refused_not_silently_misfiled`).
#[test]
fn carrier_write_creates_the_first_carrier_and_returns_the_computed_path() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);

    let register = carrier_cmd(&db_path, home.path(), &repo_path, &["root", "register"]);
    assert!(register.status.success(), "register failed: {register:?}");

    let body_path = repo_path.join("draft.md");
    std::fs::write(&body_path, "hello carrier").unwrap();

    let out = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["write", "--file", body_path.to_str().unwrap()],
    );
    assert!(out.status.success(), "carrier write failed: {out:?}");
    let v = json(&out);
    assert_eq!(v["repo"], "acme");
    assert_eq!(v["name"], "main");
    assert_eq!(v["committed"], true);
    assert_eq!(
        v["resolved_by"], "cwd",
        "no binding was ever set up — must resolve from cwd"
    );
    let path = v["path"].as_str().unwrap().to_string();
    assert!(
        path.starts_with("carriers/acme-main/") && path.ends_with("-001.md"),
        "got: {path}"
    );

    assert_eq!(
        std::fs::read_to_string(brain_path.join(&path)).unwrap(),
        "hello carrier",
        "brain's primary checkout must hold the carrier immediately after write"
    );

    drop(dir);
}

#[test]
fn carrier_write_twice_same_day_never_overwrites_second_gets_002() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);
    let register = carrier_cmd(&db_path, home.path(), &repo_path, &["root", "register"]);
    assert!(register.status.success(), "register failed: {register:?}");

    let body_one = repo_path.join("one.md");
    std::fs::write(&body_one, "one").unwrap();
    let body_two = repo_path.join("two.md");
    std::fs::write(&body_two, "two").unwrap();

    let out1 = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["write", "--file", body_one.to_str().unwrap()],
    );
    assert!(out1.status.success(), "first write failed: {out1:?}");
    let path1 = json(&out1)["path"].as_str().unwrap().to_string();

    let out2 = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["write", "--file", body_two.to_str().unwrap()],
    );
    assert!(out2.status.success(), "second write failed: {out2:?}");
    let path2 = json(&out2)["path"].as_str().unwrap().to_string();

    assert!(path1.ends_with("-001.md"), "got: {path1}");
    assert!(path2.ends_with("-002.md"), "got: {path2}");
    assert_ne!(path1, path2);
    assert_eq!(
        std::fs::read_to_string(brain_path.join(&path1)).unwrap(),
        "one"
    );
    assert_eq!(
        std::fs::read_to_string(brain_path.join(&path2)).unwrap(),
        "two"
    );

    drop(dir);
}

#[test]
fn carrier_write_rejects_a_linked_worktree_named_main() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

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

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    let home = home_pointing_at(&brain_path);

    let body_path = repo_path.join("draft.md");
    std::fs::write(&body_path, "irrelevant").unwrap();

    let out = carrier_cmd(
        &db_path,
        home.path(),
        &wt_path,
        &["write", "--file", body_path.to_str().unwrap()],
    );
    assert!(!out.status.success());
    let v = json(&out);
    assert_eq!(v["code"], "LINKED_WORKTREE_NAMED_MAIN", "got: {v}");

    drop(dir);
}

#[test]
fn carrier_write_with_a_missing_file_argument_is_a_clean_io_error() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);
    // Registered so the root-resolution guard passes and the failure under test is
    // unambiguously the missing file, not an unregistered-root refusal.
    let register = carrier_cmd(&db_path, home.path(), &repo_path, &["root", "register"]);
    assert!(register.status.success(), "register failed: {register:?}");

    let out = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["write", "--file", "/nonexistent/does-not-exist.md"],
    );
    assert!(!out.status.success());
    let v = json(&out);
    assert_eq!(v["code"], "IO_ERROR", "got: {v}");

    // The read happens BEFORE `file_tx::begin` — no transaction row should
    // have been left behind by a failed write.
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM brain_file_transactions", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);

    drop(dir);
}

/// ⛔ THE guard this test exists for: "a carrier written while an unrelated
/// `brain file` transaction is open is present in brain's `main` BEFORE that
/// transaction ends, and that transaction is still open afterward with its
/// staged writes intact." Both clauses in one
/// seeded test, as the spec requires — the second is what catches a
/// SESSION-keyed implementation, which passes the first and fails the
/// second: `CLAUDE_CODE_SESSION_ID` is deliberately set to the SAME value
/// on the `carrier write` call as on the caller's `file begin`/`add`, so a
/// wrong implementation reading it would silently checkpoint-close the
/// caller's transaction as a side effect of opening its own.
#[test]
fn carrier_write_is_independent_of_an_open_unrelated_file_transaction() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);
    // Registered (via the cwd path, no session binding involved) so the carrier
    // write below resolves normally; this test's concern is the file_tx key, not
    // root registration.
    let register = carrier_cmd(&db_path, home.path(), &repo_path, &["root", "register"]);
    assert!(register.status.success(), "register failed: {register:?}");

    let session = "caller-session";

    // Caller opens a transaction and stages an unrelated file.
    let begin = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "file",
            "begin",
            "--message",
            "caller work",
        ])
        .env("HOME", home.path())
        .env("CLAUDE_CODE_SESSION_ID", session)
        .output()
        .unwrap();
    assert!(begin.status.success(), "begin failed: {begin:?}");
    let begin_v: serde_json::Value = serde_json::from_slice(&begin.stdout).unwrap();
    let caller_worktree = begin_v["worktree_path"].as_str().unwrap().to_string();

    let add = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "file",
            "add",
            "caller-note.md",
            "--content",
            "unrelated staged work",
        ])
        .env("HOME", home.path())
        .env("CLAUDE_CODE_SESSION_ID", session)
        .output()
        .unwrap();
    assert!(add.status.success(), "add failed: {add:?}");

    // My carrier write, while the caller's transaction is STILL OPEN.
    let body_path = repo_path.join("carrier-body.md");
    std::fs::write(&body_path, "carrier body content").unwrap();
    let write = brain_command()
        .args([
            "--db",
            &db_path,
            "--json",
            "carrier",
            "write",
            "--file",
            body_path.to_str().unwrap(),
        ])
        .current_dir(&repo_path)
        .env("HOME", home.path())
        // Deliberately the SAME session id as the caller's own — see the
        // doc comment above.
        .env("CLAUDE_CODE_SESSION_ID", session)
        .output()
        .unwrap();
    assert!(write.status.success(), "carrier write failed: {write:?}");
    let write_v: serde_json::Value = serde_json::from_slice(&write.stdout).unwrap();
    assert_eq!(write_v["committed"], true, "got: {write_v}");
    let carrier_path = write_v["path"].as_str().unwrap().to_string();

    // Clause 1: the carrier is present in brain's `main` BEFORE the
    // caller's transaction ends. A `file_tx` merge updates the PRIMARY
    // checkout's working tree in place, so a direct filesystem read (no
    // git needed) is a faithful check.
    assert_eq!(
        std::fs::read_to_string(brain_path.join(&carrier_path)).unwrap(),
        "carrier body content"
    );
    // Scoped to `carriers/`, not the whole checkout: the CALLER's own
    // still-open transaction legitimately leaves an untracked
    // `.worktrees/file-tx-<session>` directory in the primary checkout at
    // this point (this test's throwaway repo carries no `.gitignore` for
    // it) — that is correct, unrelated behaviour, not something the
    // carrier write is responsible for. What matters here is that the
    // carrier itself is fully committed, not merely present untracked.
    let status = std::process::Command::new("git")
        .current_dir(&brain_path)
        .args(["status", "--short", "--", "carriers/"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&status.stdout).trim().is_empty(),
        "the carrier path must be fully committed, not merely present untracked: {status:?}"
    );

    // Clause 2: the caller's transaction is STILL OPEN afterward, with its
    // staged writes intact. A session-keyed wrong implementation would have
    // deleted this row entirely — its own `begin` implicitly
    // checkpoint-closes the caller's transaction (`file_tx::begin`'s
    // documented behaviour for a repeated key), and its own `end` then
    // closes ITS OWN transaction under that SAME key, leaving nothing open.
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let still_open_worktree: String = conn
        .query_row(
            "SELECT worktree_path FROM brain_file_transactions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .unwrap_or_else(|e| {
            panic!(
                "caller's transaction row must still exist after carrier write \
                 (a session-keyed implementation would have implicitly closed it): {e}"
            )
        });
    assert_eq!(
        still_open_worktree, caller_worktree,
        "caller's transaction must not have been re-cut under a different worktree"
    );
    assert_eq!(
        std::fs::read_to_string(Path::new(&caller_worktree).join("caller-note.md")).unwrap(),
        "unrelated staged work",
        "caller's staged (uncommitted) write must be untouched"
    );

    // Close the caller's transaction and confirm its own work still lands.
    // The carrier write's merge moved `main` while the caller's transaction
    // was open, so this legitimately goes through `file_tx`'s retry replay
    // path — only `committed` is asserted, deliberately not `retried`.
    let end = brain_command()
        .args(["--db", &db_path, "--json", "file", "end"])
        .env("HOME", home.path())
        .env("CLAUDE_CODE_SESSION_ID", session)
        .output()
        .unwrap();
    assert!(end.status.success(), "end failed: {end:?}");
    let end_v: serde_json::Value = serde_json::from_slice(&end.stdout).unwrap();
    assert_eq!(end_v["committed"], true, "got: {end_v}");
    let files_changed: Vec<String> = end_v["files_changed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap().to_string())
        .collect();
    assert!(
        files_changed.contains(&"caller-note.md".to_string()),
        "got: {files_changed:?}"
    );

    // Final state: both the caller's file and the carrier are present —
    // nothing was lost in either direction.
    assert_eq!(
        std::fs::read_to_string(brain_path.join("caller-note.md")).unwrap(),
        "unrelated staged work"
    );
    assert_eq!(
        std::fs::read_to_string(brain_path.join(&carrier_path)).unwrap(),
        "carrier body content"
    );

    drop(dir);
}

// ---------------------------------------------------------------------
// Session-first root resolution for `carrier write`/`carrier get`.
// ---------------------------------------------------------------------

/// Count of commits touching `carriers/` in `brain_path`'s history — the
/// positive control the refusal test needs: an empty result here, together with
/// nothing on disk, is what proves the refusal ACTUALLY fired rather than a
/// write silently landing somewhere this test forgot to look.
fn carrier_commit_count(brain_path: &Path) -> usize {
    let out = std::process::Command::new("git")
        .current_dir(brain_path)
        .args(["log", "--oneline", "--", "carriers/"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count()
}

fn open_file_tx_count(db_path: &str) -> i64 {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.query_row("SELECT COUNT(*) FROM brain_file_transactions", [], |r| {
        r.get(0)
    })
    .unwrap()
}

/// A session bound to the PRIMARY root, run from a LINKED worktree of the same
/// repo, must still land under `<repo>-main` — regardless of cwd, and
/// regardless of the worktree never having been registered itself.
#[test]
fn a_session_bound_to_main_writes_to_main_even_when_cwd_is_a_linked_worktree() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let wt_parent = tempfile::tempdir().unwrap();
    let wt_path = canonical_dir(&wt_parent).join("task-worktree");
    run_git(
        &repo_path,
        &["worktree", "add", wt_path.to_str().unwrap(), "-b", "task"],
    );

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);

    let register = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["root", "register", "--session-id", "sess-a"],
    );
    assert!(register.status.success(), "register failed: {register:?}");

    let body_path = wt_path.join("draft.md");
    std::fs::write(&body_path, "from the moved-into worktree").unwrap();
    let out = carrier_cmd_with_session(
        &db_path,
        home.path(),
        &wt_path,
        "sess-a",
        &["write", "--file", body_path.to_str().unwrap()],
    );
    assert!(out.status.success(), "carrier write failed: {out:?}");
    let v = json(&out);
    assert_eq!(v["repo"], "acme");
    assert_eq!(v["name"], "main", "must land under main, the LAUNCH root");
    assert_eq!(v["resolved_by"], "session");
    let path = v["path"].as_str().unwrap().to_string();
    assert!(path.starts_with("carriers/acme-main/"), "got: {path}");

    drop(dir);
}

/// A session bound to a REGISTERED lane worktree, run from that same worktree,
/// lands under `<repo>-<lane>` — the mirror of the primary-root case,
/// confirming the session path is not somehow main-only.
#[test]
fn b_session_bound_to_a_lane_worktree_writes_to_that_worktrees_own_root() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let wt_parent = tempfile::tempdir().unwrap();
    let wt_path = canonical_dir(&wt_parent).join("example");
    run_git(
        &repo_path,
        &[
            "worktree",
            "add",
            wt_path.to_str().unwrap(),
            "-b",
            "example",
        ],
    );

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);

    let register = carrier_cmd(
        &db_path,
        home.path(),
        &wt_path,
        &["root", "register", "--session-id", "sess-b"],
    );
    assert!(register.status.success(), "register failed: {register:?}");

    let body_path = wt_path.join("draft.md");
    std::fs::write(&body_path, "lane-launched session").unwrap();
    let out = carrier_cmd_with_session(
        &db_path,
        home.path(),
        &wt_path,
        "sess-b",
        &["write", "--file", body_path.to_str().unwrap()],
    );
    assert!(out.status.success(), "carrier write failed: {out:?}");
    let v = json(&out);
    assert_eq!(v["repo"], "acme");
    assert_eq!(v["name"], "example");
    assert_eq!(v["resolved_by"], "session");
    let path = v["path"].as_str().unwrap().to_string();
    assert!(path.starts_with("carriers/acme-example/"), "got: {path}");

    drop(dir);
}

/// Extracts the BACKTICK-QUOTED command inside a `CARRIER_ROOT_NOT_REGISTERED`
/// `detail` string that begins with "brain carrier root register" — the
/// actual recovery command a reader would copy-paste. A bare
/// `!detail.contains("register --cwd
/// {path}")` is coupled to that EXACT literal substring, not to the
/// property it was meant to stand in for — a rewording that moved a real
/// path elsewhere in the sentence, still near the word "register", could
/// defeat that check while still leaking the path. Extracting the actual
/// command and asserting THAT contains no real path is the property; the
/// literal wording stays pinned exactly once, in `error.rs`'s own unit test
/// (`carrier_root_not_registered_serializes_to_json_and_names_registered_roots_with_paths`).
fn recovery_command_from(detail: &str) -> &str {
    let marker = "`brain carrier root register";
    let start = detail
        .find(marker)
        .expect("a backtick-quoted 'brain carrier root register' command must be present");
    let after_open_backtick = &detail[start + 1..];
    let end = after_open_backtick
        .find('`')
        .expect("the recovery command must be closed by a backtick");
    &after_open_backtick[..end]
}

/// No binding, cwd root resolvable but never registered — the
/// positive control that the refusal actually fires. Non-zero exit, the
/// refusal code, the recovery command IN THE MESSAGE, and nothing written
/// (neither on disk nor in brain's own git log) and no transaction row.
#[test]
fn c_unregistered_cwd_root_is_refused_with_the_recovery_command_and_writes_nothing() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);
    // Deliberately NEVER call `carrier root register`.

    let commits_before = carrier_commit_count(&brain_path);

    let body_path = repo_path.join("draft.md");
    std::fs::write(&body_path, "must never land").unwrap();
    let out = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["write", "--file", body_path.to_str().unwrap()],
    );
    assert!(!out.status.success(), "must exit non-zero: {out:?}");
    let v = json(&out);
    assert_eq!(v["code"], "CARRIER_ROOT_NOT_REGISTERED", "got: {v}");
    let detail = v["detail"].as_str().unwrap();
    // The recovery command is a
    // PLACEHOLDER, never the literal rejected cwd path: this refusal fires
    // precisely when brain cannot tell whether cwd IS the launch root or a
    // worktree merely visited mid-session, so the message must never assert
    // the former by handing back a copy-pasteable command for the latter.
    // Checked against the EXTRACTED command, not the
    // whole message — see `recovery_command_from`'s own doc for why.
    let recovery = recovery_command_from(detail);
    assert!(
        !recovery.contains(repo_path.to_str().unwrap()),
        "recovery command must not contain the rejected cwd path: {recovery}"
    );
    assert!(
        recovery.contains("--session-id"),
        "the recovery command must be the bind form, naming --session-id: {recovery}"
    );

    assert!(
        !brain_path.join("carriers").exists(),
        "nothing may be written to disk on a refusal"
    );
    assert_eq!(
        carrier_commit_count(&brain_path),
        commits_before,
        "no commit may land in brain's history on a refusal"
    );
    assert_eq!(
        open_file_tx_count(&db_path),
        0,
        "no brain_file_transactions row may be left behind"
    );

    drop(dir);
}

/// The refusal must not recommend registering the worktree's own path: the
/// fallback path only runs for an UNBOUND session, so the cwd is usually a
/// worktree the session moved into, not its launch root, and registering it
/// would misfile later carriers. Run from inside a LINKED WORKTREE with a
/// registered (different) primary root.
#[test]
fn c_variant_unregistered_worktree_cwd_does_not_recommend_registering_that_worktree() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);

    // The PRIMARY root ('main') IS registered — this is the realistic
    // shape: a session launched in main (registered by SessionStart), then
    // moved into a task worktree that nobody has registered.
    let register = carrier_cmd(&db_path, home.path(), &repo_path, &["root", "register"]);
    assert!(register.status.success(), "register failed: {register:?}");

    let wt_parent = tempfile::tempdir().unwrap();
    let wt_path = canonical_dir(&wt_parent).join("task-worktree");
    run_git(
        &repo_path,
        &[
            "worktree",
            "add",
            wt_path.to_str().unwrap(),
            "-b",
            "task-worktree",
        ],
    );

    let body_path = wt_path.join("draft.md");
    std::fs::write(&body_path, "must never land under the worktree").unwrap();
    let out = carrier_cmd(
        &db_path,
        home.path(),
        &wt_path,
        &["write", "--file", body_path.to_str().unwrap()],
    );
    assert!(!out.status.success(), "must exit non-zero: {out:?}");
    let v = json(&out);
    assert_eq!(v["code"], "CARRIER_ROOT_NOT_REGISTERED", "got: {v}");
    let detail = v["detail"].as_str().unwrap();
    // Property-based, checked against the EXTRACTED command (see
    // `recovery_command_from`'s own doc): the recovery
    // command must never interpolate ANY real path from this environment —
    // neither the rejected worktree's, nor the registered root's — because
    // the command is a fixed placeholder, computed from
    // nothing this call resolved. Checking only the worktree path would
    // still pass a regression that dropped the placeholder in favor of the
    // OTHER real path in scope.
    let recovery = recovery_command_from(detail);
    assert!(
        !recovery.contains(wt_path.to_str().unwrap()),
        "must not recommend registering the worktree's own path: {recovery}"
    );
    assert!(
        !recovery.contains(repo_path.to_str().unwrap()),
        "must not turn the registered root's own path into a --cwd argument either: {recovery}"
    );
    assert!(
        recovery.contains("--session-id"),
        "the recovery command must be the bind form, naming --session-id: {recovery}"
    );
    // The registered root (main) is named WITH its path, so a session
    // reading this can recognize where it actually started.
    assert!(
        detail.contains(&format!("main ({})", repo_path.to_str().unwrap())),
        "must name the registered root and its path: {detail}"
    );

    drop(dir);
}

/// No `CLAUDE_CODE_SESSION_ID` in the environment: a registered cwd root is
/// written to; an unregistered one is refused, as above.
#[test]
fn e_no_session_id_in_env_registered_writes_unregistered_refuses() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);

    // Unregistered first — `carrier_cmd` strips CLAUDE_CODE_SESSION_ID.
    let body_path = repo_path.join("draft.md");
    std::fs::write(&body_path, "x").unwrap();
    let refused = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["write", "--file", body_path.to_str().unwrap()],
    );
    assert!(!refused.status.success());
    assert_eq!(json(&refused)["code"], "CARRIER_ROOT_NOT_REGISTERED");

    // Now register, and the identical call succeeds.
    let register = carrier_cmd(&db_path, home.path(), &repo_path, &["root", "register"]);
    assert!(register.status.success(), "register failed: {register:?}");
    let ok = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["write", "--file", body_path.to_str().unwrap()],
    );
    assert!(ok.status.success(), "carrier write failed: {ok:?}");
    assert_eq!(json(&ok)["resolved_by"], "cwd");

    drop(dir);
}

/// The PRODUCTION shape: `CLAUDE_CODE_SESSION_ID` genuinely SET in the
/// environment (the ordinary case for every real session), but that session id
/// has no recorded binding, and the cwd root it falls back to is unregistered.
#[test]
fn l3_session_id_set_but_unbound_and_cwd_unregistered_still_refuses() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);
    // Deliberately never register, and never bind "sess-unbound" to anything.

    let body_path = repo_path.join("draft.md");
    std::fs::write(&body_path, "must never land").unwrap();
    let out = carrier_cmd_with_session(
        &db_path,
        home.path(),
        &repo_path,
        "sess-unbound",
        &["write", "--file", body_path.to_str().unwrap()],
    );
    assert!(!out.status.success(), "must exit non-zero: {out:?}");
    assert_eq!(json(&out)["code"], "CARRIER_ROOT_NOT_REGISTERED");

    drop(dir);
}

/// A MALFORMED
/// `CLAUDE_CODE_SESSION_ID` in the environment must be treated as "no
/// session id available" (falls through to cwd), never surfaced as an
/// error. Distinct from `carrier_root_register_rejects_a_malformed_session_id`,
/// which exercises the SAME shape through the `--session-id` FLAG — that
/// path is a deliberate, loud input-validation rejection
/// (`file_tx::validate_session_id`, called directly); this one exercises
/// `resolve_session_id_opt()`'s env-VAR read, whose own doc comment says a
/// malformed value collapses to `None` rather than erroring, precisely
/// because a malformed env value could never have a recorded binding
/// anyway.
#[test]
fn l3_malformed_session_id_in_env_is_treated_as_unbound() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);

    // Registered, so a correct cwd-fallback succeeds — proving the malformed
    // env value did NOT error out, and did NOT block the write.
    let register = carrier_cmd(&db_path, home.path(), &repo_path, &["root", "register"]);
    assert!(register.status.success(), "register failed: {register:?}");

    // A bare "resolved_by == cwd"
    // assertion cannot tell "the malformed value was correctly rejected
    // before any lookup" from "the malformed value was used as a lookup
    // key that simply found nothing" — both produce the same observable
    // result when NO binding exists for it. Close that gap with a POISON
    // BINDING: plant a row for this exact malformed session id, via direct
    // SQL (bypassing `validate_session_id`, which the CLI's own write path
    // would never let create this row), pointing at a SECOND, DIFFERENT
    // registered root. If `resolve_session_id_opt()` ever regressed to
    // using the malformed env value as a lookup key, this write would
    // resolve to the poisoned (wrong) root instead of cwd's — turning this
    // test red on exactly that regression, not merely inconclusive.
    let poison_dir = tempfile::tempdir().unwrap();
    let poison_path = canonical_dir(&poison_dir).join("poison-worktree");
    run_git(
        &repo_path,
        &[
            "worktree",
            "add",
            poison_path.to_str().unwrap(),
            "-b",
            "poison-worktree",
        ],
    );
    let poison_register = carrier_cmd(&db_path, home.path(), &poison_path, &["root", "register"]);
    assert!(
        poison_register.status.success(),
        "poison root register failed: {poison_register:?}"
    );
    let poison_carrier_root_id = json(&poison_register)["carrier_root_id"].as_i64().unwrap();
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO carrier_session_bindings (session_id, carrier_root_id) VALUES (?1, ?2)",
            rusqlite::params!["has a slash/in-it", poison_carrier_root_id],
        )
        .unwrap();
    }

    let body_path = repo_path.join("draft.md");
    std::fs::write(&body_path, "should land under cwd").unwrap();
    let out = carrier_cmd_with_session(
        &db_path,
        home.path(),
        &repo_path,
        "has a slash/in-it",
        &["write", "--file", body_path.to_str().unwrap()],
    );
    assert!(
        out.status.success(),
        "a malformed env session id must not error the write: {out:?}"
    );
    let v = json(&out);
    assert_eq!(
        v["resolved_by"], "cwd",
        "must fall through to cwd, not treat the malformed value as a binding key: {v}"
    );
    assert_eq!(
        v["name"], "main",
        "must NOT resolve to the poisoned worktree root — that would only happen if the \
         malformed value were used as a lookup key: {v}"
    );

    drop(dir);
}

/// A second bind for the same session — here, to a DIFFERENT root — must not
/// move the recorded launch root. Exercised end to end: the register ack
/// itself reports the pre-existing binding, and a subsequent `carrier write`
/// from the SECOND root still lands under the FIRST.
#[test]
fn f_second_bind_for_the_same_session_does_not_move_the_launch_root() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let wt_parent = tempfile::tempdir().unwrap();
    let wt_path = canonical_dir(&wt_parent).join("lane-f");
    run_git(
        &repo_path,
        &["worktree", "add", wt_path.to_str().unwrap(), "-b", "lane-f"],
    );

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);

    let first_register = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["root", "register", "--session-id", "sess-f"],
    );
    assert!(first_register.status.success());
    let first_v = json(&first_register);
    let main_root_id = first_v["carrier_root_id"].as_i64().unwrap();
    assert_eq!(first_v["session_newly_bound"], true);
    assert_eq!(first_v["session_bound_root_id"], main_root_id);

    // A SECOND bind, same session, a DIFFERENT (also registered) root.
    let second_register = carrier_cmd(
        &db_path,
        home.path(),
        &wt_path,
        &["root", "register", "--session-id", "sess-f"],
    );
    assert!(second_register.status.success());
    let second_v = json(&second_register);
    let lane_root_id = second_v["carrier_root_id"].as_i64().unwrap();
    assert_ne!(
        lane_root_id, main_root_id,
        "fixture invariant: the two roots must be genuinely distinct rows"
    );
    assert_eq!(
        second_v["session_newly_bound"], false,
        "the second bind must be a no-op"
    );
    assert_eq!(
        second_v["session_bound_root_id"], main_root_id,
        "must still report the FIRST (pre-existing) binding, not the lane just registered"
    );

    // A carrier write from the SECOND (lane) root, under the SAME session,
    // must still land under the FIRST (main).
    let body_path = wt_path.join("draft.md");
    std::fs::write(&body_path, "still main's, despite writing from lane-f").unwrap();
    let out = carrier_cmd_with_session(
        &db_path,
        home.path(),
        &wt_path,
        "sess-f",
        &["write", "--file", body_path.to_str().unwrap()],
    );
    assert!(out.status.success(), "carrier write failed: {out:?}");
    let v = json(&out);
    assert_eq!(v["name"], "main", "the launch root must not have moved");
    assert_eq!(v["resolved_by"], "session");

    drop(dir);
}

/// `carrier get` (no args) from a moved-into worktree, with a bound session,
/// returns the LAUNCH root's newest carrier — not whatever's under the cwd it
/// is currently sitting in.
#[test]
fn h_carrier_get_from_a_moved_into_worktree_with_a_bound_session_returns_the_launch_roots_carrier()
{
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);

    let register = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["root", "register", "--session-id", "sess-h"],
    );
    assert!(register.status.success(), "register failed: {register:?}");

    let body_path = repo_path.join("draft.md");
    std::fs::write(&body_path, "the launch root's own carrier").unwrap();
    let write = carrier_cmd_with_session(
        &db_path,
        home.path(),
        &repo_path,
        "sess-h",
        &["write", "--file", body_path.to_str().unwrap()],
    );
    assert!(write.status.success(), "carrier write failed: {write:?}");

    let wt_parent = tempfile::tempdir().unwrap();
    let wt_path = canonical_dir(&wt_parent).join("moved-into");
    run_git(
        &repo_path,
        &[
            "worktree",
            "add",
            wt_path.to_str().unwrap(),
            "-b",
            "moved-into",
        ],
    );

    let out = carrier_cmd_with_session(&db_path, home.path(), &wt_path, "sess-h", &["get"]);
    assert!(out.status.success(), "carrier get failed: {out:?}");
    let v = json(&out);
    assert_eq!(v["repo"], "acme");
    assert_eq!(v["name"], "main", "must be the LAUNCH root's carrier");
    assert_eq!(v["body"], "the launch root's own carrier");

    drop(dir);
}

/// Explicit `--repo`/`--name` behave the same with a session binding present:
/// an explicit `get` must never be overridden by whatever root the calling
/// session is bound to. Binds the session to `acme`/`main`, then asks for
/// `other`/`main` explicitly under that SAME session: the explicit pair must
/// win, proving `CarrierAction::Get`'s `(Some(r), Some(n))` branch never
/// consults the binding at all (see `main.rs` — that branch short-circuits
/// before `resolve_carrier_read_identity` is even called).
#[test]
fn requirement_4_explicit_get_is_not_overridden_by_a_session_binding() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);
    add_repo(&db_path, "other", "/tmp/other-nonexistent", project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    let acme_shard = brain_path.join("carriers/acme-main/2026-08");
    std::fs::create_dir_all(&acme_shard).unwrap();
    std::fs::write(acme_shard.join("2026-08-17-001.md"), "acme's own carrier").unwrap();
    let other_shard = brain_path.join("carriers/other-main/2026-08");
    std::fs::create_dir_all(&other_shard).unwrap();
    std::fs::write(other_shard.join("2026-08-17-001.md"), "other's own carrier").unwrap();
    let home = home_pointing_at(&brain_path);

    let register = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["root", "register", "--session-id", "sess-req4"],
    );
    assert!(register.status.success(), "register failed: {register:?}");

    let out = carrier_cmd_with_session(
        &db_path,
        home.path(),
        &repo_path,
        "sess-req4",
        &["get", "--repo", "other", "--name", "main"],
    );
    assert!(out.status.success(), "carrier get failed: {out:?}");
    let v = json(&out);
    assert_eq!(
        v["body"], "other's own carrier",
        "explicit --repo/--name must win over the session's bound root (acme)"
    );

    drop(dir);
}

/// If `carrier_session_bindings` is absent, `carrier write` must fail LOUDLY
/// saying the database is too old — never silently fall through to the cwd-only path. The
/// table-missing check must fire before ANYTHING else (`resolve_brain_root`, git, `repos`) is
/// even touched.
#[test]
fn requirement_6_carrier_write_fails_loudly_when_the_bindings_table_is_missing() {
    let (dir, db_path) = setup_test_db();
    rusqlite::Connection::open(&db_path)
        .unwrap()
        .execute("DROP TABLE carrier_session_bindings", [])
        .unwrap();

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    init_repo(&brain_path);
    let home = home_pointing_at(&brain_path);

    let cwd = tempfile::tempdir().unwrap();
    let body_path = brain_path.join("draft.md");
    std::fs::write(&body_path, "irrelevant").unwrap();

    let out = carrier_cmd(
        &db_path,
        home.path(),
        cwd.path(),
        &["write", "--file", body_path.to_str().unwrap()],
    );
    assert!(!out.status.success());
    let v = json(&out);
    assert_eq!(v["code"], "CARRIER_BINDINGS_TABLE_MISSING", "got: {v}");
    assert!(
        v["detail"]
            .as_str()
            .unwrap()
            .contains("older than this brain supports"),
        "got: {v}"
    );

    drop(dir);
}

/// A malformed `--session-id` (the same shape `file_tx::resolve_session_id`
/// would reject) is refused at `carrier root register`, not silently
/// accepted as a binding key.
#[test]
fn carrier_root_register_rejects_a_malformed_session_id() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    let home = home_pointing_at(&brain_path);

    let out = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["root", "register", "--session-id", "has a slash/in-it"],
    );
    assert!(!out.status.success());
    assert_eq!(json(&out)["code"], "INVALID_SESSION_ID", "got: {out:?}");

    // The malformed id must be caught BEFORE the root registration
    // write, not merely reported alongside it: a rejected call leaves
    // nothing registered, not a registered root plus a failure.
    let list_out = carrier_cmd(&db_path, home.path(), &repo_path, &["root", "list"]);
    assert!(list_out.status.success());
    assert_eq!(
        json(&list_out).as_array().map(Vec::len),
        Some(0),
        "root registration was committed despite the rejected session id: {list_out:?}"
    );

    drop(dir);
}

/// `carrier root register --session-id` against a database where `carrier_roots` exists but
/// `carrier_session_bindings` does not must leave NOTHING half-saved: the table check runs
/// before the register write, so a call that reports total failure has registered nothing.
#[test]
fn m1_register_with_session_id_leaves_nothing_half_saved_when_bindings_table_missing() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute("DROP TABLE carrier_session_bindings", [])
            .unwrap();
    }

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    let home = home_pointing_at(&brain_path);

    let out = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["root", "register", "--session-id", "sess-m1"],
    );
    assert!(!out.status.success());
    assert_eq!(
        json(&out)["code"],
        "CARRIER_BINDINGS_TABLE_MISSING",
        "got: {out:?}"
    );

    // `carrier_roots` itself still exists (only the bindings table was dropped) — so this
    // list call succeeds, and the point is that it comes back EMPTY: the
    // register write must never have run.
    let list_out = carrier_cmd(&db_path, home.path(), &repo_path, &["root", "list"]);
    assert!(list_out.status.success());
    assert_eq!(
        json(&list_out).as_array().map(Vec::len),
        Some(0),
        "root registration was committed despite the missing bindings table: {list_out:?}"
    );

    drop(dir);
}

/// `carrier_root_register` and `bind_session` run in one transaction: as two
/// autocommit statements, a bind failure other than the missing-table case
/// (covered by `m1_...` above) would leave the root row committed while the
/// call reported failure. Proven here by planting a `BEFORE INSERT` trigger
/// that deterministically aborts ONE specific session id's bind — a poison
/// value, not a real concurrency race, but it exercises the same "the SECOND
/// statement in the pair fails" shape `SQLITE_BUSY` would, without needing
/// genuine contention to reproduce in a test.
#[test]
fn register_and_bind_rolls_back_the_root_when_the_bind_fails_for_any_other_reason() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

    let poison_session = "poison-session-register-and-bind";
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(&format!(
            "CREATE TRIGGER poison_bind
             BEFORE INSERT ON carrier_session_bindings
             WHEN NEW.session_id = '{poison_session}'
             BEGIN
                 SELECT RAISE(ABORT, 'simulated bind failure');
             END;"
        ))
        .unwrap();
    }

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    let home = home_pointing_at(&brain_path);

    let out = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["root", "register", "--session-id", poison_session],
    );
    assert!(
        !out.status.success(),
        "the planted trigger must make the bind fail: {out:?}"
    );

    // The register half must have been ROLLED BACK along with the failed
    // bind — not left committed because it ran "first."
    let list_out = carrier_cmd(&db_path, home.path(), &repo_path, &["root", "list"]);
    assert!(list_out.status.success());
    assert_eq!(
        json(&list_out).as_array().map(Vec::len),
        Some(0),
        "the root registration must roll back when the bind fails, not stay half-saved: {list_out:?}"
    );

    // And no binding row exists either — the trigger fired BEFORE insert,
    // so nothing to check there beyond the rollback already proven above.
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let bound: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM carrier_session_bindings WHERE session_id = ?1",
            [poison_session],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(bound, 0);

    drop(dir);
}

// ---------------------------------------------------------------------
// `carrier list`
// ---------------------------------------------------------------------

#[test]
fn carrier_list_with_explicit_repo_and_name_lists_the_series_without_requiring_registration() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);
    // Deliberately NEVER call `carrier root register` — proves `list` with
    // both flags given reads the series directly, the same "identity found
    // by the key" property `get` has.

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    let shard = brain_path.join("carriers/acme-main/2026-08");
    std::fs::create_dir_all(&shard).unwrap();
    std::fs::write(shard.join("2026-08-17-001.md"), "one").unwrap();
    std::fs::write(shard.join("2026-08-17-002.md"), "two").unwrap();
    let home = home_pointing_at(&brain_path);

    let out = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["list", "--repo", "acme", "--name", "main"],
    );
    assert!(out.status.success(), "carrier list failed: {out:?}");
    let v = json(&out);
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["sequence"], 1);
    assert_eq!(rows[1]["sequence"], 2);

    drop(dir);
}

#[test]
fn carrier_list_omitting_name_covers_all_roots_of_a_repo() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");

    let repo_dir = tempfile::tempdir().unwrap();
    let repo_path = canonical_dir(&repo_dir);
    init_repo(&repo_path);
    add_repo(&db_path, "acme", repo_path.to_str().unwrap(), project_id);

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

    assert!(
        brain(
            &db_path,
            &[
                "carrier",
                "root",
                "register",
                "--cwd",
                repo_path.to_str().unwrap()
            ],
        )
        .status
        .success()
    );
    assert!(
        brain(
            &db_path,
            &[
                "carrier",
                "root",
                "register",
                "--cwd",
                wt_path.to_str().unwrap()
            ],
        )
        .status
        .success()
    );

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    std::fs::create_dir_all(brain_path.join("carriers/acme-main/2026-08")).unwrap();
    std::fs::write(
        brain_path.join("carriers/acme-main/2026-08/2026-08-17-001.md"),
        "main carrier",
    )
    .unwrap();
    std::fs::create_dir_all(brain_path.join("carriers/acme-feature-x/2026-08")).unwrap();
    std::fs::write(
        brain_path.join("carriers/acme-feature-x/2026-08/2026-08-17-001.md"),
        "feature carrier",
    )
    .unwrap();
    let home = home_pointing_at(&brain_path);

    let out = carrier_cmd(
        &db_path,
        home.path(),
        &repo_path,
        &["list", "--repo", "acme"],
    );
    assert!(out.status.success(), "carrier list failed: {out:?}");
    let v = json(&out);
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let names: std::collections::BTreeSet<String> = rows
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        names,
        std::collections::BTreeSet::from(["main".to_string(), "feature-x".to_string()])
    );

    drop(dir);
}

#[test]
fn carrier_list_omitting_both_covers_every_root_of_every_repo() {
    let (dir, db_path) = setup_test_db();
    let project_id = create_project(&db_path, "acme");
    let other_project_id = create_project(&db_path, "beta");

    let repo_a_dir = tempfile::tempdir().unwrap();
    let repo_a_path = canonical_dir(&repo_a_dir);
    init_repo(&repo_a_path);
    add_repo(&db_path, "acme", repo_a_path.to_str().unwrap(), project_id);

    let repo_b_dir = tempfile::tempdir().unwrap();
    let repo_b_path = canonical_dir(&repo_b_dir);
    init_repo(&repo_b_path);
    add_repo(
        &db_path,
        "beta",
        repo_b_path.to_str().unwrap(),
        other_project_id,
    );

    assert!(
        brain(
            &db_path,
            &[
                "carrier",
                "root",
                "register",
                "--cwd",
                repo_a_path.to_str().unwrap()
            ],
        )
        .status
        .success()
    );
    assert!(
        brain(
            &db_path,
            &[
                "carrier",
                "root",
                "register",
                "--cwd",
                repo_b_path.to_str().unwrap()
            ],
        )
        .status
        .success()
    );

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    std::fs::create_dir_all(brain_path.join("carriers/acme-main/2026-08")).unwrap();
    std::fs::write(
        brain_path.join("carriers/acme-main/2026-08/2026-08-17-001.md"),
        "acme",
    )
    .unwrap();
    std::fs::create_dir_all(brain_path.join("carriers/beta-main/2026-08")).unwrap();
    std::fs::write(
        brain_path.join("carriers/beta-main/2026-08/2026-08-17-001.md"),
        "beta",
    )
    .unwrap();
    let home = home_pointing_at(&brain_path);

    let out = carrier_cmd(&db_path, home.path(), &repo_a_path, &["list"]);
    assert!(out.status.success(), "carrier list failed: {out:?}");
    let v = json(&out);
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let repos: std::collections::BTreeSet<String> = rows
        .iter()
        .map(|r| r["repo"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        repos,
        std::collections::BTreeSet::from(["acme".to_string(), "beta".to_string()])
    );

    drop(dir);
}

#[test]
fn carrier_list_empty_when_nothing_matches() {
    let (dir, db_path) = setup_test_db();

    let brain_dir = tempfile::tempdir().unwrap();
    let brain_path = canonical_dir(&brain_dir);
    let home = home_pointing_at(&brain_path);
    let cwd = tempfile::tempdir().unwrap();

    let out = carrier_cmd(&db_path, home.path(), cwd.path(), &["list"]);
    assert!(out.status.success(), "carrier list failed: {out:?}");
    let v = json(&out);
    assert_eq!(v.as_array().unwrap().len(), 0);

    drop(dir);
}

// ---------------------------------------------------------------------
// Retention is UNENFORCED — positive-control test
// ---------------------------------------------------------------------

/// Parse the `Commands:` block of a clap `--help` rendering into subcommand
/// NAMES (never `help`, which clap auto-adds and is not a real node): a line
/// with EXACTLY two leading spaces, not three or more. That precision is
/// load-bearing: a wrapped multi-line description continuation is indented
/// DEEPER than two spaces, and without this exact check its first word would
/// be misread as a bogus subcommand name.
fn parse_subcommand_names(help_text: &str) -> Vec<String> {
    let Some(commands_idx) = help_text.find("Commands:") else {
        return vec![];
    };
    let after = &help_text[commands_idx + "Commands:".len()..];
    let end = after.find("Options:").unwrap_or(after.len());
    let block = &after[..end];
    let mut names = Vec::new();
    for line in block.lines() {
        let Some(rest) = line.strip_prefix("  ") else {
            continue;
        };
        if rest.starts_with(' ') || rest.starts_with('\t') || rest.is_empty() {
            continue; // deeper-indented continuation, or a blank separator line
        }
        if let Some(name) = rest.split_whitespace().next()
            && name != "help"
        {
            names.push(name.to_string());
        }
    }
    names
}

/// Recursively collect EVERY subcommand name reachable under `path` — every
/// node's own children, and their children in turn — by actually invoking
/// `brain <path...> --help` at each level. This is a STRUCTURAL enumeration
/// of the subcommand tree, not a prose grep: a nested `carrier root delete`
/// would be caught (a top-level-only `carrier --help` grep would miss it,
/// since `root`'s own children never appear in `carrier --help`'s own
/// `Commands:` block), and a doc comment mentioning the word "delete"
/// cannot produce a false positive (only real subcommand NAMES are ever
/// collected, never prose).
fn collect_all_subcommand_names(path: &[&str]) -> Vec<String> {
    let mut args: Vec<&str> = path.to_vec();
    args.push("--help");
    let out = brain_command().args(&args).output().unwrap();
    assert!(out.status.success(), "{path:?} --help failed: {out:?}");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let names = parse_subcommand_names(&text);

    let mut all = names.clone();
    for name in &names {
        let mut child: Vec<&str> = path.to_vec();
        child.push(name);
        all.extend(collect_all_subcommand_names(&child));
    }
    all
}

/// No delete verb exists ANYWHERE in the `carrier` subcommand tree — not just
/// at the top level. ⚠ Absence claim, so it needs its POSITIVE CONTROL: the
/// SAME recursive enumeration must return `delete` when pointed at `file`, so
/// the zero at `carrier` is proven to be a real absence rather than a
/// broken/miscounting instrument. This is a narrower claim than "retention is
/// enforced" — `brain file delete` still reaches `carriers/**` (see
/// `carrier_file.rs`'s module doc): retention is a convention on THIS
/// surface, never a mechanism.
#[test]
fn no_delete_verb_exists_anywhere_in_the_carrier_namespace_positive_control_on_file() {
    let carrier_names = collect_all_subcommand_names(&["carrier"]);
    assert!(
        !carrier_names.iter().any(|n| n == "delete"),
        "a subcommand literally named 'delete' exists somewhere under `carrier`: {carrier_names:?}"
    );

    let file_names = collect_all_subcommand_names(&["file"]);
    assert!(
        file_names.iter().any(|n| n == "delete"),
        "positive control failed — no 'delete' subcommand found anywhere under `file` \
         either, so the carrier zero above is not a trustworthy signal: {file_names:?}"
    );
}
