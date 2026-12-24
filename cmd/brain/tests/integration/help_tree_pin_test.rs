//! Snapshot of the help tree: every command and the flags each one takes.
//!
//! The snapshot is `cmd/brain/tests/fixtures/help_snapshot.tsv`, one `path<TAB>flags` row per
//! node of the tree (`brain` is the root). This test walks the built binary's help tree and
//! asserts it equals the snapshot, so a command or flag that appears or disappears fails it
//! (R-24). Edit the snapshot in the same change as the command line. It drives only
//! `brain --db <absent> <path> --help`; the absent database path makes a run that ever stopped
//! short-circuiting on `--help` fail closed rather than open a real database.
//!
//! Walk rule: under `Commands:`, the first token of each line indented by exactly two spaces,
//! `help` excluded. Under `Options:`, the first `--` token on each line whose first non-blank
//! character is `-`, cut at `=` or `<`.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test helper functions outside #[test] itself; root clippy.toml's \
              allow-*-in-tests carve-outs don't reach them"
)]

use super::common::brain_command;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const SNAPSHOT: &str = include_str!("../fixtures/help_snapshot.tsv");

fn help_page(dir: &Path, path: &[&str]) -> Vec<String> {
    let absent_db = dir.join("absent.db");
    let mut args: Vec<&str> = vec!["--db", absent_db.to_str().unwrap()];
    args.extend_from_slice(path);
    args.push("--help");
    let out = brain_command()
        .env_remove("BRAIN_DB_PATH")
        .env_remove("BRAIN_DOCS_ROOT")
        .env("HOME", dir)
        .args(&args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "`brain {}` must exit 0, got {:?}",
        args.join(" "),
        out.status.code()
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Lines under `heading:` up to the next heading (a non-indented line ending in `:`).
fn section(lines: &[String], heading: &str) -> Vec<String> {
    let mut body = Vec::new();
    let mut inside = false;
    for line in lines {
        if line.trim_end() == format!("{heading}:") {
            inside = true;
            continue;
        }
        if inside
            && !line.is_empty()
            && !line.starts_with(char::is_whitespace)
            && line.trim_end().ends_with(':')
        {
            break;
        }
        if inside {
            body.push(line.clone());
        }
    }
    body
}

fn subcommands(lines: &[String]) -> Vec<String> {
    section(lines, "Commands")
        .iter()
        .filter(|l| l.starts_with("  ") && !l.starts_with("   "))
        .filter_map(|l| l.split_whitespace().next())
        .filter(|n| *n != "help")
        .map(str::to_string)
        .collect()
}

fn flags(lines: &[String]) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for line in section(lines, "Options") {
        let stripped = line.trim_start();
        if !stripped.starts_with('-') {
            continue;
        }
        let spaced = stripped.replace(',', " ");
        if let Some(tok) = spaced.split_whitespace().find(|t| t.starts_with("--")) {
            let tok = tok.split('=').next().unwrap();
            let tok = tok.split('<').next().unwrap();
            found.insert(tok.to_string());
        }
    }
    found
}

fn walk(dir: &Path, path: &[&str], rows: &mut BTreeMap<String, BTreeSet<String>>) {
    let lines = help_page(dir, path);
    let key = if path.is_empty() {
        "brain".to_string()
    } else {
        path.join(" ")
    };
    rows.insert(key, flags(&lines));
    for name in &subcommands(&lines) {
        let mut next: Vec<&str> = path.to_vec();
        next.push(name);
        walk(dir, &next, rows);
    }
}

fn snapshot_rows() -> BTreeMap<String, BTreeSet<String>> {
    SNAPSHOT
        .lines()
        .map(|l| {
            let (path, fl) = l
                .split_once('\t')
                .expect("snapshot row is `path<TAB>flags`");
            (
                path.to_string(),
                fl.split_whitespace().map(str::to_string).collect(),
            )
        })
        .collect()
}

// R-24: Given the committed help snapshot, When the built binary's help tree is walked from the
// root, Then the set of commands and every command's flag set equal the snapshot.
#[test]
fn help_tree_equals_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let mut walked = BTreeMap::new();
    walk(dir.path(), &[], &mut walked);
    let expected = snapshot_rows();
    let edit = "; if the change is meant, edit fixtures/help_snapshot.tsv in the same change";
    assert_eq!(
        walked.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>(),
        "the set of commands differs from the snapshot{edit}"
    );
    assert_eq!(
        &walked, &expected,
        "a command's flag set differs from the snapshot{edit}"
    );
}
