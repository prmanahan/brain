//! The hand-run black-box suite (R-30): the built `brain`, driven from outside.
//!
//! Every test here is `#[ignore]`, so a bare `cargo test` builds this target and runs none of it.
//! The sentinel script's black-box mode runs it with `--ignored`. It spawns `brain` only
//! through the shared spawn helper, included by path, which sets the child's HOME to a temporary
//! directory and removes `BRAIN_DB_PATH` and `BRAIN_DOCS_ROOT` from the child.
//! `scripts/check-spawn-guard.py` fails if this file names the binary any other way.
//!
//! Source of every expectation: the spec `docs/specs/brain.md` (R-ids and `## Scenarios`); the
//! case ids BB-01 to BB-42 in the test names number the cases. Expectations come from the spec,
//! not from running the binary. The test side reads databases with
//! `rusqlite`, already in the lock file; it never links the code under test.
//!
//! Each test builds its own temporary HOME and database directory. `Sandbox::scrub` removes the
//! variables the launching shell may carry (`CLAUDE_CODE_SESSION_ID`, `XDG_CONFIG_HOME`,
//! `BRAIN_INIT_TEST_SEAM`) from every `brain` child, sets the child's working directory to the
//! sandbox's data directory (never the source tree) and bounds the child's run time. bb08's two
//! `Child` processes go through `Sandbox::scrub_std`, which bounds nothing: `wait_within` bounds
//! them. The one
//! `git` fixture goes through the helper's `fixture_git`, which scrubs git's own configuration.
// The helper is the integration suite's, so most of it is unused here.
#![expect(
    clippy::disallowed_methods,
    reason = "the shared helper opens fixture databases directly; the lint guards production code (R-18)"
)]
#![expect(
    clippy::unwrap_used,
    reason = "fixture helpers outside #[test] bodies aren't covered by clippy.toml's allow-*-in-tests; a broken fixture should panic loudly at setup"
)]

#[path = "../integration/common/mod.rs"]
#[expect(
    dead_code,
    reason = "the shared helper serves the integration suite; this target uses only the spawn helper"
)]
mod common;

use common::{BrainCommand, brain_command, brain_via_sh, debug_brain, debug_brain_command};
use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// The longest any `brain` child may run. assert_cmd kills a child past it and returns `Ok` with a
/// signal exit status, so a hang fails through the status assertion, not through the call;
/// `wait_within` kills a `Child` past it and returns `Err`.
const CHILD_LIMIT: Duration = Duration::from_secs(60);

/// The variables the launching shell may carry that a `brain` child must not see.
const AMBIENT: [&str; 3] = [
    "CLAUDE_CODE_SESSION_ID",
    "XDG_CONFIG_HOME",
    "BRAIN_INIT_TEST_SEAM",
];

/// The session id every "all preconditions met" case gives the child (non-empty, no `/`, no
/// `..`, no whitespace: R-23's session-id rule).
const SESSION_ID: &str = "bb-session-0001";

// ---------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------

