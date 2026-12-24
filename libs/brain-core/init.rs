//! `brain init` — create the database at a missing path (R-1 to R-6, R-8, R-9, R-10, R-11, R-13,
//! R-15, R-16).
//!
//! Authority: `init` creates and nothing else. It never writes, renames or deletes a file it did
//! not create in the same run (R-12), and a missing path is created only by the sequence in
//! [`create`]: a temporary sibling opened create-exclusive, no-follow, mode `0600`, under the
//! directory's real path; the whole database built there in rollback-journal mode; then a hard
//! link to the target (no fallback) and an unlink of the temporary name. The descriptor the
//! temporary file was created through is held to the end: before the link its header and the
//! name's inode are checked, after the link the target's inode is, and nothing is unlinked by
//! name once a check fails.
//!
//! Two residuals are inherent to doing this by name and are not closed here: a swap of the
//! temporary name between its creation and SQLite's open (a symlink fails that open under
//! `SQLITE_OPEN_NOFOLLOW`; a regular file swapped in is built into and then refused by the
//! pre-link check), and the window between a successful identity check and the `link` or
//! `unlink` that follows it, since neither can be made atomic with an lstat.
//!
//! Classification (R-8, R-9) writes nothing: `missing` creates, `current` reports, and every other
//! class refuses: `INIT_BEHIND` for a recognised database that is not current, `INIT_REFUSED` for
//! the rest. When the link finds the target existing, the
//! temporary file is unlinked and the path is classified exactly once more (R-11).

use crate::db::Database;
use crate::error::BrainError;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The committed base DDL (R-16): `sqlite_master.sql` text of every table and index,
/// each statement followed by `;` and a blank line. Applied verbatim by [`build_database`].
pub const BASE_SCHEMA: &str = include_str!("../../migrations/base-schema.sql");

/// The schema version [`BASE_SCHEMA`] is at: the one ledger row `init` writes and classification
/// requires. The next schema change is version 32 and is applied by [`crate::migrate`].
pub const SCHEMA_VERSION: i64 = 31;

/// The description stored with the [`SCHEMA_VERSION`] ledger row.
pub const SCHEMA_DESCRIPTION: &str = "base schema";

/// What a successful `init` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The database did not exist and this run created it.
    Created,
    /// A database already at the path met the current schema and ledger; nothing was written.
    Current,
}

impl Outcome {
    /// The wire spelling (R-3).
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Created => "created",
            Outcome::Current => "current",
        }
    }
}

/// The three-field success result (R-3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitReport {
    pub outcome: Outcome,
    /// The resolved path joined to the working directory, `.` removed, `..` kept, links unresolved.
    pub path: String,
    /// Absolute paths of `.<target>.brain-init-*` entries beside the target, bytewise ascending.
    pub stale_temp: Vec<String>,
}

/// The three codes an `init` failure may carry (R-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitCode {
    /// A recognised brain database that is not current.
    Behind,
    /// Every other refusal or failure, a failed build included.
    Refused,
    /// An empty path or any configuration error.
    Config,
}

/// Every way `init` can fail. Each variant maps to exactly one [`InitCode`] through
/// [`InitError::code`]; the match there has no wildcard, so a new variant must pick a code.
#[derive(Debug)]
pub enum InitError {
    Config {
        path: String,
        message: String,
    },
    WorkingDirectory {
        message: String,
    },
    NonUtf8Path {
        path: String,
    },
    NoFileName {
        path: String,
    },
    /// Step 1: `lstat` failed with something other than `NotFound`.
    Lstat {
        path: String,
        message: String,
    },
    /// Step 2: the symlink could not be followed (a dangling link is never `missing`).
    FollowSymlink {
        path: String,
        message: String,
    },
    /// Step 3 (and the descriptor re-check of step 4): not a regular file.
    NotRegularFile {
        path: String,
    },
    ParentMissing {
        dir: String,
    },
    ParentNotDirectory {
        dir: String,
    },
    ParentStat {
        dir: String,
        message: String,
    },
    TempCreate {
        path: String,
        message: String,
    },
    Build {
        path: String,
        message: String,
    },
    Link {
        path: String,
        /// The temporary file the link was made from.
        temp: String,
        message: String,
    },
    /// Reading or opening an existing file for classification failed; never yields a class.
    Classify {
        path: String,
        message: String,
    },
    ListStale {
        dir: String,
        message: String,
    },
    /// R-8: a zero-length file, or SQLite with no user table.
    Empty {
        path: String,
    },
    /// R-8: a regular file without the SQLite header.
    NotSqlite {
        path: String,
    },
    /// R-8: SQLite with user tables that is not a recognised brain database.
    Foreign {
        path: String,
    },
    /// R-8: a recognised brain database that is not current, so older than this brain supports.
    Behind {
        path: String,
        reason: String,
    },
    /// R-11: the link found the target existing, yet the one reclassification found it missing.
    RaceMissing {
        path: String,
        /// The temporary file this run had built and then unlinked.
        temp: String,
    },
    /// The temporary name, or the published target, no longer names the file this run
    /// created. Nothing is unlinked by name once this is known.
    IdentityChanged {
        path: String,
        message: String,
    },
    /// R-15: `BRAIN_INIT_TEST_SEAM` holds a value outside the closed set (debug builds only).
    TestSeam {
        message: String,
    },
    /// The temporary file could not be unlinked after `original` (or after a successful link).
    CleanupFailed {
        path: String,
        original: String,
        message: String,
    },
}

impl InitError {
    /// The code this failure carries on stderr (R-4).
    pub fn code(&self) -> InitCode {
        match self {
            InitError::Config { .. } => InitCode::Config,
            InitError::WorkingDirectory { .. }
            | InitError::NonUtf8Path { .. }
            | InitError::NoFileName { .. }
            | InitError::Lstat { .. }
            | InitError::FollowSymlink { .. }
            | InitError::NotRegularFile { .. }
            | InitError::ParentMissing { .. }
            | InitError::ParentNotDirectory { .. }
            | InitError::ParentStat { .. }
            | InitError::TempCreate { .. }
            | InitError::Build { .. }
            | InitError::Link { .. }
            | InitError::Classify { .. }
            | InitError::ListStale { .. }
            | InitError::Empty { .. }
            | InitError::NotSqlite { .. }
            | InitError::Foreign { .. }
            | InitError::RaceMissing { .. }
            | InitError::IdentityChanged { .. }
            | InitError::TestSeam { .. }
            | InitError::CleanupFailed { .. } => InitCode::Refused,
            InitError::Behind { .. } => InitCode::Behind,
        }
    }

    /// The `detail` text: the path, and the class or step that refused (R-4).
    pub fn detail(&self) -> String {
        match self {
            InitError::Config { path, message } => format!("{path}: {message}"),
            InitError::WorkingDirectory { message } => {
                format!("cannot read the working directory: {message}")
            }
            InitError::NonUtf8Path { path } => {
                format!("{path}: the resolved path is not valid UTF-8")
            }
            InitError::NoFileName { path } => {
                format!("{path}: the path names no file (it ends in `..` or is a root)")
            }
            InitError::Lstat { path, message } => format!("{path}: lstat failed: {message}"),
            InitError::FollowSymlink { path, message } => {
                format!("{path}: a symlink whose target cannot be read (dangling?): {message}")
            }
            InitError::NotRegularFile { path } => {
                format!("{path}: not a regular file (directory, FIFO, socket or device)")
            }
            InitError::ParentMissing { dir } => {
                format!("{dir}: the parent directory does not exist; init creates no directory")
            }
            InitError::ParentNotDirectory { dir } => {
                format!("{dir}: the parent is not a directory")
            }
            InitError::ParentStat { dir, message } => {
                format!("{dir}: cannot read the parent directory: {message}")
            }
            InitError::TempCreate { path, message } => {
                format!("{path}: cannot create the temporary file: {message}")
            }
            InitError::Build { path, message } => {
                format!("{path}: building the database failed: {message}")
            }
            InitError::Link {
                path,
                temp,
                message,
            } => {
                format!("{path}: publishing {temp} by hard link failed: {message}")
            }
            InitError::Classify { path, message } => {
                format!("{path}: classification failed: {message}")
            }
            InitError::ListStale { dir, message } => {
                format!(
                    "{dir}: the database was created but listing leftover temporary files failed: {message}"
                )
            }
            InitError::Empty { path } => format!("{path}: empty file or database without tables"),
            InitError::NotSqlite { path } => format!("{path}: not a SQLite file"),
            InitError::Foreign { path } => format!("{path}: a foreign SQLite database"),
            InitError::Behind { path, reason } => format!("{path}: behind: {reason}"),
            InitError::RaceMissing { path, temp } => {
                format!("{path}: missing again after the link of {temp} found it existing")
            }
            InitError::IdentityChanged { path, message } => format!("{path}: {message}"),
            InitError::TestSeam { message } => message.clone(),
            InitError::CleanupFailed {
                path,
                original,
                message,
            } => {
                format!("{path}: could not unlink the temporary file ({message}) after: {original}")
            }
        }
    }
}

impl From<InitError> for BrainError {
    fn from(e: InitError) -> Self {
        match e {
            InitError::Config { path, message } => BrainError::ConfigError { path, message },
            other => match other.code() {
                InitCode::Behind => BrainError::InitBehind {
                    detail: other.detail(),
                },
                InitCode::Refused | InitCode::Config => BrainError::InitRefused {
                    detail: other.detail(),
                },
            },
        }
    }
}

/// Join `p` to `cwd` when relative and drop `.` segments; `..` is kept and symlinks are not
/// resolved (R-3). Never touches the filesystem. `cwd` must be absolute (it is the working
/// directory the operating system reports): then `Path::components` yields no `.` at all, since
/// it drops every interior one, so rebuilding the path from its components is the removal.
pub fn absolutize(cwd: &Path, p: &Path) -> PathBuf {
    cwd.join(p).components().collect()
}

