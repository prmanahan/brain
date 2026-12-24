//! `brain search <terms>`: a stateless search over tracker tasks (title and
//! description, all statuses) and the contents of `**/*.md` files under the docs
//! root.
//!
//! STATELESS BY DESIGN: do not turn this into an index, cache or refreshed search
//! table. A full walk is fast enough, the problem solved is discoverability, not
//! speed, and a persisted index goes stale silently. If a change here reaches for
//! FTS5, a cache or a rebuild step, reconsider the design.
//!
//! Tasks are queried through the existing `rusqlite` connection; `sqlx` would
//! bring a second SQL toolkit and an async runtime into a synchronous CLI.

use crate::db::Database;
use crate::error::BrainError;
use serde_json::json;
use std::path::{Component, Path, PathBuf};
use walkdir::WalkDir;

/// Directories pruned anywhere in the docs walk. `archive/` is deliberately NOT
/// listed: search has to find old material, to answer "did we already look at
/// this?".
const SKIP_DIRS: &[&str] = &[".git", ".worktrees", "node_modules", "target"];

/// Cap on how much of one file is read for a full-text match, bounding a
/// pathological outlier.
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;

/// Resolve the docs root to search:
///   1. `explicit` (`--docs-root` flag)
///   2. `BRAIN_DOCS_ROOT` env var
///   3. `[search].docs_root` in `~/.config/puck/brain.toml`
///   4. the parent directory of `db_path`. It is derived from the resolved db
///      path, never hardcoded, so a missing tier 3 is not an error here as a
///      missing config is for `Database::resolve_path`.
pub fn resolve_docs_root(explicit: Option<&str>, db_path: &str) -> PathBuf {
    let home = crate::db::home_dir().unwrap_or_default();
    resolve_docs_root_from(explicit, db_path, &home)
}

