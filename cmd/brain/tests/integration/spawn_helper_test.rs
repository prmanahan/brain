//! R-30: the shared spawn helper's scrub, read from the command it builds. Nothing here spawns
//! `brain`: `Command::get_envs` lists what the child WOULD receive (`Some` is set, `None` is
//! removed), so the check cannot be satisfied by an environment that happens to be clean.
//!
//! The scrub acts on the child's environment only; this file reads the test process's own
//! environment but never writes it (`scripts/check-test-process-globals.py`).

use super::common::brain_command;
use std::ffi::{OsStr, OsString};

fn child_env(cmd: &assert_cmd::Command, key: &str) -> Option<Option<OsString>> {
    cmd.get_envs()
        .find(|(k, _)| *k == OsStr::new(key))
        .map(|(_, v)| v.map(OsStr::to_os_string))
}

#[test]
fn the_helper_sets_home_to_a_temporary_directory_and_removes_the_two_variables() {
    let cmd = brain_command();
    let home = child_env(&cmd, "HOME")
        .expect("the helper sets HOME on the child")
        .expect("HOME is set, not removed");
    let home = std::path::PathBuf::from(home);
    assert!(home.is_dir(), "HOME {} is not a directory", home.display());
    assert!(
        home.starts_with(std::env::temp_dir()),
        "HOME {} is not under the temporary directory {}",
        home.display(),
        std::env::temp_dir().display()
    );
    assert_eq!(
        child_env(&cmd, "BRAIN_DB_PATH"),
        Some(None),
        "BRAIN_DB_PATH must be explicitly removed from the child"
    );
    assert_eq!(
        child_env(&cmd, "BRAIN_DOCS_ROOT"),
        Some(None),
        "BRAIN_DOCS_ROOT must be explicitly removed from the child"
    );
}

#[test]
fn each_helper_command_gets_its_own_home_and_a_test_can_set_a_variable_to_a_temporary_path() {
    let a = brain_command();
    let mut b = brain_command();
    assert_ne!(child_env(&a, "HOME"), child_env(&b, "HOME"));
    b.env("BRAIN_DB_PATH", "/tmp/x.db");
    assert_eq!(
        child_env(&b, "BRAIN_DB_PATH"),
        Some(Some(OsString::from("/tmp/x.db")))
    );
    assert_eq!(child_env(&a, "BRAIN_DB_PATH"), Some(None));
}

#[test]
fn building_a_helper_command_leaves_this_process_environment_alone() {
    let read = || ["HOME", "BRAIN_DB_PATH", "BRAIN_DOCS_ROOT"].map(std::env::var_os);
    let before = read();
    let cmd = brain_command();
    drop(cmd);
    assert_eq!(read(), before);
}

/// The directory name prefix the sentinel script gives the one directory it makes for every
/// sentinel. It is fixed here, not read from the environment, and no real home or database path holds
/// a component that starts with it.
const SENTINEL_ROOT_PREFIX: &str = "brain-sentinels-";

/// `BRAIN_SENTINEL_ROOT`, resolved, when it is a directory named `brain-sentinels-*`; else the refusal.
fn sentinel_root() -> Result<std::path::PathBuf, String> {
    let root = std::env::var_os("BRAIN_SENTINEL_ROOT").unwrap_or_default();
    match std::fs::canonicalize(&root) {
        Ok(p)
            if p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(SENTINEL_ROOT_PREFIX)) =>
        {
            Ok(p)
        }
        _ => Err(format!(
            "BRAIN_SENTINEL_ROOT ({root:?}) is unset, empty or not a {SENTINEL_ROOT_PREFIX}* directory; refusing to spawn anything"
        )),
    }
}

/// `Ok` when `path` exists and, resolved, sits under `root`.
fn under_root(root: &std::path::Path, name: &str, path: &std::ffi::OsStr) -> Result<(), String> {
    match std::fs::canonicalize(path) {
        Ok(p) if p.starts_with(root) => Ok(()),
        _ => Err(format!(
            "{name} ({path:?}) is not under BRAIN_SENTINEL_ROOT ({}); refusing to spawn anything",
            root.display()
        )),
    }
}

