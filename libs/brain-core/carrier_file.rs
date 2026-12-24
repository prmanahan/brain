//! The carrier-FILE surface: `get`, `write`, and the file-series half of `list`
//! (the root registry is in `carrier_root.rs`).
//!
//! ## Storage layout
//!
//! ```text
//! <brain_root>/carriers/<repo>-<name>/<YYYY-MM>/<YYYY-MM-DD>-<NNN>.md
//! ```
//!
//! **The directory name is computed, never parsed.** Both halves may contain
//! hyphens, so `(repo, name)` cannot be recovered from it; anything needing all
//! roots reads the `carrier_roots` rows.
//!
//! ## Read: newest first, with an early stop
//!
//! [`carrier_get`] walks the `<YYYY-MM>` shard directories in descending order
//! and stops at the first that yields a carrier, taking the maximum within it by
//! the date and sequence ENCODED IN THE FILENAME, never mtime. That is sound
//! only for files [`carrier_write`] authored. `brain file add` can put any file
//! under `carriers/`, and a git merge can put anything there, symlinks included:
//! a planted `2026-07/2026-12-31-999.md` would win every read, silently. So
//! [`carrier_get`] and [`carrier_list_series`] apply the same checks, and no one
//! check carries the early stop alone.
//!
//! On each candidate ENTRY:
//!
//! 1. **Shard agreement** ([`date_matches_shard`]): the encoded date must start
//!    with the shard directory's name (a cross-shard plant).
//! 2. **Not in the future** ([`date_is_not_in_the_future`]): a plant dated ahead
//!    of the calendar in its own shard passes check 1.
//! 3. **Regular file** ([`is_regular_file`]): a symlink is refused;
//!    `Path::is_file()` would follow it.
//!
//! On the PATH, every level of it ([`shard_names`]): a symlinked ancestor makes
//! `read_dir` yield the target's entries, which are genuine and pass all three
//! entry checks. Levels 2-4 are checked; level 1, `brain_root` itself, is the
//! caller's invariant.
//!
//! A shard that yields nothing, whether empty or emptied by these checks, is
//! skipped, so a plant alone in the newest shard does not read as "no carriers".
//!
//! ## ⛔ What these checks do NOT cover
//!
//! - **Hardlinks**: a hardlink to another file is a regular file to every call
//!   available here. Only the write side could close this.
//! - **A same-shard, same-day, higher-sequence plant**:
//!   `2026-08/2026-08-17-999.md` beside a genuine `-001` passes every check and
//!   wins on sequence.
//! - **`brain file update`** (see "Retention" below).
//! - **[`next_sequence`]'s name scan**, unhardened on purpose.
//!
//! ## Write: the caller never chooses the filename
//!
//! [`carrier_write`] takes a body. It stamps the LOCAL calendar date (not UTC,
//! so the filename agrees with the date a caller writes in the document) and the
//! next sequence in that day's shard, and commits through its OWN `file_tx`
//! transaction keyed on the carrier root; see [`carrier_write_on`] for why that
//! key matters.
//!
//! ## Clock and zone exposure
//!
//! Reads order by the stamped date. If the local date moves BACKWARDS between
//! two writes to one root (a westward zone change, a clock correction, or a
//! different `TZ` in a hook-driven run), the earlier write sorts as the newer
//! one and `get` returns stale content. DST cannot do this. Nothing detects it.
//!
//! The same coupling affects the future-date check, which uses the reader's
//! local date: a reader under a `TZ` behind the writer's sees a just-written
//! carrier as future-dated, skips it and falls back to an older one with no
//! signal. The strict comparison is kept on purpose: the trigger is rare,
//! self-inflicted and heals the next day, while a grace window or a UTC
//! comparison would give up the guarantee that a plant dated tomorrow never
//! wins.
//!
//! jiff builds its zoneinfo database from `TZDIR` on first use and walks it,
//! reading directory entries only, so a large tree there slows a carrier command
//! or grows its memory. A FIFO, or a symlink to an endless device, at the
//! resolved zone name hangs the command or exhausts memory, because the zone read
//! is uncapped; `TZ` naming a path reaches the same. Accepted and documented in
//! the spec under R-31, not guarded.
//!
//! ## One writer per root is assumed, not enforced
//!
//! `file_tx::begin` treats an existing row for a key as an implicit
//! checkpoint-close and force-removes the worktree at that key's deterministic
//! path. A carrier's key is deterministic per root, so two concurrent `carrier
//! write` calls on one root (two processes, or an interactive write racing a
//! hook) interleave on one row and one worktree, and the second closes the
//! first's in-flight transaction.
//!
//! **Deliberately not guarded.** That implicit close is also the only thing that
//! recovers a write stuck between `begin` and `end`: the next write heals it.
//! `brain file abort` cannot reach the carrier's internal key, so a
//! refuse-if-in-flight guard without a new way to clear it would turn a rare
//! interleave into a permanent wedge.
//!
//! ## Retention is UNENFORCED
//!
//! Nothing here prunes, caps or deletes, and the `carrier` CLI has no delete
//! verb. ⛔ That is a convention, not a mechanism: `brain file` can write
//! anywhere under brain's file root, `carriers/` included.
//!
//! - `delete` removes a carrier. It fails loudly: the next session starts blind
//!   and can write a fresh one.
//! - `add` plants a carrier from outside this module; the read checks above are
//!   the defence.
//! - `update` rewrites a genuine carrier's body in place, keeping its name. It
//!   passes every read check, and nothing shows that it happened.

use crate::db::Database;
use crate::error::BrainError;
use crate::file_tx;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

/// Checks a `repo` or root `name` that becomes a path segment (`<repo>-<name>`
/// under `carriers/`) and, on write, part of a `file_tx` key that becomes a
/// branch and worktree name. Rejects:
///
/// - empty
/// - `/` or `\`: a separator would split the segment and could reach `..` and
///   escape `carriers/`. The read paths build a path directly from these
///   strings, with none of `file_tx`'s write-side defences in front, so this is
///   the one gate between a caller's `--repo`/`--name` and the filesystem.
/// - whitespace, which must not reach a branch name
/// - the whole value `.` or `..`
///
/// ⚠ `repos.name` has no schema CHECK against `/` (only "not purely numeric",
/// `migrations/base-schema.sql`), so this is also what covers that gap.
///
/// A denylist, on purpose: the inputs are a directory basename and a
/// `repos.name`, human-chosen and legitimately dotted (`example.dev`), and only
/// this module's path and branch construction needs protecting. It does not
/// cover all of `git check-ref-format` (`~^:?*[`, a `..` substring, a trailing
/// `.lock`); such a value fails later in `file_tx::begin` with a `GitError`,
/// which is loud.
fn validate_root_name_component(kind: &'static str, value: &str) -> Result<(), BrainError> {
    let bad = value.is_empty()
        || value == "."
        || value == ".."
        || value.contains('/')
        || value.contains('\\')
        || value.chars().any(char::is_whitespace);
    if bad {
        return Err(BrainError::InvalidCarrierRootComponent {
            kind,
            value: value.to_string(),
        });
    }
    Ok(())
}

fn root_dir_name(repo: &str, name: &str) -> Result<String, BrainError> {
    validate_root_name_component("repo", repo)?;
    validate_root_name_component("name", name)?;
    Ok(format!("{repo}-{name}"))
}

fn io_err(path: &Path) -> impl Fn(std::io::Error) -> BrainError + '_ {
    move |e| BrainError::IoError {
        path: path.display().to_string(),
        message: e.to_string(),
    }
}

/// The `YYYY-MM-DD` SHAPE predicate: ten bytes, ASCII digits with `-` at
/// positions 4 and 7. No calendar range: [`parse_carrier_filename`] accepts any
/// name of this shape, and [`shard_of_date`] adds the month and day range.
fn is_date_shape(date: &str) -> bool {
    date.len() == 10
        && date.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
}

