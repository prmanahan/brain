// Fixture helpers sit outside `#[test]` bodies, so clippy.toml's allow-unwrap-in-tests does not
// reach them; a broken fixture should panic at setup (same carve-out as `init_test.rs`).
#![expect(
    clippy::unwrap_used,
    reason = "fixture helpers outside #[test] bodies aren't covered by clippy.toml's allow-*-in-tests"
)]

//! `BRAIN_INIT_TEST_SEAM`, residue listing and concurrent `init` (spec R-3, R-10,
//! R-11, R-12, R-15). The seams exist only in builds with debug assertions, so every
//! test here runs `target/debug/brain`, the dev-profile binary `cargo test` builds (R-15). A
//! missing or non-executable binary fails the test naming that path rather than skipping.
//!
//! Environment is set on child processes only, never on this process.

use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::common::{
    assert_meets_fd1, debug_brain, debug_brain_command, debug_brain_std_command, locate,
    same_binary,
};

/// SIGABRT on both macOS and Linux.
const SIGABRT: i32 = 6;

/// Wait for `child` at most `limit`; a child still running then is killed and reported.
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

/// True when `text` holds `before`, then a temporary name `.x.db.brain-init-<16 hex>`, then
/// `after`. Pins the variant's own phrase around the name, so a refusal that merely mentions the
/// name (a `TempCreate` failure, say) does not pass for the failure under test.
fn names_temp_between(text: &str, before: &str, after: &str) -> bool {
    let marker = ".x.db.brain-init-";
    text.match_indices(marker).any(|(at, _)| {
        let end = at + marker.len() + 16;
        text.get(at + marker.len()..end)
            .is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
            && text.get(..at).is_some_and(|head| {
                // `before` precedes the temporary file's whole path (its directory has no space).
                let dir_start = head.rfind([' ', '=']).map_or(0, |i| i + 1);
                head.get(..dir_start)
                    .is_some_and(|lead| lead.ends_with(before))
            })
            && text.get(end..).is_some_and(|tail| tail.starts_with(after))
    })
}

