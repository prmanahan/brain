// ─── Test-helper lint carve-out ──────────────────────────────────────────
// The root `clippy.toml`'s `allow-*-in-tests` settings only reach code inside
// `#[test]`-attributed functions, not the helper functions this file defines.
#![expect(
    clippy::unwrap_used,
    reason = "test helper functions outside #[test] itself; root clippy.toml's \
              allow-*-in-tests carve-outs don't reach them"
)]

//! Reconciliation check — "no command emits JSON by default" is a claim about
//! the WHOLE write-ack subcommand surface, verified here by ENUMERATION rather
//! than by spot-check.
//!
//! Every write-ack command named in `main.rs`'s `output_shape` classification
//! table is invoked exactly ONCE (state-chained — a later step's
//! `--id`/`--task-id`/etc. reads an id a prior step's AUTOINCREMENT is known
//! to have produced, deterministically, since this file drives the sequence
//! single-threaded against one fixture DB) with NO `--json`, and its stdout
//! is asserted:
//!   1. to NOT parse as JSON;
//!   2. to look like the compact renderer's actual shape (contains a
//!      `key: value` line, or is empty for the zero-declared-column case) —
//!      cheap extra structure beyond "didn't parse", still from the ONE
//!      call, so it carries no double-mutation risk on a non-idempotent
//!      create.
//!
//! `--json` key-set fidelity (does each declared `Shape::Record` column list
//! match the handler's real return keys) is checked by hand against a `--json`
//! run per command. It is not re-run per command here: a second real
//! invocation of the SAME mutating command inside this file would double the
//! mutation (breaking UNIQUE constraints on `project`/`repo` names)
//! or change the command's own OUTPUT SHAPE — testing that
//! honestly needs the state-independent unit coverage `compact::tests`
//! already carries for the renderer, not a second live mutation here.
//!
//! Read commands (`task get`, `task list`, ...) are NOT re-enumerated here;
//! this file's scope is write acks.

use crate::common;
use common::init_brain_repo;

use super::common::brain_command;

