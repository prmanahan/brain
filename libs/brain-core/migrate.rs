//! `brain migrate`: where the next schema change (version 32) goes.
//!
//! No change is pending, so it applies nothing. A database that is not current is refused: there
//! is no upgrade path from anything older than [`crate::init::SCHEMA_VERSION`].

use crate::error::BrainError;
use serde::Serialize;

/// What `brain migrate` reports.
#[derive(Debug, Serialize)]
pub struct MigrateReport {
    /// Always `current`, spelled as `init` spells it: any other database is an error.
    pub outcome: &'static str,
    /// The highest version in the database's ledger.
    pub schema_version: i64,
    /// Whether this run changed the database.
    pub applied: bool,
}

/// Report on the database at `path` (`source` names where the path came from, as in
/// [`crate::db::Database::open_existing`]). Writes nothing: it never opens the database for
/// writing, so not even the journal mode changes.
///
/// # Errors
///
/// `DATABASE_NOT_FOUND` for a missing path, `INIT_BEHIND` for an older brain database,
/// `INIT_REFUSED` for a file that is not a brain database or cannot be read, and `CONFIG_ERROR`
/// for an empty path.
pub fn run_migrate(path: &str, source: &str) -> Result<MigrateReport, BrainError> {
    let resolved = crate::db::locate(path, source)?;
    let schema_version = crate::init::require_current(&resolved)?;
    Ok(MigrateReport {
        outcome: crate::init::Outcome::Current.as_str(),
        schema_version,
        applied: false,
    })
}
