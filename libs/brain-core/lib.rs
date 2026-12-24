// Lint exemptions: the crate is held to the workspace's strict clippy set except
// for the lints below, which still fire here.
//
// ⭐ These are `expect`, not `allow`, on purpose: `expect` reports
// `unfulfilled_lint_expectation` once its lint stops firing anywhere in the
// crate, so each exemption removes itself when its last instance is fixed.
// ⛔ Do not change them to `#[allow]`: that loses this and trips
// `allow_attributes`.
//
// ⚠ They live here because Cargo cannot express them: `[lints] workspace = true`
// and a crate-level `[lints.clippy]` table together are a manifest parse error.
#![expect(
    clippy::allow_attributes,
    clippy::allow_attributes_without_reason,
    clippy::indexing_slicing,
    clippy::let_underscore_must_use,
    clippy::map_err_ignore,
    clippy::string_slice,
    clippy::unwrap_in_result,
    clippy::unwrap_used,
    reason = "allowed crate-wide: code here still indexes, slices, unwraps, and discards must-use results and mapped errors"
)]
// ⚠ The lints below fire only in `#[cfg(test)]` modules, so they are gated on
// `cfg(test)`: an unconditional `expect` would be unfulfilled in the plain
// library build and fail under `-D warnings`.
// R-18's `disallowed-methods` (clippy.toml) bans the raw rusqlite opens in
// production code; this crate's test modules open fixture databases freely.
#![cfg_attr(
    test,
    expect(
        clippy::disallowed_methods,
        reason = "test fixtures open databases directly; production sites carry their own expect (R-18)"
    )
)]
#![cfg_attr(
    test,
    expect(
        clippy::assertions_on_result_states,
        clippy::undocumented_unsafe_blocks,
        reason = "allowed in test builds: tests assert on `is_ok`/`is_err` and use `unsafe` blocks without a SAFETY comment"
    )
)]

pub mod activity;
pub mod carrier_file;
pub mod carrier_root;
pub mod carrier_session_binding;
pub mod cwd_resolve;
pub mod db;
pub mod error;
pub mod file_tx;
pub mod group;
pub mod init;
pub mod migrate;
pub mod project;
pub mod repos;
pub mod search;
pub mod task;
pub mod types;

#[cfg(test)]
mod schema_test;