/// Percent-encode every byte outside the URI unreserved set (`A-Z a-z 0-9 - . _ ~`) and `/`
/// (R-8 step 5), so the caller's path can never act as URI syntax (`?`, `#`, `%`, `:`).
pub fn percent_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `.<target file name>.brain-init-<16 hex digits>` (R-10).
pub fn temp_file_name(target_name: &OsStr, suffix: u64) -> OsString {
    let mut name = Vec::with_capacity(target_name.len() + 32);
    name.push(b'.');
    name.extend_from_slice(target_name.as_bytes());
    name.extend_from_slice(format!(".brain-init-{suffix:016x}").as_bytes());
    OsString::from_vec(name)
}

/// 64 random bits from std's randomly seeded hasher (no crate for this). A collision is a refusal,
/// not a correctness issue: the temporary file is opened create-exclusive.
fn random_suffix() -> u64 {
    let mut h = RandomState::new().build_hasher();
    h.write_u32(std::process::id());
    h.finish()
}

/// Run `brain init` for the path resolved from `explicit`, `BRAIN_DB_PATH` or `brain.toml`,
/// resolved exactly as every other command does (R-2).
pub fn run_init(explicit: Option<&str>) -> Result<InitReport, InitError> {
    // R-15: in a build with debug assertions, `BRAIN_INIT_TEST_SEAM` is read first, so an
    // unrecognised value refuses before anything is resolved or created. A release build has
    // no code that reads it.
    #[cfg(debug_assertions)]
    let seam = seam::from_env()?;
    let resolved = Database::resolve_path(explicit).map_err(|e| match e {
        BrainError::ConfigError { path, message } => InitError::Config { path, message },
        other => InitError::Config {
            path: "database path".to_string(),
            message: other.to_json(),
        },
    })?;
    let cwd = std::env::current_dir().map_err(|e| InitError::WorkingDirectory {
        message: e.to_string(),
    })?;
    #[cfg(debug_assertions)]
    return seam::run(seam, &resolved, &cwd);
    #[cfg(not(debug_assertions))]
    run_init_at(&resolved, &cwd)
}

/// [`run_init`] with the resolved path string and working directory supplied.
pub fn run_init_at(resolved: &str, cwd: &Path) -> Result<InitReport, InitError> {
    run_init_at_with(resolved, cwd, &link_no_replace)
}

/// [`run_init_at`] with the publish step supplied.
fn run_init_at_with(resolved: &str, cwd: &Path, link: LinkFn<'_>) -> Result<InitReport, InitError> {
    run_init_steps(resolved, cwd, &Steps::new(link))
}

/// The steps `init` takes that a test may replace: the publish step and the temporary-name suffix
/// always (R-11's tests, the collision tests and the `link-*` and `abort-before-link` seams),
/// and in debug builds a forced build failure.
struct Steps<'a> {
    link: LinkFn<'a>,
    /// Where the temporary name's 16 hex digits come from: random, or fixed by a test.
    suffix: SuffixFn<'a>,
    /// Runs on the real temporary path after the build and before the pre-link check, so a test
    /// can swap the name for another file. The default does nothing.
    after_build: AfterBuildFn<'a>,
    #[cfg(debug_assertions)]
    fail_build: bool,
}

/// The post-build hook, injectable like the suffix; the default does nothing.
type AfterBuildFn<'a> = &'a dyn Fn(&Path);

/// The temporary-name suffix source, injectable so a test can predict the name.
type SuffixFn<'a> = &'a dyn Fn() -> u64;

impl<'a> Steps<'a> {
    fn new(link: LinkFn<'a>) -> Self {
        Steps {
            link,
            suffix: &random_suffix,
            after_build: &|_| {},
            #[cfg(debug_assertions)]
            fail_build: false,
        }
    }
}

fn run_init_steps(resolved: &str, cwd: &Path, steps: &Steps<'_>) -> Result<InitReport, InitError> {
    if resolved.is_empty() {
        return Err(InitError::Config {
            path: "database path".to_string(),
            message: "the resolved database path is empty".to_string(),
        });
    }
    // R-2: `:memory:` is the file `./:memory:`; the string is never decoded as a URI.
    let spelled = if resolved == ":memory:" {
        "./:memory:"
    } else {
        resolved
    };
    let target = absolutize(cwd, Path::new(spelled));
    let path = target
        .to_str()
        .ok_or_else(|| InitError::NonUtf8Path {
            path: target.to_string_lossy().into_owned(),
        })?
        .to_string();

    // R-8 Results: missing creates, current reports, every other class refuses.
    let outcome = match classify(&target)? {
        Class::Current { .. } => Outcome::Current,
        Class::Missing => create(&target, steps)?,
        refused => return Err(refusal(refused, &path)),
    };
    let stale_temp = list_stale(&target)?;
    Ok(InitReport {
        outcome,
        path,
        stale_temp,
    })
}

/// R-8's class table. Only `Missing` and `Current` are not refusals.
#[derive(Debug, PartialEq, Eq)]
enum Class {
    /// `lstat` returned `NotFound`.
    Missing,
    /// A zero-length file, or SQLite with no user table.
    Empty,
    /// A regular file without the SQLite header.
    NotSqlite,
    /// SQLite with user tables that is not recognised.
    Foreign,
    /// Recognised and not current (a missing `schema_migrations` included).
    Behind,
    /// Recognised, with every base-schema name and the [`SCHEMA_VERSION`] ledger row present.
    /// `version` is the highest the ledger holds.
    Current { version: i64 },
}

/// The last sentence of a refusal that leaves only one way forward.
pub(crate) const START_NEW_DATABASE: &str =
    "To start a new database, run `brain --db <new path> init`";

/// What replaces it when the reading may be stale. The command names the database, because a plain
/// one could open another, and is `project list`, which also runs on a database whose `tasks` table
/// lacks `repo_id`. Opening the database and closing it merges the log.
fn not_readable_yet(path: &str) -> String {
    format!(
        "Recent changes may not be readable yet: close other brain processes, run \
         `brain --db {} project list` once, then run this again",
        shell_word(path)
    )
}

/// `s` as one POSIX shell word, so the printed command works as typed; quoted only when needed.
fn shell_word(s: &str) -> Cow<'_, str> {
    let bare = |c: char| c.is_alphanumeric() || "/._-+=:@%,".contains(c);
    if !s.is_empty() && s.chars().all(bare) {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(format!("'{}'", s.replace('\'', r"'\''")))
    }
}

/// Whether the write-ahead log beside the database may hold pages the classification read did not
/// see (it opens `immutable=1`). SQLite names the log after the file a symlink reaches. When that
/// cannot be told, the answer is yes: telling someone to start a second database is the costlier
/// mistake.
fn may_hold_unread_changes(path: &Path) -> bool {
    let Ok(real) = std::fs::canonicalize(path) else {
        return true;
    };
    let mut wal = real.into_os_string();
    wal.push("-wal");
    match std::fs::metadata(wal) {
        Ok(m) => m.len() > 0,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// The refusal a class that is neither `Missing` nor `Current` stands for (R-8 Results).
fn refusal(class: Class, path: &str) -> InitError {
    let path = path.to_string();
    match class {
        Class::Empty => InitError::Empty { path },
        Class::NotSqlite => InitError::NotSqlite { path },
        Class::Foreign => InitError::Foreign { path },
        Class::Behind => {
            let next = if may_hold_unread_changes(Path::new(&path)) {
                Cow::Owned(not_readable_yet(&path))
            } else {
                Cow::Borrowed(START_NEW_DATABASE)
            };
            InitError::Behind {
                path,
                reason: format!(
                    "the database is older than this brain supports (it needs schema version \
                     {SCHEMA_VERSION}), and brain cannot upgrade it; nothing was changed. {next}"
                ),
            }
        }
        // Callers pass only the refusal classes; reaching here is a defect, so refuse.
        Class::Missing | Class::Current { .. } => InitError::Classify {
            path,
            message: "internal error: a non-refusal class was treated as a refusal".to_string(),
        },
    }
}

/// The highest ledger version of a current database, by the same classification `init` uses;
/// anything else is an error. Writes nothing. Every refusal says that nothing was changed.
pub(crate) fn require_current(path: &Path) -> Result<i64, BrainError> {
    let shown = path.display().to_string();
    let detail = match classify(path) {
        Ok(Class::Current { version }) => return Ok(version),
        // Its own detail already says so.
        Ok(class @ Class::Behind) => return Err(refusal(class, &shown).into()),
        Ok(class) => refusal(class, &shown).detail(),
        Err(e) => e.detail(),
    };
    Err(BrainError::InitRefused {
        detail: format!("{detail}; nothing was changed"),
    })
}

/// The publish step, injected so the bounded reclassify (R-11) and the test seams can drive it.
type LinkFn<'a> = &'a dyn Fn(&Path, &Path) -> std::io::Result<()>;

/// R-8 steps 1 to 5, writing nothing.
fn classify(path: &Path) -> Result<Class, InitError> {
    let shown = path.display().to_string();
    // Step 1: `lstat`; only NotFound is missing.
    let mut meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Class::Missing),
        Err(e) => {
            return Err(InitError::Lstat {
                path: shown,
                message: e.to_string(),
            });
        }
    };
    // Step 2: follow a symlink once; a dangling one refuses and never counts as missing.
    if meta.file_type().is_symlink() {
        meta = std::fs::metadata(path).map_err(|e| InitError::FollowSymlink {
            path: shown.clone(),
            message: e.to_string(),
        })?;
    }
    // Step 3: anything but a regular file refuses without being opened (a FIFO cannot block).
    if !meta.is_file() {
        return Err(InitError::NotRegularFile { path: shown });
    }
    // Step 4: open non-blocking and confirm by `fstat` on the descriptor that it is still a
    // regular file, then read the 16-byte header.
    let (mut file, fmeta) = open_regular(path)?;
    // A zero-length regular file is empty; fewer than 16 bytes cannot hold the header.
    if fmeta.len() == 0 {
        return Ok(Class::Empty);
    }
    let mut header = [0u8; 16];
    match file.read_exact(&mut header) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(Class::NotSqlite),
        Err(e) => {
            return Err(InitError::Classify {
                path: shown,
                message: e.to_string(),
            });
        }
    }
    if &header != b"SQLite format 3\0" {
        return Ok(Class::NotSqlite);
    }
    // Step 5. Any error opening or reading refuses and never yields a class.
    let conn = open_immutable(path, (fmeta.dev(), fmeta.ino()))?;
    classify_database(&conn, &shown)
}

