// Fixture helpers sit outside `#[test]` bodies, so clippy.toml's allow-unwrap-in-tests does not
// reach them; a broken fixture should panic at setup (same carve-out as `init_test.rs`).
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "fixture helpers outside #[test] bodies aren't covered by clippy.toml's allow-*-in-tests"
)]

//! `brain init` classifying an existing path without writing, and refusing with its three codes
//! (spec R-4, R-5, R-8, R-9, R-12). Every case compares the full
//! content of the directory (each regular file's bytes, each symlink's target, the entry names)
//! before and after, which is what "the SHA-256 and the entry list are unchanged" asks for with
//! no hashing dependency. The in-crate tests in `libs/brain-core/init.rs` cover the class table,
//! the step-5 identity pair, the error-variant enumeration and the bounded reclassify.
//!
//! No environment is set on the test process; `HOME` and `BRAIN_DB_PATH` are set on each child.

use super::common::brain_command;
use rusqlite::Connection;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::common::assert_meets_fd1;

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn brain_in(home: &Path, cwd: &Path, args: &[&str], limit: Duration) -> Run {
    let out = brain_command()
        .env_remove("BRAIN_DB_PATH")
        .env("HOME", home)
        .current_dir(cwd)
        .timeout(limit)
        .args(args)
        .output()
        .unwrap();
    Run {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8(out.stdout).unwrap(),
        stderr: String::from_utf8(out.stderr).unwrap(),
    }
}

fn brain(home: &Path, cwd: &Path, args: &[&str]) -> Run {
    brain_in(home, cwd, args, Duration::from_secs(60))
}

/// Every entry of `dir`: name, then for a regular file its bytes, for a symlink its target, for
/// anything else only its kind. Equal snapshots mean equal entry lists and equal file bytes.
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            let p = e.path();
            let meta = std::fs::symlink_metadata(&p).unwrap();
            let mut body = Vec::new();
            if meta.file_type().is_symlink() {
                body.push(b'l');
                body.extend_from_slice(
                    std::fs::read_link(&p).unwrap().to_string_lossy().as_bytes(),
                );
            } else if meta.is_file() {
                body.push(b'f');
                body.extend_from_slice(&std::fs::read(&p).unwrap());
            } else {
                body.push(b'o');
            }
            (e.file_name().to_string_lossy().into_owned(), body)
        })
        .collect();
    out.sort();
    out
}

struct Case {
    home: tempfile::TempDir,
    dir: PathBuf,
    _keep: tempfile::TempDir,
}

fn case() -> Case {
    let keep = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(keep.path()).unwrap();
    Case {
        home: tempfile::tempdir().unwrap(),
        dir,
        _keep: keep,
    }
}

impl Case {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn init(&self, db: &Path, json: bool) -> Run {
        let p = db.to_str().unwrap();
        let args: Vec<&str> = if json {
            vec!["--json", "--db", p, "init"]
        } else {
            vec!["--db", p, "init"]
        };
        brain(self.home.path(), &self.dir, &args)
    }

    /// A database exactly as `brain init` builds it.
    fn current_db(&self, name: &str) -> PathBuf {
        let p = self.path(name);
        let r = self.init(&p, true);
        assert_eq!(r.code, 0, "{}", r.stderr);
        assert_meets_fd1(&p);
        p
    }

    /// R-4 in both forms: exit 1, stdout empty, the error on stderr with `code` and the path in
    /// `detail`, never exit 3; and nothing in the directory changed.
    fn assert_refused(&self, db: &Path, code: &str) {
        let before = snapshot(&self.dir);
        for json in [true, false] {
            let r = self.init(db, json);
            assert_eq!(r.code, 1, "json={json}: {}", r.stderr);
            assert_eq!(r.stdout, "", "json={json}");
            let shown = db.to_str().unwrap();
            if json {
                let v: Value = serde_json::from_str(&r.stderr).unwrap();
                assert_eq!(v["code"], code);
                assert!(v["detail"].as_str().unwrap().contains(shown), "{v}");
            } else {
                assert!(r.stderr.starts_with("!ERROR: "), "{}", r.stderr);
                assert!(r.stderr.contains(&format!("code={code}")), "{}", r.stderr);
                assert!(r.stderr.contains(shown), "{}", r.stderr);
            }
            assert_eq!(snapshot(&self.dir), before, "json={json}");
        }
    }
}