/// One test's world: a temporary root holding an empty `home/` and a `data/` directory for databases.
struct Sandbox {
    _root: tempfile::TempDir,
    home: PathBuf,
    dir: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let dir = root.path().join("data");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&dir).unwrap();
        Sandbox {
            _root: root,
            home,
            dir,
        }
    }

    /// The release-or-debug binary cargo built for this target, with this sandbox's HOME and the
    /// ambient variables a hook or shell could carry removed.
    fn brain(&self) -> BrainCommand {
        let mut c = brain_command();
        self.scrub(&mut c);
        c
    }

    /// The same, for the dev-profile binary that honours `BRAIN_INIT_TEST_SEAM` (R-15).
    fn debug_brain(&self) -> BrainCommand {
        let mut c = debug_brain_command();
        self.scrub(&mut c);
        c
    }

    /// HOME, the ambient variables, the working directory (the data directory, so no child runs
    /// with the source tree as its cwd) and the time limit, for every assert_cmd child.
    fn scrub(&self, c: &mut BrainCommand) {
        c.env("HOME", &self.home)
            .current_dir(&self.dir)
            .timeout(CHILD_LIMIT);
        for var in AMBIENT {
            c.env_remove(var);
        }
    }

    /// The same HOME, ambient variables and working directory, for a `std` command (a `Child`).
    fn scrub_std(&self, c: &mut std::process::Command) {
        c.env("HOME", &self.home).current_dir(&self.dir);
        for var in AMBIENT {
            c.env_remove(var);
        }
    }

    fn db(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn config_path(&self) -> PathBuf {
        self.home.join(".config/puck/brain.toml")
    }

    /// Write `~/.config/puck/brain.toml` in this sandbox's HOME.
    fn write_config(&self, db: Option<&Path>, file_root: Option<&Path>) {
        let mut text = String::new();
        if let Some(db) = db {
            text.push_str(&format!("[database]\npath = \"{}\"\n\n", db.display()));
        }
        if let Some(root) = file_root {
            text.push_str(&format!("[file]\nroot = \"{}\"\n", root.display()));
        }
        let path = self.config_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// An existing git repository under HOME, for `[file].root`.
    fn make_git_repo(&self) -> PathBuf {
        let repo = self.home.join("repo");
        std::fs::create_dir(&repo).unwrap();
        common::fixture_git(&repo, &["init", "-q", "-b", "main"]);
        repo
    }

    /// `brain --db <p> init`, which must create the database.
    fn init_db(&self, p: &Path) {
        let out = self
            .brain()
            .arg("--db")
            .arg(p)
            .arg("init")
            .output()
            .unwrap();
        assert!(out.status.success(), "fixture init failed: {out:?}");
    }
}

/// Wait for `child` at most `limit`; a child still running then is killed and the wait fails.
fn wait_within(
    mut child: std::process::Child,
    limit: Duration,
) -> Result<std::process::Output, String> {
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(_) => return child.wait_with_output().map_err(|e| e.to_string()),
            None if Instant::now() >= deadline => {
                child.kill().map_err(|e| e.to_string())?;
                child.wait().map_err(|e| e.to_string())?;
                return Err(format!(
                    "the child was still running after {limit:?}; killed"
                ));
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// Kills and reaps its child on drop, so a panic never leaves a process behind.
struct KillOnDrop(Option<std::process::Child>);

impl KillOnDrop {
    fn take(&mut self) -> std::process::Child {
        self.0.take().unwrap()
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(c) = self.0.as_mut() {
            // Best effort: the child may already have exited.
            let _killed = c.kill();
            let _reaped = c.wait();
        }
    }
}

fn entries(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn json_of(bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes)
        .map_err(|e| {
            format!(
                "not one JSON value ({e}): {}",
                String::from_utf8_lossy(bytes)
            )
        })
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn lines(bytes: &[u8]) -> Vec<String> {
    text(bytes).lines().map(str::to_owned).collect()
}

fn mode_of(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

/// Every table's name, schema text and row count, from a read-only open.
fn snapshot(db: &Path) -> Vec<(String, String, i64)> {
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT name, COALESCE(sql, '') FROM sqlite_master WHERE type = 'table' ORDER BY name",
        )
        .unwrap();
    let tables: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    tables
        .into_iter()
        .map(|(name, sql)| {
            let n: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM \"{name}\""), [], |r| {
                    r.get(0)
                })
                .unwrap();
            (name, sql, n)
        })
        .collect()
}

fn pragma_text(db: &Path, pragma: &str) -> String {
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    conn.query_row(&format!("PRAGMA {pragma}"), [], |r| r.get::<_, String>(0))
        .unwrap()
}

/// The table names `init`'s own read would see: the file opened read-only with `immutable=1`, which
/// ignores any `-wal` file. Used to prove a fixture's content is in the main image.
fn immutable_tables(db: &Path) -> Vec<String> {
    let uri = format!("file:{}?mode=ro&immutable=1", db.display());
    let conn = rusqlite::Connection::open_with_flags(
        uri,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )
    .unwrap();
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// The command names `brain --help` lists, read by R-24's rule: the first token of each line indented
/// by exactly two spaces under `Commands:`, up to the next heading, `help` excluded.
fn listed_commands(help: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut in_commands = false;
    for line in help.lines() {
        if line.trim_end() == "Commands:" {
            in_commands = true;
            continue;
        }
        if !in_commands {
            continue;
        }
        if !line.is_empty() && !line.starts_with(' ') {
            break;
        }
        if line.starts_with("  ")
            && !line.starts_with("   ")
            && let Some(tok) = line.split_whitespace().next()
            && tok != "help"
        {
            out.insert(tok.to_owned());
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// The liveness probe
// ---------------------------------------------------------------------------------------

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb00_the_built_binaries_answer_a_liveness_probe() {
    // Given the built binary and the dev-profile binary (the second panics, naming its path,
    // when it is missing or not executable)
    let sb = Sandbox::new();
    let debug_path = debug_brain();
    for cmd in [sb.brain(), sb.debug_brain()] {
        let program = cmd.get_program().to_owned();
        let mut cmd = cmd;
        // When `--version` runs
        let out = cmd
            .arg("--version")
            .output()
            .unwrap_or_else(|e| panic!("brain at {program:?} did not run: {e}"));
        // Then exit 0 and stdout starts with `brain `
        assert_eq!(
            out.status.code(),
            Some(0),
            "brain at {program:?} (dev-profile binary {debug_path:?}): {out:?}"
        );
        assert!(
            text(&out.stdout).starts_with("brain "),
            "brain at {program:?}: {out:?}"
        );
    }
}

// ---------------------------------------------------------------------------------------
// The eight scenarios (BB-01 to BB-08), `## Scenarios` of the spec
// ---------------------------------------------------------------------------------------

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb01_scenario_fresh_install_creates_the_database_with_mode_0600() {
    // Given an empty HOME with brain.toml naming a database path in an existing directory
    // and no file at that path
    let sb = Sandbox::new();
    let db = sb.db("brain.db");
    sb.write_config(Some(&db), None);
    // When `brain --json init` runs
    let out = sb.brain().args(["--json", "init"]).output().unwrap();
    // Then exit 0, one JSON object of exactly three keys, empty stderr, mode 0600
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let v = json_of(&out.stdout);
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    let mut keys_sorted = keys.clone();
    keys_sorted.sort_unstable();
    assert_eq!(keys_sorted, ["outcome", "path", "stale_temp"]);
    assert_eq!(v["outcome"], "created");
    assert_eq!(v["path"], db.to_str().unwrap());
    assert_eq!(v["stale_temp"], serde_json::json!([]));
    assert_eq!(text(&out.stderr), "");
    assert_eq!(mode_of(&db), 0o600);
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb02_scenario_second_init_reports_current_and_changes_nothing() {
    // Given the database the previous scenario created
    let sb = Sandbox::new();
    let db = sb.db("brain.db");
    sb.write_config(Some(&db), None);
    let first = sb.brain().args(["--json", "init"]).output().unwrap();
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let schema = snapshot(&db);
    let bytes = std::fs::read(&db).unwrap();
    let listing = entries(&sb.dir);
    // When `brain init` runs again
    let out = sb.brain().arg("init").output().unwrap();
    // Then exit 0 with outcome current; schemas, row counts, bytes and entries unchanged
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        lines(&out.stdout).first().map(String::as_str),
        Some("outcome: current")
    );
    assert_eq!(snapshot(&db), schema);
    assert_eq!(std::fs::read(&db).unwrap(), bytes);
    assert_eq!(entries(&sb.dir), listing);
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb03_scenario_declined_setup_is_config_error_not_status_3() {
    // Given no brain.toml and no --db or BRAIN_DB_PATH
    let sb = Sandbox::new();
    // When a hook runs `brain --json task list`
    let out = sb
        .brain()
        .args(["--json", "task", "list"])
        .output()
        .unwrap();
    // Then exit 1 with code CONFIG_ERROR on stdout, not status 3
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(json_of(&out.stdout)["code"], "CONFIG_ERROR");
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb04_scenario_configured_but_missing_database_exits_3_and_creates_nothing() {
    // Given brain.toml naming a missing path, no [file] section, CLAUDE_CODE_SESSION_ID unset
    let sb = Sandbox::new();
    let db = sb.db("brain.db");
    sb.write_config(Some(&db), None);
    let listing = entries(&sb.dir);
    // When a hook runs `brain --json carrier get`
    let out = sb
        .brain()
        .args(["--json", "carrier", "get"])
        .output()
        .unwrap();
    // Then exit 3, DATABASE_NOT_FOUND naming the path and `brain init`, empty stderr, no file
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let v = json_of(&out.stdout);
    assert_eq!(v["code"], "DATABASE_NOT_FOUND");
    let detail = v["detail"].as_str().unwrap();
    assert!(detail.contains(db.to_str().unwrap()), "{detail}");
    assert!(detail.contains("brain init"), "{detail}");
    assert_eq!(text(&out.stderr), "");
    assert_eq!(entries(&sb.dir), listing);
    assert!(!db.exists());
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb05_scenario_behind_database_is_refused_with_init_behind_and_untouched() {
    // Given a brain database whose schema_migrations lacks version 31
    let sb = Sandbox::new();
    let db = sb.db("brain.db");
    sb.init_db(&db);
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        let n = conn
            .execute("DELETE FROM schema_migrations WHERE version = 31", [])
            .unwrap();
        assert_eq!(n, 1, "fixture: version 31 was not in the ledger");
    }
    assert_eq!(entries(&sb.dir), ["brain.db"], "fixture left a sibling");
    let bytes = std::fs::read(&db).unwrap();
    // When `brain init` runs
    let out = sb
        .brain()
        .arg("--db")
        .arg(&db)
        .args(["--json", "init"])
        .output()
        .unwrap();
    // Then exit 1, INIT_BEHIND saying it is too old on stderr, empty stdout, file and siblings unchanged
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let v = json_of(&out.stderr);
    assert_eq!(v["code"], "INIT_BEHIND");
    assert!(
        v["detail"]
            .as_str()
            .unwrap()
            .contains("older than this brain supports"),
        "{v}"
    );
    assert_eq!(text(&out.stdout), "");
    assert_eq!(std::fs::read(&db).unwrap(), bytes);
    assert_eq!(entries(&sb.dir), ["brain.db"]);
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb06_scenario_foreign_wal_file_is_refused_with_init_refused_and_untouched() {
    // Given another application's SQLite file in WAL mode at the path, with -wal and -shm present
    // (copied while a second connection holds the database open, `## Constraints` "WAL fixtures")
    let sb = Sandbox::new();
    let scratch = tempfile::tempdir().unwrap();
    let src = scratch.path().join("foreign.db");
    // The table and its first rows are written in rollback-journal mode, so they sit in the main
    // image; WAL is switched on after, and more rows go to the -wal file only.
    let conn = rusqlite::Connection::open(&src).unwrap();
    conn.execute_batch(
        "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);
         INSERT INTO notes (body) VALUES ('one'), ('two');",
    )
    .unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    conn.execute_batch("INSERT INTO notes (body) VALUES ('three'), ('four');")
        .unwrap();
    let target = sb.db("brain.db");
    for suffix in ["", "-wal", "-shm"] {
        let from = scratch.path().join(format!("foreign.db{suffix}"));
        let to = sb.db(&format!("brain.db{suffix}"));
        std::fs::copy(&from, &to)
            .unwrap_or_else(|e| panic!("fixture: copying {} failed: {e}", from.display()));
    }
    // `init` reads the file with `immutable=1`, ignoring -wal: the table must be in the main image,
    // or the file reads as empty and not as another application's.
    assert_eq!(
        immutable_tables(&target),
        ["notes"],
        "fixture: not in the main image"
    );
    drop(conn);
    assert_eq!(
        entries(&sb.dir),
        ["brain.db", "brain.db-shm", "brain.db-wal"]
    );
    let before: Vec<Vec<u8>> = ["", "-wal", "-shm"]
        .iter()
        .map(|s| std::fs::read(sb.db(&format!("brain.db{s}"))).unwrap())
        .collect();
    // When `brain init` runs
    let out = sb
        .brain()
        .arg("--db")
        .arg(&target)
        .args(["--json", "init"])
        .output()
        .unwrap();
    // Then exit 1 with INIT_REFUSED; all three files and the entry list unchanged
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(json_of(&out.stderr)["code"], "INIT_REFUSED");
    assert_eq!(text(&out.stdout), "");
    let after: Vec<Vec<u8>> = ["", "-wal", "-shm"]
        .iter()
        .map(|s| std::fs::read(sb.db(&format!("brain.db{s}"))).unwrap())
        .collect();
    assert_eq!(after, before);
    assert_eq!(
        entries(&sb.dir),
        ["brain.db", "brain.db-shm", "brain.db-wal"]
    );
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb07_scenario_killed_init_leaves_a_sibling_that_the_next_init_lists() {
    // Given the test build, BRAIN_INIT_TEST_SEAM=abort-before-link, and a missing path
    let sb = Sandbox::new();
    let db = sb.db("brain.db");
    // When init runs
    let killed = sb
        .debug_brain()
        .env("BRAIN_INIT_TEST_SEAM", "abort-before-link")
        .arg("--db")
        .arg(&db)
        .arg("init")
        .output()
        .unwrap();
    // Then the run ends by SIGABRT, the target does not exist, one temporary sibling does
    assert_eq!(killed.status.signal(), Some(6), "{killed:?}");
    assert!(!db.exists());
    let siblings: Vec<String> = entries(&sb.dir);
    assert_eq!(siblings.len(), 1, "{siblings:?}");
    let sibling = &siblings[0];
    let hex = sibling
        .strip_prefix(".brain.db.brain-init-")
        .unwrap_or_else(|| panic!("unexpected sibling name {sibling}"));
    assert_eq!(hex.len(), 16, "{sibling}");
    assert!(hex.chars().all(|c| c.is_ascii_hexdigit()), "{sibling}");
    // And when init runs again without the seam, with --json
    let again = sb
        .debug_brain()
        .arg("--db")
        .arg(&db)
        .args(["--json", "init"])
        .output()
        .unwrap();
    // Then exit 0, created, stale_temp holds the sibling's absolute path, and the sibling still exists
    assert_eq!(again.status.code(), Some(0), "{again:?}");
    let v = json_of(&again.stdout);
    assert_eq!(v["outcome"], "created");
    let sibling_path = sb.dir.join(sibling);
    assert_eq!(
        v["stale_temp"],
        serde_json::json!([sibling_path.to_str().unwrap()])
    );
    assert!(sibling_path.exists());
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb08_scenario_concurrent_init_creates_once_and_reports_current_once() {
    // Given a missing path
    let sb = Sandbox::new();
    let db = sb.db("brain.db");
    // (`debug_brain()` fails, naming the path, if the binary is missing; the helper's `sh` runs the
    // binary cargo built, which `debug_brain()` proves is that same binary.)
    let _ = debug_brain();
    // When two init processes start together: each child's shell spins until a gate file exists,
    // and the gate is created once both are spawned, so both reach `init` at the same moment
    let gate = sb.home.join("go");
    // The path travels in `$BB_GATE`, never spliced into the script text. The spin is bounded, so
    // an orphaned shell exits non-zero on its own without running brain.
    let prelude =
        "i=0; while [ ! -e \"$BB_GATE\" ]; do i=$((i+1)); [ \"$i\" -lt 20000000 ] || exit 1; done";
    let spawn = || {
        let mut c = brain_via_sh(prelude, &sb.home);
        sb.scrub_std(&mut c);
        c.env("BB_GATE", &gate);
        c.arg("--db")
            .arg(&db)
            .args(["--json", "init"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut a = KillOnDrop(Some(spawn()));
    let mut b = KillOnDrop(Some(spawn()));
    std::fs::write(&gate, b"").unwrap();
    // Both are waited on before either result is unwrapped; a panic drops the guards, which kill.
    let ra = wait_within(a.take(), CHILD_LIMIT);
    let rb = wait_within(b.take(), CHILD_LIMIT);
    let (a, b) = (ra.unwrap(), rb.unwrap());
    // Then both exit 0, one reports created and the other current, and the one file passes integrity_check
    assert_eq!(a.status.code(), Some(0), "{a:?}");
    assert_eq!(b.status.code(), Some(0), "{b:?}");
    let mut outcomes = vec![
        json_of(&a.stdout)["outcome"].as_str().unwrap().to_owned(),
        json_of(&b.stdout)["outcome"].as_str().unwrap().to_owned(),
    ];
    outcomes.sort();
    assert_eq!(outcomes, ["created", "current"]);
    assert_eq!(entries(&sb.dir), ["brain.db"]);
    assert_eq!(pragma_text(&db, "integrity_check"), "ok");
}

// ---------------------------------------------------------------------------------------
// `init`'s command-line and output contract (BB-09 to BB-14, BB-40)
// ---------------------------------------------------------------------------------------

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb09_r3_compact_init_output_is_three_exact_lines() {
    // Given a missing path
    let sb = Sandbox::new();
    let db = sb.db("brain.db");
    // When `brain init` (no --json) runs
    let out = sb
        .brain()
        .arg("--db")
        .arg(&db)
        .arg("init")
        .output()
        .unwrap();
    // Then exit 0; stdout is exactly outcome, path and `stale_temp: 0 item(s)`; stderr is empty
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        lines(&out.stdout),
        [
            "outcome: created".to_owned(),
            format!("path: {}", db.display()),
            "stale_temp: 0 item(s)".to_owned(),
        ]
    );
    assert_eq!(text(&out.stderr), "");
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb10_r1_db_flag_is_accepted_before_and_after_init() {
    // Given two missing paths
    let sb = Sandbox::new();
    let (p1, p2) = (sb.db("before.db"), sb.db("after.db"));
    // When `brain --db <p1> init` and `brain init --db <p2>` run
    let o1 = sb
        .brain()
        .arg("--db")
        .arg(&p1)
        .arg("init")
        .output()
        .unwrap();
    let o2 = sb
        .brain()
        .arg("init")
        .arg("--db")
        .arg(&p2)
        .output()
        .unwrap();
    // Then each exits 0 and created its path
    assert_eq!(o1.status.code(), Some(0), "{o1:?}");
    assert_eq!(o2.status.code(), Some(0), "{o2:?}");
    assert!(p1.is_file());
    assert!(p2.is_file());
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb11_r1_init_with_a_positional_argument_is_a_usage_error() {
    // Given a missing path
    let sb = Sandbox::new();
    let db = sb.db("brain.db");
    // When `brain init extra` runs
    let out = sb
        .brain()
        .arg("--db")
        .arg(&db)
        .args(["init", "extra"])
        .output()
        .unwrap();
    // Then exit 2 and nothing is created
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(entries(&sb.dir), Vec::<String>::new());
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb12_r4_r5_missing_parent_is_init_refused_on_stderr_and_creates_no_directory() {
    // Given a --db whose parent directory does not exist
    let sb = Sandbox::new();
    let missing_dir = sb.dir.join("nodir");
    let db = missing_dir.join("brain.db");
    // When `brain init` runs (compact)
    let out = sb
        .brain()
        .arg("--db")
        .arg(&db)
        .arg("init")
        .output()
        .unwrap();
    // Then exit 1; stdout empty; stderr is the compact error naming INIT_REFUSED and the directory
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(text(&out.stdout), "");
    let err = text(&out.stderr);
    assert!(err.starts_with("!ERROR: "), "{err}");
    assert!(err.contains("INIT_REFUSED"), "{err}");
    assert!(err.contains(missing_dir.to_str().unwrap()), "{err}");
    assert!(!missing_dir.exists());
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb13_r2_r4_init_config_error_is_on_stderr_not_stdout() {
    // Given no --db, no BRAIN_DB_PATH and no brain.toml
    let sb = Sandbox::new();
    // When `brain init` runs
    let out = sb.brain().arg("init").output().unwrap();
    // Then exit 1, empty stdout, CONFIG_ERROR on stderr
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(text(&out.stdout), "");
    assert!(text(&out.stderr).contains("CONFIG_ERROR"), "{out:?}");
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb14_r13_a_created_database_opens_for_another_command_in_wal_mode() {
    // Given a database `init` created
    let sb = Sandbox::new();
    let db = sb.db("brain.db");
    sb.init_db(&db);
    // When another command opens it
    let out = sb
        .brain()
        .arg("--db")
        .arg(&db)
        .args(["task", "list"])
        .output()
        .unwrap();
    // Then it exits 0, and the file reads journal_mode wal and integrity_check ok
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(pragma_text(&db, "journal_mode"), "wal");
    assert_eq!(pragma_text(&db, "integrity_check"), "ok");
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb40_r3_stale_temp_line_replaces_esc_and_c1_with_a_space_and_keeps_the_leftover() {
    // Given a missing target and a leftover named with ESC (U+001B) and U+009B
    let sb = Sandbox::new();
    let db = sb.db("brain.db");
    let leftover = sb.dir.join(".brain.db.brain-init-x\u{1b}y\u{9b}z");
    std::fs::write(&leftover, b"leftover").unwrap();
    // When `brain init` (compact) runs
    let out = sb
        .brain()
        .arg("--db")
        .arg(&db)
        .arg("init")
        .output()
        .unwrap();
    // Then exit 0; exactly three lines, the third with each control replaced by one space;
    // stderr empty; the leftover still exists
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        lines(&out.stdout),
        [
            "outcome: created".to_owned(),
            format!("path: {}", db.display()),
            format!(
                "stale_temp: {}/.brain.db.brain-init-x y z",
                sb.dir.display()
            ),
        ]
    );
    assert_eq!(text(&out.stderr), "");
    assert!(leftover.exists());
}

// ---------------------------------------------------------------------------------------
// Status 3 and its neighbours (BB-15 to BB-18, BB-21 to BB-39)
// ---------------------------------------------------------------------------------------

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb15_r19_a_parent_that_is_a_regular_file_is_connection_failed() {
    // Given a regular file used as a directory component
    let sb = Sandbox::new();
    let plain = sb.db("plain");
    std::fs::write(&plain, b"x").unwrap();
    let db = plain.join("x.db");
    // When `brain --db <regular file>/x.db --json task list` runs
    let out = sb
        .brain()
        .arg("--db")
        .arg(&db)
        .args(["--json", "task", "list"])
        .output()
        .unwrap();
    // Then exit 1 with CONNECTION_FAILED naming the path
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let v = json_of(&out.stdout);
    assert_eq!(v["code"], "CONNECTION_FAILED");
    assert!(
        v["detail"].as_str().unwrap().contains(db.to_str().unwrap()),
        "{v}"
    );
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb16_r21_a_usage_error_exits_2_not_3_on_a_missing_database() {
    // Given a missing database path
    let sb = Sandbox::new();
    let db = sb.db("missing.db");
    // When `brain --db <missing> task list --bogus` runs
    let out = sb
        .brain()
        .arg("--db")
        .arg(&db)
        .args(["task", "list", "--bogus"])
        .output()
        .unwrap();
    // Then exit 2
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb17_r19_help_resolves_no_database() {
    // Given a --db naming a missing path
    let sb = Sandbox::new();
    let db = sb.db("missing.db");
    // When `brain --db <missing> task list --help` runs
    let out = sb
        .brain()
        .arg("--db")
        .arg(&db)
        .args(["task", "list", "--help"])
        .output()
        .unwrap();
    // Then exit 0, empty stderr, nothing created
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(text(&out.stderr), "");
    assert_eq!(entries(&sb.dir), Vec::<String>::new());
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb18_r54_no_fallback_configuration_path_is_read() {
    // Given HOME has no .config/puck/brain.toml but a valid brain.toml at $HOME/.puck/brain.toml
    // and at $XDG_CONFIG_HOME/puck/brain.toml
    let sb = Sandbox::new();
    let db = sb.db("brain.db");
    let toml = format!("[database]\npath = \"{}\"\n", db.display());
    std::fs::create_dir_all(sb.home.join(".puck")).unwrap();
    std::fs::write(sb.home.join(".puck/brain.toml"), &toml).unwrap();
    let xdg = sb.home.join("xdg");
    std::fs::create_dir_all(xdg.join("puck")).unwrap();
    std::fs::write(xdg.join("puck/brain.toml"), &toml).unwrap();
    assert!(!sb.config_path().exists());
    // When `brain task list` and `brain init` run
    let list = sb
        .brain()
        .env("XDG_CONFIG_HOME", &xdg)
        .args(["--json", "task", "list"])
        .output()
        .unwrap();
    let init = sb
        .brain()
        .env("XDG_CONFIG_HOME", &xdg)
        .args(["--json", "init"])
        .output()
        .unwrap();
    // Then each exits 1 with CONFIG_ERROR (stdout for task list, stderr for init), and nothing is created
    assert_eq!(list.status.code(), Some(1), "{list:?}");
    assert_eq!(json_of(&list.stdout)["code"], "CONFIG_ERROR");
    assert_eq!(init.status.code(), Some(1), "{init:?}");
    assert_eq!(json_of(&init.stderr)["code"], "CONFIG_ERROR");
    assert_eq!(text(&init.stdout), "");
    assert_eq!(entries(&sb.dir), Vec::<String>::new());
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb19_r24_r6_top_level_command_list_is_the_kept_set_plus_init() {
    // Given the built binary
    let sb = Sandbox::new();
    // When `brain --help` runs
    let out = sb.brain().arg("--help").output().unwrap();
    // Then its listed command names (R-24's rule) equal the nine-name set
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let expected: BTreeSet<String> = [
        "task", "activity", "project", "repo", "carrier", "search", "file", "migrate", "init",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    assert_eq!(listed_commands(&text(&out.stdout)), expected);
    // And `brain init --help` exits 0
    let init_help = sb.brain().args(["init", "--help"]).output().unwrap();
    assert_eq!(init_help.status.code(), Some(0), "{init_help:?}");
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb20_r22_after_help_lists_statuses_0_to_3_and_names_database_not_found() {
    // Given the built binary
    let sb = Sandbox::new();
    // When `brain --help` runs
    let out = sb.brain().arg("--help").output().unwrap();
    // Then the help lists statuses 0, 1, 2 and 3 each at the start of a line, and names DATABASE_NOT_FOUND
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let help = text(&out.stdout);
    for status in ['0', '1', '2', '3'] {
        assert!(
            help.lines().any(|l| {
                let t = l.trim_start();
                {
                    let mut cs = t.chars();
                    cs.next() == Some(status)
                        && cs.next().is_some_and(|c| c.is_whitespace() || c == ':')
                }
            }),
            "no line starts with status {status}:\n{help}"
        );
    }
    assert!(help.contains("DATABASE_NOT_FOUND"), "{help}");
}

/// R-23's two precondition states.
#[derive(Clone, Copy)]
enum State {
    /// HOME holds a brain.toml whose [file].root names an existing git repository, and
    /// CLAUDE_CODE_SESSION_ID holds an accepted value.
    P1,
    /// CLAUDE_CODE_SESSION_ID unset, no [file].root.
    P2,
}

/// Where the missing path comes from.
#[derive(Clone, Copy)]
enum Source {
    DbFlag,
    EnvVar,
    ConfigFile,
}

/// Run `argv` against a missing database path in an existing directory and assert R-23's result.
fn assert_status_3(state: State, source: Source, json: bool, argv: &str) {
    let sb = Sandbox::new();
    let db = sb.db("missing.db");
    let repo = match state {
        State::P1 => Some(sb.make_git_repo()),
        State::P2 => None,
    };
    let toml_db = matches!(source, Source::ConfigFile).then_some(db.as_path());
    if toml_db.is_some() || repo.is_some() {
        sb.write_config(toml_db, repo.as_deref());
    }
    let listing = entries(&sb.dir);
    let mut cmd = sb.brain();
    match state {
        State::P1 => {
            cmd.env("CLAUDE_CODE_SESSION_ID", SESSION_ID);
        }
        State::P2 => {
            cmd.env_remove("CLAUDE_CODE_SESSION_ID");
        }
    }
    match source {
        Source::DbFlag => {
            cmd.arg("--db").arg(&db);
        }
        Source::EnvVar => {
            cmd.env("BRAIN_DB_PATH", &db);
        }
        Source::ConfigFile => {}
    }
    if json {
        cmd.arg("--json");
    }
    let out = cmd.args(argv.split_whitespace()).output().unwrap();
    assert_eq!(out.status.code(), Some(3), "`{argv}`: {out:?}");
    let stdout = text(&out.stdout);
    assert!(stdout.contains(db.to_str().unwrap()), "`{argv}`: {stdout}");
    assert!(stdout.contains("brain init"), "`{argv}`: {stdout}");
    assert_eq!(text(&out.stderr), "", "`{argv}`");
    assert_eq!(entries(&sb.dir), listing, "`{argv}`");
    if json {
        let v = json_of(&out.stdout);
        assert_eq!(
            v.get("code").and_then(serde_json::Value::as_str),
            Some("DATABASE_NOT_FOUND")
        );
    }
}

macro_rules! r23_case {
    ($name:ident, $state:expr, $argv:expr) => {
        #[test]
        #[ignore = "hand-run: the sentinel script's black-box mode"]
        fn $name() {
            // Given a --db naming a missing path in an existing directory, under the named state
            // When the argv runs
            // Then exit 3, the path and `brain init` on stdout, empty stderr, entries unchanged
            assert_status_3($state, Source::DbFlag, false, $argv);
        }
    };
}

r23_case!(bb21_r23_task_list_exits_3_under_p1, State::P1, "task list");
r23_case!(bb22_r23_task_list_exits_3_under_p2, State::P2, "task list");
r23_case!(
    bb23_r23_activity_list_exits_3_under_p1,
    State::P1,
    "activity list"
);
r23_case!(
    bb24_r23_activity_list_exits_3_under_p2,
    State::P2,
    "activity list"
);
r23_case!(
    bb25_r23_project_list_exits_3_under_p1,
    State::P1,
    "project list"
);
r23_case!(
    bb26_r23_project_list_exits_3_under_p2,
    State::P2,
    "project list"
);
r23_case!(bb27_r23_repo_list_exits_3_under_p1, State::P1, "repo list");
r23_case!(bb28_r23_repo_list_exits_3_under_p2, State::P2, "repo list");
r23_case!(
    bb29_r23_carrier_root_list_exits_3_under_p1,
    State::P1,
    "carrier root list"
);
r23_case!(
    bb30_r23_carrier_root_list_exits_3_under_p2,
    State::P2,
    "carrier root list"
);
r23_case!(bb31_r23_search_exits_3_under_p1, State::P1, "search x");
r23_case!(bb32_r23_search_exits_3_under_p2, State::P2, "search x");
r23_case!(
    bb33_r23_file_begin_exits_3_under_p1,
    State::P1,
    "file begin --message m"
);
r23_case!(
    bb34_r23_file_begin_exits_3_under_p2,
    State::P2,
    "file begin --message m"
);
r23_case!(bb35_r23_migrate_exits_3_under_p1, State::P1, "migrate");
r23_case!(bb36_r23_migrate_exits_3_under_p2, State::P2, "migrate");

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb37_r23_the_path_from_brain_db_path_exits_3() {
    // Given BRAIN_DB_PATH naming a missing path, under P1
    // When `brain task list` runs
    // Then exit 3 with the path and `brain init` on stdout
    assert_status_3(State::P1, Source::EnvVar, false, "task list");
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb38_r23_the_path_from_brain_toml_exits_3() {
    // Given brain.toml's [database].path naming a missing path, under P1
    // When `brain task list` runs
    // Then exit 3 with the path and `brain init` on stdout
    assert_status_3(State::P1, Source::ConfigFile, false, "task list");
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb39_r23_json_status_3_carries_database_not_found() {
    // Given a --db naming a missing path, under P1
    // When `brain --json task list` runs
    // Then exit 3 and stdout's code equals DATABASE_NOT_FOUND
    assert_status_3(State::P1, Source::DbFlag, true, "task list");
}

// ---------------------------------------------------------------------------------------
// Shared sanitizer on a kept command (BB-41) and no URI decoding (BB-42)
// ---------------------------------------------------------------------------------------

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb41_r3_r27_task_get_compact_replaces_esc_c1_and_del_with_spaces() {
    // Given a task created through `brain task create` whose title holds ESC, U+009B and DEL
    let sb = Sandbox::new();
    let db = sb.db("brain.db");
    sb.init_db(&db);
    let title = "a\u{1b}b\u{9b}c\u{7f}d";
    let created = sb
        .brain()
        .arg("--db")
        .arg(&db)
        .args(["task", "create", "--title", title])
        .output()
        .unwrap();
    // The case may be "not buildable": a refusal of the characters is reported by failing here by
    // name, never by skipping.
    assert_eq!(
        created.status.code(),
        Some(0),
        "BB-41 NOT BUILDABLE through the CLI: `task create` refused the control characters: {created:?}"
    );
    let id = lines(&created.stdout)
        .iter()
        .find_map(|l| l.strip_prefix("task_id: ").map(str::to_owned))
        .unwrap_or_else(|| panic!("no task_id line in {created:?}"));
    // When `brain task get <id>` (compact) runs
    let got = sb
        .brain()
        .arg("--db")
        .arg(&db)
        .args(["task", "get", &id])
        .output()
        .unwrap();
    // Then exit 0 and the title line equals the title with each of the three replaced by one space
    assert_eq!(got.status.code(), Some(0), "{got:?}");
    let title_lines: Vec<String> = lines(&got.stdout)
        .into_iter()
        .filter(|l| l.starts_with("title: "))
        .collect();
    assert_eq!(title_lines, ["title: a b c d".to_owned()], "{got:?}");
    // And `brain --json task get <id>` carries the raw title unchanged (R-27)
    let json = sb
        .brain()
        .arg("--db")
        .arg(&db)
        .args(["--json", "task", "get", &id])
        .output()
        .unwrap();
    assert_eq!(json.status.code(), Some(0), "{json:?}");
    assert_eq!(json_of(&json.stdout)["title"], title, "{json:?}");
}

#[test]
#[ignore = "hand-run: the sentinel script's black-box mode"]
fn bb42_r18_a_resolved_path_is_never_decoded_as_a_uri() {
    // Given a rollback-journal brain database with a marker task, stored under the literal name
    // `file:x.db?nolock=1`, and a byte-identical copy `twin.db`
    let sb = Sandbox::new();
    let marker = "bb42-marker-7f3a91";
    let build = sb.db("build.db");
    sb.init_db(&build);
    let made = sb
        .brain()
        .arg("--db")
        .arg(&build)
        .args(["task", "create", "--title", marker])
        .output()
        .unwrap();
    assert_eq!(made.status.code(), Some(0), "fixture: {made:?}");
    {
        // brain's first open made the file WAL-mode (R-13); convert it back to rollback-journal.
        let conn = rusqlite::Connection::open(&build).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "delete");
    }
    assert_eq!(entries(&sb.dir), ["build.db"], "fixture left a sibling");
    assert_eq!(pragma_text(&build, "journal_mode"), "delete");
    let literal_name = "file:x.db?nolock=1";
    std::fs::copy(&build, sb.db(literal_name)).unwrap();
    std::fs::copy(&build, sb.db("twin.db")).unwrap();
    std::fs::remove_file(&build).unwrap();
    let mut want = vec!["file:x.db?nolock=1".to_owned(), "twin.db".to_owned()];
    want.sort();
    assert_eq!(entries(&sb.dir), want);
    // When `brain --db 'file:x.db?nolock=1' task list` and then `brain --db twin.db task list`
    // run from that directory
    let on_literal = sb
        .brain()
        .current_dir(&sb.dir)
        .args(["--db", literal_name, "task", "list"])
        .output()
        .unwrap();
    let on_twin = sb
        .brain()
        .current_dir(&sb.dir)
        .args(["--db", "twin.db", "task", "list"])
        .output()
        .unwrap();
    // Then each exits 0 and prints the marker; the literal file is byte-equal to twin.db; the
    // directory's entries are exactly the two names
    assert_eq!(on_literal.status.code(), Some(0), "{on_literal:?}");
    assert!(text(&on_literal.stdout).contains(marker), "{on_literal:?}");
    assert_eq!(on_twin.status.code(), Some(0), "{on_twin:?}");
    assert!(text(&on_twin.stdout).contains(marker), "{on_twin:?}");
    assert_eq!(
        std::fs::read(sb.db(literal_name)).unwrap(),
        std::fs::read(sb.db("twin.db")).unwrap()
    );
    assert_eq!(entries(&sb.dir), want);
}