/// Parse `<YYYY-MM-DD>-<NNN>.md` into its ordering key `(date, sequence)`.
/// `None` for anything else; an unparseable file is treated as absent, never as
/// an error. `rsplit_once('-')` splits at the last `-`, past the date's own.
fn parse_carrier_filename(filename: &str) -> Option<(String, u32)> {
    let stem = filename.strip_suffix(".md")?;
    let (date, seq) = stem.rsplit_once('-')?;
    if !is_date_shape(date) {
        return None;
    }
    let seq: u32 = seq.parse().ok()?;
    Some((date.to_string(), seq))
}

/// Whether `path`'s FINAL component is a real directory: present, a directory,
/// not a symlink. `false`, not an error, when absent ("no carriers yet").
///
/// ⚠ This uses `symlink_metadata` because the path is constructed, with no
/// `DirEntry` to ask. Prefer [`is_real_directory`] where there is one.
///
/// ⛔ It speaks for the final component only: `symlink_metadata` follows
/// interior links, which is why [`shard_names`] calls it once per level.
fn is_real_directory_path(path: &Path) -> Result<bool, BrainError> {
    match path.symlink_metadata() {
        Ok(meta) => Ok(!meta.file_type().is_symlink() && meta.file_type().is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_err(path)(e)),
    }
}

/// Every shard (`<YYYY-MM>`) directory name under
/// `<brain_root>/carriers/<root_dir>`, checking EVERY level of the walk for a
/// symlink. Empty, not an error, if a level is absent.
///
/// | Level | Path | Checked by |
/// |---|---|---|
/// | 1 | `<brain_root>` | ⚠ **the caller**, see [`carrier_get`] |
/// | 2 | `carriers/` | here, [`is_real_directory_path`] |
/// | 3 | `carriers/<repo>-<name>` | here, [`is_real_directory_path`] |
/// | 4 | `carriers/<root>/<YYYY-MM>` | [`subdirs`], [`is_real_directory`] |
///
/// ⚠ Each level needs its own check. Checking level 3 alone follows a
/// symlinked `carriers/` on the way there. Checking entries alone misses a
/// symlinked ancestor, because `read_dir` then yields the target's entries,
/// which look genuine.
fn shard_names(brain_root: &Path, root_dir: &str) -> Result<Vec<String>, BrainError> {
    let carriers = brain_root.join("carriers");
    if !is_real_directory_path(&carriers)? {
        return Ok(vec![]);
    }
    let root_path = carriers.join(root_dir);
    if !is_real_directory_path(&root_path)? {
        return Ok(vec![]);
    }
    subdirs(&root_path)
}

/// The sub-directories of `dir` (non-recursive) as file-name strings, excluding
/// symlinks. Empty, not an error, if `dir` is absent or not a real directory.
///
/// ⛔ Level 4 of the walk, the shard directories themselves. The entry checks
/// look at files, so none of them can see that the shard is a link: everything
/// inside it looks genuine. The check on `dir` itself keeps this function sound
/// without relying on [`shard_names`].
fn subdirs(dir: &Path) -> Result<Vec<String>, BrainError> {
    if !is_real_directory_path(dir)? {
        return Ok(vec![]);
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).map_err(io_err(dir))? {
        let entry = entry.map_err(io_err(dir))?;
        if !is_real_directory(&entry, dir)? {
            continue;
        }
        out.push(entry.file_name().to_string_lossy().into_owned());
    }
    Ok(out)
}

/// A carrier's encoded date belongs to `shard` (`<YYYY-MM>`) only if it starts
/// with that string: where a file sits is a claim its name must back up. This
/// catches the cross-shard plant only; see [`date_is_not_in_the_future`] and
/// [`is_regular_file`].
fn date_matches_shard(date: &str, shard: &str) -> bool {
    date.starts_with(shard)
}

/// The system time zone, falling back to `/etc/localtime` for an unresolvable
/// `TZ`.
///
/// `TimeZone::system()` turns a `TZ` jiff cannot resolve (`TZ=Not/AZone`) into
/// UTC-behaving `Etc/Unknown`, but the carrier date is specified as the local
/// date in the system zone. `try_system()` returns `Err` for a set but
/// unresolvable `TZ`, and when `TZ` is unset and `/etc/localtime` cannot be
/// resolved. On `Err` this asks for the zone as if `TZ` were unset, through
/// `try_system_with_tz_env(None)`, which does not read `TZ` (the zoneinfo
/// database was still built from `TZDIR`) and bypasses jiff's system-zone
/// cache, so the fallback is never cached under the real `TZ`. If that fails
/// too, the result is `TimeZone::unknown()`, which behaves as UTC. `TZ` is only
/// read, never set or removed.
///
/// Behaviour that may surprise, accepted:
/// - Linux with `/etc/localtime` missing and `/etc/timezone` present: UTC, as
///   glibc does.
/// - `TZ=right/...` or `TZ=posix/...`: the host zone.
/// - lower-case IANA names on Linux: honoured.
/// - `TZ` a non-existent path ending in a zone name: honoured.
/// - a POSIX rule padded with whitespace: the host zone.
/// - `TZDIR`: honoured.
fn local_zone() -> TimeZone {
    TimeZone::try_system()
        .or_else(|_| TimeZone::try_system_with_tz_env(None))
        .unwrap_or_else(|_| TimeZone::unknown())
}

/// Seconds since the Unix epoch to the carrier date `YYYY-MM-DD`: the LOCAL
/// (system zone) calendar date of that instant. The one place a point in time
/// becomes a formatted date; [`carrier_get`], [`carrier_list_series`] and
/// [`carrier_write`] use it through [`carrier_today`], and the tests
/// `cmd/brain/tests/integration/carrier_date_seam_test.rs` and
/// `carrier_date_zone_pair_test.rs` drive it with fixed instants.
/// `None` when `epoch_secs` is outside jiff's `Timestamp` range,
/// `-377705023201..=253402207200` in any zone (-009999-01-02T01:59:59Z to
/// 9999-12-30T22:00:00Z).
///
/// Within that range the local date can fall before year 0000, which jiff
/// prints as a signed six-digit year (`-000001-12-31`), so the string is NOT
/// `YYYY-MM-DD` but is still `Some`. The year never exceeds 9999. The `_on`
/// cores refuse a wrong shape at their boundary ([`shard_of_date`]) with
/// `BrainError::ConstraintViolation`.
pub fn carrier_date_string(epoch_secs: i64) -> Option<String> {
    let instant = Timestamp::from_second(epoch_secs).ok()?;
    Some(instant.to_zoned_datetime(local_zone()).date().to_string())
}

/// Today's carrier date from the real clock. An unrepresentable clock reading is
/// an error, never a default: a wrong date misfiles or hides carriers.
///
/// The clock is read through `Timestamp::try_from(SystemTime)`, not
/// `Timestamp::now()`, which panics outside jiff's range. The `None` arm of
/// [`carrier_date_string`] cannot then fire, and stays so that an implementation
/// whose conversion could fail surfaces here instead of defaulting. The error is
/// `IoError` with `path` `"system clock"`: no variant names a clock failure.
fn carrier_today() -> Result<String, BrainError> {
    let out_of_range = |detail: String| BrainError::IoError {
        path: "system clock".to_string(),
        message: format!("the current time is outside the representable date range{detail}"),
    };
    let now = Timestamp::try_from(std::time::SystemTime::now())
        .map_err(|e| out_of_range(format!(": {e}")))?;
    carrier_date_string(now.as_second()).ok_or_else(|| out_of_range(String::new()))
}

/// The `YYYY-MM` shard of a `YYYY-MM-DD` string, validating it at the boundary
/// of the `_on` cores: [`is_date_shape`], month `01`-`12`, day `01`-`31` (not a
/// calendar check: `2026-02-31` passes). Anything else is
/// `BrainError::ConstraintViolation`. [`carrier_write_on`] builds a directory
/// and filename from the string, so the shape keeps `/` and `..` out; the
/// readers only compare it and refuse the same inputs.
fn shard_of_date(date: &str) -> Result<&str, BrainError> {
    let in_range = |part: Option<&str>, max: u32| {
        part.and_then(|p| p.parse::<u32>().ok())
            .is_some_and(|n| (1..=max).contains(&n))
    };
    let mut parts = date.split('-');
    let (_year, month, day) = (parts.next(), parts.next(), parts.next());
    match date.rsplit_once('-') {
        Some((shard, _day)) if is_date_shape(date) && in_range(month, 12) && in_range(day, 31) => {
            Ok(shard)
        }
        _ => Err(BrainError::ConstraintViolation {
            description: format!("carrier date must be YYYY-MM-DD, got {date:?}"),
        }),
    }
}