/// Run `brain --db <db_path> <argv...>` with NO `--json`, and return
/// `(exit_success, stdout)`.
fn run(db_path: &str, argv: &[&str]) -> (bool, String) {
    let mut full: Vec<&str> = vec!["--db", db_path];
    full.extend_from_slice(argv);
    let out = brain_command().args(&full).output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

/// The one check this whole file exists to run — see the module doc. Every
/// call site names a NON-EMPTY expected column so this always exercises the
/// "looks like `key: value`" shape assertion; commands with an empty
/// declared column list don't occur in this write-ack surface (every one of
/// them returns at least one field).
fn assert_default_is_compact_not_json(db_path: &str, argv: &[&str], one_expected_key: &str) {
    let (ok, compact) = run(db_path, argv);
    assert!(ok, "{argv:?} failed in default mode; stdout: {compact}");
    assert!(
        serde_json::from_str::<serde_json::Value>(&compact).is_err(),
        "{argv:?} emitted JSON by default — the compact default is missing \
         for this command; stdout: {compact}"
    );
    assert!(
        compact.contains(&format!("{one_expected_key}:")),
        "{argv:?} default stdout does not look like compact `key: value` \
         output (missing {one_expected_key:?} label); stdout: {compact}"
    );
}

#[test]
fn every_write_ack_is_compact_not_json_by_default() {
    // `init_brain_repo` builds a throwaway git repo + an initialized DB — gives
    // us every table and a real git worktree for the `file` verbs
    // exercised at the end of this test.
    let (repo, db_path) = init_brain_repo();
    assert_default_is_compact_not_json(&db_path, &["migrate"], "schema_version");

    // ── project ──────────────────────────────────────────────────────────
    assert_default_is_compact_not_json(
        &db_path,
        &["project", "create", "--name", "probe-proj"],
        "project_id",
    );
    assert_default_is_compact_not_json(
        &db_path,
        &["project", "update", "1", "--status", "active"],
        "status",
    );

    // ── repo ──────────────────────────────────────────────────────────────
    assert_default_is_compact_not_json(
        &db_path,
        &[
            "repo",
            "add",
            "--name",
            "probe-repo",
            "--path",
            "/tmp/probe-repo",
        ],
        "repo_id",
    );
    assert_default_is_compact_not_json(
        &db_path,
        &[
            "repo",
            "update",
            "probe-repo",
            "--path",
            "/tmp/probe-repo-2",
        ],
        "status",
    );
    // No-mutable-flags fast path — same shape, still a fresh call.
    assert_default_is_compact_not_json(&db_path, &["repo", "update", "probe-repo"], "status");

    // ── carrier root register ───────────────────────────────────────────────
    // `carrier root register` returns the same write-ack shape as `project
    // create`/`repo add` (both enumerated above). Needs a
    // REAL git repo (the resolver shells out to `git rev-parse`), so this
    // gets its own throwaway checkout + dedicated `project`/`repo` row
    // rather than reusing `probe-repo` above, whose path is a fictitious
    // string (`/tmp/probe-repo`) and which is later mutated/removed by this
    // same test.
    let carrier_repo_dir = tempfile::tempdir().unwrap();
    let carrier_repo_path = carrier_repo_dir.path().canonicalize().unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .current_dir(&carrier_repo_path)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);
    std::fs::write(carrier_repo_path.join("README.md"), "seed\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-q", "-m", "seed"]);

    let (ok, project_create_json) = {
        let mut full: Vec<&str> = vec!["--db", &db_path, "--json"];
        full.extend_from_slice(&["project", "create", "--name", "carrier-probe-proj"]);
        let out = brain_command().args(&full).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    assert!(
        ok,
        "carrier-probe-proj create failed: {project_create_json}"
    );
    let carrier_project_id = serde_json::from_str::<serde_json::Value>(&project_create_json)
        .unwrap()["project_id"]
        .as_i64()
        .unwrap();

    let (ok, _) = run(
        &db_path,
        &[
            "repo",
            "add",
            "--name",
            "carrier-probe-repo",
            "--path",
            carrier_repo_path.to_str().unwrap(),
            "--project",
            &carrier_project_id.to_string(),
        ],
    );
    assert!(ok, "carrier-probe-repo add failed");

    assert_default_is_compact_not_json(
        &db_path,
        &[
            "carrier",
            "root",
            "register",
            "--cwd",
            carrier_repo_path.to_str().unwrap(),
        ],
        "carrier_root_id",
    );

    // ── carrier write ───────────────────────────────────────────────────────
    // `carrier write` resolves its identity via cwd (like `carrier root
    // register` above — reuses `carrier_repo_path`) but COMMITS into a
    // SEPARATE repo: `[file].root`, same as `brain file`. Sandboxes `HOME`
    // exactly like `run_file`/`file_cmd` below (never a real
    // docs repository), pointed at `repo` — the SAME throwaway brain repo
    // `init_brain_repo()` built at the top of this test, and the one
    // `run_file_write_acks` reuses again at the very end.
    {
        let carrier_body_path = carrier_repo_path.join("carrier-body-for-write-test.md");
        std::fs::write(&carrier_body_path, "compact-probe carrier body").unwrap();

        let write_home = tempfile::tempdir().unwrap();
        let config_dir = write_home.path().join(".config/puck");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(
            config_dir.join("brain.toml"),
            format!(
                "[database]\npath = \"unused\"\n\n[file]\nroot = \"{}\"\n",
                repo.path().display()
            ),
        )
        .unwrap();

        let out = brain_command()
            .args([
                "--db",
                &db_path,
                "carrier",
                "write",
                "--file",
                carrier_body_path.to_str().unwrap(),
            ])
            .current_dir(&carrier_repo_path)
            .env("HOME", write_home.path())
            // This test's cwd is registered (above) but no session is
            // bound to it, so resolution must fall through to cwd. Strip any
            // ambient session id so that fallthrough is what's actually under
            // test, not whatever session launched this test binary.
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .output()
            .unwrap();
        let compact = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "carrier write failed in default mode; stdout: {compact}"
        );
        assert!(
            serde_json::from_str::<serde_json::Value>(&compact).is_err(),
            "carrier write emitted JSON by default — the compact default is \
             missing for this command; stdout: {compact}"
        );
        assert!(
            compact.contains("path:"),
            "carrier write default stdout does not look like compact `key: value` \
             output (missing \"path:\" label); stdout: {compact}"
        );
        // `resolved_by` is a declared compact column (`CARRIER_WRITE_COLUMNS` in
        // main.rs), not just a `--json` field. Without this assertion, dropping it
        // from that column list would leave every check in this file green.
        assert!(
            compact.contains("resolved_by: cwd"),
            "carrier write default stdout is missing the resolved_by compact \
             column; stdout: {compact}"
        );
    }

    // ── task ──────────────────────────────────────────────────────────────
    assert_default_is_compact_not_json(
        &db_path,
        &["task", "create", "--title", "probe task"],
        "task_id",
    );
    assert_default_is_compact_not_json(
        &db_path,
        &["task", "update", "1", "--status", "open"],
        "status",
    );

    // ── activity ──────────────────────────────────────────────────────────
    assert_default_is_compact_not_json(
        &db_path,
        &[
            "activity",
            "log",
            "--actor",
            "tester",
            "--action",
            "did-thing",
        ],
        "activity_id",
    );

    // `repo remove` last, after nothing else references it.
    assert_default_is_compact_not_json(&db_path, &["repo", "remove", "probe-repo"], "status");

    // ── file ──────────────────────────────────────────────────────────────
    run_file_write_acks(repo.path(), &db_path);
}