impl Case {
    /// R-4 / R-8 step 2: the refusal of `db` names the step that refused, in both forms: the
    /// `FollowSymlink` text, and not the R-11 `missing again` text a step-2 error mapped to
    /// `missing` would produce (the link step meets the existing name, the reclassify finds
    /// `missing` again, and the same exit, code and path still result).
    fn assert_refused_at_step_2(&self, db: &Path) {
        self.assert_refused(db, "INIT_REFUSED");
        for json in [true, false] {
            let r = self.init(db, json);
            let detail = if json {
                let v: Value = serde_json::from_str(&r.stderr).unwrap();
                v["detail"].as_str().unwrap().to_owned()
            } else {
                r.stderr.clone()
            };
            assert!(
                detail.contains("a symlink whose target cannot be read"),
                "json={json}: {detail}"
            );
            assert!(!detail.contains("missing again"), "json={json}: {detail}");
        }
    }
}

fn sql(p: &Path, stmts: &str) {
    let c = Connection::open(p).unwrap();
    c.execute_batch(stmts).unwrap();
}

// R-8 / R-14: each of these refuses `INIT_REFUSED`, in both forms, with
// the path in `detail`, and the directory content is unchanged.
#[test]
fn every_foreign_or_unusable_path_refuses_init_refused_and_changes_nothing() {
    type Make = fn(&Case, &Path);
    let cases: [(&str, Make); 9] = [
        ("zero-length file", |_, p| {
            std::fs::File::create(p).unwrap();
        }),
        ("unrelated-table sqlite", |_, p| {
            sql(
                p,
                "CREATE TABLE unrelated(a INTEGER); INSERT INTO unrelated VALUES (1);",
            );
        }),
        ("tasks without projects", |_, p| {
            sql(p, "CREATE TABLE tasks(id INTEGER PRIMARY KEY, title TEXT);");
        }),
        ("100-byte text file", |_, p| {
            std::fs::write(p, "x".repeat(100)).unwrap();
        }),
        ("directory", |_, p| {
            std::fs::create_dir(p).unwrap();
        }),
        ("fifo", |_, p| {
            let st = std::process::Command::new("mkfifo")
                .arg(p)
                .status()
                .unwrap();
            assert!(st.success());
        }),
        ("dangling symlink", |c, p| {
            std::os::unix::fs::symlink(c.path("no-such-target"), p).unwrap();
        }),
        ("table created then dropped", |_, p| {
            sql(p, "CREATE TABLE t(a); DROP TABLE t;");
        }),
        ("valid header over truncated pages", |_, p| {
            let mut b = b"SQLite format 3\0".to_vec();
            b.extend_from_slice(&[0u8; 84]);
            std::fs::write(p, b).unwrap();
        }),
    ];
    for (label, make) in cases {
        let c = case();
        let p = c.path("target.db");
        make(&c, &p);
        // The FIFO case must return within 5 seconds (a FIFO is never opened).
        let before = snapshot(&c.dir);
        let r = brain_in(
            c.home.path(),
            &c.dir,
            &["--json", "--db", p.to_str().unwrap(), "init"],
            Duration::from_secs(5),
        );
        assert_eq!(r.code, 1, "{label}: {}", r.stderr);
        assert_eq!(snapshot(&c.dir), before, "{label}");
        c.assert_refused(&p, "INIT_REFUSED");
    }
}

// WAL siblings / Scenario: foreign file. The fixture follows `## Constraints`:
// the three files are copied while a second connection holds the database open.
#[test]
fn a_foreign_wal_database_with_both_siblings_refuses_and_all_three_files_are_unchanged() {
    // Given another application's SQLite file in WAL mode, with -wal and -shm present
    let src = case();
    let holder = Connection::open(src.path("foreign.db")).unwrap();
    holder
        .execute_batch(
            "PRAGMA journal_mode = WAL; CREATE TABLE other_app(a); INSERT INTO other_app VALUES (7);",
        )
        .unwrap();
    let c = case();
    for suffix in ["", "-wal", "-shm"] {
        std::fs::copy(
            src.path(&format!("foreign.db{suffix}")),
            c.path(&format!("foreign.db{suffix}")),
        )
        .unwrap();
    }
    drop(holder);
    assert_eq!(snapshot(&c.dir).len(), 3, "fixture: main, -wal and -shm");
    // When init runs, then it refuses and the three files and the entry list are unchanged
    c.assert_refused(&c.path("foreign.db"), "INIT_REFUSED");
}

// R-8 / R-9 / R-12 / Scenario: behind database.
#[test]
fn a_recognised_but_not_current_database_refuses_init_behind_saying_it_is_too_old() {
    type Break = fn(&Path);
    let breaks: [(&str, Break); 3] = [
        ("ledger row 31 deleted", |p| {
            sql(p, "DELETE FROM schema_migrations WHERE version = 31;");
        }),
        ("repos dropped", |p| {
            sql(p, "PRAGMA foreign_keys = OFF; DROP TABLE repos;");
        }),
        ("no schema_migrations", |p| {
            sql(p, "DROP TABLE schema_migrations;");
        }),
    ];
    for (label, brk) in breaks {
        let c = case();
        let p = c.current_db("b.db");
        brk(&p);
        c.assert_refused(&p, "INIT_BEHIND");
        let r = c.init(&p, false);
        assert!(
            r.stderr.contains("older than this brain supports"),
            "{label}: {}",
            r.stderr
        );
    }
}

