// Fixture helpers sit outside `#[test]` bodies, so clippy.toml's allow-unwrap-in-tests does not
// reach them; a broken fixture should panic at setup (same carve-out as `init_test.rs`).
#![expect(
    clippy::unwrap_used,
    reason = "fixture helpers outside #[test] bodies aren't covered by clippy.toml's allow-*-in-tests"
)]

//! The acceptance invocation set, AIS-1 to AIS-31, run in order against a database `brain init`
//! just created, under fixture state FX-1 (spec R-26 and `## Acceptance
//! invocation set`). AIS-31 (`migrate`) is asserted last.
//!
//! Each row's argv is the table's text, with `G`, `<P>`, `<T1>`, `<T2>`, `<SESSION>` and
//! `<FILE ..>` substituted; "contains" and "not contains" are asserted exactly as rows state them.
//! HOME, D and G are temporary, and the test process's environment is not touched: variables are
//! set on each child only.

use super::common::brain_command;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A session id the session-id rule accepts (non-empty, no `/`, no `..`, no whitespace).
const SESSION: &str = "ais-session-1";

struct Fx {
    home: PathBuf,
    /// The git repository G: the working directory for every row.
    g: PathBuf,
    /// The git repository D that `[file].root` names.
    d: PathBuf,
    inputs: PathBuf,
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

use super::common::fixture_git as git;

/// A repository with one commit on `main` and a repository-local identity. `fixture_git` gives
/// git an empty HOME and no global or system configuration, so no host identity can reach it.
fn repo_with_one_commit(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.name", "ais"]);
    git(dir, &["config", "user.email", "ais@example.invalid"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("seed.txt"), "seed\n").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "seed"]);
}

fn brain(fx: &Fx, argv: &[String]) -> Out {
    // brain runs git inside D: no host git configuration may reach it either.
    let out = brain_command()
        .env_remove("BRAIN_DB_PATH")
        .env_remove("BRAIN_DOCS_ROOT")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env_remove("GIT_CONFIG_SYSTEM")
        .env_remove("GIT_CONFIG_NOSYSTEM")
        .env("HOME", &fx.home)
        .env("CLAUDE_CODE_SESSION_ID", SESSION)
        .current_dir(&fx.g)
        .timeout(Duration::from_secs(120))
        .args(argv)
        .output()
        .unwrap();
    Out {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8(out.stdout).unwrap(),
        stderr: String::from_utf8(out.stderr).unwrap(),
    }
}

/// The value of the compact record line `key: value` (the `project_id` / `task_id` lines).
fn record_value(stdout: &str, key: &str) -> String {
    let prefix = format!("{key}:");
    stdout
        .lines()
        .find_map(|l| l.strip_prefix(&prefix))
        .map(|v| v.trim().to_string())
        .unwrap_or_default()
}

/// Per-row state: ids printed by earlier rows.
#[derive(Default)]
struct Ids {
    p: String,
    t1: String,
    t2: String,
}

/// The row's argv: the table's text split on spaces, each placeholder substituted.
fn row_argv(fx: &Fx, ids: &Ids, table_text: &str) -> Vec<String> {
    table_text
        .split(' ')
        .map(|tok| match tok {
            "G" => fx.g.display().to_string(),
            "<P>" => ids.p.clone(),
            "<T1>" => ids.t1.clone(),
            "<T2>" => ids.t2.clone(),
            "<CLAUDE_CODE_SESSION_ID>" => SESSION.to_string(),
            f if f.starts_with("<FILE:") => {
                let text = f.trim_start_matches("<FILE:").trim_end_matches('>');
                let path = fx.inputs.join(format!("{text}.txt"));
                std::fs::write(&path, format!("{text}\n")).unwrap();
                path.display().to_string()
            }
            other => other.to_string(),
        })
        .collect()
}