/// R-8 step 4's open: non-blocking (so a FIFO swapped in after step 3 cannot block), then `fstat`
/// on the descriptor must say regular file; a mismatch refuses.
fn open_regular(path: &Path) -> Result<(std::fs::File, std::fs::Metadata), InitError> {
    let shown = path.display().to_string();
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| InitError::Classify {
            path: shown.clone(),
            message: e.to_string(),
        })?;
    let meta = file.metadata().map_err(|e| InitError::Classify {
        path: shown.clone(),
        message: e.to_string(),
    })?;
    if !meta.is_file() {
        return Err(InitError::NotRegularFile { path: shown });
    }
    Ok((file, meta))
}

/// R-8 step 5: one read-only, `immutable=1` open through a URI built here from the verified path.
/// `fd_identity` is the (device, inode) step 4's `fstat` returned; after the open the path must
/// still resolve to the same pair, or the open refuses (identity on a hit).
fn open_immutable(path: &Path, fd_identity: (u64, u64)) -> Result<Connection, InitError> {
    let shown = path.display().to_string();
    let uri = format!(
        "file:{}?mode=ro&immutable=1",
        percent_encode(path.as_os_str().as_bytes())
    );
    // `SQLITE_OPEN_URI` is set so `?mode=ro&immutable=1` is parsed. The bundled SQLite is built
    // with `SQLITE_USE_URI`, so a name beginning `file:` is a URI whatever the flags say; `init`
    // is safe because every by-name open it makes is an absolute path, which cannot begin with
    // `file:` (R-2 never decodes the caller's string; R-8 builds this URI itself).
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_URI;
    #[expect(
        clippy::disallowed_methods,
        reason = "init's classification open: read-only and immutable, through a URI built here from the verified path (R-8 step 5)"
    )]
    let conn = Connection::open_with_flags(&uri, flags).map_err(|e| InitError::Classify {
        path: shown.clone(),
        message: e.to_string(),
    })?;
    let after = std::fs::metadata(path).map_err(|e| InitError::Classify {
        path: shown.clone(),
        message: e.to_string(),
    })?;
    if (after.dev(), after.ino()) != fd_identity {
        return Err(InitError::Classify {
            path: shown,
            message: "the path no longer names the file that was verified".to_string(),
        });
    }
    Ok(conn)
}

/// A column of a recognition table that an older brain database lacks: its absence makes the
/// database behind, not foreign (R-8 Classes).
const COLUMN_NOT_NEEDED_TO_RECOGNISE: (&str, &str) = ("tasks", "repo_id");

/// The three tables whose presence, with their columns, makes a SQLite file a brain database.
const RECOGNITION_TABLES: [&str; 3] = ["tasks", "projects", "activity_log"];

/// R-8 step 5's table, over the open immutable connection. Reads only.
///
/// - no user table: `Empty`;
/// - `tasks`, `projects` and `activity_log` not all present with every column the base schema
///   names for them (leaving out `tasks.repo_id`): `Foreign`;
/// - otherwise recognised, and R-9 decides: every table and column the base schema names exists
///   under that name and `schema_migrations` holds [`SCHEMA_VERSION`] is `Current`;
///   anything less is `Behind`. Indexes, extra tables, other ledger rows and `sqlite_sequence`
///   take no part.
fn classify_database(conn: &Connection, shown: &str) -> Result<Class, InitError> {
    let fail = |e: rusqlite::Error| InitError::Classify {
        path: shown.to_string(),
        message: e.to_string(),
    };
    let user_tables: i64 = conn
        .query_row(
            r"SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite\_%' ESCAPE '\'",
            [],
            |r| r.get(0),
        )
        .map_err(fail)?;
    if user_tables == 0 {
        return Ok(Class::Empty);
    }
    let expected = expected_columns().map_err(|e| InitError::Classify {
        path: shown.to_string(),
        message: format!("base schema: {e}"),
    })?;
    let mut have: HashMap<&str, HashSet<String>> = HashMap::new();
    for (table, _) in &expected {
        // `pragma_table_info` also answers for a view; only a TABLE of that name counts.
        let is_table: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1 COLLATE NOCASE",
                [table],
                |r| r.get(0),
            )
            .map_err(fail)?;
        if is_table == 0 {
            have.insert(table.as_str(), HashSet::new());
            continue;
        }
        let mut stmt = conn
            .prepare("SELECT name FROM pragma_table_info(?1)")
            .map_err(fail)?;
        let columns: HashSet<String> = stmt
            .query_map([table], |r| r.get::<_, String>(0))
            .map_err(fail)?
            .collect::<Result<_, _>>()
            .map_err(fail)?;
        have.insert(table.as_str(), columns);
    }
    let satisfied = |table: &str, column: &str, excuse_later_column: bool| {
        excuse_later_column && (table, column) == COLUMN_NOT_NEEDED_TO_RECOGNISE
            || have.get(table).is_some_and(|c| c.contains(column))
    };
    let recognised = expected
        .iter()
        .filter(|(t, _)| RECOGNITION_TABLES.contains(&t.as_str()))
        .all(|(t, cols)| cols.iter().all(|c| satisfied(t, c, true)));
    if !recognised {
        return Ok(Class::Foreign);
    }
    let names_present = expected
        .iter()
        .all(|(t, cols)| cols.iter().all(|c| satisfied(t, c, false)));
    if !names_present {
        return Ok(Class::Behind);
    }
    // The highest version, only when the ledger holds the one this brain needs.
    let current: Option<i64> = conn
        .query_row(
            "SELECT max(version) FROM schema_migrations
             HAVING count(*) FILTER (WHERE version = ?1) > 0",
            [SCHEMA_VERSION],
            |r| r.get(0),
        )
        .optional()
        .map_err(fail)?;
    Ok(current.map_or(Class::Behind, |version| Class::Current { version }))
}

/// Table name to column names, read from the base schema applied to a scratch in-memory database,
/// so there is no second hand-kept list of columns.
fn expected_columns() -> rusqlite::Result<Vec<(String, Vec<String>)>> {
    let scratch = Connection::open_in_memory()?;
    scratch.execute_batch(BASE_SCHEMA)?;
    let mut tables = scratch.prepare(
        r"SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite\_%' ESCAPE '\' ORDER BY name",
    )?;
    let names: Vec<String> = tables
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let mut cols = scratch.prepare("SELECT name FROM pragma_table_info(?1)")?;
        let columns: Vec<String> = cols
            .query_map([&name], |r| r.get::<_, String>(0))?
            .collect::<Result<_, _>>()?;
        out.push((name, columns));
    }
    Ok(out)
}

/// R-10: the only way a missing path is created.
///
/// The directory is resolved once (`canonicalize`); the temporary name, SQLite's by-name open and
/// the link all go through that real directory, so no path component can be a symlink. The
/// reported `path` (R-3) is untouched: it is built before this, from the unresolved target.
fn create(target: &Path, steps: &Steps<'_>) -> Result<Outcome, InitError> {
    let shown = target.display().to_string();
    let name = target.file_name().ok_or_else(|| InitError::NoFileName {
        path: shown.clone(),
    })?;
    let dir = target.parent().ok_or_else(|| InitError::NoFileName {
        path: shown.clone(),
    })?;
    let dir_shown = dir.display().to_string();
    match std::fs::metadata(dir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return Err(InitError::ParentNotDirectory { dir: dir_shown }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(InitError::ParentMissing { dir: dir_shown });
        }
        Err(e) => {
            return Err(InitError::ParentStat {
                dir: dir_shown,
                message: e.to_string(),
            });
        }
    }
    let real_dir = std::fs::canonicalize(dir).map_err(|e| InitError::ParentStat {
        dir: dir_shown,
        message: e.to_string(),
    })?;
    // Operations use the real directory. Messages use the unresolved one, the form `stale_temp`
    // lists, so a refused run's temporary path string-matches the next run's `stale_temp`.
    let real_target = Named::new(real_dir.join(name), shown.clone());
    let tmp_name = temp_file_name(name, (steps.suffix)());
    let tmp = Named::new(
        real_dir.join(&tmp_name),
        dir.join(&tmp_name).display().to_string(),
    );
    let tmp_shown = tmp.shown.clone();
    // Read-write, and the handle is kept: it is how this run recognises its own file later.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o600)
        .open(&tmp.real)
        .map_err(|e| InitError::TempCreate {
            path: tmp_shown.clone(),
            message: e.to_string(),
        })?;
    // From here every failure unlinks the temporary file (R-10): by name, after `lstat` shows the
    // name still names the inode `file` holds. The check and the unlink are two system calls, so a
    // swap between them is not caught (an inherent residual, named in the module doc). The mode
    // is set on the handle too, so the process umask cannot widen or narrow it.
    let prepared = file
        .set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|e| InitError::TempCreate {
            path: tmp_shown.clone(),
            message: e.to_string(),
        });
    if let Err(original) = prepared.and_then(|()| build(&tmp, steps)) {
        return Err(unlink_ours(&tmp, &file, original));
    }
    (steps.after_build)(&tmp.real);
    // After the build and before the link: still our file, still a SQLite database. A failed
    // check still unlinks the temporary file (R-10), through `unlink_ours`: it goes when the name
    // is still ours, and is left in place, and said to be, when it no longer is.
    if let Err(failed) = verify_before_link(&file, &tmp) {
        return Err(unlink_ours(&tmp, &file, failed));
    }
    match publish(&tmp, &real_target, steps.link) {
        Ok(()) => {
            if let Err(failed) = verify_after_link(&file, &real_target) {
                return Err(unlink_ours(&tmp, &file, failed));
            }
            remove_ours(&tmp, &file, "the database was published")?;
            Ok(Outcome::Created)
        }
        Err(Publish::Failed(original)) => Err(unlink_ours(&tmp, &file, original)),
        // R-11: the target exists. Unlink the temporary file, classify exactly once more and act
        // on that class; `missing` again refuses. There is no third classification.
        Err(Publish::Exists) => {
            remove_ours(&tmp, &file, "the link found the target existing")?;
            match classify(target)? {
                Class::Current { .. } => Ok(Outcome::Current),
                Class::Missing => Err(InitError::RaceMissing {
                    path: shown,
                    temp: tmp_shown,
                }),
                refused => Err(refusal(refused, &shown)),
            }
        }
    }
}