/// [`resolve_docs_root`] with `home` as a parameter, so tests need not mutate
/// process env.
pub(crate) fn resolve_docs_root_from(
    explicit: Option<&str>,
    db_path: &str,
    home: &Path,
) -> PathBuf {
    if let Some(p) = explicit {
        return PathBuf::from(p);
    }
    if let Ok(p) = std::env::var("BRAIN_DOCS_ROOT") {
        return PathBuf::from(p);
    }
    if let Some(p) = crate::db::read_docs_root_config_from(home) {
        return PathBuf::from(p);
    }
    Path::new(db_path)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Build the terms → `LIKE` pattern, escaping SQL wildcard characters in the
/// user-supplied terms so a literal `%` or `_` in a search phrase matches
/// itself rather than being interpreted as a wildcard.
fn like_pattern(terms: &str) -> String {
    let escaped = terms
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

/// Search `tasks`, title or description, across ALL statuses (a done or blocked
/// task is what a duplicate check needs to find). Case-insensitive for ASCII, as
/// SQLite's `LIKE` is.
pub fn search_tasks(db: &Database, terms: &str) -> Result<Vec<serde_json::Value>, BrainError> {
    let pattern = like_pattern(terms);
    let mut stmt = db.conn.prepare(
        "SELECT id, parent_id, title, description, status, priority,
                assigned_to, created_by, due_date, created_at, updated_at,
                completed_at, project_id
         FROM tasks
         WHERE title LIKE ?1 ESCAPE '\\' OR description LIKE ?1 ESCAPE '\\'
         ORDER BY id ASC",
    )?;
    let rows = stmt.query_map(rusqlite::params![pattern], |row| {
        Ok(json!({
            "id": row.get::<_, i64>(0)?,
            "parent_id": row.get::<_, Option<i64>>(1)?,
            "title": row.get::<_, String>(2)?,
            "description": row.get::<_, Option<String>>(3)?,
            "status": row.get::<_, String>(4)?,
            "priority": row.get::<_, Option<String>>(5)?,
            "assigned_to": row.get::<_, Option<String>>(6)?,
            "created_by": row.get::<_, String>(7)?,
            "due_date": row.get::<_, Option<String>>(8)?,
            "created_at": row.get::<_, String>(9)?,
            "updated_at": row.get::<_, String>(10)?,
            "completed_at": row.get::<_, Option<String>>(11)?,
            "project_id": row.get::<_, Option<i64>>(12)?,
        }))
    })?;
    let results: Vec<serde_json::Value> = rows.collect::<Result<Vec<_>, _>>()?;
    Ok(results)
}

/// A scalar YAML frontmatter field's value (bare, single- or double-quoted)
/// between the leading `---` markers. `None` if absent, empty or malformed; the
/// caller then falls back to a matched excerpt.
///
/// Only a key at column 0 counts: a same-named key nested in a list item or
/// mapping is not the document's field. A block-scalar header (`|`, `>-`, `|2`,
/// ...) with no inline value also gives `None`, not the header character; the
/// content on the following lines is not gathered.
fn frontmatter_field(contents: &str, key: &str) -> Option<String> {
    let rest = contents.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    let block = &rest[..end];
    let prefix = format!("{key}:");
    for line in block.lines() {
        // Match against the raw line, not `line.trim()` — a key
        // indented under a list item or sub-mapping must not match a
        // top-level lookup.
        if let Some(value) = line.strip_prefix(prefix.as_str()) {
            let v = value.trim();
            // A block-scalar header carries no inline value; keep
            // scanning rather than returning the indicator character.
            if is_block_scalar_header(v) {
                continue;
            }
            let unquoted = v
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| v.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .unwrap_or(v);
            if !unquoted.is_empty() {
                return Some(unquoted.to_string());
            }
        }
    }
    None
}

/// Is `v` (already trimmed) a YAML block-scalar header with no inline
/// content — `|`, `>`, and the chomping (`-`/`+`) / explicit-indentation
/// (a digit) variants in either order (`|-`, `|2`, `|2-`, `>-2`, ...)? A
/// block scalar's actual value lives on the following indented lines, not
/// on the header line itself.
fn is_block_scalar_header(v: &str) -> bool {
    let mut chars = v.chars();
    match chars.next() {
        Some('|') | Some('>') => chars.all(|c| c == '-' || c == '+' || c.is_ascii_digit()),
        _ => false,
    }
}

/// Longest excerpt to surface when a file has no frontmatter description.
const EXCERPT_MAX_CHARS: usize = 160;

/// Find the first line containing `term_lower` (case-insensitive) and
/// return it trimmed, truncated to `EXCERPT_MAX_CHARS` with an ellipsis if
/// longer. Returns `None` only if no line contains the term at all — which
/// should not happen for a file that already passed the whole-content
/// substring check, but callers treat it as a graceful empty snippet rather
/// than an error.
fn matched_line_excerpt(contents: &str, term_lower: &str) -> Option<String> {
    for line in contents.lines() {
        if line.to_lowercase().contains(term_lower) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.chars().count() > EXCERPT_MAX_CHARS {
                let truncated: String = trimmed.chars().take(EXCERPT_MAX_CHARS).collect();
                return Some(format!("{truncated}…"));
            }
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Is this directory name on the skip list?
fn is_skip_dir(name: &std::ffi::OsStr) -> bool {
    let s = name.to_string_lossy();
    SKIP_DIRS.iter().any(|d| *d == s)
}

/// Convert an absolute path under `root` to a root-relative forward-slash
/// string. Returns `None` if the path doesn't live under `root` at all
/// (defensive — `WalkDir::new(root)` always yields paths under `root`, so
/// this should never fire in practice).
fn relativize(abs: &Path, root: &Path) -> Option<String> {
    let rel = abs.strip_prefix(root).ok()?;
    let joined = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

/// Read at most `max_bytes` from a file. An IO error makes the caller skip the
/// file rather than fail the search, and record the skip in its `warnings`.
fn read_bounded(path: &Path, max_bytes: usize) -> std::io::Result<String> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::with_capacity(max_bytes.min(65536));
    file.take(max_bytes as u64).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// The matched files of a `docs_root` walk plus a warning per skipped entry. One
/// bad directory or file must not sink the search, but the skip must show in the
/// output the caller parses.
#[derive(Debug)]
pub struct DocsSearchResult {
    pub matches: Vec<serde_json::Value>,
    pub warnings: Vec<String>,
}

/// Search `docs_root/**/*.md` for `terms` (case-insensitive substring over
/// the whole file — frontmatter and body both count as a match surface).
/// For each match: surface the YAML frontmatter `description:` when present
/// (`snippet_source: "frontmatter_description"`), else the first matching
/// line as an excerpt (`snippet_source: "matched_excerpt"`). A directory or
/// file that can't be walked/read is skipped rather than failing the whole
/// search, and every skip is recorded in the returned `warnings`.
pub fn search_docs(docs_root: &Path, terms: &str) -> Result<DocsSearchResult, BrainError> {
    if !docs_root.is_dir() {
        return Err(BrainError::ConstraintViolation {
            description: format!(
                "docs root does not exist or is not a directory: {}",
                docs_root.display()
            ),
        });
    }

    let term_lower = terms.to_lowercase();
    let mut matches = Vec::new();
    let mut warnings = Vec::new();

    for entry in WalkDir::new(docs_root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| !is_skip_dir(e.file_name()))
    {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                // On a directory, this drops the whole subtree beneath
                // it, not one file — record it instead of vanishing it.
                let detail = match err.path() {
                    Some(p) => format!("{}: {err}", p.display()),
                    None => err.to_string(),
                };
                warnings.push(format!("walk error: {detail}"));
                continue;
            }
        };

        let ft = entry.file_type();
        if !ft.is_file() || ft.is_symlink() {
            continue;
        }

        let file_name = entry.file_name().to_string_lossy();
        if !file_name.ends_with(".md") || file_name.starts_with('.') {
            continue;
        }

        let abs = entry.path();
        let contents = match read_bounded(abs, MAX_FILE_BYTES) {
            Ok(s) => s,
            Err(err) => {
                // Same class as above, one file at a time — same channel.
                let path_display =
                    relativize(abs, docs_root).unwrap_or_else(|| abs.display().to_string());
                warnings.push(format!("{path_display}: {err}"));
                continue;
            }
        };

        if !contents.to_lowercase().contains(&term_lower) {
            continue;
        }

        let rel = match relativize(abs, docs_root) {
            Some(r) => r,
            None => continue,
        };

        let (snippet, snippet_source) = match frontmatter_field(&contents, "description") {
            Some(desc) => (desc, "frontmatter_description"),
            None => match matched_line_excerpt(&contents, &term_lower) {
                Some(ex) => (ex, "matched_excerpt"),
                None => (String::new(), "matched_excerpt"),
            },
        };

        matches.push(json!({
            "path": rel,
            "snippet": snippet,
            "snippet_source": snippet_source,
        }));
    }

    matches.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(DocsSearchResult { matches, warnings })
}

/// `brain search <terms>`. Output is `{"tasks": [...], "docs": [...]}`;
/// `--tasks-only` and `--docs-only` omit the other key entirely rather than give
/// an empty array. A top-level `"warnings"` array appears only when the docs walk
/// skipped something.
pub fn run_search(
    db: &Database,
    docs_root: &Path,
    terms: &str,
    tasks_only: bool,
    docs_only: bool,
) -> Result<String, BrainError> {
    // Trim before use: untrimmed terms would reach the SQL `LIKE` pattern and the
    // doc match, so a pasted term with surrounding spaces would silently stop
    // matching.
    let terms = terms.trim();
    if terms.is_empty() {
        return Err(BrainError::ConstraintViolation {
            description: "search terms must not be empty".to_string(),
        });
    }

    let mut obj = serde_json::Map::new();
    if !docs_only {
        obj.insert("tasks".to_string(), json!(search_tasks(db, terms)?));
    }
    if !tasks_only {
        let docs_result = search_docs(docs_root, terms)?;
        obj.insert("docs".to_string(), json!(docs_result.matches));
        if !docs_result.warnings.is_empty() {
            obj.insert("warnings".to_string(), json!(docs_result.warnings));
        }
    }
    Ok(serde_json::to_string(&serde_json::Value::Object(obj)).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{LazyLock, Mutex};

    // Any test that mutates a process-global env var holds this lock, so parallel
    // test threads do not race on BRAIN_DOCS_ROOT.
    static ENV_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    #[test]
    fn like_pattern_wraps_with_wildcards() {
        assert_eq!(like_pattern("lantern"), "%lantern%");
    }

    #[test]
    fn like_pattern_escapes_percent_and_underscore() {
        assert_eq!(like_pattern("50%_done"), "%50\\%\\_done%");
    }

    #[test]
    fn frontmatter_field_extracts_quoted() {
        let s = "---\ndescription: \"A quoted description\"\n---\n\nbody\n";
        assert_eq!(
            frontmatter_field(s, "description").as_deref(),
            Some("A quoted description")
        );
    }

    #[test]
    fn frontmatter_field_extracts_bare() {
        let s = "---\ndescription: Bare description\n---\n\nbody\n";
        assert_eq!(
            frontmatter_field(s, "description").as_deref(),
            Some("Bare description")
        );
    }

    #[test]
    fn frontmatter_field_absent_returns_none() {
        assert!(frontmatter_field("no frontmatter here\n", "description").is_none());
    }

    #[test]
    fn frontmatter_field_unterminated_returns_none() {
        assert!(frontmatter_field("---\ndescription: x\nno end\n", "description").is_none());
    }

    #[test]
    fn frontmatter_field_only_matches_requested_key() {
        let s = "---\ntitle: A Title\n---\n\nbody\n";
        assert!(frontmatter_field(s, "description").is_none());
    }

    #[test]
    fn matched_line_excerpt_finds_first_matching_line() {
        let s = "line one\nline with LANTERN in it\nline three\n";
        assert_eq!(
            matched_line_excerpt(s, "lantern").as_deref(),
            Some("line with LANTERN in it")
        );
    }

    #[test]
    fn matched_line_excerpt_truncates_long_lines() {
        let long_line = "x".repeat(300);
        let s = format!("{long_line} needle\n");
        let excerpt = matched_line_excerpt(&s, "needle").unwrap();
        assert!(excerpt.ends_with('…'));
        assert!(excerpt.chars().count() <= EXCERPT_MAX_CHARS + 1);
    }

    #[test]
    fn matched_line_excerpt_absent_returns_none() {
        assert!(matched_line_excerpt("no match here\n", "needle").is_none());
    }

    #[test]
    fn is_skip_dir_matches_all_listed() {
        for d in SKIP_DIRS {
            assert!(is_skip_dir(std::ffi::OsStr::new(d)));
        }
    }

    #[test]
    fn is_skip_dir_does_not_skip_archive() {
        // Deliberately not skipped — see the doc comment on SKIP_DIRS.
        assert!(!is_skip_dir(std::ffi::OsStr::new("archive")));
    }

    #[test]
    fn relativize_strips_root_prefix() {
        let root = PathBuf::from("/workspace/brain");
        let abs = PathBuf::from("/workspace/brain/research/foo.md");
        assert_eq!(relativize(&abs, &root).as_deref(), Some("research/foo.md"));
    }

    #[test]
    fn resolve_docs_root_from_uses_explicit_when_present() {
        let dir = tempfile::tempdir().unwrap();
        let root = resolve_docs_root_from(
            Some("/explicit/docs"),
            "/workspace/brain/puck.db",
            dir.path(),
        );
        assert_eq!(root, PathBuf::from("/explicit/docs"));
    }

    #[test]
    fn resolve_docs_root_from_uses_env_var_when_no_explicit() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: guarded by ENV_LOCK; no other thread mutates this var
        // concurrently while the guard is held.
        unsafe {
            std::env::set_var("BRAIN_DOCS_ROOT", "/env/docs");
        }
        let root = resolve_docs_root_from(None, "/workspace/brain/puck.db", dir.path());
        unsafe {
            std::env::remove_var("BRAIN_DOCS_ROOT");
        }
        assert_eq!(root, PathBuf::from("/env/docs"));
    }

    #[test]
    fn resolve_docs_root_from_falls_back_to_db_path_parent() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::remove_var("BRAIN_DOCS_ROOT");
        }
        let root = resolve_docs_root_from(None, "/workspace/brain/puck.db", dir.path());
        assert_eq!(root, PathBuf::from("/workspace/brain"));
    }

    #[test]
    fn search_docs_rejects_missing_docs_root() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist");
        let result = search_docs(&missing, "anything");
        assert!(result.is_err());
        let json = result.unwrap_err().to_json();
        assert!(json.contains("CONSTRAINT_VIOLATION"));
    }

    #[test]
    fn search_docs_finds_body_text_match_with_no_frontmatter() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("plain.md"),
            "# Plain doc\n\nThis mentions lantern somewhere in the body.\n",
        )
        .unwrap();

        let result = search_docs(dir.path(), "lantern").unwrap();
        assert_eq!(result.matches.len(), 1);
        assert_eq!(result.matches[0]["path"], "plain.md");
        assert_eq!(result.matches[0]["snippet_source"], "matched_excerpt");
        assert!(
            result.matches[0]["snippet"]
                .as_str()
                .unwrap()
                .to_lowercase()
                .contains("lantern")
        );
        assert!(result.warnings.is_empty());
    }

    #[test]
    fn search_docs_surfaces_frontmatter_description_when_present() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("with-frontmatter.md"),
            "---\ndescription: Notes about lamp maintenance\n---\n\n# Doc\n\nBody mentions lantern.\n",
        )
        .unwrap();

        let result = search_docs(dir.path(), "lantern").unwrap();
        assert_eq!(result.matches.len(), 1);
        assert_eq!(
            result.matches[0]["snippet_source"],
            "frontmatter_description"
        );
        assert_eq!(result.matches[0]["snippet"], "Notes about lamp maintenance");
    }

    #[test]
    fn search_docs_skips_non_matching_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("unrelated.md"), "nothing relevant here\n").unwrap();

        let result = search_docs(dir.path(), "lantern").unwrap();
        assert!(result.matches.is_empty());
    }

    #[test]
    fn search_docs_ignores_non_markdown_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.txt"), "mentions lantern\n").unwrap();

        let result = search_docs(dir.path(), "lantern").unwrap();
        assert!(result.matches.is_empty());
    }

    // ── Frontmatter shapes as real documents have them ─────────────────

    #[test]
    fn is_block_scalar_header_recognizes_all_indicator_forms() {
        for h in ["|", ">", "|-", ">-", "|+", ">+", "|2", ">2", "|1-", ">-2"] {
            assert!(
                is_block_scalar_header(h),
                "expected {h:?} to be recognized as a block-scalar header"
            );
        }
        for v in ["", "hello", "|abc", ">text", "|-x", "\"quoted\""] {
            assert!(
                !is_block_scalar_header(v),
                "expected {v:?} to NOT be recognized as a block-scalar header"
            );
        }
    }

    #[test]
    fn frontmatter_field_block_scalar_literal_indicator_returns_none() {
        // `description: |` followed by an indented multi-line body must not
        // return `Some("|")`. A raw string, not `\`-continued lines: line
        // continuation strips the next line's leading whitespace, which would
        // flatten the indentation the fixture depends on.
        let s = r#"---
name: example-workflow
description: |
  Example workflow for turning sample notes into a structured
  outline. Use when the reader wants to see how the sample runs,
  generate placeholder files, or build a small example
  model of steps, choices, links, shared notes,
  and gaps. Requires the sample search tools plus the paired
  example tools.
author: Example Author
version: 1.0.0
---

# Example Workflow
"#;
        assert!(frontmatter_field(s, "description").is_none());
    }

    #[test]
    fn frontmatter_field_block_scalar_folded_strip_indicator_returns_none() {
        // Shape: `description: >-` (folded, strip-chomped) followed by an
        // indented multi-line body.
        let s = r#"---
name: example-orchestration
description: >-
  Design, check, and improve sample pipelines, meaning the layer
  around example tools, helpers, runners, and other parts
  of a made up product.
---

# Example Orchestration
"#;
        assert!(frontmatter_field(s, "description").is_none());
    }

    #[test]
    fn frontmatter_field_ignores_nested_description_under_list_item() {
        // Indented `description:` keys nested in list items and NO top-level
        // `description:`: no nested key may win.
        let s = r#"---
status: complete
branch: feature-example
risks:
  - id: example-risk-one
    description: A made up risk with some detail, accepted for this sample.
  - id: example-risk-two
    description: Another made up risk, accepted for this sample.
followups:
  - id: example-followup-one
    description: Review the sample design once the preview is ready
  - id: example-followup-two
    description: Add a sample check, deferred to a later version
  - id: example-followup-three
    description: Write down the sample settings, deferred for now
---

# Example Implementation Report
"#;
        assert!(frontmatter_field(s, "description").is_none());
    }

    #[test]
    fn search_docs_falls_back_to_excerpt_for_block_scalar_description() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("skill.md"),
            "---\nname: example-workflow\ndescription: |\n  Example workflow mentioning lantern in the body.\nauthor: Example Author\nversion: 1.0.0\n---\n\n# Example Workflow\n",
        )
        .unwrap();

        let result = search_docs(dir.path(), "lantern").unwrap();
        assert_eq!(result.matches.len(), 1);
        assert_eq!(result.matches[0]["snippet_source"], "matched_excerpt");
        assert!(
            result.matches[0]["snippet"]
                .as_str()
                .unwrap()
                .to_lowercase()
                .contains("lantern")
        );
    }

    #[test]
    fn search_docs_falls_back_to_excerpt_for_nested_description_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("review.md"),
            "---\nstatus: complete\nrisks:\n  - id: r1\n    description: some nested risk, unrelated to the match\n---\n\n# Review\n\nBody text about a lantern rollout.\n",
        )
        .unwrap();

        let result = search_docs(dir.path(), "lantern").unwrap();
        assert_eq!(result.matches.len(), 1);
        assert_eq!(
            result.matches[0]["snippet_source"], "matched_excerpt",
            "no top-level description exists; a nested one must not be surfaced as if it were"
        );
    }

    // ── A skipped walk entry or unreadable file
    // must produce a warning, not just "the search didn't crash" ────────

    #[cfg(unix)]
    struct RestorePerms {
        path: std::path::PathBuf,
        mode: u32,
    }

    #[cfg(unix)]
    impl Drop for RestorePerms {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            // Best-effort: restores permissions so the tempdir can clean
            // itself up, even if the test panicked before reaching here.
            let _ =
                std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode));
        }
    }

    #[cfg(unix)]
    #[test]
    fn search_docs_records_warning_for_unreadable_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("readable.md"), "mentions lantern in body\n").unwrap();

        let unreadable = dir.path().join("unreadable.md");
        std::fs::write(&unreadable, "also mentions lantern in body\n").unwrap();
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
        let _restore = RestorePerms {
            path: unreadable.clone(),
            mode: 0o644,
        };

        let result = search_docs(dir.path(), "lantern").unwrap();

        assert_eq!(result.matches.len(), 1, "only the readable file matches");
        assert_eq!(result.matches[0]["path"], "readable.md");
        assert_eq!(
            result.warnings.len(),
            1,
            "the unreadable file must produce a warning, not vanish silently"
        );
        assert!(
            result.warnings[0].contains("unreadable.md"),
            "warning should name the skipped path: {}",
            result.warnings[0]
        );
    }

    #[cfg(unix)]
    #[test]
    fn search_docs_records_warning_for_unreadable_directory() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("readable.md"), "mentions lantern in body\n").unwrap();

        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(
            locked.join("hidden.md"),
            "also mentions lantern, unreachable\n",
        )
        .unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let _restore = RestorePerms {
            path: locked.clone(),
            mode: 0o755,
        };

        let result = search_docs(dir.path(), "lantern").unwrap();

        assert_eq!(
            result.matches.len(),
            1,
            "only the readable file matches; the locked subtree must not appear"
        );
        assert_eq!(result.matches[0]["path"], "readable.md");
        assert_eq!(
            result.warnings.len(),
            1,
            "an unreadable directory must produce a warning, not vanish silently"
        );
        assert!(
            result.warnings[0].contains("locked"),
            "warning should name the skipped directory: {}",
            result.warnings[0]
        );
    }

    // ── Leading/trailing whitespace in terms must not
    // change results ─────────────────────────────────────────────────────

    fn test_task_db() -> Database {
        let db = Database::in_memory().unwrap();
        db.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS tasks (
                    id INTEGER PRIMARY KEY, parent_id INTEGER, title TEXT NOT NULL,
                    description TEXT, status TEXT NOT NULL DEFAULT 'open', priority TEXT,
                    assigned_to TEXT, created_by TEXT NOT NULL, due_date TEXT,
                    created_at TEXT NOT NULL DEFAULT (datetime('now')),
                    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
                    completed_at TEXT, project_id INTEGER
                );",
            )
            .unwrap();
        db
    }

    #[test]
    fn run_search_trims_leading_and_trailing_whitespace_from_terms() {
        let db = test_task_db();
        db.conn
            .execute(
                "INSERT INTO tasks (title, created_by) VALUES (?1, 'Puck')",
                rusqlite::params!["lantern rollout"],
            )
            .unwrap();

        // Untrimmed, the term becomes the pattern "% lantern %", which needs a
        // space on both sides and misses a title starting with the word.
        let docs_dir = tempfile::tempdir().unwrap();
        let untrimmed = run_search(&db, docs_dir.path(), " lantern ", true, false).unwrap();
        let trimmed = run_search(&db, docs_dir.path(), "lantern", true, false).unwrap();

        let untrimmed_v: serde_json::Value = serde_json::from_str(&untrimmed).unwrap();
        let trimmed_v: serde_json::Value = serde_json::from_str(&trimmed).unwrap();

        assert_eq!(
            untrimmed_v, trimmed_v,
            "leading/trailing whitespace must not change results"
        );
        let tasks = untrimmed_v["tasks"].as_array().unwrap();
        assert_eq!(
            tasks.len(),
            1,
            "whitespace-padded term must still match \"lantern rollout\""
        );
        assert_eq!(tasks[0]["title"], "lantern rollout");
    }
}
