//! The single merged integration-test binary for `brain`.
//!
//! Every `*_test.rs` module here runs in ONE process, so a test must not mutate
//! process-global state (env vars, cwd, panic hook, `process::exit`, mutable or
//! lazily-initialised statics). `scripts/check-test-process-globals.py` fails
//! `just ci` when one does; such a test belongs in its own `tests/<name>.rs`
//! binary instead.
// R-18's `disallowed-methods` (clippy.toml) bans the raw rusqlite opens in production code. These
// tests build fixture databases directly, by design: the binary under test never does.
#![expect(
    clippy::disallowed_methods,
    reason = "test fixtures open databases directly; the lint guards production code (R-18)"
)]
mod activity_test;
mod ais_test;
mod carrier_date_seam_test;
mod carrier_date_zone_pair_test;
mod carrier_test;
mod common;
mod compact_default_write_acks_test;
mod db_path_resolution_test;
mod file_root_resolution_test;
mod file_tx_test;
mod help_tree_pin_test;
mod init_classify_test;
mod init_seam_test;
mod init_test;
mod migrate_test;
mod project_test;
mod repo_test;
mod search_test;
mod spawn_helper_test;
mod status_3_test;
mod task_group_pin_test;
mod task_list_group_test;
mod task_test;