/// A path to operate on and the form to show in messages. They differ when the directory was
/// resolved through symlinks: every operation uses `real`, every message uses `shown`.
struct Named {
    real: PathBuf,
    shown: String,
}

impl Named {
    fn new(real: PathBuf, shown: String) -> Self {
        Named { real, shown }
    }
}

/// The SQLite file header string (R-8 step 4).
const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// `Ok` when `path`, read with `lstat`, is not a symlink and names the inode `file` holds.
fn check_names_file(file: &std::fs::File, path: &Named, what: &str) -> Result<(), InitError> {
    let changed = |message: String| InitError::IdentityChanged {
        path: path.shown.clone(),
        message,
    };
    let held = file
        .metadata()
        .map_err(|e| changed(format!("cannot read the held descriptor: {e}")))?;
    let named = std::fs::symlink_metadata(&path.real)
        .map_err(|e| changed(format!("{what} cannot be read: {e}")))?;
    if named.file_type().is_symlink() || (named.dev(), named.ino()) != (held.dev(), held.ino()) {
        return Err(changed(format!(
            "{what} no longer names the file this run created"
        )));
    }
    Ok(())
}

/// Before the link: the held descriptor still reads the SQLite header (the build wrote it)
/// and `lstat(tmp)` names the descriptor's inode.
fn verify_before_link(file: &std::fs::File, tmp: &Named) -> Result<(), InitError> {
    let mut header = [0u8; 16];
    file.read_exact_at(&mut header, 0)
        .map_err(|e| InitError::IdentityChanged {
            path: tmp.shown.clone(),
            message: format!("the held descriptor cannot be read back after the build: {e}"),
        })?;
    if &header != SQLITE_MAGIC {
        return Err(InitError::IdentityChanged {
            path: tmp.shown.clone(),
            message: "the held descriptor does not read the SQLite header after the build"
                .to_string(),
        });
    }
    check_names_file(file, tmp, "the temporary name")
}

/// After the link: `lstat(target)` names the descriptor's inode, so the published file is
/// the one built here.
fn verify_after_link(file: &std::fs::File, target: &Named) -> Result<(), InitError> {
    check_names_file(file, target, "the published target")
}

/// Unlink `tmp` by name, after `lstat` confirms it still names `file`'s inode (two calls, not
/// atomic); `context` says why.
fn remove_ours(tmp: &Named, file: &std::fs::File, context: &str) -> Result<(), InitError> {
    check_names_file(file, tmp, "the temporary name")?;
    std::fs::remove_file(&tmp.real).map_err(|e| InitError::CleanupFailed {
        path: tmp.shown.clone(),
        original: context.to_string(),
        message: e.to_string(),
    })
}

/// Unlink `tmp` after `original`. A name that no longer names this run's file is left alone and
/// reported with the original cause; a failed unlink is reported with it too.
fn unlink_ours(tmp: &Named, file: &std::fs::File, original: InitError) -> InitError {
    match remove_ours(tmp, file, &original.detail()) {
        Ok(()) => original,
        Err(InitError::IdentityChanged { path, message }) => InitError::IdentityChanged {
            path,
            message: format!(
                "{message}; left in place; the earlier failure was: {}",
                original.detail()
            ),
        },
        Err(other) => other,
    }
}

/// The build step; in a debug build the `build-fail` seam fails it after the temporary file exists.
#[cfg(debug_assertions)]
fn build(tmp: &Named, steps: &Steps<'_>) -> Result<(), InitError> {
    if steps.fail_build {
        return Err(seam::build_failure(tmp));
    }
    build_database(tmp)
}

#[cfg(not(debug_assertions))]
fn build(tmp: &Named, _steps: &Steps<'_>) -> Result<(), InitError> {
    build_database(tmp)
}

/// Build the complete database in `tmp` in rollback-journal mode, in one transaction, and close
/// the connection (so no `-journal` sibling remains) before the caller links it.
fn build_database(tmp: &Named) -> Result<(), InitError> {
    let shown = tmp.shown.clone();
    let fail = |e: rusqlite::Error| InitError::Build {
        path: shown.clone(),
        message: e.to_string(),
    };
    // READ_WRITE without CREATE: `create` just made the file. `SQLITE_OPEN_NOFOLLOW` makes SQLite
    // refuse a symlink at ANY path component, which is why `create` hands this function a path
    // under the directory's real path (no component is a link); a swap of the temporary name for
    // a link between the create and this open therefore fails the open. The bundled SQLite is
    // built with `SQLITE_USE_URI`, so a name beginning `file:` would be a URI whatever the flags
    // say; `tmp` is absolute, so it cannot begin that way.
    #[expect(
        clippy::disallowed_methods,
        reason = "init's build open: READ_WRITE without CREATE or URI, no-follow, on the temporary file this run created (R-10)"
    )]
    let mut conn = Connection::open_with_flags(
        &tmp.real,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(fail)?;
    let mode: String = conn
        .query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))
        .map_err(fail)?;
    if mode != "delete" {
        return Err(InitError::Build {
            path: shown,
            message: format!("journal_mode is {mode}, not delete"),
        });
    }
    let tx = conn.transaction().map_err(fail)?;
    tx.execute_batch(BASE_SCHEMA).map_err(fail)?;
    tx.execute(
        "INSERT INTO schema_migrations (version, description) VALUES (?1, ?2)",
        rusqlite::params![SCHEMA_VERSION, SCHEMA_DESCRIPTION],
    )
    .map_err(fail)?;
    tx.commit().map_err(fail)?;
    conn.close().map_err(|(_, e)| fail(e))
}

/// The one real publish step: `link(2)`, which refuses an existing target (R-10, R-11). The
/// release path and the seam runner both use it, so there is one place that could replace.
fn link_no_replace(tmp: &Path, target: &Path) -> std::io::Result<()> {
    std::fs::hard_link(tmp, target)
}

/// Why a publish did not complete: the target already exists (R-11 reclassifies), or any other
/// link error (R-11 refuses, naming the path).
enum Publish {
    Exists,
    Failed(InitError),
}

/// Publish by `link(2)` (the injected step): no replacement, no fallback.
fn publish(tmp: &Named, target: &Named, link: LinkFn<'_>) -> Result<(), Publish> {
    match link(&tmp.real, &target.real) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(Publish::Exists),
        Err(e) => Err(Publish::Failed(InitError::Link {
            path: target.shown.clone(),
            temp: tmp.shown.clone(),
            message: e.to_string(),
        })),
    }
}

/// R-3 `stale_temp`: every entry beside the target named `.<target file name>.brain-init-*`,
/// bytewise ascending. A name that is not valid UTF-8 is reported with replacement characters
/// (the field is a list of strings); the listing never deletes or opens anything (R-12).
fn list_stale(target: &Path) -> Result<Vec<String>, InitError> {
    let (Some(name), Some(dir)) = (target.file_name(), target.parent()) else {
        return Err(InitError::NoFileName {
            path: target.display().to_string(),
        });
    };
    let mut prefix = vec![b'.'];
    prefix.extend_from_slice(name.as_bytes());
    prefix.extend_from_slice(b".brain-init-");
    let fail = |e: std::io::Error| InitError::ListStale {
        dir: dir.display().to_string(),
        message: e.to_string(),
    };
    let mut found: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        if entry.file_name().as_bytes().starts_with(&prefix) {
            found.push(dir.join(entry.file_name()));
        }
    }
    found.sort_by(|a, b| a.as_os_str().as_bytes().cmp(b.as_os_str().as_bytes()));
    Ok(found
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect())
}

/// R-15: the test seams. Compiled only into builds with debug assertions, so a release build
/// holds no code that reads the variable. A seam can only add a refusal or end the process: none
/// changes a classification, the bytes published or a success outcome.
#[cfg(debug_assertions)]
mod seam {
    use super::*;

    /// The one environment variable; read by `init` only.
    pub(super) const VAR: &str = "BRAIN_INIT_TEST_SEAM";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Seam {
        /// After the temporary file is built (its SQLite connection closed; this run's descriptor
        /// is still held) and the pre-link check passes, terminate by `SIGABRT`: no cleanup, no link.
        AbortBeforeLink,
        /// The link step fails as with `EPERM`.
        LinkEperm,
        /// The link step fails as with `EEXIST` while the target stays absent.
        LinkEexist,
        /// The build fails after the temporary file is created.
        BuildFail,
    }

    /// Unset or empty is no seam; the four names are the whole closed set; anything else refuses.
    pub(super) fn parse(raw: Option<OsString>) -> Result<Option<Seam>, InitError> {
        let Some(raw) = raw else { return Ok(None) };
        match raw.to_str() {
            Some("") => Ok(None),
            Some("abort-before-link") => Ok(Some(Seam::AbortBeforeLink)),
            Some("link-eperm") => Ok(Some(Seam::LinkEperm)),
            Some("link-eexist") => Ok(Some(Seam::LinkEexist)),
            Some("build-fail") => Ok(Some(Seam::BuildFail)),
            _ => Err(InitError::TestSeam {
                message: format!(
                    "{VAR} holds {:?}, which is not one of abort-before-link, link-eperm, \
                     link-eexist or build-fail; nothing was created",
                    raw.to_string_lossy()
                ),
            }),
        }
    }

