// ─── Test-helper lint carve-out ──────────────────────────────────────────
// The root `clippy.toml`'s `allow-*-in-tests` settings only reach code inside
// `#[test]`-attributed functions, not the plain helper functions this file
// and `common/mod.rs` share (`json`, `git`, `init_brain_repo`, ...).
// `expect`, not `allow`, so this leaves the gate the moment nothing here
// needs it any more.
#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helper functions outside #[test] itself; root clippy.toml's \
              allow-*-in-tests carve-outs don't reach them"
)]

//! CLI-level integration tests for `brain file`.
//!
//! The core transaction/retry logic is unit-tested directly against
//! `brain_core::file_tx` (see that module's `#[cfg(test)]` suite). These
//! tests instead exercise the actual `brain` binary end to end — argument
//! parsing, `CLAUDE_CODE_SESSION_ID` resolution, JSON output shape, exit
//! codes — proving the wiring works, not re-deriving the retry logic.
//!
//! ⛔ SANDBOX CONSTRAINT: every test here runs against a throwaway git repo
//! built by `common::init_brain_repo()` inside a `tempfile::tempdir()`.
//! NEVER against a real docs repository. `common::file_cmd` structurally pins the
//! resolved `[file].root` to the sandbox via a throwaway `HOME`
//! (see its doc comment); `assert_sandboxed` is the positive control
//! confirming that mechanism actually worked, called after every `begin`
//! in this file.

use super::common::brain_command;
use crate::common;

use common::{assert_sandboxed, file_cmd, init_brain_repo};
use std::path::Path;
use std::process::Command as StdCommand;

/// `begin` requires `--message`. Content is not validated by design (it is a
/// taste concern, not brain's job), so every test that doesn't care about the
/// message's specific text uses this one constant rather than a fresh ad hoc
/// string per call site.
const TEST_MESSAGE: &str = "test commit message";

