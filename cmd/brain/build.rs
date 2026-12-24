//! Build script for the `brain` binary.
//!
//! Captures the current git SHA at build time and exposes it as the
//! `BRAIN_GIT_SHA` env var so `clap`'s `version` derive can embed it
//! into the `--version` output, so `brain --version` identifies the build
//! and shows binary/database schema skew.
//!
//! Falls back to the literal `"unknown"` when `git rev-parse` is not
//! available (e.g., source distributed outside a working git tree).
//!
//! `rerun-if-changed` watches two paths so cargo reruns this script on
//! any HEAD change:
//!
//! - The HEAD pointer file itself (absolute, resolved via
//!   `git rev-parse --git-path HEAD`). Mtime changes on branch switch or
//!   detached-HEAD commit.
//!
//! - The branch ref file (absolute, resolved via `git symbolic-ref HEAD`
//!   then `git rev-parse --git-path <ref>`). Mtime changes on every new
//!   commit when on a named branch (e.g. `.git/refs/heads/main`).
//!   Watching only HEAD is insufficient because HEAD contains a symbolic
//!   ref and its mtime does not change when a commit is made.
//!
//! Because build scripts run with cwd = the crate manifest dir
//! (`cmd/brain/`), relative `.git/...` paths miss the actual files.
//! `git rev-parse --git-path` resolves correctly for regular checkouts,
//! worktrees, and custom `GIT_DIR` environments.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    // Helper: run a git command and return trimmed stdout on success.
    let git_output = |args: &[&str]| -> Option<String> {
        Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|out| out.status.success())
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };

    // Watch #1: HEAD pointer file (detached HEAD + branch switches).
    if let Some(head_path) = git_output(&["rev-parse", "--git-path", "HEAD"]) {
        println!("cargo:rerun-if-changed={head_path}");
    }

    // Watch #2: branch ref file (new commits on a named branch).
    // `git symbolic-ref --quiet HEAD` returns e.g. `refs/heads/main`.
    // Then `git rev-parse --git-path refs/heads/main` returns the
    // absolute path to the loose ref file that git updates on each commit.
    if let Some(sym_ref) = git_output(&["symbolic-ref", "--quiet", "HEAD"])
        && let Some(ref_path) = git_output(&["rev-parse", "--git-path", &sym_ref])
    {
        println!("cargo:rerun-if-changed={ref_path}");
    }

    let sha = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .and_then(|out| {
            if out.status.success() {
                String::from_utf8(out.stdout)
                    .ok()
                    .map(|s| s.trim().to_string())
            } else {
                None
            }
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    println!("cargo:rustc-env=BRAIN_GIT_SHA={sha}");
}