// R-8 Classes: a recognised file lacking `tasks.repo_id` and otherwise current is behind.
#[test]
fn a_database_without_tasks_repo_id_refuses_init_behind() {
    let c = case();
    let p = c.path("b.db");
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations/base-schema.sql");
    let ddl = std::fs::read_to_string(file).unwrap().replace(
        ", repo_id INTEGER REFERENCES repos(id) ON DELETE SET NULL",
        "",
    );
    sql(&p, &ddl);
    sql(
        &p,
        "INSERT INTO schema_migrations(version, description) VALUES
         (25,'a'),(26,'b'),(27,'c'),(28,'d'),(29,'e'),(31,'f');",
    );
    c.assert_refused(&p, "INIT_BEHIND");
    assert!(
        c.init(&p, false)
            .stderr
            .contains("older than this brain supports")
    );
}

// Scenario: second init. Every table's schema and row count, the bytes and the entry list are
// unchanged and the outcome is `current`.
#[test]
fn a_second_init_is_current_and_changes_nothing() {
    let c = case();
    let p = c.current_db("brain.db");
    let tables = |p: &Path| -> Vec<(String, String, i64)> {
        let conn = Connection::open(p).unwrap();
        let names: Vec<(String, String)> = conn
            .prepare("SELECT name, sql FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        names
            .into_iter()
            .map(|(n, s)| {
                let k: i64 = conn
                    .query_row(&format!("SELECT count(*) FROM \"{n}\""), [], |r| r.get(0))
                    .unwrap();
                (n, s, k)
            })
            .collect()
    };
    let before_tables = tables(&p);
    let before = snapshot(&c.dir);
    let r = c.init(&p, true);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(
        serde_json::from_str::<Value>(&r.stdout).unwrap()["outcome"],
        "current"
    );
    assert_eq!(snapshot(&c.dir), before);
    assert_eq!(tables(&p), before_tables);
}

// R-9: indexes, orphan tables, cut ledger rows and `sqlite_sequence` do not change the class.
#[test]
fn indexes_orphans_cut_ledger_rows_and_sqlite_sequence_do_not_change_current() {
    let c = case();
    let p = c.current_db("brain.db");
    sql(
        &p,
        "DROP INDEX idx_tasks_status;
         CREATE TABLE orphan_cut_table(a);
         INSERT INTO schema_migrations(version, description) VALUES (22, 'cut'), (30, 'cut');
         DELETE FROM sqlite_sequence;",
    );
    let before = snapshot(&c.dir);
    let r = c.init(&p, true);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(
        serde_json::from_str::<Value>(&r.stdout).unwrap()["outcome"],
        "current"
    );
    assert_eq!(snapshot(&c.dir), before);
}

// Open connection: a WAL database held open by a second connection (no statement
// running) reads `current`, and main, -wal and -shm are all unchanged.
#[test]
fn a_wal_database_held_open_by_another_connection_reads_current_and_all_three_files_are_unchanged()
{
    let c = case();
    let p = c.current_db("brain.db");
    let holder = Connection::open(&p).unwrap();
    let mode: String = holder
        .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    let n: i64 = holder
        .query_row("SELECT count(*) FROM tasks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
    assert_eq!(snapshot(&c.dir).len(), 3, "fixture: main, -wal and -shm");
    let before = snapshot(&c.dir);

    let r = c.init(&p, true);

    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(
        serde_json::from_str::<Value>(&r.stdout).unwrap()["outcome"],
        "current"
    );
    assert_eq!(snapshot(&c.dir), before);
    drop(holder);
}

// Bundled SQLite: a WAL database closed so no siblings exist stays sibling-free
// under `init`; the positive control, in the same test, shows the bundled SQLite does leave
// siblings for a read-only open without `immutable=1`.
#[test]
fn init_leaves_no_wal_siblings_where_a_plain_read_only_open_does() {
    let c = case();
    let p = c.current_db("brain.db");
    {
        let conn = Connection::open(&p).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }
    assert_eq!(
        snapshot(&c.dir).len(),
        1,
        "fixture: closed WAL database has no siblings"
    );
    let before = snapshot(&c.dir);

    let r = c.init(&p, true);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(
        serde_json::from_str::<Value>(&r.stdout).unwrap()["outcome"],
        "current"
    );
    assert_eq!(snapshot(&c.dir), before);

    // Positive control: same file, same bundled SQLite, no `immutable=1`.
    let ro = Connection::open_with_flags(&p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let _: i64 = ro
        .query_row("SELECT count(*) FROM tasks", [], |r| r.get(0))
        .unwrap();
    let names: Vec<String> = snapshot(&c.dir).into_iter().map(|(n, _)| n).collect();
    assert!(
        names.contains(&"brain.db-wal".to_string()) && names.contains(&"brain.db-shm".to_string()),
        "the control must leave -wal and -shm, got {names:?}"
    );
}

// R-8 step 2: through a live symlink to a current database, `current`,
// and neither the link nor its target changes.
#[test]
fn init_through_a_live_symlink_to_a_current_database_reports_current_and_changes_nothing() {
    let c = case();
    let real = c.current_db("real.db");
    let link = c.path("link.db");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let before = snapshot(&c.dir);
    let r = c.init(&link, true);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["outcome"], "current");
    assert_eq!(
        v["path"],
        link.to_str().unwrap(),
        "path is the link, not its target"
    );
    assert_eq!(snapshot(&c.dir), before);
}

// R-8 step 2: one `stat` follows the whole chain, so a two-link chain to a current database
// reports `current` and neither link nor the target changes.
#[test]
fn init_through_a_two_link_symlink_chain_to_a_current_database_reports_current_and_changes_nothing()
{
    // Given a current database reached through link-a -> link-b -> real.db
    let c = case();
    let real = c.current_db("real.db");
    let link_b = c.path("link-b.db");
    let link_a = c.path("link-a.db");
    std::os::unix::fs::symlink(&real, &link_b).unwrap();
    std::os::unix::fs::symlink(&link_b, &link_a).unwrap();
    let before = snapshot(&c.dir);
    // When `init` runs on the head of the chain
    let r = c.init(&link_a, true);
    // Then it exits 0 with outcome `current`, and the chain and its target are unchanged
    assert_eq!(r.code, 0, "{}", r.stderr);
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["outcome"], "current");
    assert_eq!(
        v["path"],
        link_a.to_str().unwrap(),
        "path is the head link, not its target"
    );
    assert_eq!(snapshot(&c.dir), before);
}

// R-8 step 2: a loop's `ELOOP` from the `stat` call refuses `INIT_REFUSED` at step 2, naming the
// path, and is never counted as missing; nothing is created.
#[test]
fn init_on_a_symlink_loop_refuses_init_refused_and_changes_nothing() {
    // Given loop-a -> loop-b -> loop-a
    let c = case();
    let a = c.path("loop-a.db");
    let b = c.path("loop-b.db");
    std::os::unix::fs::symlink(&b, &a).unwrap();
    std::os::unix::fs::symlink(&a, &b).unwrap();
    // When `init` runs on either link, then it refuses at step 2 in both forms and the directory
    // is unchanged
    c.assert_refused_at_step_2(&a);
    c.assert_refused_at_step_2(&b);
}

// R-8 step 2: a dangling link is refused by the `stat` call and never counts as missing, so the
// refusal names step 2 and the target is not created.
#[test]
fn init_on_a_dangling_symlink_refuses_at_step_2_and_creates_nothing() {
    // Given a link to a target that does not exist
    let c = case();
    let link = c.path("dangling.db");
    std::os::unix::fs::symlink(c.path("no-such-target.db"), &link).unwrap();
    // When `init` runs on it, then it refuses at step 2 in both forms and nothing is created
    c.assert_refused_at_step_2(&link);
    assert_eq!(
        std::fs::symlink_metadata(c.path("no-such-target.db"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound
    );
}

// R-5: a missing parent refuses INIT_REFUSED naming that directory and creates none; a parent
// that is a regular file refuses INIT_REFUSED; neither exits 3.
#[test]
fn a_missing_parent_and_a_regular_file_parent_refuse_init_refused_creating_nothing() {
    let c = case();
    let missing = c.path("nodir");
    let before = snapshot(&c.dir);
    for json in [true, false] {
        let r = c.init(&missing.join("x.db"), json);
        assert_eq!(r.code, 1, "{}", r.stderr);
        assert_eq!(r.stdout, "");
        assert!(r.stderr.contains("INIT_REFUSED"), "{}", r.stderr);
        // `detail` leads with the missing directory itself, not just a path that contains it
        // (the target `nodir/x.db` contains `nodir` too).
        let lead = format!("{}: ", missing.display());
        if json {
            let v: Value = serde_json::from_str(&r.stderr).unwrap();
            assert!(v["detail"].as_str().unwrap().starts_with(&lead), "{v}");
        } else {
            assert!(r.stderr.contains(&format!("detail={lead}")), "{}", r.stderr);
        }
    }
    assert_eq!(snapshot(&c.dir), before, "no directory was created");

    let file = c.path("plain");
    std::fs::write(&file, b"data").unwrap();
    c.assert_refused(&file.join("x.db"), "INIT_REFUSED");
}