/// A carrier's encoded date may not be after `today` (both local `YYYY-MM-DD`,
/// the clock [`carrier_write`] stamps with). A future-dated plant agrees with
/// its own shard, is opened first by the descending walk and would win until the
/// calendar caught up.
///
/// ⛔ **Strictly after, never on-or-after**: a carrier written minutes ago has
/// today's date.
///
/// A string comparison: the shape is fixed-width zero-padded digits, where
/// lexical order is date order. A shape-valid but nonexistent date
/// (`2026-13-45`) reads as future.
fn date_is_not_in_the_future(date: &str, today: &str) -> bool {
    date <= today
}

/// A directory entry is a candidate carrier only if it is a REGULAR FILE.
///
/// ⛔ `entry.path().is_file()` is not that check: it follows symlinks, so a
/// planted link would be returned as a carrier and its target's content loaded
/// into a session. `DirEntry::file_type` does not follow.
///
/// ⚠ The way such a link arrives is git, not `brain file add` (which refuses
/// symlinks and cannot create one): a symlink committed on a branch that merges
/// into `brain_root` appears in the tree these read paths scan.
fn is_regular_file(entry: &fs::DirEntry, dir: &Path) -> Result<bool, BrainError> {
    let file_type = entry.file_type().map_err(io_err(dir))?;
    Ok(!file_type.is_symlink() && file_type.is_file())
}

/// A directory entry is a candidate SHARD only if it is a real directory, not a
/// symlink to one (`is_dir()` follows links, `DirEntry::file_type` does not).
///
/// ⛔ Kept apart from [`is_regular_file`] on purpose: a shared "not a symlink"
/// helper would let a caller pass the wrong question and still compile.
fn is_real_directory(entry: &fs::DirEntry, dir: &Path) -> Result<bool, BrainError> {
    let file_type = entry.file_type().map_err(io_err(dir))?;
    Ok(!file_type.is_symlink() && file_type.is_dir())
}

/// The newest `(date, sequence, filename)` in `shard_dir`, named `shard`
/// (`<YYYY-MM>`), by the key in the FILENAME, never mtime, among entries that
/// are regular files ([`is_regular_file`]), belong to the shard
/// ([`date_matches_shard`]) and are not after `today`
/// ([`date_is_not_in_the_future`]).
///
/// `None` if the directory is absent, empty or has no surviving candidate, so
/// the caller keeps descending: a plant alone in the newest shard must not hide
/// the older genuine carrier.
fn newest_in_shard(
    shard_dir: &Path,
    shard: &str,
    today: &str,
) -> Result<Option<(String, u32, String)>, BrainError> {
    if !shard_dir.is_dir() {
        return Ok(None);
    }
    let mut best: Option<(String, u32, String)> = None;
    for entry in fs::read_dir(shard_dir).map_err(io_err(shard_dir))? {
        let entry = entry.map_err(io_err(shard_dir))?;
        if !is_regular_file(&entry, shard_dir)? {
            continue;
        }
        let filename = entry.file_name().to_string_lossy().into_owned();
        let Some((date, seq)) = parse_carrier_filename(&filename) else {
            continue;
        };
        if !date_matches_shard(&date, shard) {
            continue;
        }
        if !date_is_not_in_the_future(&date, today) {
            continue;
        }
        let better = match &best {
            None => true,
            Some((best_date, best_seq, _)) => {
                (date.as_str(), seq) > (best_date.as_str(), *best_seq)
            }
        };
        if better {
            best = Some((date, seq, filename));
        }
    }
    Ok(best)
}

/// The next sequence for `date` in `shard_dir`: one past the highest there, or
/// `1`. The caller passes the transaction's own freshly cut worktree, so another
/// transaction's uncommitted state is never seen. Only names with exactly this
/// date are counted.
///
/// ⚠ Deliberately uses `is_file()`, unlike the read paths: it never reads a
/// candidate, and counting a name is the conservative direction. An intact
/// symlink is counted; a dangling one is not, and the write to its name is then
/// refused by `file_tx::add` with `PathEscapesRoot`. Both are loud.
///
/// `saturating_add`, not `+`: a planted `<date>-4294967295.md` would panic in a
/// debug build and wrap to `0` in release, sorting before every real carrier.
/// Saturating makes the next write fail with `ALREADY_EXISTS` instead.
fn next_sequence(shard_dir: &Path, date: &str) -> Result<u32, BrainError> {
    if !shard_dir.is_dir() {
        return Ok(1);
    }
    let mut max_seq = 0u32;
    for entry in fs::read_dir(shard_dir).map_err(io_err(shard_dir))? {
        let entry = entry.map_err(io_err(shard_dir))?;
        if !entry.path().is_file() {
            continue;
        }
        let filename = entry.file_name().to_string_lossy().into_owned();
        if let Some((d, seq)) = parse_carrier_filename(&filename)
            && d == date
        {
            max_seq = max_seq.max(seq);
        }
    }
    Ok(max_seq.saturating_add(1))
}

/// One carrier snapshot plus its identity.
#[derive(Debug, Clone, Serialize)]
pub struct CarrierFile {
    pub repo: String,
    pub name: String,
    pub date: String,
    pub sequence: u32,
    /// Relative to `brain_root` — e.g. `carriers/acme-main/2026-08/2026-08-17-001.md`.
    pub path: String,
    pub body: String,
}

/// The newest carrier for `(repo, name)`, or `None` if the root has no carriers
/// directory or nothing usable in it: a root with no carriers is an empty
/// result, never an error.
///
/// Reads `brain_root`'s primary checkout directly, with no `git` subprocess and
/// no transaction, because it runs at every session start. The module doc lists
/// the checks behind its early stop. [`carrier_get_on`] with the real local
/// date, the same clock [`carrier_write`] stamps with.
///
/// ⚠ **`brain_root` must itself be a real directory, not a symlink. That is
/// level 1 of the walk and it is the CALLER's invariant, not checked here**:
/// levels 2-4 are enforced in [`shard_names`], but rejecting a root here would
/// also reject legitimate roots under a symlinked ancestor (`/var` on macOS). A
/// caller passing an attacker-influenced root reopens the whole class.
pub fn carrier_get(
    brain_root: &Path,
    repo: &str,
    name: &str,
) -> Result<Option<CarrierFile>, BrainError> {
    carrier_get_on(brain_root, repo, name, &carrier_today()?)
}

/// The injectable core of the read. `today` is the local calendar date a
/// candidate's date may not exceed, injected so tests do not depend on when they
/// run. Any shape but `YYYY-MM-DD` is `BrainError::ConstraintViolation`.
///
/// ⚠ **`brain_root` must be a real directory, the caller's invariant**, as in
/// [`carrier_get`].
pub fn carrier_get_on(
    brain_root: &Path,
    repo: &str,
    name: &str,
    today: &str,
) -> Result<Option<CarrierFile>, BrainError> {
    shard_of_date(today)?;
    let root_dir = root_dir_name(repo, name)?;
    let root_path = brain_root.join("carriers").join(&root_dir);

    let mut shards = shard_names(brain_root, &root_dir)?;
    shards.sort();
    for shard in shards.into_iter().rev() {
        let shard_path = root_path.join(&shard);
        if let Some((date, seq, filename)) = newest_in_shard(&shard_path, &shard, today)? {
            let rel_path = format!("carriers/{root_dir}/{shard}/{filename}");
            let body = fs::read_to_string(brain_root.join(&rel_path)).map_err(|e| {
                BrainError::IoError {
                    path: rel_path.clone(),
                    message: e.to_string(),
                }
            })?;
            return Ok(Some(CarrierFile {
                repo: repo.to_string(),
                name: name.to_string(),
                date,
                sequence: seq,
                path: rel_path,
                body,
            }));
        }
        // Nothing usable in this shard: continue to the next older one. A plant
        // alone in the newest shard must not read as "no carriers exist".
    }
    Ok(None)
}