struct Run {
    code: Option<i32>,
    signal: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(home: &Path, cwd: &Path, seam: Option<&str>, args: &[&str]) -> Run {
    let mut cmd = debug_brain_command();
    cmd.env_remove("BRAIN_INIT_TEST_SEAM")
        .env("HOME", home)
        .current_dir(cwd)
        .timeout(Duration::from_secs(5))
        .args(args);
    if let Some(s) = seam {
        cmd.env("BRAIN_INIT_TEST_SEAM", s);
    }
    let out = cmd.output().unwrap();
    Run {
        code: out.status.code(),
        signal: out.status.signal(),
        stdout: String::from_utf8(out.stdout).unwrap(),
        stderr: String::from_utf8(out.stderr).unwrap(),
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

struct Case {
    home: tempfile::TempDir,
    dir: PathBuf,
    _keep: tempfile::TempDir,
}

fn case() -> Case {
    let keep = tempfile::tempdir().unwrap();
    Case {
        home: tempfile::tempdir().unwrap(),
        dir: std::fs::canonicalize(keep.path()).unwrap(),
        _keep: keep,
    }
}

impl Case {
    fn init(&self, seam: Option<&str>, json: bool) -> Run {
        let db = self.dir.join("x.db");
        let p = db.to_str().unwrap();
        let args: Vec<&str> = if json {
            vec!["--json", "--db", p, "init"]
        } else {
            vec!["--db", p, "init"]
        };
        run(self.home.path(), &self.dir, seam, &args)
    }
}

// R-15: the harness itself. A missing binary, and a file that is not executable, fail naming the path.
#[test]
fn the_harness_fails_naming_the_path_when_the_debug_binary_is_missing_or_not_executable() {
    let d = tempfile::tempdir().unwrap();
    let missing = d.path().join("debug/brain");
    let msg = locate(&missing).unwrap_err();
    assert!(msg.contains(missing.to_str().unwrap()), "{msg}");

    let plain = d.path().join("brain");
    std::fs::write(&plain, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
    let msg = locate(&plain).unwrap_err();
    assert!(msg.contains(plain.to_str().unwrap()), "{msg}");

    let bin = debug_brain();
    assert_eq!(locate(&bin), Ok(bin.clone()));
}

// The located binary must be the one cargo built for this test target; a disagreement fails
// naming both paths.
#[test]
fn the_located_binary_must_be_the_one_cargo_built_naming_both_paths_when_they_differ() {
    let a = Path::new("/somewhere/debug/brain");
    let b = Path::new("/elsewhere/debug/brain");
    let msg = same_binary(a, b).err().unwrap_or_default();
    assert!(
        msg.contains(a.to_str().unwrap()) && msg.contains(b.to_str().unwrap()),
        "{msg}"
    );
    let real = debug_brain();
    assert_eq!(same_binary(&real, &real), Ok(()));
}

// A child that outlives its limit is killed and reported, not waited on forever.
#[test]
fn a_child_that_outlives_its_limit_is_reported_not_waited_for() {
    let child = std::process::Command::new("sleep")
        .arg("3")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let got = wait_within(child, Duration::from_millis(300));
    assert!(got.is_err(), "a still-running child must be an error");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

// R-15 / Scenario: killed init. `abort-before-link` ends by SIGABRT, the target is absent, the
// temporary file is present; a re-run lists it in `stale_temp` and leaves it in place.
#[test]
fn abort_before_link_kills_init_and_the_rerun_lists_the_leftover_without_touching_it() {
    // Given the test build, the seam, and a missing path
    let c = case();
    // When init runs
    let killed = c.init(Some("abort-before-link"), true);
    // Then it ends by SIGABRT with no exit code, the target is absent, the temporary file exists
    assert_eq!(
        killed.signal,
        Some(SIGABRT),
        "code {:?}: {}",
        killed.code,
        killed.stderr
    );
    let names = entries(&c.dir);
    assert_eq!(names.len(), 1, "{names:?}");
    let leftover = names[0].clone();
    let suffix = leftover.strip_prefix(".x.db.brain-init-").unwrap();
    assert!(
        suffix.len() == 16 && suffix.bytes().all(|b| b.is_ascii_hexdigit()),
        "{leftover}"
    );
    let leftover_bytes = std::fs::read(c.dir.join(&leftover)).unwrap();

    // When init runs again without the seam
    let again = c.init(None, true);
    // Then it creates, lists the leftover, and the leftover is untouched
    assert_eq!(again.code, Some(0), "{}", again.stderr);
    let v: Value = serde_json::from_str(&again.stdout).unwrap();
    assert_eq!(v["outcome"], "created");
    let want = format!("{}/{leftover}", c.dir.display());
    assert_eq!(v["stale_temp"], serde_json::json!([want]));
    assert_eq!(
        std::fs::read(c.dir.join(&leftover)).unwrap(),
        leftover_bytes
    );
    assert_eq!(entries(&c.dir), vec![leftover.clone(), "x.db".to_string()]);
    // The database the re-run created meets R-16 (schema text and ledger).
    assert_meets_fd1(&c.dir.join("x.db"));

    // And the compact form prints the same line
    let third = c.init(None, false);
    assert_eq!(third.code, Some(0), "{}", third.stderr);
    assert!(
        third.stdout.contains(&format!("stale_temp: {want}\n")),
        "{}",
        third.stdout
    );
}

// R-3: two leftovers list in bytewise order in both forms; a newline in a leftover's name prints
// on one compact line with tab, newline and carriage return replaced by spaces.
#[test]
fn two_leftovers_list_in_bytewise_order_in_both_forms_and_control_characters_become_spaces() {
    let c = case();
    // Given leftovers whose creation order differs from their bytewise order, one with all three
    // control characters in its name
    let names = [
        ".x.db.brain-init-b",
        ".x.db.brain-init-a\tb\nc\rd",
        ".x.db.brain-init-A",
    ];
    for n in names {
        std::fs::write(c.dir.join(n), b"stale").unwrap();
    }
    let json = c.init(None, true);
    assert_eq!(json.code, Some(0), "{}", json.stderr);
    let v: Value = serde_json::from_str(&json.stdout).unwrap();
    let prefix = format!("{}/", c.dir.display());
    let want = [
        format!("{prefix}.x.db.brain-init-A"),
        format!("{prefix}.x.db.brain-init-a\tb\nc\rd"),
        format!("{prefix}.x.db.brain-init-b"),
    ];
    assert_eq!(v["stale_temp"], serde_json::json!(want));

    // A second init on the now-current database lists them again, compact.
    let compact = c.init(None, false);
    assert_eq!(compact.code, Some(0), "{}", compact.stderr);
    let lines: Vec<&str> = compact.stdout.lines().collect();
    assert_eq!(
        lines[2..],
        [
            format!("stale_temp: {prefix}.x.db.brain-init-A"),
            format!("stale_temp: {prefix}.x.db.brain-init-a b c d"),
            format!("stale_temp: {prefix}.x.db.brain-init-b"),
        ]
    );
    assert_eq!(lines.len(), 5, "{}", compact.stdout);
}

// R-3: the compact sanitizer replaces every C0 control (including ESC), DEL and
// every C1 control with a space; `--json` keeps the name as it is.
#[test]
fn a_leftover_name_with_escape_del_and_c1_characters_prints_with_spaces_in_compact_only() {
    let c = case();
    let name = ".x.db.brain-init-e\u{1b}[31m\u{7f}\u{85}\u{9b}\u{9f}z";
    std::fs::write(c.dir.join(name), b"stale").unwrap();
    let prefix = format!("{}/", c.dir.display());
    let json = c.init(None, true);
    assert_eq!(json.code, Some(0), "{}", json.stderr);
    let v: Value = serde_json::from_str(&json.stdout).unwrap();
    assert_eq!(
        v["stale_temp"],
        serde_json::json!([format!("{prefix}{name}")])
    );
    let compact = c.init(None, false);
    assert_eq!(compact.code, Some(0), "{}", compact.stderr);
    let want = format!("stale_temp: {prefix}.x.db.brain-init-e [31m    z");
    assert!(
        compact.stdout.lines().any(|l| l == want),
        "{:?}",
        compact.stdout
    );
}

// R-10: with `link-eperm`, and separately `build-fail`, init exits 1 INIT_REFUSED and
// neither the target nor the temporary file exists.
#[test]
fn link_eperm_and_build_fail_refuse_init_refused_leaving_neither_target_nor_temporary_file() {
    for seam in ["link-eperm", "build-fail"] {
        let c = case();
        for json in [true, false] {
            let r = c.init(Some(seam), json);
            assert_eq!(r.code, Some(1), "{seam}: {}", r.stderr);
            assert_eq!(r.stdout, "", "{seam}");
            assert!(r.stderr.contains("INIT_REFUSED"), "{seam}: {}", r.stderr);
            // The detail proves the temporary file existed before the failure, and is
            // the variant's own message: the link refusal or the build refusal.
            let (before, after) = match seam {
                "link-eperm" => ("publishing ", " by hard link failed"),
                _ => ("", ": building the database failed"),
            };
            assert!(
                names_temp_between(&r.stderr, before, after),
                "{seam}: {}",
                r.stderr
            );
            assert_eq!(entries(&c.dir), Vec::<String>::new(), "{seam}");
        }
    }
}

// R-11: `link-eexist` on a missing path: exit 1 INIT_REFUSED within 5 seconds (the helper's
// timeout), the target absent and the temporary file unlinked.
#[test]
fn link_eexist_on_a_missing_path_refuses_within_five_seconds_and_unlinks_the_temporary_file() {
    let c = case();
    let r = c.init(Some("link-eexist"), true);
    assert_eq!(r.code, Some(1), "{}", r.stderr);
    assert_eq!(r.stdout, "");
    let v: Value = serde_json::from_str(&r.stderr).unwrap();
    assert_eq!(v["code"], "INIT_REFUSED");
    // The detail proves the temporary file existed, and is the race refusal.
    assert!(
        names_temp_between(
            v["detail"].as_str().unwrap(),
            "missing again after the link of ",
            " found it existing"
        ),
        "{v}"
    );
    assert_eq!(entries(&c.dir), Vec::<String>::new());
}

// R-15: any other value refuses INIT_REFUSED naming the variable, before creating anything.
#[test]
fn an_unrecognised_seam_value_refuses_naming_the_variable_and_changes_nothing() {
    let c = case();
    for json in [true, false] {
        let r = c.init(Some("other"), json);
        assert_eq!(r.code, Some(1), "{}", r.stderr);
        assert_eq!(r.stdout, "");
        assert!(r.stderr.contains("INIT_REFUSED"), "{}", r.stderr);
        assert!(r.stderr.contains("BRAIN_INIT_TEST_SEAM"), "{}", r.stderr);
        assert_eq!(entries(&c.dir), Vec::<String>::new());
    }
    // Unset and empty both mean no seam.
    assert_eq!(c.init(Some(""), true).code, Some(0));
}

// R-15: every other command ignores the variable.
#[test]
fn every_other_command_ignores_the_seam_variable() {
    let c = case();
    assert_eq!(c.init(None, true).code, Some(0));
    let db = c.dir.join("x.db");
    for seam in ["abort-before-link", "link-eperm", "build-fail", "other"] {
        let help = run(c.home.path(), &c.dir, Some(seam), &["--help"]);
        assert_eq!(help.code, Some(0), "{seam}: {}", help.stderr);
        let list = run(
            c.home.path(),
            &c.dir,
            Some(seam),
            &["--db", db.to_str().unwrap(), "task", "list"],
        );
        assert_eq!(list.code, Some(0), "{seam}: {}{}", list.stdout, list.stderr);
    }
}

// R-10 / R-11 / Scenario: concurrent init. Two processes started together on one missing path,
// 50 times: both exit 0, one `created` and one `current`, one file that passes integrity_check
// and no leftover.
#[test]
fn fifty_runs_of_two_concurrent_inits_give_one_created_one_current_and_one_intact_file() {
    for i in 0..50 {
        let c = case();
        let db = c.dir.join("x.db");
        let spawn = || {
            debug_brain_std_command(c.home.path())
                .env_remove("BRAIN_INIT_TEST_SEAM")
                .current_dir(&c.dir)
                .args(["--json", "--db", db.to_str().unwrap(), "init"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        };
        let a = spawn();
        let b = spawn();
        let mut outcomes = Vec::new();
        for child in [a, b] {
            let out = wait_within(child, Duration::from_secs(30)).unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
            assert_eq!(out.status.code(), Some(0), "run {i}: {stderr}");
            let v: Value = serde_json::from_slice(&out.stdout).unwrap();
            outcomes.push(v["outcome"].as_str().unwrap().to_string());
        }
        outcomes.sort();
        assert_eq!(outcomes, ["created", "current"], "run {i}");
        assert_eq!(entries(&c.dir), vec!["x.db".to_string()], "run {i}");
        let conn =
            rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let ok: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ok, "ok", "run {i}");
    }
}
