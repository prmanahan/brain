//! `brain migrate`: no migration is pending, so a current database is reported and left alone,
//! and anything else is refused and left alone. A database is current when it has every table and
//! column the base schema names and the ledger row for version 31.

#![expect(
    clippy::unwrap_used,
    reason = "test helper functions outside #[test] itself; root clippy.toml's \
              allow-*-in-tests carve-outs don't reach them"
)]

use super::common::{brain_command, init_db};
use std::path::Path;

/// Spawn `brain` with the database-selecting environment cleared and HOME in the database's temp
/// dir, so no run can reach a real database.
fn brain(db: &Path, args: &[&str]) -> std::process::Output {
    brain_command()
        .env_remove("BRAIN_DB_PATH")
        .env_remove("BRAIN_DOCS_ROOT")
        .env("HOME", db.parent().unwrap())
        .arg("--db")
        .arg(db)
        .args(args)
        .output()
        .unwrap()
}

/// A database `brain init` just made.
fn current_db() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("test.db");
    init_db(db.to_str().unwrap());
    (dir, db)
}

fn sql(db: &Path, batch: &str) {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.execute_batch(batch).unwrap();
}

/// The bytes of every file beside the database, the database included, by name.
fn files(dir: &Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
    let mut out: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| (e.file_name(), std::fs::read(e.path()).unwrap()))
        .collect();
    out.sort();
    out
}

/// `migrate` succeeds in both forms, says current, version 31 and nothing applied, and writes nothing.
fn assert_current(dir: &Path, db: &Path) {
    let before = files(dir);

    let json = brain(db, &["--json", "migrate"]);
    assert_eq!(json.status.code(), Some(0), "{json:?}");
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(
        report,
        serde_json::json!({"outcome": "current", "schema_version": 31, "applied": false})
    );

    let compact = brain(db, &["migrate"]);
    assert_eq!(compact.status.code(), Some(0), "{compact:?}");
    assert_eq!(
        String::from_utf8(compact.stdout).unwrap(),
        "outcome: current\nschema_version: 31\napplied: false\n"
    );

    assert_eq!(files(dir), before, "migrate must write nothing");
}

/// `migrate` exits 1 with `code` and a detail holding each of `says`, and writes nothing.
fn assert_refused(dir: &Path, db: &Path, code: &str, says: &[&str]) {
    let before = files(dir);
    for args in [&["--json", "migrate"][..], &["migrate"]] {
        let out = brain(db, args);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains(code), "{code}: {stdout}");
        for part in says {
            assert!(stdout.contains(part), "{part}: {stdout}");
        }
        assert!(!stdout.contains("schema_version: "), "{stdout}");
    }
    assert_eq!(files(dir), before, "a refused migrate must write nothing");
}

#[test]
fn a_new_database_is_current_and_nothing_is_written() {
    let (dir, db) = current_db();
    assert_current(dir.path(), &db);
}

/// Databases made by earlier builds hold rows 1 to 31, or 25 to 31, and may still carry tables
/// this schema no longer names. Both `migrate` and `init` take them as current.
#[test]
fn an_existing_database_with_a_longer_ledger_is_current_and_nothing_is_written() {
    for first in [1, 25] {
        let (dir, db) = current_db();
        sql(
            &db,
            &format!(
                "DELETE FROM schema_migrations;
                 WITH RECURSIVE v(n) AS (SELECT {first} UNION ALL SELECT n + 1 FROM v WHERE n < 31)
                 INSERT INTO schema_migrations (version, description) SELECT n, 'old' FROM v;
                 CREATE TABLE left_over (a INTEGER);
                 INSERT INTO left_over VALUES (1);"
            ),
        );
        assert_current(dir.path(), &db);
        let before = files(dir.path());
        let init = brain(&db, &["--json", "init"]);
        assert_eq!(init.status.code(), Some(0), "from {first}: {init:?}");
        let report: serde_json::Value = serde_json::from_slice(&init.stdout).unwrap();
        assert_eq!(report["outcome"], "current", "from {first}");
        assert_eq!(files(dir.path()), before, "from {first}");
    }
}

const START_NEW: &str = "To start a new database, run `brain --db <new path> init`";

/// The last sentence for a reading that may be stale; `word` is the database path as a shell word.
fn not_readable_yet(word: &str) -> String {
    format!(
        "Recent changes may not be readable yet: close other brain processes, run \
         `brain --db {word} project list` once, then run this again"
    )
}