/// One entry of a carrier series: metadata only, no body (use `carrier get` for
/// a body).
#[derive(Debug, Clone, Serialize)]
pub struct CarrierListEntry {
    pub repo: String,
    pub name: String,
    pub date: String,
    pub sequence: u32,
    pub path: String,
}

/// Every carrier under `(repo, name)`, oldest first. Empty, not an error, if the
/// root has none. Applies the same checks as [`carrier_get`]: a file this module
/// did not author has no place in the series either.
///
/// ⚠ Keeps its own `read_dir` loop rather than [`newest_in_shard`], which picks
/// one winner, so both loops must apply the same entry checks; they are named
/// predicates, each tested on both surfaces.
///
/// ⚠ **`brain_root` must be a real directory, the caller's invariant**, as in
/// [`carrier_get`].
pub fn carrier_list_series(
    brain_root: &Path,
    repo: &str,
    name: &str,
) -> Result<Vec<CarrierListEntry>, BrainError> {
    carrier_list_series_on(brain_root, repo, name, &carrier_today()?)
}

/// The injectable core of the list; `today` as in [`carrier_get_on`].
///
/// ⚠ **`brain_root` must be a real directory, the caller's invariant**, as in
/// [`carrier_get`].
pub fn carrier_list_series_on(
    brain_root: &Path,
    repo: &str,
    name: &str,
    today: &str,
) -> Result<Vec<CarrierListEntry>, BrainError> {
    shard_of_date(today)?;
    let root_dir = root_dir_name(repo, name)?;
    let root_path = brain_root.join("carriers").join(&root_dir);

    let mut shards = shard_names(brain_root, &root_dir)?;
    shards.sort();

    let mut out = Vec::new();
    for shard in &shards {
        let shard_path = root_path.join(shard);
        let mut in_shard: Vec<(String, u32, String)> = Vec::new();
        for entry in fs::read_dir(&shard_path).map_err(io_err(&shard_path))? {
            let entry = entry.map_err(io_err(&shard_path))?;
            if !is_regular_file(&entry, &shard_path)? {
                continue;
            }
            let filename = entry.file_name().to_string_lossy().into_owned();
            if let Some((date, seq)) = parse_carrier_filename(&filename)
                && date_matches_shard(&date, shard)
                && date_is_not_in_the_future(&date, today)
            {
                in_shard.push((date, seq, filename));
            }
        }
        in_shard.sort();
        for (date, seq, filename) in in_shard {
            out.push(CarrierListEntry {
                repo: repo.to_string(),
                name: name.to_string(),
                date,
                sequence: seq,
                path: format!("carriers/{root_dir}/{shard}/{filename}"),
            });
        }
    }
    Ok(out)
}

/// What `carrier write` reports.
#[derive(Debug, Clone, Serialize)]
pub struct CarrierWriteReport {
    pub repo: String,
    pub name: String,
    pub path: String,
    pub committed: bool,
    pub merge_commit_sha: Option<String>,
    /// Which resolution picked `(repo, name)`: `"session"` when this session's
    /// `carrier_session_bindings` row named it, `"cwd"` when the working
    /// directory did (see `resolve_carrier_write_identity` in
    /// `cmd/brain/main.rs`). Tells a caller why it got an unexpected root.
    pub resolved_by: &'static str,
}

/// Write a new carrier snapshot for `(repo_id, repo, name)`, stamped from the
/// real local clock: [`carrier_write_on`] with today's date. `resolved_by` is
/// passed through (see [`CarrierWriteReport`]).
pub fn carrier_write(
    db: &Database,
    brain_root: &Path,
    repo_id: i64,
    repo: &str,
    name: &str,
    content: &str,
    resolved_by: &'static str,
) -> Result<CarrierWriteReport, BrainError> {
    carrier_write_on(
        db,
        brain_root,
        repo_id,
        repo,
        name,
        content,
        resolved_by,
        &carrier_today()?,
    )
}

