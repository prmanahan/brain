use crate::error::BrainError;
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

pub struct Database {
    pub(crate) conn: Connection,
}

#[derive(serde::Deserialize)]
struct BrainConfig {
    database: DatabaseConfig,
    /// Optional `[search]` section. `#[serde(default)]` keeps a
    /// `[database]`-only config file parsing; see
    /// `brain_config_without_search_section_still_parses`.
    #[serde(default)]
    search: Option<SearchConfig>,
    /// Optional `[file]` section, `#[serde(default)]` for the same reason.
    /// Whether an absent section or `root` is an error is `resolve_file_root`'s
    /// decision, not this struct's.
    #[serde(default)]
    file: Option<FileConfig>,
}

#[derive(serde::Deserialize)]
struct DatabaseConfig {
    path: String,
}

#[derive(serde::Deserialize)]
struct SearchConfig {
    docs_root: Option<String>,
}

#[derive(serde::Deserialize)]
struct FileConfig {
    root: Option<String>,
}

/// Where brain's config file lives, relative to `$HOME`. There is no upward walk
/// from the cwd and no relative-path fallback: either could silently create and
/// write a throwaway database in place of the real task tracker.
const PUCK_CONFIG_RELATIVE: &str = ".config/puck/brain.toml";

fn puck_config_path(home: &Path) -> PathBuf {
    home.join(PUCK_CONFIG_RELATIVE)
}

/// Resolve `$HOME`, needed to locate `<home>/.config/puck/brain.toml`. Errors
/// when it is unset: there is no fallback.
pub(crate) fn home_dir() -> Result<PathBuf, BrainError> {
    resolve_home(std::env::var("HOME").ok())
}

/// The pure part of `home_dir`, taking the raw `$HOME` value so tests need not
/// touch process env. Empty is rejected as well as unset:
/// `PathBuf::from("").join(..)` is a RELATIVE path, which would make the config
/// depend on the cwd. See `resolve_home_rejects_empty_string`.
fn resolve_home(home: Option<String>) -> Result<PathBuf, BrainError> {
    match home {
        Some(h) if !h.is_empty() => Ok(PathBuf::from(h)),
        _ => Err(BrainError::ConfigError {
            path: format!("$HOME/{PUCK_CONFIG_RELATIVE}"),
            message: "$HOME is not set (or is empty)".to_string(),
        }),
    }
}

/// Read and parse `<home>/.config/puck/brain.toml`. Errors, naming the path
/// tried, if the file is missing, unreadable or malformed: it fails closed.
fn read_puck_config(home: &Path) -> Result<BrainConfig, BrainError> {
    let path = puck_config_path(home);
    let contents = std::fs::read_to_string(&path).map_err(|e| BrainError::ConfigError {
        path: path.display().to_string(),
        message: e.to_string(),
    })?;
    toml::from_str(&contents).map_err(|e| BrainError::ConfigError {
        path: path.display().to_string(),
        message: e.to_string(),
    })
}

/// Read `[search].docs_root` from `<home>/.config/puck/brain.toml`, the tier of
/// `brain search`'s docs-root resolution below the flag and the env var. `None`
/// on any absence or malformation, deliberately unlike `read_puck_config`: the
/// next tier derives a docs root from the resolved db path, so nothing is at
/// risk. `home` is a parameter so tests need not mutate process env.
pub(crate) fn read_docs_root_config_from(home: &Path) -> Option<String> {
    let config_path = puck_config_path(home);
    let contents = std::fs::read_to_string(&config_path).ok()?;
    let config: BrainConfig = toml::from_str(&contents).ok()?;
    config.search.and_then(|s| s.docs_root)
}

/// `brain file`'s repo root: the `[file].root` entry in
/// `~/.config/puck/brain.toml`, and ONLY that. No `BRAIN_DB_PATH` derivation,
/// no `BRAIN_DOCS_ROOT` override, no flag and no fallback: `brain file` commits
/// and merges there, so a guessed directory could be any git repository that
/// happens to hold the database file. The db path and the file root are
/// independent entries, so moving one never silently moves the other. A config
/// that is missing, unreadable, malformed, or without `[file].root` is an error
/// naming the path tried.
pub fn resolve_file_root() -> Result<String, BrainError> {
    let home = home_dir()?;
    resolve_file_root_from(&home)
}