fn files_in_main(repo: &Path) -> Vec<String> {
    git(repo, &["ls-tree", "-r", "--name-only", "main"])
        .lines()
        .filter(|l| *l != "seed.txt")
        .map(str::to_string)
        .collect()
}

// R-26: AIS-1 to AIS-31 return their exit status and the observable each row names, in order.
#[test]
fn ais_1_to_31_run_in_order_against_a_database_init_created() {
    // Given FX-1: a temporary HOME with `brain.toml`, repositories D and G, a valid session id
    let root_dir = tempfile::tempdir().unwrap();
    // Canonical: `project resolve` canonicalizes the working directory, and macOS's temporary
    // directory sits behind a symlink, so a registered path must already be the real one.
    let root = std::fs::canonicalize(root_dir.path()).unwrap();
    let home = root.join("home");
    let g = home.join("G");
    let d = root.join("D");
    let dbdir = root.join("dbdir");
    let inputs = root.join("inputs");
    for p in [&dbdir, &inputs, &home.join(".config/puck")] {
        std::fs::create_dir_all(p).unwrap();
    }
    repo_with_one_commit(&g);
    repo_with_one_commit(&d);
    let db = dbdir.join("brain.db");
    std::fs::write(
        home.join(".config/puck/brain.toml"),
        format!(
            "[database]\npath = \"{}\"\n[file]\nroot = \"{}\"\n",
            db.display(),
            d.display()
        ),
    )
    .unwrap();
    let fx = Fx { home, g, d, inputs };
    // And `brain init` has exited 0 with outcome `created`
    let init = brain(&fx, &["--json".to_string(), "init".to_string()]);
    assert_eq!(init.code, 0, "init: {}", init.stderr);
    let created: serde_json::Value = serde_json::from_str(&init.stdout).unwrap();
    assert_eq!(created["outcome"], "created");

    let mut ids = Ids::default();
    // When each row runs in order, then it returns its exit status and the observable it names.
    // `run` asserts exit 0 and returns stdout; `contains` and `absent` are the rows' checks.
    let run = |ids: &Ids, row: &str, table_text: &str| -> String {
        let argv = row_argv(&fx, ids, table_text);
        let r = brain(&fx, &argv);
        assert_eq!(
            r.code, 0,
            "{row}: `{table_text}` stdout: {} stderr: {}",
            r.stdout, r.stderr
        );
        r.stdout
    };
    let contains = |row: &str, out: &str, needle: &str| {
        assert!(
            out.contains(needle),
            "{row}: stdout lacks {needle:?}: {out}"
        );
    };

    // AIS-1
    let out = run(&ids, "AIS-1", "project create --name ais-proj --path G");
    ids.p = record_value(&out, "project_id");
    assert!(!ids.p.is_empty(), "AIS-1: no project_id line: {out}");
    // AIS-2
    let out = run(
        &ids,
        "AIS-2",
        "repo add --name ais-repo --path G --project <P>",
    );
    assert!(!record_value(&out, "repo_id").is_empty(), "AIS-2: {out}");
    // AIS-3
    let out = run(&ids, "AIS-3", "--json project resolve --cwd G");
    contains("AIS-3", &out, "ais-proj");
    // AIS-4
    let out = run(&ids, "AIS-4", "--json repo list");
    contains("AIS-4", &out, "ais-repo");
    // AIS-5
    let out = run(&ids, "AIS-5", "task create --title ais-task-1");
    ids.t1 = record_value(&out, "task_id");
    assert!(!ids.t1.is_empty(), "AIS-5: no task_id line: {out}");
    // AIS-6
    let out = run(
        &ids,
        "AIS-6",
        "task create --title ais-task-2 --project-id <P> --priority high --repo ais-repo",
    );
    ids.t2 = record_value(&out, "task_id");
    assert!(!ids.t2.is_empty(), "AIS-6: no task_id line: {out}");
    // AIS-7
    let out = run(&ids, "AIS-7", "task get <T1>");
    contains("AIS-7", &out, "ais-task-1");
    // AIS-8
    let out = run(
        &ids,
        "AIS-8",
        "--json task list --status open --project-id <P> --priority high",
    );
    contains("AIS-8", &out, "ais-task-2");
    assert!(!out.contains("ais-task-1"), "AIS-8: {out}");
    // AIS-9
    run(&ids, "AIS-9", "task update <T2> --status in_progress");
    // AIS-10
    let out = run(
        &ids,
        "AIS-10",
        "--json task list --status in_progress --repo ais-repo",
    );
    contains("AIS-10", &out, "ais-task-2");
    // AIS-11
    run(
        &ids,
        "AIS-11",
        "--json activity log --actor A --action retro-run --target-type task --target-id <T1> --summary ais-sum-1",
    );
    // AIS-12
    run(
        &ids,
        "AIS-12",
        "activity log --actor A --action note --task-id <T1> --summary ais-sum-2",
    );
    // AIS-13
    let out = run(
        &ids,
        "AIS-13",
        "--json activity list --actor A --target-type task --limit 5",
    );
    contains("AIS-13", &out, "retro-run");
    // AIS-14
    let out = run(&ids, "AIS-14", "activity list --task-id <T1>");
    contains("AIS-14", &out, "ais-sum-2");
    // AIS-15
    let out = run(&ids, "AIS-15", "search ais-task-1 --tasks-only");
    contains("AIS-15", &out, "ais-task-1");
    // AIS-16
    run(&ids, "AIS-16", "search ais-task-1 --docs-only");
    // AIS-17
    let out = run(&ids, "AIS-17", "search ais-task-1");
    contains("AIS-17", &out, "ais-task-1");
    // AIS-18
    run(&ids, "AIS-18", "file begin --message m1");
    // AIS-19
    run(&ids, "AIS-19", "file add a.md --file <FILE:ais-x1>");
    // AIS-20
    run(&ids, "AIS-20", "file add b.md --file <FILE:ais-x2>");
    // AIS-21
    run(&ids, "AIS-21", "file end");
    let mut held = files_in_main(&fx.d);
    held.sort();
    assert_eq!(held, ["a.md", "b.md"], "AIS-21: D's main");
    // AIS-22
    run(&ids, "AIS-22", "file begin --message m2");
    // AIS-23
    run(&ids, "AIS-23", "file update a.md --file <FILE:ais-x3>");
    // AIS-24
    run(&ids, "AIS-24", "file delete b.md");
    // AIS-25
    run(&ids, "AIS-25", "file end");
    assert_eq!(
        files_in_main(&fx.d),
        ["a.md"],
        "AIS-25: D's main holds a.md and no b.md"
    );
    assert!(
        git(&fx.d, &["show", "main:a.md"]).contains("ais-x3"),
        "AIS-25: a.md lacks ais-x3"
    );
    // AIS-26
    run(
        &ids,
        "AIS-26",
        "--json carrier root register --cwd G --session-id <CLAUDE_CODE_SESSION_ID>",
    );
    // AIS-27
    let out = run(&ids, "AIS-27", "--json carrier root show");
    contains("AIS-27", &out, "ais-repo");
    // AIS-28
    run(&ids, "AIS-28", "carrier write --file <FILE:ais-c1>");
    // AIS-29
    let out = run(&ids, "AIS-29", "--json carrier get");
    contains("AIS-29", &out, "ais-c1");
    // AIS-30
    let out = run(&ids, "AIS-30", "--json carrier list");
    let listed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        listed.as_array().map(Vec::len),
        Some(1),
        "AIS-30: lists one carrier: {out}"
    );
    // AIS-31: exit 0; the database is current, at version 31, with nothing applied.
    let out = run(&ids, "AIS-31", "--json migrate");
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        report,
        serde_json::json!({"outcome": "current", "schema_version": 31, "applied": false}),
        "AIS-31: {out}"
    );
}