fn json(out: &std::process::Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout was not JSON: {e}; stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

fn git(repo: &Path, args: &[&str]) -> std::process::Output {
    StdCommand::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap()
}

/// Asserts a `file_cmd` SETUP call succeeded, printing stderr on failure —
/// a setup failure now surfaces immediately with a clear message instead of
/// silently continuing and failing several lines later on a confusing
/// downstream assertion.
fn assert_ok(out: std::process::Output, context: &str) -> std::process::Output {
    assert!(
        out.status.success(),
        "{context} failed; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

/// `begin` + sandbox positive control, returning the worktree path. Every
/// test that opens a transaction goes through this rather than a bare
/// `file_cmd(..., &["begin"])`, so `assert_sandboxed` cannot be skipped by
/// omission.
fn begin_sandboxed(db_path: &str, session: &str, repo: &Path) -> String {
    let out = assert_ok(
        file_cmd(db_path, session, &["begin", "--message", TEST_MESSAGE]),
        "begin",
    );
    let worktree_path = json(&out)["worktree_path"].as_str().unwrap().to_string();
    assert_sandboxed(&worktree_path, repo);
    worktree_path
}

// ------------------------------------------------------------------
// begin, implicit close, end
// ------------------------------------------------------------------

#[test]
fn begin_succeeds_and_worktree_path_is_sandboxed() {
    let (repo, db_path) = init_brain_repo();
    let out = assert_ok(
        file_cmd(
            &db_path,
            "session-begin",
            &["begin", "--message", TEST_MESSAGE],
        ),
        "begin",
    );

    let v = json(&out);
    assert_sandboxed(v["worktree_path"].as_str().unwrap(), repo.path());
    assert_eq!(v["session_id"], "session-begin");
    assert!(v["implicit_close"].is_null());
}

#[test]
fn end_with_no_transaction_open_errors_clearly() {
    let (_repo, db_path) = init_brain_repo();
    let out = file_cmd(&db_path, "session-no-tx", &["end"]);
    assert!(!out.status.success());
    let v = json(&out);
    assert_eq!(v["code"], "NO_OPEN_TRANSACTION");
}

#[test]
fn begin_twice_with_a_write_between_implicitly_closes_and_lands_one_commit() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-t5";

    begin_sandboxed(&db_path, session, repo.path());

    assert_ok(
        file_cmd(
            &db_path,
            session,
            &["add", "note.md", "--content", "hello\n"],
        ),
        "add",
    );

    let begin2 = assert_ok(
        file_cmd(
            &db_path,
            session,
            &["begin", "--message", "second transaction message"],
        ),
        "second begin",
    );
    let v2 = json(&begin2);
    assert_sandboxed(v2["worktree_path"].as_str().unwrap(), repo.path());
    assert!(
        !v2["implicit_close"].is_null(),
        "second begin must report an implicit close"
    );
    assert_eq!(v2["implicit_close"]["committed"], true);
    assert_eq!(
        v2["implicit_close"]["files_changed"],
        serde_json::json!(["note.md"])
    );

    // Exactly one worktree left (the second, still-open transaction) plus
    // the primary checkout.
    let list = git(repo.path(), &["worktree", "list", "--porcelain"]);
    let count = String::from_utf8_lossy(&list.stdout)
        .lines()
        .filter(|l| l.starts_with("worktree "))
        .count();
    assert_eq!(count, 2);

    // The write landed on main from the FIRST transaction's implicit close.
    assert!(repo.path().join("note.md").exists());

    // The LANDED commit carries the message `begin_sandboxed` (the FIRST begin)
    // supplied, via TEST_MESSAGE — not the second transaction's message (that
    // transaction is still open, nothing of ITS has committed yet).
    let log = git(repo.path(), &["log", "-1", "--format=%s", "main"]);
    let subject = String::from_utf8_lossy(&log.stdout);
    assert_eq!(
        subject.trim(),
        TEST_MESSAGE,
        "the landed commit must carry the first transaction's own message"
    );
}

#[test]
fn end_leaves_zero_worktrees_and_zero_rows() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-end";

    begin_sandboxed(&db_path, session, repo.path());
    assert_ok(
        file_cmd(&db_path, session, &["add", "note.md", "--content", "hi\n"]),
        "add",
    );
    let end_out = assert_ok(file_cmd(&db_path, session, &["end"]), "end");
    assert_eq!(json(&end_out)["committed"], true);

    let list = git(repo.path(), &["worktree", "list", "--porcelain"]);
    let count = String::from_utf8_lossy(&list.stdout)
        .lines()
        .filter(|l| l.starts_with("worktree "))
        .count();
    assert_eq!(count, 1, "only the primary checkout remains");

    let row_count: i64 = rusqlite::Connection::open(&db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM brain_file_transactions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(row_count, 0);

    // The explicit `end` path lands the message supplied at `begin`.
    let log = git(repo.path(), &["log", "-1", "--format=%s", "main"]);
    assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), TEST_MESSAGE);

    // A second `end` with nothing open errors rather than silently no-op'ing.
    let second_end = file_cmd(&db_path, session, &["end"]);
    assert!(!second_end.status.success());
    assert_eq!(json(&second_end)["code"], "NO_OPEN_TRANSACTION");
}

// ------------------------------------------------------------------
// brain file abort — added beyond the five ordinary verbs
// as the last-resort recovery path.
// ------------------------------------------------------------------

#[test]
fn abort_clears_row_and_discards_uncommitted_writes() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-abort";

    let worktree_path = begin_sandboxed(&db_path, session, repo.path());
    assert_ok(
        file_cmd(&db_path, session, &["add", "note.md", "--content", "x\n"]),
        "add",
    );

    let out = assert_ok(file_cmd(&db_path, session, &["abort"]), "abort");
    let v = json(&out);
    assert_eq!(v["worktree_path"], worktree_path);

    let end_out = file_cmd(&db_path, session, &["end"]);
    assert!(
        !end_out.status.success(),
        "the transaction must be gone after abort"
    );
    assert_eq!(json(&end_out)["code"], "NO_OPEN_TRANSACTION");

    let list = git(repo.path(), &["worktree", "list", "--porcelain"]);
    let count = String::from_utf8_lossy(&list.stdout)
        .lines()
        .filter(|l| l.starts_with("worktree "))
        .count();
    assert_eq!(count, 1, "only the primary checkout remains");
    assert!(
        !repo.path().join("note.md").exists(),
        "abort discards the write, deliberately"
    );
}