    pub(super) fn from_env() -> Result<Option<Seam>, InitError> {
        parse(std::env::var_os(VAR))
    }

    /// The failure `build-fail` produces once the temporary file exists.
    pub(super) fn build_failure(tmp: &Named) -> InitError {
        InitError::Build {
            path: tmp.shown.clone(),
            message: format!("{VAR}=build-fail forced the build to fail"),
        }
    }

    /// Run `init` with the chosen seam's step substituted. The `link-*` and `abort-before-link`
    /// seams are the injected publish step, which runs right after the build and before any link.
    pub(super) fn run(
        seam: Option<Seam>,
        resolved: &str,
        cwd: &Path,
    ) -> Result<InitReport, InitError> {
        let eperm = |_: &Path, _: &Path| Err(std::io::Error::from_raw_os_error(libc::EPERM));
        let eexist = |_: &Path, _: &Path| Err(std::io::Error::from_raw_os_error(libc::EEXIST));
        let abort = |_: &Path, _: &Path| -> std::io::Result<()> { std::process::abort() };
        let link: LinkFn<'_> = match seam {
            Some(Seam::LinkEperm) => &eperm,
            Some(Seam::LinkEexist) => &eexist,
            Some(Seam::AbortBeforeLink) => &abort,
            Some(Seam::BuildFail) | None => &link_no_replace,
        };
        let mut steps = Steps::new(link);
        steps.fail_build = seam == Some(Seam::BuildFail);
        run_init_steps(resolved, cwd, &steps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // R-16: the base schema's statement count and byte count are pinned, so that a change to the
    // file is a deliberate one.
    #[test]
    fn base_schema_has_the_pinned_size_and_statement_count() {
        assert_eq!(BASE_SCHEMA.len(), 4189);
        assert!(BASE_SCHEMA.ends_with(";\n\n"));
        assert_eq!(BASE_SCHEMA.matches(";\n\n").count(), 17);
    }

    // R-10: the temporary sibling name pattern (durable).
    #[test]
    fn temp_file_name_follows_the_durable_pattern() {
        let name = temp_file_name(OsStr::new("brain.db"), 0xabc);
        assert_eq!(
            name,
            OsString::from(".brain.db.brain-init-0000000000000abc")
        );
    }

    // R-3: property over relative paths with `.` and `..` segments, compared as STRINGS: a
    // component-wise comparison would hide a `.` that `Path::components` silently drops.
    #[test]
    fn absolutize_joins_cwd_drops_dot_keeps_dotdot_as_a_string() {
        let cwd = Path::new("/work/dir");
        let mut state: u64 = 0x0123_4567_89AB_CDEF;
        for _ in 0..2_000 {
            let segs: Vec<String> = (0..(1 + next(&mut state) % 6))
                .map(|_| match next(&mut state) % 4 {
                    0 => ".".to_string(),
                    1 => "..".to_string(),
                    2 => "a".to_string(),
                    _ => format!("s{}", next(&mut state) % 5),
                })
                .collect();
            let rel = segs.join("/");
            let want: String = segs
                .iter()
                .filter(|s| *s != ".")
                .fold("/work/dir".to_string(), |acc, s| format!("{acc}/{s}"));
            let out = absolutize(cwd, Path::new(&rel));
            assert_eq!(out.to_str().unwrap(), want, "{rel}");
            assert!(
                !out.to_str().unwrap().split('/').any(|seg| seg == "."),
                "{rel}"
            );
        }
    }

    // R-8 step 5: the encoding is lossless and uses only unreserved bytes, `/` and `%XX`.
    #[test]
    fn percent_encode_round_trips_and_emits_only_allowed_bytes() {
        let mut state: u64 = 0x1234_5678_9ABC_DEF1;
        for _ in 0..2_000 {
            let len = (next(&mut state) % 40) as usize;
            let bytes: Vec<u8> = (0..len).map(|_| next(&mut state) as u8).collect();
            let enc = percent_encode(&bytes);
            assert!(
                enc.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~/%".contains(&b)),
                "{enc}"
            );
            assert_eq!(decode(&enc), bytes, "{enc}");
        }
        // The caller-string hazard: `?`, `#`, `%` and `:` never survive unencoded.
        assert_eq!(
            percent_encode(b"/t/file:x%41.db?mode=rwc#y"),
            "/t/file%3Ax%2541.db%3Fmode%3Drwc%23y"
        );
    }

    // ─── Classification (R-8, R-9) ───────────────────────────────────────────────────────

    /// A database exactly as `init` builds it, at `dir/name`.
    fn current_db(dir: &Path, name: &str) -> PathBuf {
        // `build_database` opens with `SQLITE_OPEN_NOFOLLOW`, so it needs a path with no symlink
        // component (`/var` is one on macOS); `create` supplies one, so a fixture must too.
        let p = std::fs::canonicalize(dir).unwrap().join(name);
        std::fs::File::create(&p).unwrap();
        build_database(&named(&p)).unwrap();
        p
    }

    /// A `Named` whose message form is its real path (no directory was resolved).
    fn named(p: &Path) -> Named {
        Named::new(p.to_path_buf(), p.display().to_string())
    }

    fn class_of(p: &Path) -> Result<Class, InitCode> {
        classify(p).map_err(|e| e.code())
    }

    fn sql(p: &Path, stmts: &str) {
        let c = Connection::open(p).unwrap();
        c.execute_batch(stmts).unwrap();
    }

    // R-8 Results: a path with no entry is missing, and the lstat decides it.
    #[test]
    fn classifies_an_absent_path_as_missing() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(class_of(&d.path().join("none.db")), Ok(Class::Missing));
    }

    // R-8 Classes: empty is a zero-length file, or SQLite with no user table.
    #[test]
    fn classifies_a_zero_length_file_and_a_tableless_sqlite_file_as_empty() {
        let d = tempfile::tempdir().unwrap();
        let zero = d.path().join("zero.db");
        std::fs::File::create(&zero).unwrap();
        assert_eq!(class_of(&zero), Ok(Class::Empty));

        let dropped = d.path().join("dropped.db");
        sql(&dropped, "CREATE TABLE t(a); DROP TABLE t;");
        assert_eq!(class_of(&dropped), Ok(Class::Empty));
    }

    // R-8 step 4: bytes that are not the SQLite header make the class not SQLite.
    #[test]
    fn classifies_a_text_file_and_a_short_file_as_not_sqlite() {
        let d = tempfile::tempdir().unwrap();
        let text = d.path().join("text.db");
        std::fs::write(&text, "x".repeat(100)).unwrap();
        assert_eq!(class_of(&text), Ok(Class::NotSqlite));
        let short = d.path().join("short.db");
        std::fs::write(&short, b"SQLite").unwrap();
        assert_eq!(class_of(&short), Ok(Class::NotSqlite));
    }

    // R-8: foreign is SQLite with user tables that is not recognised.
    #[test]
    fn classifies_unrelated_tables_and_tasks_without_projects_as_foreign() {
        let d = tempfile::tempdir().unwrap();
        let other = d.path().join("other.db");
        sql(&other, "CREATE TABLE unrelated(a INTEGER);");
        assert_eq!(class_of(&other), Ok(Class::Foreign));
        let partial = d.path().join("partial.db");
        sql(
            &partial,
            "CREATE TABLE tasks(id INTEGER PRIMARY KEY, title TEXT);",
        );
        assert_eq!(class_of(&partial), Ok(Class::Foreign));
    }