/// The injectable core of the write. `today` is the local calendar date
/// (`YYYY-MM-DD`) the shard and filename are stamped with; any other shape is
/// `BrainError::ConstraintViolation`, before a transaction opens.
///
/// ⛔ **The transaction is keyed on the carrier root (`repo_id` and `name`),
/// never on the caller's session id.** `file_tx::begin` treats an existing row
/// for a key as a checkpoint-close, so reusing the session id would commit and
/// merge whatever the caller had staged as a side effect of writing a carrier.
/// `carrier-<repo_id>-<name>` cannot collide with a session UUID.
///
/// ⚠ The session id is still used by `cmd/brain/main.rs` to choose WHICH root
/// is passed in (`carrier_session_binding::resolve_bound_root`); it never
/// reaches the key. Test:
/// `carrier_write_is_independent_of_an_open_unrelated_file_transaction` in
/// `cmd/brain/tests/integration/carrier_test.rs`.
#[expect(
    clippy::too_many_arguments,
    reason = "eight real, independent write-path parameters after adding resolved_by; a \
              struct would only move the same count elsewhere, and file_tx.rs's \
              upsert_transaction carries the identical shape for the identical reason"
)]
pub fn carrier_write_on(
    db: &Database,
    brain_root: &Path,
    repo_id: i64,
    repo: &str,
    name: &str,
    content: &str,
    resolved_by: &'static str,
    today: &str,
) -> Result<CarrierWriteReport, BrainError> {
    let root_dir = root_dir_name(repo, name)?;
    // `root_dir_name` already validated `name`; `tx_key` additionally needs
    // no further validation — `repo_id` is a trusted integer and the
    // literal `carrier-` prefix carries no unsafe characters.
    let tx_key = format!("carrier-{repo_id}-{name}");

    let shard = shard_of_date(today)?;
    let commit_message = format!("carrier: {root_dir} {today}");

    let begin_report = file_tx::begin(db, brain_root, &tx_key, &commit_message)?;
    let worktree = PathBuf::from(&begin_report.worktree_path);
    let shard_dir = worktree.join("carriers").join(&root_dir).join(shard);

    let seq = match next_sequence(&shard_dir, today) {
        Ok(seq) => seq,
        Err(e) => {
            let _ = file_tx::abort(db, brain_root, &tx_key);
            return Err(e);
        }
    };
    let filename = format!("{today}-{seq:03}.md");
    let rel_path = format!("carriers/{root_dir}/{shard}/{filename}");

    if let Err(e) = file_tx::add(db, brain_root, &tx_key, &rel_path, content) {
        let _ = file_tx::abort(db, brain_root, &tx_key);
        return Err(e);
    }

    // Propagates on failure without aborting, as `file_tx` does: a transaction
    // that cannot close stays open and inspectable. The CLI cannot reach this
    // internal key; the next write for the root closes it.
    let end_report = file_tx::end(db, brain_root, &tx_key)?;

    Ok(CarrierWriteReport {
        repo: repo.to_string(),
        name: name.to_string(),
        path: rel_path,
        committed: end_report.committed,
        merge_commit_sha: end_report.merge_commit_sha,
        resolved_by,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_file(dir: &Path, name: &str, contents: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(name), contents).unwrap();
    }

    /// Set `path`'s mtime EXPLICITLY rather than relying on write order and
    /// timestamp granularity.
    fn set_mtime(path: &Path, when: std::time::SystemTime) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(when))
            .unwrap();
    }

    // ------------------------------------------------------------------
    // validate_root_name_component / root_dir_name
    // ------------------------------------------------------------------

    #[test]
    fn root_dir_name_joins_repo_and_name() {
        assert_eq!(root_dir_name("acme", "main").unwrap(), "acme-main");
    }

    #[test]
    fn root_dir_name_rejects_a_slash_in_either_half() {
        assert!(root_dir_name("acme/evil", "main").is_err());
        assert!(root_dir_name("acme", "../evil").is_err());
    }

    #[test]
    fn root_dir_name_rejects_empty_dot_and_dotdot() {
        assert!(root_dir_name("", "main").is_err());
        assert!(root_dir_name("acme", "").is_err());
        assert!(root_dir_name(".", "main").is_err());
        assert!(root_dir_name("acme", "..").is_err());
    }

    #[test]
    fn root_dir_name_rejects_embedded_whitespace() {
        assert!(root_dir_name("acme repo", "main").is_err());
    }

    #[test]
    fn root_dir_name_accepts_a_repo_name_containing_a_dot() {
        // `example.dev`, `example.github` — dotted repo names. `.` alone
        // (not the WHOLE value) must not trip the exact-match `.`/`..` guard.
        assert!(root_dir_name("example.dev", "main").is_ok());
    }

    // ------------------------------------------------------------------
    // parse_carrier_filename
    // ------------------------------------------------------------------

    #[test]
    fn parse_carrier_filename_accepts_the_canonical_shape() {
        assert_eq!(
            parse_carrier_filename("2026-08-17-001.md"),
            Some(("2026-08-17".to_string(), 1))
        );
    }

    #[test]
    fn parse_carrier_filename_rejects_non_matching_names() {
        assert_eq!(parse_carrier_filename("README.md"), None);
        assert_eq!(parse_carrier_filename("2026-08-17.md"), None);
        assert_eq!(parse_carrier_filename("2026-08-17-abc.md"), None);
        assert_eq!(parse_carrier_filename("2026-08-17-001.txt"), None);
    }

    // ------------------------------------------------------------------
    // carrier_get: newest-first, early stop, mtime-independent
    // ------------------------------------------------------------------

    /// The poison-pill fixture for the read's three clauses:
    ///   - `2026-09/` is empty: skipped, not read as "no carriers".
    ///   - `2026-08/` holds the answer `-002`, written first, then `-001`
    ///     written second with the later mtime: an mtime sort returns `-001`.
    ///   - `2026-07/` holds `2026-12-31-999.md`, which outranks everything in
    ///     `2026-08/`: a global sort returns it.
    ///
    /// ⚠ `today` is 2027-01-01 so the plant stays past-dated; otherwise the
    /// future-date check discards it and a global sort would pass.
    #[test]
    fn get_reads_at_most_one_populated_shard_and_sorts_by_filename_not_mtime() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("carriers/acme-main");

        fs::create_dir_all(base.join("2026-09")).unwrap(); // populated-empty shard
        write_file(&base.join("2026-08"), "2026-08-17-002.md", "correct answer");
        write_file(
            &base.join("2026-08"),
            "2026-08-17-001.md",
            "wrong under mtime sort",
        );
        write_file(
            &base.join("2026-07"),
            "2026-12-31-999.md",
            "wrong under global sort",
        );

        // Explicit mtimes, not write order — see `set_mtime`'s doc comment.
        // `-001` (filename-older) is given the LATER mtime, so an
        // mtime-sorting implementation returns it instead of `-002`.
        let now = std::time::SystemTime::now();
        set_mtime(&base.join("2026-08/2026-08-17-002.md"), now);
        set_mtime(
            &base.join("2026-08/2026-08-17-001.md"),
            now + std::time::Duration::from_secs(3600),
        );

        let result = carrier_get_on(root.path(), "acme", "main", &date(2027, 1, 1))
            .unwrap()
            .unwrap();
        assert_eq!(result.date, "2026-08-17");
        assert_eq!(result.sequence, 2);
        assert_eq!(result.body, "correct answer");
        assert_eq!(result.path, "carriers/acme-main/2026-08/2026-08-17-002.md");
    }

    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(mode);
        fs::set_permissions(path, perms).unwrap();
    }

    /// ⛔ Prove that permission bits bite for this process, and fail loudly if
    /// they do not. The test below observes "the older shard was never opened"
    /// by making it unreadable, which root silently bypasses.
    ///
    /// ⛔ **It must not skip**: a skip would be reported as a pass.
    ///
    /// ⚠ Measured by trying, not by a uid check, which misses
    /// `CAP_DAC_OVERRIDE`, mounts without permission enforcement and ACLs.
    fn require_permission_bits_to_be_enforced(scratch: &Path) {
        let probe = scratch.join("permission-probe");
        fs::create_dir_all(&probe).unwrap();
        set_mode(&probe, 0o000);
        let readable = fs::read_dir(&probe).is_ok();
        // Restore and clean up BEFORE asserting: a panic here would
        // otherwise leave a mode-000 directory that `TempDir`'s own cleanup
        // cannot remove.
        set_mode(&probe, 0o700);
        fs::remove_dir_all(&probe).unwrap();

        assert!(
            !readable,
            "APPARATUS DEFECT, NOT A RESULT: a mode-000 directory was readable, so the \
             permission bits do not constrain this process (running as root, or a \
             filesystem/capability that ignores them). The early-stop test below cannot \
             observe anything under those conditions and would pass against a broken \
             implementation. Re-run as a non-root user on a permission-enforcing filesystem."
        );
    }

    /// ⛔ Once a shard yields a candidate, no older shard is opened.
    ///
    /// ⚠ Observed through the ERROR channel: with the shard check in place an
    /// older shard can never outrank a newer one, so the result cannot show
    /// whether it was opened. The older shard is `chmod 000`, so an
    /// implementation without the early stop returns `Err`.
    ///
    /// ⚠ The apparatus is verified first, see
    /// [`require_permission_bits_to_be_enforced`].
    #[test]
    fn get_does_not_open_an_older_shard_once_a_newer_one_yields_a_survivor() {
        let root = tempfile::tempdir().unwrap();
        require_permission_bits_to_be_enforced(root.path());

        let base = root.path().join("carriers/acme-main");
        write_file(
            &base.join("2026-08"),
            "2026-08-17-001.md",
            "the newest shard's answer",
        );
        write_file(
            &base.join("2026-07"),
            "2026-07-01-001.md",
            "reachable only by an implementation that kept going",
        );

        let older = base.join("2026-07");
        set_mode(&older, 0o000);
        let result = carrier_get_on(root.path(), "acme", "main", &date(2026, 8, 17));
        // Restore before asserting, for the same cleanup reason as above.
        set_mode(&older, 0o700);

        match result {
            Ok(Some(carrier)) => {
                assert_eq!(carrier.date, "2026-08-17");
                assert_eq!(carrier.sequence, 1);
                assert_eq!(carrier.body, "the newest shard's answer");
            }
            Ok(None) => panic!("the newest shard held a valid carrier and must have yielded it"),
            Err(e) => panic!(
                "AN OLDER SHARD WAS OPENED — the early stop did not hold. `read_dir` on the \
                 unreadable `2026-07/` returned: {e:?}"
            ),
        }
    }

    /// ⛔ A candidate whose date does not belong to its shard is rejected.
    /// `brain file add` can plant one; `carrier_write` cannot produce one.
    /// Without the check the planted `2026-12-31-999.md` wins within its shard.
    #[test]
    fn get_ignores_a_planted_file_whose_encoded_date_does_not_belong_to_its_own_shard() {
        let root = tempfile::tempdir().unwrap();
        let shard = root.path().join("carriers/acme-main/2026-07");
        write_file(&shard, "2026-07-15-003.md", "the real, genuine carrier");
        // Planted directly (not via `carrier_write`) — sits in July's
        // directory but claims a December date five months in the future,
        // which would win by pure lexical `(date, seq)` comparison if this
        // module trusted a filename's encoded date unconditionally.
        write_file(&shard, "2026-12-31-999.md", "must never be trusted");

        // `today` in 2027 so the plant is past-dated and the shard check, not the
        // future-date one, is what rejects it.
        let result = carrier_get_on(root.path(), "acme", "main", &date(2027, 1, 1))
            .unwrap()
            .unwrap();
        assert_eq!(result.date, "2026-07-15");
        assert_eq!(result.sequence, 3);
        assert_eq!(result.body, "the real, genuine carrier");
    }

    /// The same check on `carrier_list_series`: a plant must not appear in the
    /// series either.
    #[test]
    fn list_series_excludes_a_planted_file_whose_encoded_date_does_not_belong_to_its_own_shard() {
        let root = tempfile::tempdir().unwrap();
        let shard = root.path().join("carriers/acme-main/2026-07");
        write_file(&shard, "2026-07-15-003.md", "genuine");
        write_file(&shard, "2026-12-31-999.md", "planted");

        // 2027 today — same reason as the `get` case above.
        let entries =
            carrier_list_series_on(root.path(), "acme", "main", &date(2027, 1, 1)).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].date, "2026-07-15");
    }

    // ------------------------------------------------------------------
    // Symlinks and future dates. Plants are made directly on the filesystem,
    // because the exploit is a file this module did not author.
    // ------------------------------------------------------------------

    /// A symlink named with a higher sequence than the genuine carrier must not
    /// be followed (`Path::is_file()` would follow it).
    #[test]
    fn get_ignores_a_symlinked_carrier_and_returns_the_genuine_file() {
        let root = tempfile::tempdir().unwrap();
        let shard = root.path().join("carriers/acme-main/2026-08");
        write_file(&shard, "2026-08-17-001.md", "the real, genuine carrier");

        // Target deliberately OUTSIDE the carrier store — following the link
        // is what makes arbitrary file content reachable, so the assertion
        // below distinguishes "rejected the link" from "read the link".
        let outside = root.path().join("outside.md");
        fs::write(&outside, "content reached only by following a symlink").unwrap();
        std::os::unix::fs::symlink(&outside, shard.join("2026-08-17-002.md")).unwrap();

        let result = carrier_get_on(root.path(), "acme", "main", &date(2026, 8, 17))
            .unwrap()
            .unwrap();
        assert_eq!(result.sequence, 1);
        assert_eq!(result.body, "the real, genuine carrier");
        assert_eq!(result.path, "carriers/acme-main/2026-08/2026-08-17-001.md");
    }

    /// The same guard on the other read surface — a symlink must not appear
    /// in the harvest series either, not merely lose `get`'s single-answer
    /// selection. `carrier_list_series` keeps its own `read_dir` loop rather
    /// than calling `newest_in_shard`, so this is a genuinely separate code
    /// path, not a restatement of the test above.
    #[test]
    fn list_series_excludes_a_symlinked_carrier() {
        let root = tempfile::tempdir().unwrap();
        let shard = root.path().join("carriers/acme-main/2026-08");
        write_file(&shard, "2026-08-17-001.md", "genuine");

        let outside = root.path().join("outside.md");
        fs::write(&outside, "reached only by following a symlink").unwrap();
        std::os::unix::fs::symlink(&outside, shard.join("2026-08-17-002.md")).unwrap();

        let entries =
            carrier_list_series_on(root.path(), "acme", "main", &date(2026, 8, 17)).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].sequence, 1);
        assert_eq!(
            entries[0].path,
            "carriers/acme-main/2026-08/2026-08-17-001.md"
        );
    }

    /// A future-dated plant that agrees with its own shard is rejected, and
    /// with the newest shard then yielding nothing the walk continues to
    /// `2026-08` instead of returning `None`.
    #[test]
    fn get_rejects_a_future_dated_plant_and_keeps_descending_to_the_older_genuine_shard() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("carriers/acme-main");
        write_file(
            &base.join("2026-08"),
            "2026-08-17-001.md",
            "the real, genuine carrier",
        );
        write_file(
            &base.join("2026-09"),
            "2026-09-01-999.md",
            "must never be trusted",
        );

        let result = carrier_get_on(root.path(), "acme", "main", &date(2026, 8, 17))
            .unwrap()
            .unwrap();
        assert_eq!(result.date, "2026-08-17");
        assert_eq!(result.sequence, 1);
        assert_eq!(result.body, "the real, genuine carrier");
        assert_eq!(result.path, "carriers/acme-main/2026-08/2026-08-17-001.md");
    }

    /// The same check on `carrier_list_series`.
    #[test]
    fn list_series_excludes_a_future_dated_plant() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("carriers/acme-main");
        write_file(&base.join("2026-08"), "2026-08-17-001.md", "genuine");
        write_file(&base.join("2026-09"), "2026-09-01-999.md", "planted");

        let entries =
            carrier_list_series_on(root.path(), "acme", "main", &date(2026, 8, 17)).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].date, "2026-08-17");
    }

    /// STRICTLY after today is rejected, today is not: an on-or-after comparison
    /// would hide a carrier written minutes ago.
    #[test]
    fn get_returns_a_carrier_stamped_with_todays_own_date() {
        let root = tempfile::tempdir().unwrap();
        write_file(
            &root.path().join("carriers/acme-main/2026-08"),
            "2026-08-17-001.md",
            "written today",
        );

        let result = carrier_get_on(root.path(), "acme", "main", &date(2026, 8, 17))
            .unwrap()
            .unwrap();
        assert_eq!(result.body, "written today");
    }

    /// `2026-09` is a link to a directory holding a carrier that passes every
    /// entry check (regular, past-dated, agreeing with the shard name). Only a
    /// check on the directory can refuse it. No symlinked file and no future date
    /// here, so no other check can mask this one.
    fn seed_symlinked_shard(root: &Path) {
        let base = root.join("carriers/acme-main");
        write_file(
            &base.join("2026-08"),
            "2026-08-17-001.md",
            "the real, genuine carrier",
        );

        let outside = root.join("elsewhere");
        write_file(
            &outside,
            "2026-09-01-001.md",
            "PLANTED VIA A SYMLINKED SHARD",
        );
        std::os::unix::fs::symlink(&outside, base.join("2026-09")).unwrap();
    }

    /// `carriers/<repo>-<name>` is a symlink to another tree whose contents are
    /// all genuine: only a check on that directory itself can refuse it.
    fn seed_symlinked_root_dir(root: &Path) {
        let outside = root.join("elsewhere");
        write_file(
            &outside.join("2026-08"),
            "2026-08-17-001.md",
            "PLANTED VIA A SYMLINKED ROOT DIRECTORY",
        );
        fs::create_dir_all(root.join("carriers")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("carriers/acme-main")).unwrap();
    }

    /// One level higher: `carriers/` is the symlink, so the lie is in the path's
    /// interior and a check on the final component cannot see it.
    fn seed_symlinked_carriers_dir(root: &Path) {
        let outside = root.join("elsewhere");
        write_file(
            &outside.join("acme-main/2026-08"),
            "2026-08-17-001.md",
            "PLANTED VIA A SYMLINKED CARRIERS DIRECTORY",
        );
        std::os::unix::fs::symlink(&outside, root.join("carriers")).unwrap();
    }

    #[test]
    fn get_ignores_a_symlinked_root_directory() {
        let root = tempfile::tempdir().unwrap();
        seed_symlinked_root_dir(root.path());

        let result = carrier_get_on(root.path(), "acme", "main", &date(2026, 8, 17)).unwrap();
        assert!(
            result.is_none(),
            "a symlinked carrier-root directory must yield NO carrier, got: {result:?}"
        );
    }

    #[test]
    fn list_series_excludes_a_symlinked_root_directory() {
        let root = tempfile::tempdir().unwrap();
        seed_symlinked_root_dir(root.path());

        let entries =
            carrier_list_series_on(root.path(), "acme", "main", &date(2026, 8, 17)).unwrap();
        assert!(entries.is_empty(), "got: {entries:?}");
    }

    #[test]
    fn get_ignores_a_symlinked_carriers_directory() {
        let root = tempfile::tempdir().unwrap();
        seed_symlinked_carriers_dir(root.path());

        let result = carrier_get_on(root.path(), "acme", "main", &date(2026, 8, 17)).unwrap();
        assert!(
            result.is_none(),
            "a symlinked `carriers/` directory must yield NO carrier, got: {result:?}"
        );
    }

    #[test]
    fn list_series_excludes_a_symlinked_carriers_directory() {
        let root = tempfile::tempdir().unwrap();
        seed_symlinked_carriers_dir(root.path());

        let entries =
            carrier_list_series_on(root.path(), "acme", "main", &date(2026, 8, 17)).unwrap();
        assert!(entries.is_empty(), "got: {entries:?}");
    }

    /// A future plant in the SAME month. Without it the suite could not tell
    /// "rejects a future date" from "rejects a future shard".
    #[test]
    fn get_rejects_a_future_dated_plant_inside_the_current_shard() {
        let root = tempfile::tempdir().unwrap();
        let shard = root.path().join("carriers/acme-main/2026-08");
        write_file(&shard, "2026-08-17-001.md", "the real, genuine carrier");
        write_file(&shard, "2026-08-31-999.md", "must never be trusted");

        let result = carrier_get_on(root.path(), "acme", "main", &date(2026, 8, 17))
            .unwrap()
            .unwrap();
        assert_eq!(result.date, "2026-08-17");
        assert_eq!(result.sequence, 1);
        assert_eq!(result.body, "the real, genuine carrier");
    }

    /// A symlinked shard that sorts newest is refused, and the walk continues to
    /// `2026-08` instead of concluding the root has no carriers.
    #[test]
    fn get_ignores_a_symlinked_shard_directory_and_keeps_descending() {
        let root = tempfile::tempdir().unwrap();
        seed_symlinked_shard(root.path());

        let result = carrier_get_on(root.path(), "acme", "main", &date(2026, 9, 15))
            .unwrap()
            .unwrap();
        assert_eq!(result.date, "2026-08-17");
        assert_eq!(result.sequence, 1);
        assert_eq!(result.body, "the real, genuine carrier");
        assert_eq!(result.path, "carriers/acme-main/2026-08/2026-08-17-001.md");
    }

    /// The same check on the list surface, through the shared [`subdirs`] call.
    #[test]
    fn list_series_excludes_a_symlinked_shard_directory() {
        let root = tempfile::tempdir().unwrap();
        seed_symlinked_shard(root.path());

        let entries =
            carrier_list_series_on(root.path(), "acme", "main", &date(2026, 9, 15)).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].date, "2026-08-17");
        assert_eq!(
            entries[0].path,
            "carriers/acme-main/2026-08/2026-08-17-001.md"
        );
    }

    #[test]
    fn get_on_a_root_with_no_carriers_directory_returns_none_not_an_error() {
        let root = tempfile::tempdir().unwrap();
        let result = carrier_get(root.path(), "acme", "main").unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn get_on_a_root_whose_directory_exists_but_holds_no_shards_returns_none() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("carriers/acme-main")).unwrap();
        let result = carrier_get(root.path(), "acme", "main").unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn get_within_one_shard_picks_the_highest_sequence_for_the_latest_date() {
        let root = tempfile::tempdir().unwrap();
        let shard = root.path().join("carriers/acme-main/2026-08");
        write_file(&shard, "2026-08-01-005.md", "old date, high seq");
        write_file(&shard, "2026-08-17-001.md", "newest date");

        let result = carrier_get(root.path(), "acme", "main").unwrap().unwrap();
        assert_eq!(result.date, "2026-08-17");
        assert_eq!(result.sequence, 1);
    }

    #[test]
    fn get_ignores_unparseable_files_in_an_otherwise_populated_shard() {
        let root = tempfile::tempdir().unwrap();
        let shard = root.path().join("carriers/acme-main/2026-08");
        write_file(&shard, "README.md", "not a carrier");
        write_file(&shard, "2026-08-17-001.md", "the real one");

        let result = carrier_get(root.path(), "acme", "main").unwrap().unwrap();
        assert_eq!(result.sequence, 1);
    }

    // ------------------------------------------------------------------
    // carrier_list_series
    // ------------------------------------------------------------------

    #[test]
    fn list_series_returns_every_carrier_oldest_first() {
        let root = tempfile::tempdir().unwrap();
        write_file(
            &root.path().join("carriers/acme-main/2026-08"),
            "2026-08-17-002.md",
            "b",
        );
        write_file(
            &root.path().join("carriers/acme-main/2026-08"),
            "2026-08-17-001.md",
            "a",
        );
        write_file(
            &root.path().join("carriers/acme-main/2026-07"),
            "2026-07-01-001.md",
            "oldest",
        );

        let entries = carrier_list_series(root.path(), "acme", "main").unwrap();
        let seqs: Vec<(String, u32)> = entries
            .iter()
            .map(|e| (e.date.clone(), e.sequence))
            .collect();
        assert_eq!(
            seqs,
            vec![
                ("2026-07-01".to_string(), 1),
                ("2026-08-17".to_string(), 1),
                ("2026-08-17".to_string(), 2),
            ]
        );
    }

    #[test]
    fn list_series_on_a_root_with_no_carriers_directory_is_empty() {
        let root = tempfile::tempdir().unwrap();
        let entries = carrier_list_series(root.path(), "acme", "main").unwrap();
        assert!(entries.is_empty());
    }

    // ------------------------------------------------------------------
    // carrier_write_on (the CLI-level independence test is in
    // cmd/brain/tests/integration/carrier_test.rs)
    // ------------------------------------------------------------------

    fn migrated_db() -> Database {
        let db = Database::in_memory().unwrap();
        crate::schema_test::create_tables(&db, &["brain_file_transactions"]);
        db
    }

    fn init_repo(dir: &Path) {
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .current_dir(dir)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "commit.gpgsign", "false"]);
        fs::write(dir.join("README.md"), "seed\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "seed"]);
    }

    /// The `_on` cores build paths from the date string they are handed, so a
    /// well-formed `YYYY-MM-DD` yields exactly its `YYYY-MM` prefix as the
    /// shard, and anything else is a `ConstraintViolation` — never a path.
    #[test]
    fn shard_of_date_accepts_only_well_formed_dates() {
        for (y, m, d) in [(2026, 8, 17), (2027, 1, 1), (1999, 12, 31), (2026, 2, 28)] {
            let full = date(y, m, d);
            assert_eq!(shard_of_date(&full).unwrap(), format!("{y:04}-{m:02}"));
        }
        for bad in [
            "",
            "2026-8-17",
            "2026-08-1",
            "2026-08-170",
            "../../etc/x",
            "2026/08/17",
            "2026-08-1x",
            "２０２６-08-17",
            "2026-08-17\n",
            // Mixed separators: right length and digits, wrong dash position.
            "2026/08-17",
            "2026-08/17",
            "2026.08-17",
            // Month / day outside 01-12 / 01-31 (shape alone would pass these).
            "2026-13-01",
            "2026-00-10",
            "2026-01-00",
            "2026-01-32",
            "9999-99-99",
            // Digit positions: pinned by shape, not by the month/day parse
            // ("+8" parses as 8) nor by length or the dash arm.
            "../.-08-17",
            "20x6-08-17",
            "2026-+8-17",
        ] {
            assert!(
                matches!(
                    shard_of_date(bad),
                    Err(BrainError::ConstraintViolation { .. })
                ),
                "{bad:?} must be rejected"
            );
        }
    }

    /// The readers refuse a malformed `today` at their boundary, exactly as
    /// the writer does (`ConstraintViolation`), not by happening to compare
    /// it lexically. "9999-99-99x" is the wrong length; "+10000-01-01" is
    /// what the seam emits for a year past 9999.
    #[test]
    fn get_on_rejects_a_malformed_today() {
        let root = tempfile::tempdir().unwrap();
        for bad in ["9999-99-99x", "+10000-01-01"] {
            assert!(
                matches!(
                    carrier_get_on(root.path(), "acme", "main", bad),
                    Err(BrainError::ConstraintViolation { .. })
                ),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn list_series_on_rejects_a_malformed_today() {
        let root = tempfile::tempdir().unwrap();
        for bad in ["9999-99-99x", "+10000-01-01"] {
            assert!(
                matches!(
                    carrier_list_series_on(root.path(), "acme", "main", bad),
                    Err(BrainError::ConstraintViolation { .. })
                ),
                "{bad:?} must be rejected"
            );
        }
    }

    /// The shared predicate is shape only: the filename reader accepts a month
    /// and day outside the calendar.
    #[test]
    fn parse_carrier_filename_stays_shape_only() {
        assert_eq!(
            parse_carrier_filename("2026-13-45-007.md"),
            Some(("2026-13-45".to_string(), 7))
        );
        assert_eq!(parse_carrier_filename("2026/08-17-001.md"), None);
        assert_eq!(parse_carrier_filename("20x6-08-17-001.md"), None);
    }

    fn date(y: i32, m: u32, d: u32) -> String {
        format!("{y:04}-{m:02}-{d:02}")
    }

    /// Commit whatever is currently on disk in `dir` to its checked-out
    /// branch — needed when a test plants a file directly on the
    /// filesystem (bypassing `carrier_write_on`) and then expects
    /// `file_tx::begin`'s freshly-cut worktree to see it: `git worktree add
    /// -B <branch> <path> <start_point>` checks out COMMITTED history, so
    /// an uncommitted file in `dir`'s own working tree is invisible to it.
    fn run_git_add_commit(dir: &Path) {
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .current_dir(dir)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "plant"]);
    }

    #[test]
    fn write_stamps_the_injected_date_and_starts_at_sequence_one() {
        let brain_dir = tempfile::tempdir().unwrap();
        let brain_root = brain_dir.path().canonicalize().unwrap();
        init_repo(&brain_root);
        let db = migrated_db();

        let report = carrier_write_on(
            &db,
            &brain_root,
            1,
            "acme",
            "main",
            "hello carrier",
            "cwd",
            &date(2026, 8, 17),
        )
        .unwrap();

        assert_eq!(report.path, "carriers/acme-main/2026-08/2026-08-17-001.md");
        assert!(report.committed);
        assert_eq!(report.resolved_by, "cwd");
        assert_eq!(
            fs::read_to_string(brain_root.join(&report.path)).unwrap(),
            "hello carrier"
        );
    }

    #[test]
    fn write_never_overwrites_a_second_carrier_the_same_day_gets_002() {
        let brain_dir = tempfile::tempdir().unwrap();
        let brain_root = brain_dir.path().canonicalize().unwrap();
        init_repo(&brain_root);
        let db = migrated_db();

        let first = carrier_write_on(
            &db,
            &brain_root,
            1,
            "acme",
            "main",
            "one",
            "cwd",
            &date(2026, 8, 17),
        )
        .unwrap();
        let second = carrier_write_on(
            &db,
            &brain_root,
            1,
            "acme",
            "main",
            "two",
            "cwd",
            &date(2026, 8, 17),
        )
        .unwrap();

        assert_eq!(first.path, "carriers/acme-main/2026-08/2026-08-17-001.md");
        assert_eq!(second.path, "carriers/acme-main/2026-08/2026-08-17-002.md");
        assert_eq!(
            fs::read_to_string(brain_root.join(&first.path)).unwrap(),
            "one"
        );
        assert_eq!(
            fs::read_to_string(brain_root.join(&second.path)).unwrap(),
            "two"
        );
    }

    #[test]
    fn write_on_a_later_date_lands_in_a_new_shard_starting_at_sequence_one() {
        let brain_dir = tempfile::tempdir().unwrap();
        let brain_root = brain_dir.path().canonicalize().unwrap();
        init_repo(&brain_root);
        let db = migrated_db();

        carrier_write_on(
            &db,
            &brain_root,
            1,
            "acme",
            "main",
            "aug",
            "cwd",
            &date(2026, 8, 31),
        )
        .unwrap();
        let sept = carrier_write_on(
            &db,
            &brain_root,
            1,
            "acme",
            "main",
            "sept",
            "cwd",
            &date(2026, 9, 1),
        )
        .unwrap();

        assert_eq!(sept.path, "carriers/acme-main/2026-09/2026-09-01-001.md");
    }

    /// `next_sequence` saturates, never wraps or panics, when a planted file
    /// claims the maximal sequence for a date.
    #[test]
    fn next_sequence_saturates_instead_of_overflowing() {
        let root = tempfile::tempdir().unwrap();
        let shard = root.path().join("2026-08");
        write_file(&shard, &format!("2026-08-17-{}.md", u32::MAX), "planted");

        let seq = next_sequence(&shard, "2026-08-17").unwrap();
        assert_eq!(
            seq,
            u32::MAX,
            "must saturate at u32::MAX, not panic (debug) or wrap to 0 (release)"
        );
    }

    /// The end-to-end consequence of saturation: a SECOND write against a
    /// date already holding the maximal sequence fails LOUDLY
    /// (`file_tx::add`'s `AlreadyExists`, since the saturated "next"
    /// sequence collides with what is already there) rather than silently
    /// producing a `-000.md` that sorts before every real carrier and is
    /// invisible to `get` forever (the wrap-to-zero failure this guards
    /// against).
    #[test]
    fn write_against_an_already_maximal_sequence_fails_loudly_not_silently() {
        let brain_dir = tempfile::tempdir().unwrap();
        let brain_root = brain_dir.path().canonicalize().unwrap();
        init_repo(&brain_root);
        let db = migrated_db();

        write_file(
            &brain_root.join("carriers/acme-main/2026-08"),
            &format!("2026-08-17-{}.md", u32::MAX),
            "planted, already at the ceiling",
        );
        run_git_add_commit(&brain_root);

        let result = carrier_write_on(
            &db,
            &brain_root,
            1,
            "acme",
            "main",
            "x",
            "cwd",
            &date(2026, 8, 17),
        );
        assert!(
            matches!(result, Err(BrainError::AlreadyExists { .. })),
            "got: {result:?}"
        );
    }

    #[test]
    fn write_and_get_round_trip() {
        let brain_dir = tempfile::tempdir().unwrap();
        let brain_root = brain_dir.path().canonicalize().unwrap();
        init_repo(&brain_root);
        let db = migrated_db();

        carrier_write_on(
            &db,
            &brain_root,
            1,
            "acme",
            "main",
            "round trip body",
            "cwd",
            &date(2026, 8, 17),
        )
        .unwrap();

        let got = carrier_get(&brain_root, "acme", "main").unwrap().unwrap();
        assert_eq!(got.body, "round trip body");
        assert_eq!(got.sequence, 1);
    }

    #[test]
    fn write_rejects_an_unsafe_name_before_touching_file_tx() {
        let brain_dir = tempfile::tempdir().unwrap();
        let brain_root = brain_dir.path().canonicalize().unwrap();
        init_repo(&brain_root);
        let db = migrated_db();

        let result = carrier_write_on(
            &db,
            &brain_root,
            1,
            "acme",
            "../evil",
            "x",
            "cwd",
            &date(2026, 8, 17),
        );
        assert!(matches!(
            result,
            Err(BrainError::InvalidCarrierRootComponent { .. })
        ));
        // No transaction row should have been created — validation runs
        // before `file_tx::begin`.
        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM brain_file_transactions", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
    }

    /// `carrier_write_on`'s doc: a malformed `today` is a `ConstraintViolation`
    /// returned before any transaction opens (the date builds the shard and
    /// filename, so it is validated before `file_tx::begin`).
    #[test]
    fn write_rejects_a_malformed_today_before_touching_file_tx() {
        let brain_dir = tempfile::tempdir().unwrap();
        let brain_root = brain_dir.path().canonicalize().unwrap();
        init_repo(&brain_root);
        let db = migrated_db();

        for bad in ["9999-99-99x", "2026-13-01"] {
            let result = carrier_write_on(&db, &brain_root, 1, "acme", "main", "x", "cwd", bad);
            assert!(
                matches!(result, Err(BrainError::ConstraintViolation { .. })),
                "{bad:?} must be rejected, got {result:?}"
            );
        }
        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM brain_file_transactions", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
    }
}