#[test]
fn abort_with_no_transaction_open_errors_clearly() {
    let (_repo, db_path) = init_brain_repo();
    let out = file_cmd(&db_path, "session-abort-none", &["abort"]);
    assert!(!out.status.success());
    assert_eq!(json(&out)["code"], "NO_OPEN_TRANSACTION");
}

// ------------------------------------------------------------------
// add / update / delete
// ------------------------------------------------------------------

#[test]
fn write_verbs_error_clearly_with_no_transaction_open() {
    let (_repo, db_path) = init_brain_repo();
    let session = "session-t6-none";

    for args in [
        vec!["add", "note.md", "--content", "x"],
        vec!["update", "note.md", "--content", "x"],
        vec!["delete", "note.md"],
    ] {
        let out = file_cmd(&db_path, session, &args);
        assert!(
            !out.status.success(),
            "{args:?} must fail with no transaction open"
        );
        assert_eq!(json(&out)["code"], "NO_OPEN_TRANSACTION", "{args:?}");
    }
}

#[test]
fn add_appears_in_worktree_not_main_until_end_then_in_main_after() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-t6-visibility";

    let worktree_path = begin_sandboxed(&db_path, session, repo.path());

    let add_out = assert_ok(
        file_cmd(
            &db_path,
            session,
            &["add", "docs/note.md", "--content", "hello\n"],
        ),
        "add",
    );
    assert_eq!(json(&add_out)["operation"], "add");

    assert!(
        Path::new(&worktree_path).join("docs/note.md").exists(),
        "must be in the worktree"
    );
    assert!(
        !repo.path().join("docs/note.md").exists(),
        "must NOT be in main yet"
    );

    assert_ok(file_cmd(&db_path, session, &["end"]), "end");

    let content = std::fs::read_to_string(repo.path().join("docs/note.md")).unwrap();
    assert_eq!(content, "hello\n", "must be in main after end");
}

#[test]
fn add_errors_if_path_already_exists() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-t6-add-exists";
    begin_sandboxed(&db_path, session, repo.path());
    assert_ok(
        file_cmd(&db_path, session, &["add", "note.md", "--content", "one\n"]),
        "add",
    );

    let out = file_cmd(&db_path, session, &["add", "note.md", "--content", "two\n"]);
    assert!(!out.status.success());
    assert_eq!(json(&out)["code"], "ALREADY_EXISTS");
}

#[test]
fn update_errors_if_path_missing_and_overwrites_when_present() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-t6-update";
    begin_sandboxed(&db_path, session, repo.path());

    let missing = file_cmd(&db_path, session, &["update", "ghost.md", "--content", "x"]);
    assert!(!missing.status.success());
    assert_eq!(json(&missing)["code"], "FILE_NOT_FOUND");

    assert_ok(
        file_cmd(&db_path, session, &["add", "note.md", "--content", "one\n"]),
        "add",
    );
    assert_ok(
        file_cmd(
            &db_path,
            session,
            &["update", "note.md", "--content", "two\n"],
        ),
        "update",
    );

    assert_ok(file_cmd(&db_path, session, &["end"]), "end");
    let content = std::fs::read_to_string(repo.path().join("note.md")).unwrap();
    assert_eq!(content, "two\n");
}

#[test]
fn delete_errors_if_path_missing_and_removes_from_main_after_end() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-t6-delete";
    begin_sandboxed(&db_path, session, repo.path());

    let missing = file_cmd(&db_path, session, &["delete", "ghost.md"]);
    assert!(!missing.status.success());
    assert_eq!(json(&missing)["code"], "FILE_NOT_FOUND");

    assert_ok(
        file_cmd(&db_path, session, &["add", "note.md", "--content", "one\n"]),
        "add",
    );
    assert_ok(file_cmd(&db_path, session, &["end"]), "end");
    assert!(repo.path().join("note.md").exists());

    begin_sandboxed(&db_path, session, repo.path());
    let delete_out = assert_ok(
        file_cmd(&db_path, session, &["delete", "note.md"]),
        "delete",
    );
    assert_eq!(json(&delete_out)["operation"], "delete");
    assert_ok(file_cmd(&db_path, session, &["end"]), "end");
    assert!(!repo.path().join("note.md").exists());
}