/// `brain file` needs its own runner (not the shared `run` helper above):
/// resolution reads `[file].root` from `~/.config/puck/brain.toml` only
/// so every call needs a throwaway `HOME` pointed at the sandbox
/// repo, plus `CLAUDE_CODE_SESSION_ID`. Mirrors `common::file_cmd`, except
/// this one never passes `--json` — this file's whole point is checking the
/// DEFAULT.
fn run_file(
    db_path: &str,
    repo: &std::path::Path,
    session_id: &str,
    argv: &[&str],
) -> (bool, String) {
    let home = tempfile::tempdir().unwrap();
    let config_dir = home.path().join(".config/puck");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("brain.toml"),
        format!(
            "[database]\npath = \"unused\"\n\n[file]\nroot = \"{}\"\n",
            repo.display()
        ),
    )
    .unwrap();

    let mut full: Vec<&str> = vec!["--db", db_path, "file"];
    full.extend_from_slice(argv);

    let out = brain_command()
        .args(&full)
        .env("BRAIN_DB_PATH", db_path)
        .env("HOME", home.path())
        .env("CLAUDE_CODE_SESSION_ID", session_id)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

fn assert_file_default_is_compact_not_json(
    db_path: &str,
    repo: &std::path::Path,
    session_id: &str,
    argv: &[&str],
    one_expected_key: &str,
) {
    let (ok, compact) = run_file(db_path, repo, session_id, argv);
    assert!(
        ok,
        "file {argv:?} failed in default mode; stdout: {compact}"
    );
    assert!(
        serde_json::from_str::<serde_json::Value>(&compact).is_err(),
        "file {argv:?} emitted JSON by default: {compact}"
    );
    assert!(
        compact.contains(&format!("{one_expected_key}:")),
        "file {argv:?} default stdout does not look like compact `key: value` \
         output (missing {one_expected_key:?} label); stdout: {compact}"
    );
}

fn run_file_write_acks(repo: &std::path::Path, db_path: &str) {
    let session_id = "compact-default-probe-session";
    assert_file_default_is_compact_not_json(
        db_path,
        repo,
        session_id,
        &["begin", "--message", "probe commit"],
        "session_id",
    );
    assert_file_default_is_compact_not_json(
        db_path,
        repo,
        session_id,
        &["add", "probe.md", "--content", "hello"],
        "operation",
    );
    assert_file_default_is_compact_not_json(
        db_path,
        repo,
        session_id,
        &["update", "probe.md", "--content", "hello again"],
        "operation",
    );
    assert_file_default_is_compact_not_json(
        db_path,
        repo,
        session_id,
        &["delete", "probe.md"],
        "operation",
    );
    assert_file_default_is_compact_not_json(db_path, repo, session_id, &["end"], "committed");

    // `abort` needs its own open transaction — begin again, then abort it.
    assert_file_default_is_compact_not_json(
        db_path,
        repo,
        session_id,
        &["begin", "--message", "probe commit for abort"],
        "session_id",
    );
    assert_file_default_is_compact_not_json(db_path, repo, session_id, &["abort"], "worktree_path");
}