/// `db` as a shell word, for a temp path that needs no quoting.
fn plain(db: &Path) -> &str {
    db.to_str().unwrap()
}

/// R-4's `detail` for a behind database at `db`, ending in `last`.
fn behind_detail(db: &Path, last: &str) -> String {
    format!(
        "{}: behind: the database is older than this brain supports (it needs schema version 31), \
         and brain cannot upgrade it; nothing was changed. {last}",
        db.display()
    )
}

/// `migrate` (stdout) and `init` (stderr) both refuse `db` with `INIT_BEHIND` and that `detail`.
fn assert_behind(db: &Path, last: &str) {
    for command in ["migrate", "init"] {
        let out = brain(db, &["--json", command]);
        assert_eq!(out.status.code(), Some(1), "{command}: {out:?}");
        let stream = if command == "init" {
            out.stderr
        } else {
            out.stdout
        };
        let error: serde_json::Value = serde_json::from_slice(&stream).unwrap();
        assert_eq!(
            error.get("code").and_then(serde_json::Value::as_str),
            Some("INIT_BEHIND"),
            "{command}"
        );
        assert_eq!(
            error.get("detail").and_then(serde_json::Value::as_str),
            Some(behind_detail(db, last).as_str()),
            "{command}"
        );
    }
}

#[test]
fn the_command_a_behind_refusal_prints_creates_a_current_database() {
    let (dir, db) = current_db();
    sql(&db, "DELETE FROM schema_migrations WHERE version = 31;");
    assert_behind(&db, START_NEW);

    let refused = brain(&db, &["--json", "migrate"]);
    let error: serde_json::Value = serde_json::from_slice(&refused.stdout).unwrap();
    let command = error["detail"].as_str().unwrap().split('`').nth(1).unwrap();
    let new_db = dir.path().join("new.db");
    let mut words = command.split("<new path>");
    let (before, after) = (words.next().unwrap(), words.next().unwrap());
    let before = before.strip_prefix("brain ").unwrap();
    let out = brain_command()
        .env_remove("BRAIN_DB_PATH")
        .env_remove("BRAIN_DOCS_ROOT")
        .env("HOME", dir.path())
        .args(before.split_whitespace())
        .arg(&new_db)
        .args(after.split_whitespace())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_current(dir.path(), &new_db);
}