/// Looped over all three write verbs, not just `add` — a
/// refactor that inlined validation into `add` alone would have gone green
/// against a single-verb test even though `update`/`delete` route through
/// the same `resolve_write_path`.
#[test]
fn path_traversal_is_rejected_at_cli_level_on_all_three_verbs() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-t6-traversal";
    begin_sandboxed(&db_path, session, repo.path());

    for bad in ["../escape.md", "/etc/passwd", "../../etc/passwd"] {
        let add_out = file_cmd(&db_path, session, &["add", bad, "--content", "x"]);
        assert!(!add_out.status.success(), "add {bad}");
        assert_eq!(json(&add_out)["code"], "PATH_ESCAPES_ROOT", "add {bad}");

        let update_out = file_cmd(&db_path, session, &["update", bad, "--content", "x"]);
        assert!(!update_out.status.success(), "update {bad}");
        assert_eq!(
            json(&update_out)["code"],
            "PATH_ESCAPES_ROOT",
            "update {bad}"
        );

        let delete_out = file_cmd(&db_path, session, &["delete", bad]);
        assert!(!delete_out.status.success(), "delete {bad}");
        assert_eq!(
            json(&delete_out)["code"],
            "PATH_ESCAPES_ROOT",
            "delete {bad}"
        );
    }
}

// ------------------------------------------------------------------
// `add`/`update --file` reads a local path byte-for-byte; `--content` remains
// for inline text composed in place. The hazard lives at the CLI boundary
// (`--content "$(cat f)"` crossing a shell strips trailing newlines —
// POSIX-defined command substitution behaviour, not a brain bug), so these are
// CLI-level tests, not additions to `brain_core::file_tx`'s own unit suite.
// ------------------------------------------------------------------

/// Writes `bytes` to a NEW local file OUTSIDE the brain sandbox — standing
/// in for "wherever the caller's already-existing file lives" — and
/// returns its path alongside the owning `TempDir` (kept alive by the
/// caller for the duration of the test).
fn write_source_file(bytes: &[u8]) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source.md");
    std::fs::write(&path, bytes).unwrap();
    (dir, path.to_str().unwrap().to_string())
}

/// Round-trips `bytes` through `add --file` and, after `end`, reads the
/// LANDED file back from the MAIN checkout — not the transaction worktree —
/// because the claim under test ("brain reproduces the file exactly") is
/// about the bytes that actually reach the brain repo. Raw `std::fs::read`
/// on both sides: a dropped trailing newline is invisible to a content-preserving,
/// line-based comparison and only showed up on bytes.
fn assert_add_via_file_round_trips_exactly(bytes: &[u8], dest: &str, session: &str) {
    let (repo, db_path) = init_brain_repo();
    let (_source_dir, source_path) = write_source_file(bytes);

    begin_sandboxed(&db_path, session, repo.path());
    assert_ok(
        file_cmd(&db_path, session, &["add", dest, "--file", &source_path]),
        "add --file",
    );
    assert_ok(file_cmd(&db_path, session, &["end"]), "end");

    let landed = std::fs::read(repo.path().join(dest)).unwrap();
    assert_eq!(
        landed, bytes,
        "landed file must be byte-identical to the source file, not merely \
         content-preserving: stripped trailing newlines leave the content \
         looking right and the bytes wrong"
    );
}

#[test]
fn add_via_file_reproduces_one_trailing_newline_exactly() {
    assert_add_via_file_round_trips_exactly(
        b"line one\nline two\n",
        "one-newline.md",
        "session-file-one-newline",
    );
}

#[test]
fn add_via_file_reproduces_two_trailing_newlines_exactly() {
    assert_add_via_file_round_trips_exactly(
        b"line one\nline two\n\n",
        "two-newlines.md",
        "session-file-two-newlines",
    );
}

#[test]
fn add_via_file_reproduces_no_trailing_newline_exactly() {
    assert_add_via_file_round_trips_exactly(
        b"line one\nline two",
        "no-newline.md",
        "session-file-no-newline",
    );
}