/// The positive control for `scripts/check-test-sentinels.py` (R-30). It bypasses the scrub on
/// purpose: `BRAIN_DB_PATH` is set on the child to `BRAIN_SENTINEL_DB`, so the write below MUST
/// change that sentinel, and the script fails unless it sees that. Run only by that script, by
/// name with `--ignored`; never in the ordinary suite. It refuses, before spawning, unless
/// `BRAIN_SENTINEL_DB` is set and sits under `BRAIN_SENTINEL_ROOT`, a `brain-sentinels-*` directory.
#[test]
#[ignore = "positive control: run only by scripts/check-test-sentinels.py, by name with --ignored"]
fn the_sentinel_seed_bypasses_the_scrub_and_writes_sentinel_one() {
    let sentinel = std::env::var_os("BRAIN_SENTINEL_DB").unwrap_or_default();
    assert!(
        !sentinel.is_empty(),
        "BRAIN_SENTINEL_DB is unset or empty; refusing to spawn anything"
    );
    let root = sentinel_root().unwrap_or_else(|e| panic!("{e}"));
    if let Err(e) = under_root(&root, "BRAIN_SENTINEL_DB", &sentinel) {
        panic!("{e}");
    }
    let out = brain_command()
        .env("BRAIN_DB_PATH", &sentinel)
        .args(["task", "create", "--title", "sentinel-seed"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// The second positive control (R-30): the route a sentinel HOME `brain.toml` opens. The child
/// keeps the HOME this process inherited (the helper's temporary one is replaced) and has no
/// `BRAIN_DB_PATH`, so brain resolves its database from `~/.config/puck/brain.toml`, which names
/// sentinel database 2. Run only by `scripts/check-test-sentinels.py`, by name with `--ignored`.
///
/// ⛔ A real HOME holds a real `brain.toml` too, so its existence proves nothing. The seed spawns
/// only when all of these hold, each its own refusal: `BRAIN_SENTINEL_DB` is set;
/// `BRAIN_SENTINEL_HOME` is set and equals the inherited HOME; `BRAIN_SENTINEL_DB2` is set and holds
/// no backslash; that HOME's `brain.toml` is, byte for byte, the text the script writes for
/// `BRAIN_SENTINEL_DB2` (no reader of TOML to fool); `BRAIN_SENTINEL_ROOT` is a `brain-sentinels-*`
/// directory; and HOME, `BRAIN_SENTINEL_DB` and `BRAIN_SENTINEL_DB2` all sit under it. A bare
/// `cargo test -- --ignored`, or the variables set by hand to real paths, refuses before spawning.
#[test]
#[ignore = "positive control: run only by scripts/check-test-sentinels.py, by name with --ignored"]
fn the_sentinel_seed_reads_the_home_config_when_the_scrub_is_bypassed() {
    let var = |k: &str| std::env::var_os(k).unwrap_or_default();
    let (home, sentinel_home, db, db2) = (
        var("HOME"),
        var("BRAIN_SENTINEL_HOME"),
        var("BRAIN_SENTINEL_DB"),
        var("BRAIN_SENTINEL_DB2"),
    );
    assert!(
        !db.is_empty(),
        "BRAIN_SENTINEL_DB is unset or empty; refusing to spawn anything"
    );
    assert!(
        !home.is_empty() && sentinel_home == home,
        "BRAIN_SENTINEL_HOME ({sentinel_home:?}) is unset, empty or not the inherited HOME ({home:?}); refusing to spawn anything"
    );
    assert!(
        !db2.is_empty(),
        "BRAIN_SENTINEL_DB2 is unset or empty; refusing to spawn anything"
    );
    let db2_text = db2.to_string_lossy();
    assert!(
        !db2_text.contains('\\'),
        "BRAIN_SENTINEL_DB2 holds a backslash; refusing to spawn anything"
    );
    let config = std::path::Path::new(&home).join(".config/puck/brain.toml");
    let text = std::fs::read_to_string(&config).unwrap_or_default();
    assert_eq!(
        text,
        format!("[database]\npath = \"{db2_text}\"\n"),
        "{} is not exactly what the sentinel script wrote for BRAIN_SENTINEL_DB2; refusing to spawn anything",
        config.display()
    );
    let root = sentinel_root().unwrap_or_else(|e| panic!("{e}"));
    for (name, path) in [
        ("HOME", &home),
        ("BRAIN_SENTINEL_DB", &db),
        ("BRAIN_SENTINEL_DB2", &db2),
    ] {
        if let Err(e) = under_root(&root, name, path) {
            panic!("{e}");
        }
    }
    let out = brain_command()
        .env("HOME", &home)
        .args(["task", "create", "--title", "sentinel-seed-home"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}