    // R-8 / R-9: a valid header over truncated pages never yields a class.
    #[test]
    fn a_valid_header_over_truncated_pages_is_an_error_not_a_class() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("trunc.db");
        let mut bytes = b"SQLite format 3\0".to_vec();
        bytes.extend_from_slice(&[0u8; 84]);
        std::fs::write(&p, bytes).unwrap();
        assert_eq!(class_of(&p), Err(InitCode::Refused));
    }

    // R-8 Classes: recognised and not current is behind, in each of the four ways the spec names.
    #[test]
    fn classifies_a_recognised_database_that_is_not_current_as_behind() {
        let d = tempfile::tempdir().unwrap();

        let no31 = current_db(d.path(), "no31.db");
        sql(&no31, "DELETE FROM schema_migrations WHERE version = 31;");
        assert_eq!(class_of(&no31), Ok(Class::Behind));

        let no_repos = current_db(d.path(), "norepos.db");
        sql(&no_repos, "PRAGMA foreign_keys = OFF; DROP TABLE repos;");
        assert_eq!(class_of(&no_repos), Ok(Class::Behind));

        let no_ledger = current_db(d.path(), "noledger.db");
        sql(&no_ledger, "DROP TABLE schema_migrations;");
        assert_eq!(class_of(&no_ledger), Ok(Class::Behind));

        // `tasks.repo_id` is the one column of the recognition tables an older brain database lacks.
        let no_repo_id = d.path().join("norepoid.db");
        let ddl = BASE_SCHEMA.replace(
            ", repo_id INTEGER REFERENCES repos(id) ON DELETE SET NULL",
            "",
        );
        assert_ne!(
            ddl, BASE_SCHEMA,
            "the fixture must actually drop the column"
        );
        sql(&no_repo_id, &ddl);
        assert_eq!(class_of(&no_repo_id), Ok(Class::Behind));
    }

    // R-9: current is decided from the base schema's names and the `SCHEMA_VERSION` ledger row alone.
    #[test]
    fn current_ignores_indexes_orphan_tables_cut_ledger_rows_and_sqlite_sequence() {
        let d = tempfile::tempdir().unwrap();
        let p = current_db(d.path(), "c.db");
        assert_eq!(class_of(&p), Ok(Class::Current { version: 31 }));
        sql(
            &p,
            "DROP INDEX idx_tasks_status;
             CREATE INDEX idx_extra ON tasks(title);
             CREATE TABLE orphan_cut_table(a);
             INSERT INTO schema_migrations(version, description) VALUES (22, 'cut'), (30, 'cut');
             DELETE FROM sqlite_sequence;",
        );
        assert_eq!(class_of(&p), Ok(Class::Current { version: 31 }));
    }

    // R-8 step 5: given a device and inode that differ from the path's, it refuses; given the
    // path's own pair, it proceeds.
    #[test]
    fn step_5_refuses_a_device_inode_pair_that_differs_from_the_paths_and_accepts_its_own() {
        let d = tempfile::tempdir().unwrap();
        let p = current_db(d.path(), "c.db");
        let m = std::fs::metadata(&p).unwrap();
        let own = (m.dev(), m.ino());
        assert!(open_immutable(&p, own).is_ok());
        let wrong_ino = open_immutable(&p, (own.0, own.1 + 1))
            .map(|_| ())
            .map_err(|e| e.code());
        assert_eq!(wrong_ino, Err(InitCode::Refused));
        let wrong_dev = open_immutable(&p, (own.0 + 1, own.1))
            .map(|_| ())
            .map_err(|e| e.code());
        assert_eq!(wrong_dev, Err(InitCode::Refused));
    }

    // R-4: every variant `init` can return maps to one of the three codes. The exhaustive match
    // in `index` makes a new variant a compile error here until it has a sample below.
    #[test]
    fn every_init_error_variant_maps_to_one_of_the_three_codes() {
        fn index(e: &InitError) -> usize {
            match e {
                InitError::Config { .. } => 0,
                InitError::WorkingDirectory { .. } => 1,
                InitError::NonUtf8Path { .. } => 2,
                InitError::NoFileName { .. } => 3,
                InitError::Lstat { .. } => 4,
                InitError::FollowSymlink { .. } => 5,
                InitError::NotRegularFile { .. } => 6,
                InitError::ParentMissing { .. } => 7,
                InitError::ParentNotDirectory { .. } => 8,
                InitError::ParentStat { .. } => 9,
                InitError::TempCreate { .. } => 10,
                InitError::Build { .. } => 11,
                InitError::Link { .. } => 12,
                InitError::Classify { .. } => 13,
                InitError::ListStale { .. } => 14,
                InitError::Empty { .. } => 15,
                InitError::NotSqlite { .. } => 16,
                InitError::Foreign { .. } => 17,
                InitError::Behind { .. } => 18,
                InitError::RaceMissing { .. } => 19,
                InitError::TestSeam { .. } => 21,
                InitError::IdentityChanged { .. } => 22,
                InitError::CleanupFailed { .. } => 20,
            }
        }
        let s = || "x".to_string();
        let samples: Vec<(InitError, InitCode, &str)> = vec![
            (
                InitError::Config {
                    path: s(),
                    message: s(),
                },
                InitCode::Config,
                "CONFIG_ERROR",
            ),
            (
                InitError::WorkingDirectory { message: s() },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::NonUtf8Path { path: s() },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::NoFileName { path: s() },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::Lstat {
                    path: s(),
                    message: s(),
                },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::FollowSymlink {
                    path: s(),
                    message: s(),
                },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::NotRegularFile { path: s() },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::ParentMissing { dir: s() },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::ParentNotDirectory { dir: s() },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::ParentStat {
                    dir: s(),
                    message: s(),
                },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::TempCreate {
                    path: s(),
                    message: s(),
                },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::Build {
                    path: s(),
                    message: s(),
                },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::Link {
                    path: s(),
                    temp: s(),
                    message: s(),
                },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::Classify {
                    path: s(),
                    message: s(),
                },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::ListStale {
                    dir: s(),
                    message: s(),
                },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::Empty { path: s() },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::NotSqlite { path: s() },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::Foreign { path: s() },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::Behind {
                    path: s(),
                    reason: s(),
                },
                InitCode::Behind,
                "INIT_BEHIND",
            ),
            (
                InitError::RaceMissing {
                    path: s(),
                    temp: s(),
                },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::IdentityChanged {
                    path: s(),
                    message: s(),
                },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::TestSeam { message: s() },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
            (
                InitError::CleanupFailed {
                    path: s(),
                    original: s(),
                    message: s(),
                },
                InitCode::Refused,
                "INIT_REFUSED",
            ),
        ];
        let mut seen: Vec<usize> = samples.iter().map(|(e, _, _)| index(e)).collect();
        seen.sort_unstable();
        assert_eq!(seen, (0..23).collect::<Vec<_>>(), "one sample per variant");
        for (e, code, wire) in samples {
            assert_eq!(e.code(), code, "{e:?}");
            let json: serde_json::Value =
                serde_json::from_str(&BrainError::from(e).to_json()).unwrap();
            assert_eq!(json["code"], wire);
        }
    }

    // A behind refusal tells the caller why, and that nothing was touched.
    #[test]
    fn a_behind_refusal_detail_says_the_database_is_too_old_and_unchanged() {
        let d = tempfile::tempdir().unwrap();
        let p = current_db(d.path(), "c.db");
        sql(&p, "DELETE FROM schema_migrations WHERE version = 31;");
        let err = run_init_at(p.to_str().unwrap(), d.path())
            .map(|r| r.outcome)
            .unwrap_err();
        assert_eq!(err.code(), InitCode::Behind);
        for part in ["older than this brain supports", "nothing was changed"] {
            assert!(err.detail().contains(part), "{}", err.detail());
        }
        assert!(err.detail().contains(p.to_str().unwrap()));
    }

    // ─── The bounded reclassify on a link conflict (R-11) ─────────────────────────────────

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    fn run_with(
        dir: &Path,
        link: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<Outcome, InitCode> {
        run_init_at_with("t.db", dir, link)
            .map(|r| r.outcome)
            .map_err(|e| e.code())
    }

    fn exists_error() -> std::io::Error {
        std::io::Error::from_raw_os_error(libc::EEXIST)
    }

    // R-11: EEXIST, and the one reclassification finds a current database: exit 0 `current`,
    // the temporary file unlinked.
    #[test]
    fn link_conflict_with_a_current_target_reports_current_and_unlinks_the_temporary_file() {
        let d = tempfile::tempdir().unwrap();
        let got = run_with(d.path(), &|tmp, target| {
            std::fs::copy(tmp, target)?;
            Err(exists_error())
        });
        assert_eq!(got, Ok(Outcome::Current));
        assert_eq!(names(d.path()), vec!["t.db".to_string()]);
    }

    // R-11: EEXIST, and the reclassification finds `missing` again: refuse, no third look.
    #[test]
    fn link_conflict_with_the_target_still_missing_refuses_and_unlinks() {
        let d = tempfile::tempdir().unwrap();
        let calls = std::cell::Cell::new(0);
        let got = run_with(d.path(), &|_, _| {
            calls.set(calls.get() + 1);
            Err(exists_error())
        });
        assert_eq!(got, Err(InitCode::Refused));
        assert_eq!(calls.get(), 1, "the link is attempted once");
        assert_eq!(names(d.path()), Vec::<String>::new());
    }

    // R-11: EEXIST, and the reclassification finds a refusal class: that refusal, file untouched.
    #[test]
    fn link_conflict_acts_on_the_class_the_reclassification_finds() {
        let d = tempfile::tempdir().unwrap();
        let got = run_with(d.path(), &|_, target| {
            std::fs::write(target, b"not sqlite at all")?;
            Err(exists_error())
        });
        assert_eq!(got, Err(InitCode::Refused));
        assert_eq!(names(d.path()), vec!["t.db".to_string()]);
        assert_eq!(
            std::fs::read(d.path().join("t.db")).unwrap(),
            b"not sqlite at all"
        );

        let d2 = tempfile::tempdir().unwrap();
        let behind = run_with(d2.path(), &|tmp, target| {
            std::fs::copy(tmp, target)?;
            sql(target, "DELETE FROM schema_migrations WHERE version = 31;");
            Err(exists_error())
        });
        assert_eq!(behind, Err(InitCode::Behind));
        assert_eq!(names(d2.path()), vec!["t.db".to_string()]);
    }

    // R-11: any other link error unlinks the temporary file and refuses, naming the path.
    #[test]
    fn any_other_link_error_unlinks_and_refuses_naming_the_path() {
        let d = tempfile::tempdir().unwrap();
        let got = run_init_at_with("t.db", d.path(), &|_, _| {
            Err(std::io::Error::from_raw_os_error(libc::EPERM))
        })
        .map(|r| r.outcome)
        .map_err(|e| (e.code(), e.detail()));
        let want_path = d.path().join("t.db").to_str().unwrap().to_string();
        assert_eq!(got.as_ref().map_err(|(c, _)| *c), Err(InitCode::Refused));
        let detail = got.err().map(|(_, d)| d).unwrap_or_default();
        assert!(detail.contains(&want_path), "{detail}");
        assert_eq!(names(d.path()), Vec::<String>::new());
    }

    // ─── The closed seam value set (R-15) ─────────────────────────────────────────────────

    #[cfg(debug_assertions)]
    #[test]
    fn seam_parse_accepts_exactly_the_four_names_and_treats_unset_and_empty_as_none() {
        use seam::{Seam, parse};
        let os = |s: &str| Some(OsString::from(s));
        assert_eq!(parse(None).map_err(|e| e.detail()), Ok(None));
        assert_eq!(parse(os("")).map_err(|e| e.detail()), Ok(None));
        let named = [
            ("abort-before-link", Seam::AbortBeforeLink),
            ("link-eperm", Seam::LinkEperm),
            ("link-eexist", Seam::LinkEexist),
            ("build-fail", Seam::BuildFail),
        ];
        for (name, want) in named {
            assert_eq!(
                parse(os(name)).map_err(|e| e.detail()),
                Ok(Some(want)),
                "{name}"
            );
        }
    }

    // Property: every value outside the closed set refuses, naming the variable, and no value
    // outside the set maps to a seam (a near-miss such as a different case or a padded name).
    #[cfg(debug_assertions)]
    #[test]
    fn seam_parse_refuses_every_value_outside_the_closed_set_naming_the_variable() {
        use seam::{VAR, parse};
        let mut state: u64 = 0xDEAD_BEEF_CAFE_F00D;
        let mut candidates: Vec<String> = [
            "other",
            "Build-Fail",
            "build-fail ",
            " build-fail",
            "link",
            "1",
            "abort",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        for _ in 0..500 {
            let len = 1 + (next(&mut state) % 12) as usize;
            candidates.push(
                (0..len)
                    .map(|_| char::from(b'a' + (next(&mut state) % 26) as u8))
                    .collect(),
            );
        }
        let closed = [
            "abort-before-link",
            "link-eperm",
            "link-eexist",
            "build-fail",
        ];
        for c in candidates.iter().filter(|c| !closed.contains(&c.as_str())) {
            let err = parse(Some(OsString::from(c)));
            let got = err.map_err(|e| (e.code(), e.detail()));
            assert_eq!(
                got.as_ref().map(|_| ()).map_err(|(code, _)| *code),
                Err(InitCode::Refused),
                "{c}"
            );
            let detail = got.err().map(|(_, d)| d).unwrap_or_default();
            assert!(detail.contains(VAR), "{c}: {detail}");
        }
    }

    // ─── publish step, user tables, identity checks, views ───────────────────────────────────────────────

    // The one real publish step refuses to replace; the target keeps its bytes.
    #[test]
    fn link_no_replace_refuses_an_existing_target_and_leaves_its_bytes_alone() {
        let d = tempfile::tempdir().unwrap();
        let tmp = d.path().join("tmp");
        let target = d.path().join("t.db");
        std::fs::write(&tmp, b"new bytes").unwrap();
        std::fs::write(&target, b"planted bytes").unwrap();
        let got = publish(&named(&tmp), &named(&target), &link_no_replace);
        assert!(matches!(got, Err(Publish::Exists)), "not Exists");
        assert_eq!(std::fs::read(&target).unwrap(), b"planted bytes");
        assert_eq!(std::fs::read(&tmp).unwrap(), b"new bytes");
    }

    // Pins the fact the comments at `open_immutable` and `build_database` rest on: the bundled
    // SQLite (`SQLITE_USE_URI`) reads a name beginning `file:` as a URI even when the open flags
    // do not include `SQLITE_OPEN_URI`. So only an absolute by-name path is safe from it.
    #[test]
    fn the_bundled_sqlite_reads_a_file_name_as_a_uri_whatever_the_flags() {
        let d = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(d.path()).unwrap();
        let name = format!("file:{}/q%41.db", dir.display());
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let opened = Connection::open_with_flags(&name, flags).map(|c| c.close().is_ok());
        assert_eq!(opened.map_err(|e| e.to_string()), Ok(true));
        assert_eq!(names(&dir), vec!["qA.db".to_string()]);
    }

    // `_` is a LIKE wildcard, so `NOT LIKE 'sqlite_%'` hides a user table named `sqlitex_data`.
    #[test]
    fn a_user_table_whose_name_starts_with_sqlite_and_one_more_character_is_a_user_table() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("odd.db");
        sql(&p, "CREATE TABLE sqlitex_data(a INTEGER);");
        assert_eq!(class_of(&p), Ok(Class::Foreign));
    }

    // R-8 / R-9: "present" means a TABLE; a view of the same name and columns is not one.
    #[test]
    fn a_view_does_not_stand_in_for_a_table_in_recognition_or_currency() {
        let d = tempfile::tempdir().unwrap();
        let repos = current_db(d.path(), "repos_view.db");
        sql(
            &repos,
            "PRAGMA foreign_keys = OFF; DROP TABLE repos;
             CREATE VIEW repos AS SELECT 1 AS id, 1 AS project_id, 'n' AS name, 'p' AS path,
               NULL AS remote_url, 'private' AS visibility, 'main' AS default_branch,
               '' AS created_at, '' AS updated_at;",
        );
        assert_eq!(class_of(&repos), Ok(Class::Behind));

        let tasks = current_db(d.path(), "tasks_view.db");
        sql(
            &tasks,
            "PRAGMA foreign_keys = OFF; DROP TABLE tasks;
             CREATE VIEW tasks AS SELECT 1 AS id, 1 AS parent_id, 't' AS title, 'd' AS description,
               'open' AS status, 'low' AS priority, 'a' AS assigned_to, 'c' AS created_by,
               NULL AS due_date, '' AS created_at, '' AS updated_at, NULL AS completed_at,
               1 AS project_id, 1 AS repo_id;",
        );
        assert_eq!(class_of(&tasks), Ok(Class::Foreign));
    }

    // Step 4's open is a function; on a FIFO it reports a non-regular file without blocking.
    #[test]
    fn open_regular_reports_a_fifo_as_not_a_regular_file_and_accepts_a_regular_file() {
        let d = tempfile::tempdir().unwrap();
        let fifo = d.path().join("f");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let err = open_regular(&fifo).err();
        assert!(
            matches!(err, Some(InitError::NotRegularFile { .. })),
            "{err:?}"
        );
        let plain = d.path().join("p");
        std::fs::write(&plain, b"x").unwrap();
        assert!(open_regular(&plain).is_ok());
    }

    // A regular file or a symlink already at the predicted temporary name refuses
    // `TempCreate` (create-exclusive, no-follow) and is left exactly as planted.
    #[test]
    fn a_planted_entry_at_the_predicted_temporary_name_refuses_temp_create_and_survives() {
        for kind in ["regular", "symlink to a file", "dangling symlink"] {
            let d = tempfile::tempdir().unwrap();
            let name = ".t.db.brain-init-0000000000000abc";
            let planted = d.path().join(name);
            let elsewhere = d.path().join("elsewhere");
            std::fs::write(&elsewhere, b"outside").unwrap();
            match kind {
                "regular" => std::fs::write(&planted, b"planted").unwrap(),
                "symlink to a file" => std::os::unix::fs::symlink(&elsewhere, &planted).unwrap(),
                _ => std::os::unix::fs::symlink(d.path().join("nowhere"), &planted).unwrap(),
            }
            let steps = Steps {
                suffix: &|| 0xabc,
                ..Steps::new(&link_no_replace)
            };
            let before = names(d.path());
            let err = run_init_steps("t.db", d.path(), &steps).err();
            assert!(
                matches!(err, Some(InitError::TempCreate { .. })),
                "{kind}: {err:?}"
            );
            assert_eq!(names(d.path()), before, "{kind}: entries");
            assert_eq!(std::fs::read(&elsewhere).unwrap(), b"outside", "{kind}");
            if kind == "regular" {
                assert_eq!(std::fs::read(&planted).unwrap(), b"planted");
            } else {
                assert!(
                    std::fs::symlink_metadata(&planted)
                        .unwrap()
                        .file_type()
                        .is_symlink()
                );
            }
        }
    }

    fn sqlite_header_file(dir: &Path, name: &str) -> (std::fs::File, PathBuf) {
        let p = dir.join(name);
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&p)
            .unwrap();
        let mut bytes = b"SQLite format 3\0".to_vec();
        bytes.extend_from_slice(&[0u8; 84]);
        std::io::Write::write_all(&mut f, &bytes).unwrap();
        (f, p)
    }

    // Before the link, the held descriptor still reads the SQLite header and `lstat` of the
    // temporary name names the descriptor's own inode.
    #[test]
    fn before_the_link_the_temporary_name_must_still_be_the_file_this_run_created() {
        let d = tempfile::tempdir().unwrap();
        let (f, tmp) = sqlite_header_file(d.path(), "tmp");
        assert!(verify_before_link(&f, &named(&tmp)).is_ok());

        // swapped for another regular file (renamed over the name)
        let (_other, other_path) = sqlite_header_file(d.path(), "other");
        std::fs::rename(&other_path, &tmp).unwrap();
        let err = verify_before_link(&f, &named(&tmp)).err();
        assert!(
            matches!(err, Some(InitError::IdentityChanged { .. })),
            "swapped: {err:?}"
        );

        // swapped for a symlink to it
        std::fs::remove_file(&tmp).unwrap();
        std::os::unix::fs::symlink(d.path().join("elsewhere"), &tmp).unwrap();
        let err = verify_before_link(&f, &named(&tmp)).err();
        assert!(
            matches!(err, Some(InitError::IdentityChanged { .. })),
            "symlink: {err:?}"
        );

        // the held descriptor's header is not SQLite
        let junk = d.path().join("junk");
        let mut jf = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&junk)
            .unwrap();
        std::io::Write::write_all(&mut jf, &[b'x'; 100]).unwrap();
        let err = verify_before_link(&jf, &named(&junk)).err();
        assert!(
            matches!(err, Some(InitError::IdentityChanged { .. })),
            "header: {err:?}"
        );
    }

    // After the link, `lstat(target)` must name the descriptor's inode.
    #[test]
    fn after_the_link_the_target_must_be_the_file_this_run_created() {
        let d = tempfile::tempdir().unwrap();
        let (f, tmp) = sqlite_header_file(d.path(), "tmp");
        let target = d.path().join("t.db");
        assert!(
            matches!(
                verify_after_link(&f, &named(&target)).err(),
                Some(InitError::IdentityChanged { .. })
            ),
            "absent target"
        );
        std::fs::write(&target, b"someone else's").unwrap();
        assert!(
            matches!(
                verify_after_link(&f, &named(&target)).err(),
                Some(InitError::IdentityChanged { .. })
            ),
            "a different file"
        );
        std::fs::remove_file(&target).unwrap();
        std::fs::hard_link(&tmp, &target).unwrap();
        assert!(verify_after_link(&f, &named(&target)).is_ok());
    }

    // R-10, end to end: a publish that leaves some other file at the target is refused;
    // the run's own temporary file is still named by its name, so it IS unlinked (R-10: every
    // failure after the temporary file exists unlinks it), and the foreign target is untouched.
    // Goes red if the `verify_after_link` call is removed (the run would report `Created`).
    #[test]
    fn a_publish_that_leaves_another_file_at_the_target_is_refused_and_the_temp_file_is_unlinked() {
        let d = tempfile::tempdir().unwrap();
        let link = |_tmp: &Path, target: &Path| std::fs::write(target, b"foreign");
        let err = run_init_steps("t.db", d.path(), &Steps::new(&link)).err();
        assert!(
            matches!(err, Some(InitError::IdentityChanged { .. })),
            "{err:?}"
        );
        assert_eq!(std::fs::read(d.path().join("t.db")).unwrap(), b"foreign");
        assert_eq!(names(d.path()), vec!["t.db".to_string()]);
    }

    // ─── Every identity call site goes red when its call is removed ──────────────────────

    const TMP_NAME: &str = ".t.db.brain-init-0000000000000abc";

    /// A SQLite-headed file with a marker, to swap in for the temporary name.
    fn decoy_file(dir: &Path, marker: &[u8]) -> PathBuf {
        let p = dir.join("decoy");
        let mut bytes = SQLITE_MAGIC.to_vec();
        bytes.extend_from_slice(marker);
        std::fs::write(&p, &bytes).unwrap();
        p
    }

    fn decoy_bytes(marker: &[u8]) -> Vec<u8> {
        let mut bytes = SQLITE_MAGIC.to_vec();
        bytes.extend_from_slice(marker);
        bytes
    }

    fn detail_of(err: &Option<InitError>) -> String {
        err.as_ref().map(InitError::detail).unwrap_or_default()
    }

    // `verify_before_link`, header-and-name check: a name swapped for another SQLite-headed file
    // after the build is refused before any link; the swapped-in file survives; no target exists.
    // Red if the `verify_before_link(&file, &tmp)?` call is deleted: the link would publish it.
    #[test]
    fn a_temp_name_swapped_for_another_sqlite_file_after_the_build_is_refused_before_the_link() {
        let d = tempfile::tempdir().unwrap();
        let decoy = decoy_file(d.path(), b"decoy-one");
        let hook = |tmp: &Path| std::fs::rename(&decoy, tmp).unwrap();
        let steps = Steps {
            suffix: &|| 0xabc,
            after_build: &hook,
            ..Steps::new(&link_no_replace)
        };
        let err = run_init_steps("t.db", d.path(), &steps).err();
        assert!(
            matches!(err, Some(InitError::IdentityChanged { .. })),
            "{err:?}"
        );
        assert!(
            detail_of(&err).contains("left in place"),
            "{}",
            detail_of(&err)
        );
        assert!(
            std::fs::symlink_metadata(d.path().join("t.db")).is_err(),
            "target must be absent"
        );
        assert_eq!(
            std::fs::read(d.path().join(TMP_NAME)).unwrap(),
            decoy_bytes(b"decoy-one")
        );
    }

    // Same, with a symlink swapped in: it survives, nothing is linked, the target it names is intact.
    #[test]
    fn a_temp_name_swapped_for_a_symlink_after_the_build_is_refused_before_the_link() {
        let d = tempfile::tempdir().unwrap();
        let decoy = decoy_file(d.path(), b"decoy-two");
        let hook = |tmp: &Path| {
            std::fs::remove_file(tmp).unwrap();
            std::os::unix::fs::symlink(&decoy, tmp).unwrap();
        };
        let steps = Steps {
            suffix: &|| 0xabc,
            after_build: &hook,
            ..Steps::new(&link_no_replace)
        };
        let err = run_init_steps("t.db", d.path(), &steps).err();
        assert!(
            matches!(err, Some(InitError::IdentityChanged { .. })),
            "{err:?}"
        );
        assert!(
            detail_of(&err).contains("left in place"),
            "{}",
            detail_of(&err)
        );
        assert!(
            std::fs::symlink_metadata(d.path().join("t.db")).is_err(),
            "target must be absent"
        );
        let planted = d.path().join(TMP_NAME);
        assert!(
            std::fs::symlink_metadata(&planted)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_link(&planted).unwrap(), decoy);
        assert_eq!(std::fs::read(&decoy).unwrap(), decoy_bytes(b"decoy-two"));
    }

    // `verify_before_link` header check with the name still ours: the held descriptor no
    // longer reads a SQLite header, the name is ours, so the failure unlinks it and publishes nothing.
    #[test]
    fn a_temp_file_that_lost_its_header_after_the_build_is_refused_and_unlinked() {
        let d = tempfile::tempdir().unwrap();
        let hook = |tmp: &Path| {
            std::fs::File::create(tmp).unwrap(); // truncates the same inode
        };
        let steps = Steps {
            suffix: &|| 0xabc,
            after_build: &hook,
            ..Steps::new(&link_no_replace)
        };
        let err = run_init_steps("t.db", d.path(), &steps).err();
        assert!(
            matches!(err, Some(InitError::IdentityChanged { .. })),
            "{err:?}"
        );
        assert_eq!(
            names(d.path()),
            Vec::<String>::new(),
            "target absent and temp unlinked"
        );
    }

    // `unlink_ours` after a failed link (`Publish::Failed`): a decoy renamed over the name in the
    // link step, then EPERM. The identity refusal says "left in place" and the decoy survives.
    // Red if `unlink_ours` unlinks without its identity check.
    #[test]
    fn a_decoy_renamed_over_the_temp_name_then_a_failed_link_is_left_in_place() {
        let d = tempfile::tempdir().unwrap();
        let decoy = decoy_file(d.path(), b"decoy-three");
        let link = |tmp: &Path, _target: &Path| -> std::io::Result<()> {
            std::fs::rename(&decoy, tmp).unwrap();
            Err(std::io::Error::from_raw_os_error(libc::EPERM))
        };
        let steps = Steps {
            suffix: &|| 0xabc,
            ..Steps::new(&link)
        };
        let err = run_init_steps("t.db", d.path(), &steps).err();
        assert!(
            matches!(err, Some(InitError::IdentityChanged { .. })),
            "{err:?}"
        );
        assert!(
            detail_of(&err).contains("left in place"),
            "{}",
            detail_of(&err)
        );
        assert!(std::fs::symlink_metadata(d.path().join("t.db")).is_err());
        assert_eq!(
            std::fs::read(d.path().join(TMP_NAME)).unwrap(),
            decoy_bytes(b"decoy-three")
        );
        // The temporary path in the refusal is the unresolved form `stale_temp` lists, so a
        // refused run's temp path string-matches the next run's `stale_temp`.
        let want = format!("{}/{TMP_NAME}", d.path().display());
        // `starts_with`, not `contains`: the canonical form ends with the unresolved one.
        assert!(
            detail_of(&err).starts_with(&format!("{want}: ")),
            "{}",
            detail_of(&err)
        );
        assert_eq!(list_stale(&d.path().join("t.db")).unwrap(), vec![want]);
    }

    // `remove_ours` in the `Exists` branch: a decoy renamed over the name, then EEXIST. The
    // refusal is the identity one, the decoy survives, and no reclassification is attempted.
    #[test]
    fn a_decoy_renamed_over_the_temp_name_then_a_link_conflict_is_left_in_place() {
        let d = tempfile::tempdir().unwrap();
        let decoy = decoy_file(d.path(), b"decoy-four");
        let link = |tmp: &Path, _target: &Path| -> std::io::Result<()> {
            std::fs::rename(&decoy, tmp).unwrap();
            Err(std::io::Error::from_raw_os_error(libc::EEXIST))
        };
        let steps = Steps {
            suffix: &|| 0xabc,
            ..Steps::new(&link)
        };
        let err = run_init_steps("t.db", d.path(), &steps).err();
        assert!(
            matches!(err, Some(InitError::IdentityChanged { .. })),
            "{err:?}"
        );
        assert!(std::fs::symlink_metadata(d.path().join("t.db")).is_err());
        assert_eq!(
            std::fs::read(d.path().join(TMP_NAME)).unwrap(),
            decoy_bytes(b"decoy-four")
        );
    }

    // `remove_ours` after a successful publish: the real link is made, then the name is swapped
    // for a decoy. The target is our hard link; the decoy at the temporary name survives.
    #[test]
    fn a_decoy_renamed_over_the_temp_name_after_the_link_is_not_unlinked() {
        let d = tempfile::tempdir().unwrap();
        let decoy = decoy_file(d.path(), b"decoy-five");
        let link = |tmp: &Path, target: &Path| -> std::io::Result<()> {
            link_no_replace(tmp, target)?;
            std::fs::rename(&decoy, tmp).unwrap();
            Ok(())
        };
        let steps = Steps {
            suffix: &|| 0xabc,
            ..Steps::new(&link)
        };
        let err = run_init_steps("t.db", d.path(), &steps).err();
        assert!(
            matches!(err, Some(InitError::IdentityChanged { .. })),
            "{err:?}"
        );
        assert_eq!(
            std::fs::read(d.path().join(TMP_NAME)).unwrap(),
            decoy_bytes(b"decoy-five")
        );
        let published = std::fs::read(d.path().join("t.db")).unwrap();
        assert_eq!(
            published.get(..16),
            Some(&SQLITE_MAGIC[..]),
            "the target is our database"
        );
    }

    // The build-failure site of `unlink_ours`: the temporary file does not outlive a failed build.
    #[cfg(debug_assertions)]
    #[test]
    fn a_failed_build_unlinks_the_temporary_file() {
        let d = tempfile::tempdir().unwrap();
        let mut steps = Steps::new(&link_no_replace);
        steps.fail_build = true;
        let err = run_init_steps("t.db", d.path(), &steps).err();
        assert!(matches!(err, Some(InitError::Build { .. })), "{err:?}");
        assert_eq!(names(d.path()), Vec::<String>::new());
    }

    fn decode(s: &str) -> Vec<u8> {
        let b = s.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap();
                out.push(u8::from_str_radix(hex, 16).unwrap());
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        out
    }

    fn next(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }
}
