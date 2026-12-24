// Fixture helpers sit outside `#[test]` bodies, so clippy.toml's allow-unwrap-in-tests does not
// reach them; a broken fixture should panic at setup (same carve-out as `migrate_test.rs`).
#![expect(
    clippy::unwrap_used,
    reason = "fixture helpers outside #[test] bodies aren't covered by clippy.toml's allow-*-in-tests"
)]

//! `brain init` creating a database at a missing path (spec R-1 to R-6, R-10,
//! R-13, R-16). Each test drives the built `brain` binary against a
//! temporary HOME and a temporary directory; no environment is set on the test process, and
//! `BRAIN_DB_PATH` is removed from every child so a developer's own database is never reached.
//!
//! Classification of existing paths beyond "current" is in `init_classify_test.rs`; the seams are in `init_seam_test.rs`.

use super::common::brain_command;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::common::{assert_ledger_is_kept, assert_schema_matches_base};

/// `brain --help`'s command names (R-6, R-24), in the binary's order: the kept
/// set with `init` listed.
const LISTED_COMMANDS: [&str; 9] = [
    "task", "activity", "project", "repo", "carrier", "migrate", "search", "file", "init",
];

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn brain(home: &Path, cwd: &Path, args: &[&str]) -> Run {
    let out = brain_command()
        .env_remove("BRAIN_DB_PATH")
        .env("HOME", home)
        .current_dir(cwd)
        .timeout(Duration::from_secs(60))
        .args(args)
        .output()
        .unwrap();
    Run {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8(out.stdout).unwrap(),
        stderr: String::from_utf8(out.stderr).unwrap(),
    }
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn json(s: &str) -> Value {
    serde_json::from_str(s)
        .map_err(|e| format!("not JSON ({e}): {s:?}"))
        .unwrap()
}

fn fresh() -> (tempfile::TempDir, tempfile::TempDir) {
    (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
}

// R-1: `brain init --db <p>` and `brain --db <p> init` each create `<p>` from a missing path.
#[test]
fn init_creates_the_database_with_db_flag_after_and_before_init() {
    // Given a missing path in an existing directory
    let (home, work) = fresh();
    let a = work.path().join("a.db");
    let b = work.path().join("b.db");
    // When `init --db <p>` and `--db <p> init` run
    let ra = brain(
        home.path(),
        work.path(),
        &["init", "--db", a.to_str().unwrap()],
    );
    let rb = brain(
        home.path(),
        work.path(),
        &["--db", b.to_str().unwrap(), "init"],
    );
    // Then both exit 0 and each path exists
    assert_eq!((ra.code, rb.code), (0, 0), "{} / {}", ra.stderr, rb.stderr);
    assert!(a.is_file() && b.is_file());
}

// R-1: `init` takes no positional argument; clap usage error, exit 2, nothing created.
#[test]
fn init_with_a_positional_argument_exits_2_and_creates_nothing() {
    let (home, work) = fresh();
    let p = work.path().join("x.db");
    let r = brain(
        home.path(),
        work.path(),
        &["init", "extra", "--db", p.to_str().unwrap()],
    );
    assert_eq!(r.code, 2);
    assert_eq!(entries(work.path()), Vec::<String>::new());
}

// R-2: an empty `--db` is CONFIG_ERROR on stderr, stdout empty, nothing created.
#[test]
fn init_with_empty_db_is_config_error_on_stderr_in_both_forms() {
    let (home, work) = fresh();
    for args in [
        &["--db", "", "init"][..],
        &["--json", "--db", "", "init"][..],
    ] {
        let r = brain(home.path(), work.path(), args);
        assert_eq!(r.code, 1, "{args:?}");
        assert_eq!(r.stdout, "");
        if args.contains(&"--json") {
            assert_eq!(json(&r.stderr)["code"], "CONFIG_ERROR");
        } else {
            assert!(r.stderr.starts_with("!ERROR: "), "{}", r.stderr);
            assert!(r.stderr.contains("code=CONFIG_ERROR"), "{}", r.stderr);
        }
        assert_eq!(entries(work.path()), Vec::<String>::new());
    }
}

// R-2: `:memory:` is the file `./:memory:`.
#[test]
fn init_memory_creates_exactly_one_entry_named_memory_in_the_working_directory() {
    let (home, work) = fresh();
    let r = brain(
        home.path(),
        work.path(),
        &["--json", "--db", ":memory:", "init"],
    );
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(entries(work.path()), vec![":memory:".to_string()]);
    let cwd = std::fs::canonicalize(work.path()).unwrap();
    assert_eq!(
        json(&r.stdout)["path"],
        cwd.join(":memory:").to_str().unwrap()
    );
}

// R-2: the caller's string is never decoded as a URI; a second init finds `current`.
#[test]
fn init_does_not_decode_a_uri_argument_and_a_second_init_is_current() {
    let (home, work) = fresh();
    let arg = "file:x%41.db?mode=rwc#y";
    let r1 = brain(home.path(), work.path(), &["--json", "--db", arg, "init"]);
    assert_eq!(r1.code, 0, "{}", r1.stderr);
    assert_eq!(entries(work.path()), vec![arg.to_string()]);
    assert_eq!(json(&r1.stdout)["outcome"], "created");
    let r2 = brain(home.path(), work.path(), &["--json", "--db", arg, "init"]);
    assert_eq!(r2.code, 0, "{}", r2.stderr);
    assert_eq!(json(&r2.stdout)["outcome"], "current");
    assert_eq!(entries(work.path()), vec![arg.to_string()]);
}

// R-2: with nothing configured `init` reports CONFIG_ERROR on stderr; `task list` keeps stdout.
#[test]
fn init_without_configuration_reports_config_error_on_stderr_unlike_other_commands() {
    // Given an empty HOME (no brain.toml) and no --db / BRAIN_DB_PATH
    let (home, work) = fresh();
    // When init and `task list` run
    let init = brain(home.path(), work.path(), &["--json", "init"]);
    let list = brain(home.path(), work.path(), &["--json", "task", "list"]);
    // Then init: exit 1, CONFIG_ERROR on stderr, empty stdout; task list: CONFIG_ERROR on stdout
    assert_eq!(init.code, 1);
    assert_eq!(init.stdout, "");
    assert_eq!(json(&init.stderr)["code"], "CONFIG_ERROR");
    assert_eq!(json(&list.stdout)["code"], "CONFIG_ERROR");
    assert_eq!(entries(work.path()), Vec::<String>::new());
}

// R-3: stdout carries exactly outcome, path, stale_temp; stderr is empty; `--json` form.
#[test]
fn init_json_stdout_has_exactly_the_three_fields_and_stderr_is_empty() {
    let (home, work) = fresh();
    let p = work.path().join("brain.db");
    let r = brain(
        home.path(),
        work.path(),
        &["--json", "--db", p.to_str().unwrap(), "init"],
    );
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(r.stderr, "");
    let v = json(&r.stdout);
    let obj = v.as_object().unwrap();
    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["outcome", "path", "stale_temp"]);
    assert_eq!(obj["outcome"], "created");
    assert_eq!(obj["path"], p.to_str().unwrap());
    assert_eq!(obj["stale_temp"], serde_json::json!([]));
}

// R-3: compact form, in order, `stale_temp: 0 item(s)` when empty.
#[test]
fn init_compact_stdout_is_three_record_lines_in_order() {
    let (home, work) = fresh();
    let p = work.path().join("brain.db");
    let r = brain(
        home.path(),
        work.path(),
        &["--db", p.to_str().unwrap(), "init"],
    );
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(r.stderr, "");
    assert_eq!(
        r.stdout,
        format!(
            "outcome: created\npath: {}\nstale_temp: 0 item(s)\n",
            p.display()
        )
    );
}

// R-3: a relative path joins the directory getcwd reports (symlinks in the cwd resolved by the
// OS, never by init), `.` removed, `..` kept.
#[test]
fn init_path_begins_with_the_directory_getcwd_reports_for_a_symlinked_cwd() {
    // Given a working directory reached through a symlink
    let (home, real) = fresh();
    let links = tempfile::tempdir().unwrap();
    let link = links.path().join("link");
    std::os::unix::fs::symlink(real.path(), &link).unwrap();
    std::fs::create_dir(real.path().join("sub")).unwrap();
    // When `init --db ./sub/../rel.db` runs from it
    let r = brain(
        home.path(),
        &link,
        &["--json", "--db", "./sub/../rel.db", "init"],
    );
    assert_eq!(r.code, 0, "{}", r.stderr);
    // Then path is getcwd's directory + the input with `.` dropped and `..` kept
    let getcwd = std::fs::canonicalize(&link).unwrap();
    let want = format!("{}/sub/../rel.db", getcwd.display());
    assert_eq!(json(&r.stdout)["path"], want.as_str());
    assert!(real.path().join("rel.db").is_file());
}

// R-3 / R-12: leftovers matching the name pattern are listed bytewise, never touched; compact
// lines go through the sanitizer.
#[test]
fn init_lists_existing_leftover_siblings_sorted_and_leaves_them_alone() {
    let (home, work) = fresh();
    let dir = std::fs::canonicalize(work.path()).unwrap();
    let p = dir.join("x.db");
    for n in [
        ".x.db.brain-init-b",
        ".x.db.brain-init-a",
        ".y.db.brain-init-z",
    ] {
        std::fs::write(dir.join(n), b"stale").unwrap();
    }
    let r = brain(
        home.path(),
        &dir,
        &["--json", "--db", p.to_str().unwrap(), "init"],
    );
    assert_eq!(r.code, 0, "{}", r.stderr);
    let want = [
        format!("{}/.x.db.brain-init-a", dir.display()),
        format!("{}/.x.db.brain-init-b", dir.display()),
    ];
    assert_eq!(json(&r.stdout)["stale_temp"], serde_json::json!(want));
    assert_eq!(
        std::fs::read(dir.join(".x.db.brain-init-a")).unwrap(),
        b"stale"
    );

    // compact, with a newline inside a leftover's name: one line, newline replaced by a space
    let (home2, work2) = fresh();
    let dir2 = std::fs::canonicalize(work2.path()).unwrap();
    std::fs::write(dir2.join(".x.db.brain-init-q\nr"), b"s").unwrap();
    let p2 = dir2.join("x.db");
    let r2 = brain(home2.path(), &dir2, &["--db", p2.to_str().unwrap(), "init"]);
    assert_eq!(r2.code, 0, "{}", r2.stderr);
    assert_eq!(
        r2.stdout,
        format!(
            "outcome: created\npath: {}\nstale_temp: {}/.x.db.brain-init-q r\n",
            p2.display(),
            dir2.display()
        )
    );
}

fn created_db() -> (tempfile::TempDir, tempfile::TempDir, PathBuf) {
    let (home, work) = fresh();
    let p = work.path().join("brain.db");
    let r = brain(
        home.path(),
        work.path(),
        &["init", "--db", p.to_str().unwrap()],
    );
    assert_eq!(r.code, 0, "{}", r.stderr);
    (home, work, p)
}

// R-16: sqlite_master text equals the committed statements, text for text.
#[test]
fn created_database_schema_text_equals_the_committed_base_schema() {
    let (_h, _w, p) = created_db();
    assert_schema_matches_base(&p);
}

// R-16: the ledger is exactly version 31, "base schema".
#[test]
fn created_database_ledger_holds_one_row_for_version_31_named_base_schema() {
    let (_h, _w, p) = created_db();
    assert_ledger_is_kept(&p);
}

// R-10 / R-13: mode 0600, and no `.brain-init-` entry from the run remains.
#[test]
fn created_database_has_mode_0600_and_leaves_no_temporary_sibling() {
    let (_h, w, p) = created_db();
    let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert_eq!(entries(w.path()), vec!["brain.db".to_string()]);
}

// R-13: another command opens it, then it reads WAL and passes integrity_check.
#[test]
fn created_database_serves_task_list_then_reads_wal_and_integrity_ok() {
    let (h, w, p) = created_db();
    let r = brain(
        h.path(),
        w.path(),
        &["--db", p.to_str().unwrap(), "task", "list"],
    );
    assert_eq!(r.code, 0, "{}{}", r.stdout, r.stderr);
    let conn =
        rusqlite::Connection::open_with_flags(&p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    let ok: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!((mode.as_str(), ok.as_str()), ("wal", "ok"));
}

// R-6: `init --help` exits 0; the top-level command list is R-24's kept set, init listed.
#[test]
fn init_help_exits_0_and_top_level_help_lists_init() {
    let (home, work) = fresh();
    let h = brain(home.path(), work.path(), &["init", "--help"]);
    assert_eq!(h.code, 0, "{}", h.stderr);
    let top = brain(home.path(), work.path(), &["--help"]);
    assert_eq!(top.code, 0);
    let names: Vec<&str> = top
        .stdout
        .lines()
        .skip_while(|l| *l != "Commands:")
        .skip(1)
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    let mut want: Vec<&str> = LISTED_COMMANDS.to_vec();
    want.push("help");
    assert_eq!(names, want);
}