/// [`resolve_file_root`] with `home` as a parameter, so tests need not mutate
/// process env.
pub(crate) fn resolve_file_root_from(home: &Path) -> Result<String, BrainError> {
    let config = read_puck_config(home)?;
    config
        .file
        .and_then(|f| f.root)
        .ok_or_else(|| BrainError::ConfigError {
            path: puck_config_path(home).display().to_string(),
            message: "missing [file].root entry — brain file has no config-or-fail default; \
                      add a [file] section with a root key"
                .to_string(),
        })
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database").finish_non_exhaustive()
    }
}

/// R-19: the absolute path to open, or the reason there is none. Reads the entry once, with
/// `symlink_metadata`; only `NotFound` is [`BrainError::DatabaseNotFound`]. Any other error is an
/// error, never absence (a control that errors denies rather than passes through).
pub(crate) fn locate(path: &str, source: &str) -> Result<PathBuf, BrainError> {
    if path.is_empty() {
        return Err(BrainError::ConfigError {
            path: source.to_string(),
            message: "the database path it supplies is empty".to_string(),
        });
    }
    // `:memory:` names the file `./:memory:` (R-18); it is never SQLite's in-memory database.
    let spelled = if path == ":memory:" {
        "./:memory:"
    } else {
        path
    };
    // The working directory is read only for a relative path: absence of an absolute path must be
    // decidable when the working directory itself is gone (R-19's order).
    let resolved = if Path::new(spelled).is_absolute() {
        crate::init::absolutize(Path::new("/"), Path::new(spelled))
    } else {
        let cwd = std::env::current_dir().map_err(|e| BrainError::ConnectionFailed {
            path: path.to_string(),
            message: format!("cannot read the working directory: {e}"),
        })?;
        crate::init::absolutize(&cwd, Path::new(spelled))
    };
    match std::fs::symlink_metadata(&resolved) {
        Ok(_) => Ok(resolved),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Only the detail depends on this second look: a parent that cannot be examined
            // for any other reason, or that has an entry (a dangling symlink included), leaves
            // the plain "run `brain init`" text, and the status is 3 either way because the
            // first look said `NotFound`. `symlink_metadata`, not `metadata`: a link is an entry.
            let missing_dir = resolved
                .parent()
                .filter(|dir| {
                    matches!(
                        std::fs::symlink_metadata(dir),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound
                    )
                })
                .map(|dir| dir.display().to_string());
            Err(BrainError::DatabaseNotFound {
                path: path.to_string(),
                resolved: resolved.display().to_string(),
                missing_dir,
            })
        }
        Err(e) => Err(BrainError::ConnectionFailed {
            path: path.to_string(),
            message: format!("cannot examine {}: {e}", resolved.display()),
        }),
    }
}

/// The operating system's own error for opening `path` read-write without create, or `None` when
/// the probe would succeed or is unsafe. A dangling link fails at `metadata`; a directory fails
/// at the open. Only a regular file or a directory is opened, since opening a FIFO for writing
/// can block.
fn os_error_text(path: &Path) -> Option<String> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return Some(e.to_string()),
    };
    if !(meta.is_file() || meta.is_dir()) {
        return None;
    }
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .err()
        .map(|e| e.to_string())
}

impl Database {
    /// Open `path` the way a fixture wants it: created when absent and URI-decoded. Compiled
    /// into test builds only. No command reaches it, so no command but `init` can create a
    /// database (R-18); commands go through [`Database::open_existing`].
    #[cfg(test)]
    pub fn open(path: &str) -> Result<Self, BrainError> {
        let conn = Connection::open(path).map_err(|e| BrainError::ConnectionFailed {
            path: path.to_string(),
            message: e.to_string(),
        })?;
        Self::configure(conn)
    }