/// The classification read ignores the write-ahead log, so a row 31 that is only there reads as
/// behind. The refusal must not send that reader off to start a second database.
#[test]
fn a_behind_reading_beside_a_non_empty_wal_says_to_run_again_not_to_start_over() {
    let (dir, db) = current_db();
    sql(&db, "DELETE FROM schema_migrations WHERE version = 31;");
    let writer = rusqlite::Connection::open(&db).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode = wal;
             PRAGMA wal_autocheckpoint = 0;
             INSERT INTO schema_migrations (version, description) VALUES (31, 'base schema');",
        )
        .unwrap();
    assert_behind(&db, &not_readable_yet(plain(&db)));
    // Through a symlink the log sits beside the file it reaches, not beside the link.
    let link = dir.path().join("link.db");
    std::os::unix::fs::symlink(&db, &link).unwrap();
    assert_behind(&link, &not_readable_yet(plain(&link)));

    // Once the writer closes, the row is in the main file and the same command succeeds.
    drop(writer);
    let out = brain(&db, &["--json", "migrate"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
}

/// A killed writer leaves the row in the log and no process holding the database: a copy of both
/// files taken while the writer is open is that state. The directory name needs quoting.
#[test]
fn the_printed_command_clears_a_log_left_by_a_killed_writer() {
    let (dir, db) = current_db();
    sql(&db, "DELETE FROM schema_migrations WHERE version = 31;");
    let writer = rusqlite::Connection::open(&db).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode = wal;
             PRAGMA wal_autocheckpoint = 0;
             INSERT INTO schema_migrations (version, description) VALUES (31, 'base schema');",
        )
        .unwrap();
    let left_dir = dir.path().join("it's left");
    std::fs::create_dir(&left_dir).unwrap();
    let left = left_dir.join("killed.db");
    std::fs::copy(&db, &left).unwrap();
    std::fs::copy(
        dir.path().join("test.db-wal"),
        left_dir.join("killed.db-wal"),
    )
    .unwrap();
    drop(writer);

    let word = format!("'{}'", plain(&left).replace('\'', r"'\''"));
    assert_behind(&left, &not_readable_yet(&word));

    let refused = brain(&left, &["--json", "migrate"]);
    let error: serde_json::Value = serde_json::from_slice(&refused.stdout).unwrap();
    let detail = error.get("detail").and_then(serde_json::Value::as_str);
    let command = detail.unwrap().split('`').nth(1).unwrap();
    // The printed words are run through the spawn helper, not a shell: the spawn guard permits none.
    assert_eq!(command, format!("brain --db {word} project list"));
    let out = brain(&left, &["project", "list"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_current(&left_dir, &left);
}

#[test]
fn a_behind_database_beside_an_empty_wal_says_how_to_start_a_new_one() {
    let (dir, db) = current_db();
    sql(&db, "DELETE FROM schema_migrations WHERE version = 31;");
    std::fs::write(dir.path().join("test.db-wal"), b"").unwrap();
    assert_behind(&db, START_NEW);
}

/// Name, kind and content (a symlink's target, a file's bytes) of everything in `dir`.
fn entries(dir: &Path) -> Vec<(std::ffi::OsString, String)> {
    let mut out: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| {
            let kind = e.file_type().unwrap();
            let content = if kind.is_symlink() {
                format!("link {:?}", std::fs::read_link(e.path()).unwrap())
            } else if kind.is_dir() {
                "dir".to_owned()
            } else {
                format!("file {:?}", std::fs::read(e.path()).unwrap())
            };
            (e.file_name(), content)
        })
        .collect();
    out.sort();
    out
}

/// A refusal reached through a classification error, not a class, says the same thing.
#[test]
fn a_refusal_from_a_classification_error_says_nothing_was_changed() {
    let dir = tempfile::tempdir().unwrap();
    let directory = dir.path().join("directory.db");
    std::fs::create_dir(&directory).unwrap();
    let dangling = dir.path().join("dangling.db");
    std::os::unix::fs::symlink(dir.path().join("absent"), &dangling).unwrap();
    let truncated = dir.path().join("truncated.db");
    let mut bytes = b"SQLite format 3\0".to_vec();
    bytes.resize(100, 0xab);
    std::fs::write(&truncated, bytes).unwrap();

    let before = entries(dir.path());
    for db in [&directory, &dangling, &truncated] {
        let out = brain(db, &["--json", "migrate"]);
        assert_eq!(out.status.code(), Some(1), "{}: {out:?}", db.display());
        let error: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(error["code"], "INIT_REFUSED", "{}", db.display());
        let detail = error["detail"].as_str().unwrap();
        assert!(
            detail.starts_with(&format!("{}: ", db.display())),
            "{detail}"
        );
        assert!(detail.ends_with("; nothing was changed"), "{detail}");
    }
    assert_eq!(entries(dir.path()), before);
}

#[test]
fn a_newer_ledger_is_current_and_migrate_reports_its_highest_version() {
    let (dir, db) = current_db();
    sql(
        &db,
        "INSERT INTO schema_migrations (version, description) VALUES (32, 'later');",
    );
    let before = files(dir.path());

    let json = brain(&db, &["--json", "migrate"]);
    assert_eq!(json.status.code(), Some(0), "{json:?}");
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(
        report,
        serde_json::json!({"outcome": "current", "schema_version": 32, "applied": false})
    );
    let compact = brain(&db, &["migrate"]);
    assert_eq!(
        String::from_utf8(compact.stdout).unwrap(),
        "outcome: current\nschema_version: 32\napplied: false\n"
    );
    assert_eq!(files(dir.path()), before);
}

#[test]
fn an_older_database_is_refused_and_left_alone() {
    for broken in [
        "DELETE FROM schema_migrations WHERE version = 31;",
        "DROP TABLE carrier_session_bindings;",
        "DROP TABLE schema_migrations;",
    ] {
        let (dir, db) = current_db();
        sql(&db, broken);
        assert_refused(
            dir.path(),
            &db,
            "INIT_BEHIND",
            &["older than this brain supports", "nothing was changed"],
        );
    }
}

#[test]
fn a_file_that_is_not_a_brain_database_is_refused_and_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("test.db");
    for content in [&b""[..], b"not a database, just some text in a file"] {
        std::fs::write(&db, content).unwrap();
        assert_refused(dir.path(), &db, "INIT_REFUSED", &["nothing was changed"]);
    }
    std::fs::remove_file(&db).unwrap();
    sql(&db, "CREATE TABLE notes (body TEXT);");
    assert_refused(dir.path(), &db, "INIT_REFUSED", &["nothing was changed"]);
}