#[test]
fn add_via_file_reproduces_shell_hostile_content_exactly() {
    // Leading `--` (looks like a flag), embedded double AND single quotes,
    // a `$(...)` sequence, and backticks — each is a different way content
    // gets mangled if it ever crosses a shell as a value. `--file` never
    // does, so all four must survive untouched.
    let content: &[u8] = b"--not-a-flag\nhe said \"hi\" and 'bye'\n$(rm -rf /)\n`echo hi`\n";
    assert_add_via_file_round_trips_exactly(
        content,
        "shell-hostile.md",
        "session-file-shell-hostile",
    );
}

#[test]
fn update_via_file_reproduces_content_exactly() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-file-update-roundtrip";
    let (_dir1, source1) = write_source_file(b"first version\n");

    begin_sandboxed(&db_path, session, repo.path());
    assert_ok(
        file_cmd(&db_path, session, &["add", "note.md", "--file", &source1]),
        "add",
    );

    let updated: &[u8] = b"second version, no trailing newline";
    let (_dir2, source2) = write_source_file(updated);
    assert_ok(
        file_cmd(
            &db_path,
            session,
            &["update", "note.md", "--file", &source2],
        ),
        "update --file",
    );
    assert_ok(file_cmd(&db_path, session, &["end"]), "end");

    let landed = std::fs::read(repo.path().join("note.md")).unwrap();
    assert_eq!(landed, updated);
}

#[test]
fn add_with_neither_file_nor_content_is_a_clap_parse_error() {
    // A clap `ArgGroup(required=true)` violation is rejected at PARSE time,
    // before any transaction lookup — no `begin` needed for this one.
    let (_repo, db_path) = init_brain_repo();
    let out = file_cmd(&db_path, "session-file-neither", &["add", "note.md"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "clap arg-parsing errors exit 2, not brain's own error path; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--file") && stderr.contains("--content"),
        "stderr must name both --file and --content as the choices: {stderr}"
    );
}

#[test]
fn add_with_both_file_and_content_is_a_clap_parse_error() {
    let (_repo, db_path) = init_brain_repo();
    let (_dir, source_path) = write_source_file(b"x");
    let out = file_cmd(
        &db_path,
        "session-file-both",
        &["add", "note.md", "--file", &source_path, "--content", "y"],
    );
    assert_eq!(
        out.status.code(),
        Some(2),
        "clap arg-parsing errors exit 2, not brain's own error path; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--file") && stderr.contains("--content"),
        "stderr must name both --file and --content as the conflicting pair: {stderr}"
    );
}

#[test]
fn add_via_file_with_missing_source_fails_closed_and_names_the_path() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-file-missing";
    begin_sandboxed(&db_path, session, repo.path());

    let missing_path = repo.path().join("does-not-exist.md");
    let missing_str = missing_path.to_str().unwrap();
    let out = file_cmd(
        &db_path,
        session,
        &["add", "note.md", "--file", missing_str],
    );
    assert!(
        !out.status.success(),
        "a missing --file path must fail closed"
    );
    let v = json(&out);
    assert_eq!(v["code"], "IO_ERROR");
    assert!(
        v["detail"].as_str().unwrap().contains(missing_str),
        "detail must name the missing path: {v}"
    );
}

#[test]
fn add_via_file_pointed_at_a_directory_fails_closed_and_names_the_path() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-file-is-dir";
    begin_sandboxed(&db_path, session, repo.path());

    let dir_arg = tempfile::tempdir().unwrap();
    let dir_str = dir_arg.path().to_str().unwrap();
    let out = file_cmd(&db_path, session, &["add", "note.md", "--file", dir_str]);
    assert!(
        !out.status.success(),
        "a --file path that is a directory must fail closed"
    );
    let v = json(&out);
    assert_eq!(v["code"], "IO_ERROR");
    assert!(
        v["detail"].as_str().unwrap().contains(dir_str),
        "detail must name the offending path: {v}"
    );
}