    /// The open every command but `init` makes (R-18, R-19). `path` is the string
    /// [`Database::resolve_path_with_source`] returned and `source` names where it came from.
    ///
    /// Order is part of the contract: an empty path is refused first, then the path is read with
    /// `symlink_metadata` and nothing else is checked before that, so `NotFound` is status 3
    /// whatever the session or `[file].root` hold. The open is read-write without
    /// `SQLITE_OPEN_CREATE` and without `SQLITE_OPEN_URI`, on the same absolute path that was
    /// examined. The bundled SQLite is built with `SQLITE_USE_URI`, so clearing the flag is not
    /// enough for a name that begins `file:`; an absolute path begins `/`, so it is never
    /// decoded as a URI (the path examined is the path opened).
    pub fn open_existing(path: &str, source: &str) -> Result<Self, BrainError> {
        let resolved = locate(path, source)?;
        #[expect(
            clippy::disallowed_methods,
            reason = "the one sanctioned open for commands: READ_WRITE without CREATE or URI, on the path `locate` examined (R-18)"
        )]
        let conn = Connection::open_with_flags(
            &resolved,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| BrainError::ConnectionFailed {
            path: path.to_string(),
            // SQLite's CANTOPEN carries no errno; R-19 wants the operating-system error.
            message: match os_error_text(&resolved) {
                Some(os) => format!("{e}; the operating system says: {os}"),
                None => e.to_string(),
            },
        })?;
        Self::configure(conn)
    }

    pub fn in_memory() -> Result<Self, BrainError> {
        let conn = Connection::open_in_memory().map_err(|e| BrainError::ConnectionFailed {
            path: ":memory:".to_string(),
            message: e.to_string(),
        })?;
        Self::configure(conn)
    }

    fn configure(conn: Connection) -> Result<Self, BrainError> {
        // `busy_timeout = 5000` (5 seconds) guards against `SQLITE_BUSY` under
        // concurrent calls; 500ms is the floor the test pins.
        conn.execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;",
        )?;
        Ok(Database { conn })
    }

    /// Resolve the db path: explicit argument, then `BRAIN_DB_PATH`, then
    /// `[database].path` in `~/.config/puck/brain.toml`. No fallback: any
    /// default could silently resolve to a throwaway database in place of the
    /// shared task tracker. A missing, unreadable or malformed config is an
    /// error naming the path tried.
    pub fn resolve_path(explicit: Option<&str>) -> Result<String, BrainError> {
        Self::resolve_path_with_source(explicit).map(|(path, _source)| path)
    }

    /// [`Database::resolve_path`] with the name of the source that supplied the path: `--db`,
    /// `BRAIN_DB_PATH`, or the config file's path. Resolution is the same; the source is what an
    /// empty path's `CONFIG_ERROR` names (R-19).
    pub fn resolve_path_with_source(
        explicit: Option<&str>,
    ) -> Result<(String, String), BrainError> {
        if let Some(path) = explicit {
            return Ok((path.to_string(), "--db".to_string()));
        }
        if let Ok(path) = std::env::var("BRAIN_DB_PATH") {
            return Ok((path, "BRAIN_DB_PATH".to_string()));
        }
        let home = home_dir()?;
        let config = read_puck_config(&home)?;
        Ok((
            config.database.path,
            puck_config_path(&home).display().to_string(),
        ))
    }

    /// [`Database::resolve_path`] with `home` as a parameter, so tests need not
    /// mutate process env.
    #[cfg(test)]
    pub(crate) fn resolve_path_from(
        explicit: Option<&str>,
        home: &Path,
    ) -> Result<String, BrainError> {
        if let Some(path) = explicit {
            return Ok(path.to_string());
        }
        if let Ok(path) = std::env::var("BRAIN_DB_PATH") {
            return Ok(path);
        }
        let config = read_puck_config(home)?;
        Ok(config.database.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{LazyLock, Mutex};

    // Any test that sets or removes BRAIN_DB_PATH, or depends on its absence
    // (calling `resolve_path`/`resolve_path_from` with `explicit: None`), holds
    // this lock: tests run in parallel, so an unguarded change races the others.
    static ENV_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    #[test]
    fn in_memory_database_opens() {
        let db = Database::in_memory().unwrap();
        let version: String = db
            .conn
            .query_row("SELECT sqlite_version()", [], |row| row.get(0))
            .unwrap();
        assert!(!version.is_empty());
    }

    #[test]
    fn in_memory_database_has_foreign_keys_enabled() {
        let db = Database::in_memory().unwrap();
        let fk: i32 = db
            .conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .unwrap();
        assert_eq!(fk, 1);
    }

    #[test]
    fn in_memory_database_has_busy_timeout_at_least_500ms() {
        // At least 500ms of busy_timeout so concurrent invocations can contend
        // for the write lock without `SQLITE_BUSY`; we run at 5000ms.
        let db = Database::in_memory().unwrap();
        let timeout_ms: i64 = db
            .conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .unwrap();
        assert!(
            timeout_ms >= 500,
            "busy_timeout must be >= 500ms; got {timeout_ms}ms"
        );
    }

    #[test]
    fn in_memory_database_has_wal_mode() {
        let db = Database::in_memory().unwrap();
        let mode: String = db
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        // In-memory databases use "memory" journal mode, which is expected
        assert!(mode == "wal" || mode == "memory");
    }

    #[test]
    fn open_nonexistent_path_returns_connection_failed() {
        let result = Database::open("/nonexistent/path/to/db.sqlite");
        assert!(result.is_err());
        let err = result.unwrap_err();
        let json = err.to_json();
        assert!(json.contains("CONNECTION_FAILED"));
    }

    #[test]
    fn resolve_path_uses_explicit_db_path() {
        let path = Database::resolve_path(Some("/explicit/path.db")).unwrap();
        assert_eq!(path, "/explicit/path.db");
    }

    #[test]
    fn resolve_path_uses_env_var_when_no_explicit() {
        let _guard = ENV_LOCK.lock().unwrap();
        // Temporarily set env var; must restore to avoid test pollution
        // SAFETY: guarded by ENV_LOCK; no other thread reads/mutates this var concurrently
        unsafe {
            std::env::set_var("BRAIN_DB_PATH", "/env/path.db");
        }
        let path = Database::resolve_path(None).unwrap();
        unsafe {
            std::env::remove_var("BRAIN_DB_PATH");
        }
        assert_eq!(path, "/env/path.db");
    }

    #[test]
    fn resolve_path_explicit_overrides_env_var() {
        let _guard = ENV_LOCK.lock().unwrap();
        // SAFETY: guarded by ENV_LOCK; no other thread reads/mutates this var concurrently
        unsafe {
            std::env::set_var("BRAIN_DB_PATH", "/env/path.db");
        }
        let path = Database::resolve_path(Some("/explicit/path.db")).unwrap();
        unsafe {
            std::env::remove_var("BRAIN_DB_PATH");
        }
        assert_eq!(path, "/explicit/path.db");
    }

    #[test]
    fn resolve_path_uses_config_file_when_present() {
        let _guard = ENV_LOCK.lock().unwrap();
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(PUCK_CONFIG_RELATIVE);
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(&config_path).unwrap();
        writeln!(f, "[database]\npath = \"/from/config.db\"").unwrap();

        // Use resolve_path_from so we don't mutate process-global HOME.
        // SAFETY: guarded by ENV_LOCK; removing to ensure the absence this test relies on
        unsafe {
            std::env::remove_var("BRAIN_DB_PATH");
        }
        let path = Database::resolve_path_from(None, dir.path()).unwrap();

        assert_eq!(path, "/from/config.db");
    }

    /// With no config, resolution errors and names the exact path expected.
    #[test]
    fn resolve_path_errors_when_config_absent() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: guarded by ENV_LOCK; removing to ensure the absence this test relies on
        unsafe {
            std::env::remove_var("BRAIN_DB_PATH");
        }
        let err = Database::resolve_path_from(None, dir.path()).unwrap_err();
        let json = err.to_json();
        let expected_path = dir.path().join(PUCK_CONFIG_RELATIVE);
        assert!(
            json.contains(&expected_path.display().to_string()),
            "error should name the expected config path {expected_path:?}; got {json}"
        );
    }

    /// With a `vault/` directory in the cwd and no config, resolution still
    /// errors, so no database is opened from a path built out of `vault/`, and
    /// resolving creates nothing on disk. The end-to-end case is in
    /// `cmd/brain/tests/integration/db_path_resolution_test.rs`.
    #[test]
    fn resolve_path_with_vault_dir_present_and_no_config_errors_and_creates_nothing() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("vault")).unwrap();
        // SAFETY: guarded by ENV_LOCK; removing to ensure the absence this test relies on
        unsafe {
            std::env::remove_var("BRAIN_DB_PATH");
        }

        let result = Database::resolve_path_from(None, dir.path());
        assert!(result.is_err());
        assert!(!dir.path().join("vault/puck.db").exists());
    }

    #[test]
    fn resolve_path_errors_on_malformed_config() {
        let _guard = ENV_LOCK.lock().unwrap();
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(PUCK_CONFIG_RELATIVE);
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(&config_path).unwrap();
        writeln!(f, "this is not valid toml ===").unwrap();

        // SAFETY: guarded by ENV_LOCK; removing to ensure the absence this test relies on
        unsafe {
            std::env::remove_var("BRAIN_DB_PATH");
        }
        let result = Database::resolve_path_from(None, dir.path());
        assert!(result.is_err());
    }

    #[test]
    fn brain_config_without_search_section_still_parses() {
        // Adding the optional `[search]` section must not break a
        // `[database]`-only config.
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(PUCK_CONFIG_RELATIVE);
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(&config_path).unwrap();
        writeln!(f, "[database]\npath = \"/from/config.db\"").unwrap();

        let config = read_puck_config(dir.path()).unwrap();
        assert_eq!(config.database.path, "/from/config.db");

        let docs_root = read_docs_root_config_from(dir.path());
        assert_eq!(docs_root, None);
    }

    #[test]
    fn read_docs_root_config_from_reads_search_section() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(PUCK_CONFIG_RELATIVE);
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(&config_path).unwrap();
        writeln!(
            f,
            "[database]\npath = \"/from/config.db\"\n\n[search]\ndocs_root = \"/from/config/docs\""
        )
        .unwrap();

        let docs_root = read_docs_root_config_from(dir.path());
        assert_eq!(docs_root.as_deref(), Some("/from/config/docs"));
    }

    #[test]
    fn read_docs_root_config_from_none_when_no_config_file() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_docs_root_config_from(dir.path()), None);
    }

    // ------------------------------------------------------------------
    // resolve_file_root_from: config-or-fail, no db-path fallback.
    // ------------------------------------------------------------------

    #[test]
    fn resolve_file_root_from_reads_file_section() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(PUCK_CONFIG_RELATIVE);
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(&config_path).unwrap();
        writeln!(
            f,
            "[database]\npath = \"/from/config.db\"\n\n[file]\nroot = \"/from/config/brain\""
        )
        .unwrap();

        let root = resolve_file_root_from(dir.path()).unwrap();
        assert_eq!(root, "/from/config/brain");
    }

    /// A config with `[database]` only must ERROR naming the config path, never
    /// fall through to a derived directory.
    #[test]
    fn resolve_file_root_from_errors_when_file_section_absent() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(PUCK_CONFIG_RELATIVE);
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(&config_path).unwrap();
        writeln!(f, "[database]\npath = \"/from/config.db\"").unwrap();

        let err = resolve_file_root_from(dir.path()).unwrap_err();
        let json = err.to_json();
        assert!(
            json.contains(&config_path.display().to_string()),
            "error should name the config path {config_path:?}; got {json}"
        );
    }

    /// `[file]` section present but `root` key absent — same error shape as
    /// the section being absent entirely, not a partial success.
    #[test]
    fn resolve_file_root_from_errors_when_root_key_absent() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(PUCK_CONFIG_RELATIVE);
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(&config_path).unwrap();
        writeln!(f, "[database]\npath = \"/from/config.db\"\n\n[file]").unwrap();

        let err = resolve_file_root_from(dir.path()).unwrap_err();
        let json = err.to_json();
        assert!(json.contains(&config_path.display().to_string()));
    }

    #[test]
    fn resolve_file_root_from_errors_when_config_absent() {
        let dir = tempfile::tempdir().unwrap();
        let err = resolve_file_root_from(dir.path()).unwrap_err();
        let json = err.to_json();
        let expected_path = dir.path().join(PUCK_CONFIG_RELATIVE);
        assert!(json.contains(&expected_path.display().to_string()));
    }

    /// `[database]` + `[search]` must still parse although `[file]` is a third
    /// optional section.
    #[test]
    fn brain_config_with_search_but_no_file_section_still_parses() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(PUCK_CONFIG_RELATIVE);
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(&config_path).unwrap();
        writeln!(
            f,
            "[database]\npath = \"/from/config.db\"\n\n[search]\ndocs_root = \"/from/config/docs\""
        )
        .unwrap();

        let config = read_puck_config(dir.path()).unwrap();
        assert_eq!(config.database.path, "/from/config.db");
        assert!(config.file.is_none());
    }

    /// `[database]` + `[file]`, without `[search]`, must also parse.
    #[test]
    fn brain_config_with_file_but_no_search_section_still_parses() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(PUCK_CONFIG_RELATIVE);
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(&config_path).unwrap();
        writeln!(
            f,
            "[database]\npath = \"/from/config.db\"\n\n[file]\nroot = \"/from/config/brain\""
        )
        .unwrap();

        let config = read_puck_config(dir.path()).unwrap();
        assert_eq!(config.database.path, "/from/config.db");
        assert!(config.search.is_none());
        assert_eq!(
            config.file.unwrap().root.as_deref(),
            Some("/from/config/brain")
        );
    }

    #[test]
    fn resolve_home_accepts_a_nonempty_value() {
        let home = resolve_home(Some("/home/x".to_string())).unwrap();
        assert_eq!(home, PathBuf::from("/home/x"));
    }

    #[test]
    fn resolve_home_rejects_unset() {
        assert!(resolve_home(None).is_err());
    }

    /// `HOME=""` must be rejected like unset: it would resolve the config path
    /// relative to the cwd.
    #[test]
    fn resolve_home_rejects_empty_string() {
        assert!(resolve_home(Some(String::new())).is_err());
    }
}