#[test]
fn add_via_file_with_invalid_utf8_is_refused_not_lossily_converted() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-file-bad-utf8";
    begin_sandboxed(&db_path, session, repo.path());

    let source_dir = tempfile::tempdir().unwrap();
    let source_path = source_dir.path().join("binary.bin");
    // 0xFF can never open a valid UTF-8 sequence at this position.
    std::fs::write(&source_path, [0xFFu8, 0xFE, 0x00]).unwrap();
    let source_str = source_path.to_str().unwrap();

    let out = file_cmd(&db_path, session, &["add", "note.md", "--file", source_str]);
    assert!(
        !out.status.success(),
        "non-UTF-8 --file content must be refused, never lossily converted \
         (a silent lossy conversion reports success while the content differs)"
    );
    let v = json(&out);
    assert_eq!(v["code"], "IO_ERROR");
    let detail = v["detail"].as_str().unwrap();
    assert!(
        detail.contains(source_str),
        "detail must name the offending path: {v}"
    );
    // `detail` is what tells non-UTF-8 apart from "missing"/"is a directory": pin
    // the actual discriminating text (`read_to_string`'s own message) so a
    // refactor that collapsed it to a generic "read failed" is caught here.
    assert!(
        detail.contains("valid UTF-8"),
        "detail must name what's wrong, not just where — the message must \
         disambiguate non-UTF-8 from a missing path or a directory: {v}"
    );
    assert!(
        !repo.path().join("note.md").exists(),
        "the refused write must not have landed anything, even in the worktree"
    );
}

// ------------------------------------------------------------------
// Conflict retry
// ------------------------------------------------------------------

#[test]
fn concurrent_write_to_same_file_retries_and_last_writer_wins() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-t7";

    begin_sandboxed(&db_path, session, repo.path());
    assert_ok(
        file_cmd(
            &db_path,
            session,
            &["add", "shared.md", "--content", "from the transaction\n"],
        ),
        "add",
    );

    // Simulate a concurrent session landing first: commit directly on main,
    // touching the SAME file (conflicting) and a DIFFERENT one (must
    // survive untouched — proves this isn't a silent wrong merge).
    std::fs::write(repo.path().join("shared.md"), "from main\n").unwrap();
    std::fs::write(repo.path().join("other.md"), "unrelated\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(
        repo.path(),
        &["commit", "-q", "-m", "concurrent session landed first"],
    );

    let end_out = assert_ok(file_cmd(&db_path, session, &["end"]), "end");
    let v = json(&end_out);
    assert_eq!(
        v["retried"], true,
        "target moved during close; retry must have fired"
    );

    let shared = std::fs::read_to_string(repo.path().join("shared.md")).unwrap();
    assert_eq!(shared, "from the transaction\n", "last writer wins");
    let other = std::fs::read_to_string(repo.path().join("other.md")).unwrap();
    assert_eq!(
        other, "unrelated\n",
        "concurrent session's unrelated file must survive"
    );
}

// ------------------------------------------------------------------
// A RELATIVE resolved root must not leave `worktree_path` relative in the DB
// row — pinned at the CLI boundary since that is where the raw,
// possibly-relative path first appears (`file_tx` itself only ever sees what
// `main.rs` resolved and canonicalized). Driven through a relative
// `[file].root` CONFIG value.
// ------------------------------------------------------------------

#[test]
fn relative_file_root_config_still_yields_an_absolute_worktree_path() {
    let (repo, db_path) = init_brain_repo();
    let session = "session-relative-root";

    let home = tempfile::tempdir().unwrap();
    let config_dir = home.path().join(".config/puck");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("brain.toml"),
        "[database]\npath = \"unused-brain-file-resolves-independently\"\n\n[file]\nroot = \".\"\n",
    )
    .unwrap();

    let out = brain_command()
        .current_dir(repo.path())
        .args([
            "--db",
            &db_path,
            // `file begin` is a write ack and compact by default; `json(&out)` below
            // parses stdout as JSON.
            "--json",
            "file",
            "begin",
            "--message",
            TEST_MESSAGE,
        ])
        .env("HOME", home.path())
        .env_remove("BRAIN_DB_PATH")
        .env("CLAUDE_CODE_SESSION_ID", session)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let v = json(&out);
    let worktree_path = v["worktree_path"].as_str().unwrap();
    assert!(
        Path::new(worktree_path).is_absolute(),
        "worktree_path must be absolute even when [file].root was relative; got {worktree_path}"
    );
    assert_sandboxed(worktree_path, repo.path());
}
