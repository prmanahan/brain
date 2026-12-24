//! The compact output format, written for agents first. By default `brain`
//! renders a compact text form FROM the same JSON string a command produces,
//! and `--json` prints that string byte for byte (a pure passthrough — see
//! `main.rs`'s dispatch, which never re-serializes when `--json` is set).
//!
//! ⛔ THE INVARIANT THIS MODULE EXISTS TO ENFORCE: every row of a compact
//! LIST carries exactly as many tab-separated fields as its header declares.
//! The failure mode is a renderer that iterates a JSON object's keys — a
//! record missing an optional field then emits a SHORTER row, and every
//! field after the gap is silently misattributed to the wrong column. This
//! module never iterates a record's keys; every renderer here is driven by a
//! caller-supplied, fixed column list (`&'static [&str]`), and a column
//! whose value is absent renders the literal `NIL`, never a dropped field.
//! `render_list`'s doc comment carries the test that pins this.
//!
//! An absent value renders as the literal `nil`, not an empty cell:
//! `a<TAB><TAB><TAB>b` cannot be counted by a reader, but
//! `a<TAB>nil<TAB>nil<TAB>b` can, so `nil` makes a column-shift detectable as
//! well as marking absence. `status`/`priority` are closed enum sets so they
//! cannot collide with the marker; a title whose entire content is the word
//! `nil` is an accepted, named residual.

use brain_core::error::BrainError;

/// The literal marker for an absent (JSON-null or JSON-absent) value.
pub const NIL: &str = "nil";

/// Fixed prefix on every compact-mode error line. `!` never opens a header
/// column name or a `key:` record line this module emits, so a line
/// starting with this prefix cannot be mistaken for a data row, a real
/// hazard once JSON's self-evident `{"error": ...}` shape is gone.
pub const ERROR_PREFIX: &str = "!ERROR: ";

/// What a command's successful JSON output is shaped like, and therefore
/// how to render it compact. One arm per shape brain's read commands
/// actually take — see `main.rs`'s exhaustive `output_shape` match, which
/// is the per-command classification table this type exists to drive.
pub enum Shape {
    /// A flat JSON array of records — `task list`, `activity list`, etc.
    /// One header line naming `columns`, then one row per record.
    List(&'static [&'static str]),
    /// A flat-ish JSON object — `task get`. Labelled `key:
    /// value` lines in the declared order; long/free-text fields belong
    /// last in the slice.
    Record(&'static [&'static str]),
    /// `task list --tree`: a JSON array of roots, each optionally carrying a
    /// `children` array of the same shape. Flattened depth-first; `columns`
    /// must include the synthetic literal `"depth"` wherever the caller
    /// wants the nesting level to render. `task_list_tree` caps at 2 levels
    /// (parent → child) and silently drops anything deeper, so `depth` is
    /// only ever 0 or 1 in practice — this flattener itself imposes no cap.
    Tree(&'static [&'static str]),
    /// `brain search`'s sectioned `{"tasks": [...], "docs": [...],
    /// "warnings": [...]}` — each key is optional (`--tasks-only` /
    /// `--docs-only` omit the other, `warnings` only appears when non-empty)
    /// and gets its own labelled block when present.
    Search,
    /// Print the underlying string unchanged. Covers two different
    /// reasons, not one: (a) `task list --format table` already produced
    /// final human-table text inside `run()`, nothing left to transform;
    /// (b) `init` renders its own output and never reaches this module.
    /// Both collapse to the same action: print what the command returned.
    Passthrough,
}

/// Replace every control character with a single space: C0 (U+0000 to U+001F, so TAB, CR and LF
/// among them), DEL (U+007F) and C1 (U+0080 to U+009F). Every emitted field goes
/// through this, not only the trailing free-text one — the row-width
/// invariant is stated as absolute ("exactly as many fields as the header
/// declares"), and a title containing a literal tab would violate it
/// without `NIL` or column declaration ever being involved. The sanitizer
/// covers every control character on purpose, so an escape sequence in a
/// stored value cannot reach a terminal.
fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Render one JSON scalar/array/object as compact display text. Never
/// called for an absent field (see `field_or_nil`) — `Value::Null` here
/// means the JSON explicitly carried `null`, which renders the same as
/// absence.
fn scalar_to_string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => NIL.to_string(),
        serde_json::Value::String(s) => sanitize(s),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::Bool(b) => b.to_string(),
        // A present-but-empty array is a real value (0 items), distinct
        // from NIL (value unknown/absent) — see the module doc's absence
        // vs. emptiness distinction.
        serde_json::Value::Array(items) => format!("{} item(s)", items.len()),
        // Rare fallback (no read command's declared columns currently
        // resolve to a bare nested object); compact-JSON rather than
        // silently dropping the value.
        serde_json::Value::Object(_) => sanitize(&v.to_string()),
    }
}

/// Look up `column` on `record` and render it, `NIL` when the key is
/// missing OR explicitly `null` — the one place this module treats "absent
/// key" and "JSON null" identically.
fn field_or_nil(record: &serde_json::Value, column: &str) -> String {
    match record.get(column) {
        None => NIL.to_string(),
        Some(v) => scalar_to_string(v),
    }
}

fn parse_array(json: &str) -> Result<Vec<serde_json::Value>, BrainError> {
    serde_json::from_str(json).map_err(|e| BrainError::DatabaseError {
        message: format!("compact renderer: expected a JSON array: {e}"),
    })
}

fn parse_object(json: &str) -> Result<serde_json::Value, BrainError> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| BrainError::DatabaseError {
            message: format!("compact renderer: expected a JSON object: {e}"),
        })?;
    if v.is_object() {
        Ok(v)
    } else {
        Err(BrainError::DatabaseError {
            message: "compact renderer: expected a JSON object".to_string(),
        })
    }
}

/// Render `records` as tsv+header. **This is the function the row-width
/// invariant lives in**: the header is `columns.join("\t")` and every row is
/// built by iterating `columns` (never `record`'s own keys), so
/// `field_count == header_count` holds by construction — a record missing
/// an optional field still contributes exactly `columns.len()` fields,
/// `NIL` where the value was absent.
///
/// Deliberately no "No records found." special case: an agent parsing tsv
/// wants one stable shape whether zero or a thousand rows matched — a
/// header-only block unambiguously means "zero rows," parseable the exact
/// same way as N rows. (`render_task_table` in `main.rs`, behind
/// `--format table`, prints a sentence instead: that form is for people.)
fn render_records(records: &[serde_json::Value], columns: &[&str]) -> String {
    let mut lines = Vec::with_capacity(records.len() + 1);
    lines.push(columns.join("\t"));
    for record in records {
        let row: Vec<String> = columns.iter().map(|c| field_or_nil(record, c)).collect();
        lines.push(row.join("\t"));
    }
    lines.join("\n")
}

/// Dispatch on `shape` and render `json` (the exact string `run()`
/// returned) into compact text. `Shape::Passthrough` is the identity —
/// `run()`'s output printed unchanged, the same three reasons documented on
/// the variant itself.
pub fn render(shape: &Shape, json: &str) -> Result<String, BrainError> {
    match shape {
        Shape::List(columns) => render_list(json, columns),
        Shape::Record(columns) => render_record(json, columns),
        Shape::Tree(columns) => render_tree(json, columns),
        Shape::Search => render_search(json),
        Shape::Passthrough => Ok(json.to_string()),
    }
}

/// `Shape::List` — parse `json` as a flat array and render it.
pub fn render_list(json: &str, columns: &[&str]) -> Result<String, BrainError> {
    let records = parse_array(json)?;
    Ok(render_records(&records, columns))
}

/// `Shape::Record` — parse `json` as a single object and render one
/// `key: value` line per declared column, in that order. Same `NIL`/absence
/// handling as `render_list`; no row-width invariant to defend here since
/// each field is its own labelled line, so a missing field is self-evident
/// rather than silently shifting a neighbour.
pub fn render_record(json: &str, columns: &[&str]) -> Result<String, BrainError> {
    let obj = parse_object(json)?;
    let lines: Vec<String> = columns
        .iter()
        .map(|c| format!("{c}: {}", field_or_nil(&obj, c)))
        .collect();
    Ok(lines.join("\n"))
}

/// `Shape::Tree` — flatten `task_list_tree`'s nested `children` arrays
/// depth-first and render with an injected `depth` column. `columns` must
/// name `"depth"` at whatever position the caller wants it; every other
/// name is looked up on the record exactly as `render_list` would.
pub fn render_tree(json: &str, columns: &[&str]) -> Result<String, BrainError> {
    let roots = parse_array(json)?;
    let mut flat: Vec<(u32, serde_json::Value)> = Vec::new();
    flatten_tree(&roots, 0, &mut flat);

    let mut lines = Vec::with_capacity(flat.len() + 1);
    lines.push(columns.join("\t"));
    for (depth, record) in &flat {
        let row: Vec<String> = columns
            .iter()
            .map(|c| {
                if *c == "depth" {
                    depth.to_string()
                } else {
                    field_or_nil(record, c)
                }
            })
            .collect();
        lines.push(row.join("\t"));
    }
    Ok(lines.join("\n"))
}

fn flatten_tree(nodes: &[serde_json::Value], depth: u32, out: &mut Vec<(u32, serde_json::Value)>) {
    for node in nodes {
        out.push((depth, node.clone()));
        if let Some(children) = node.get("children").and_then(|c| c.as_array()) {
            flatten_tree(children, depth + 1, out);
        }
    }
}

/// Declared columns for `brain search`'s two record sections. Kept here
/// (not in `main.rs`) since `Shape::Search` carries no column list of its
/// own — `render_search` is the one renderer whose shape is fixed by the
/// command, not supplied per call site.
const SEARCH_TASK_COLUMNS: &[&str] = &[
    "id",
    "status",
    "priority",
    "assigned_to",
    "project_id",
    "parent_id",
    "title",
];
const SEARCH_DOC_COLUMNS: &[&str] = &["path", "snippet_source", "snippet"];

/// `Shape::Search` — render the optional `tasks` / `docs` / `warnings`
/// sections of `brain search`'s JSON object, each as its own labelled
/// block. A key that's absent (suppressed by `--tasks-only`/`--docs-only`,
/// or no warnings) is simply not printed — same "omit, don't emit an empty
/// marker" contract the underlying JSON already uses.
pub fn render_search(json: &str) -> Result<String, BrainError> {
    let obj = parse_object(json)?;
    let mut out: Vec<String> = Vec::new();

    if let Some(tasks) = obj.get("tasks").and_then(|v| v.as_array()) {
        out.push("== tasks ==".to_string());
        out.push(render_records(tasks, SEARCH_TASK_COLUMNS));
    }
    if let Some(docs) = obj.get("docs").and_then(|v| v.as_array()) {
        out.push("== docs ==".to_string());
        out.push(render_records(docs, SEARCH_DOC_COLUMNS));
    }
    if let Some(warnings) = obj.get("warnings").and_then(|v| v.as_array()) {
        out.push("== warnings ==".to_string());
        for w in warnings {
            out.push(format!("warning: {}", scalar_to_string(w)));
        }
    }

    Ok(out.join("\n"))
}

/// Render a `BrainError` compact. Parses the error's own `to_json()` output
/// (the same JSON-string-in-the-middle pattern every other renderer here
/// uses) and re-emits it as `key=value` pairs after `ERROR_PREFIX`.
///
/// Deliberately NOT driven by a declared column list, unlike every renderer
/// above: `BrainError` has ~25 variants, each with its own extra-context
/// key set (`code`+`detail` on most). A fixed
/// column list would need one entry per variant for no safety benefit —
/// error output has no row-width invariant to defend (it is exactly one
/// line, and every field is self-labelled with its own key), so the
/// robustness `render_list` buys by refusing to iterate keys does not apply
/// here. `serde_json::Map` in this workspace is a `BTreeMap` (no
/// `preserve_order` feature), so the key order below is alphabetical and
/// deterministic run to run.
pub fn render_error(err: &BrainError) -> String {
    render_error_json(&err.to_json())
}

/// The renderer behind [`render_error`], over an error's JSON text. Separate so the unit tests
/// can feed it an object shape no `BrainError` variant produces today (no `code`, no `detail`).
fn render_error_json(raw: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return format!("{ERROR_PREFIX}{}", sanitize(raw));
    };
    let Some(obj) = value.as_object() else {
        return format!("{ERROR_PREFIX}{}", sanitize(raw));
    };

    let headline = obj
        .get("error")
        .and_then(serde_json::Value::as_str)
        .map(sanitize)
        .unwrap_or_else(|| "error".to_string());

    let mut line = format!("{ERROR_PREFIX}{headline}");
    for (k, v) in obj {
        if k == "error" {
            continue;
        }
        line.push(' ');
        line.push_str(k);
        line.push('=');
        line.push_str(&scalar_to_string(v));
    }
    line
}

/// `brain init`'s success record (R-3): `outcome`, `path`, then `stale_temp` as `0 item(s)` or one
/// `stale_temp: <path>` line per leftover, in the order given. Not a `Shape::Record`: that renders
/// an array as a count, which would hide the leftovers' paths. Every value passes `sanitize`.
pub fn render_init(outcome: &str, path: &str, stale_temp: &[String]) -> String {
    let mut lines = vec![
        format!("outcome: {}", sanitize(outcome)),
        format!("path: {}", sanitize(path)),
    ];
    if stale_temp.is_empty() {
        lines.push("stale_temp: 0 item(s)".to_string());
    } else {
        lines.extend(
            stale_temp
                .iter()
                .map(|p| format!("stale_temp: {}", sanitize(p))),
        );
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    // R-3: every C0 control (0x00-0x1F), DEL and every C1 control (U+0080-U+009F)
    // becomes one space; every other character is kept; the character count never changes.
    #[test]
    fn sanitize_replaces_c0_del_and_c1_controls_with_one_space_each_and_keeps_the_rest() {
        let mut state: u64 = 0xC0DE_C0DE_1234_5678;
        let pool: Vec<char> = (0u32..0x120)
            .chain([0x2028, 0x2029, 0x00A0, 0x00AD, 0x1F600])
            .filter_map(char::from_u32)
            .collect();
        for _ in 0..1_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let len = (state % 24) as usize;
            let mut s = String::new();
            let mut st = state;
            for _ in 0..len {
                st ^= st << 13;
                st ^= st >> 7;
                st ^= st << 17;
                s.push(pool[(st % pool.len() as u64) as usize]);
            }
            let want: String = s
                .chars()
                .map(|c| {
                    if matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}' | '\u{80}'..='\u{9f}') {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
            assert_eq!(sanitize(&s), want, "{s:?}");
        }
        assert_eq!(sanitize("a\u{1b}[31m\u{85}b\u{7f}"), "a [31m b ");
    }

    // ─── The row-width invariant ───────────────────────────────────────────

    /// Seeded record with a `None`/absent field: field_count must still
    /// equal header_count. This is the test that fails if a future edit
    /// swaps `render_records` back to iterating a record's own keys.
    #[test]
    fn list_row_field_count_matches_header_count_when_a_field_is_absent() {
        let json = r#"[{"id": 1, "title": "has everything", "status": "open"},
                       {"id": 2, "title": "missing status"}]"#;
        let columns = &["id", "status", "title"];
        let out = render_list(json, columns).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3, "header + 2 rows");
        for line in &lines {
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(
                fields.len(),
                columns.len(),
                "row {line:?} must carry exactly {} fields, got {}",
                columns.len(),
                fields.len()
            );
        }
        // The absent `status` on row 2 renders NIL, in its declared column
        // position — not a dropped column that shifts `title` left.
        assert_eq!(lines[2], "2\tnil\tmissing status");
    }

    /// Second seeded-violation case: a value that
    /// itself contains a literal tab must not silently add a column. This is
    /// the hazard `field_or_nil`'s `NIL` marker does NOT cover — sanitizing
    /// embedded delimiters is what does.
    #[test]
    fn list_row_field_count_matches_header_count_when_a_value_contains_a_tab() {
        let json = r#"[{"id": 1, "title": "line1\tline2", "status": "open"}]"#;
        let columns = &["id", "status", "title"];
        let out = render_list(json, columns).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        let fields: Vec<&str> = lines[1].split('\t').collect();
        assert_eq!(fields.len(), columns.len());
        assert_eq!(fields[2], "line1 line2");
    }

    #[test]
    fn embedded_newline_is_sanitized_too() {
        let json = r#"[{"id": 1, "title": "line1\nline2", "status": "open"}]"#;
        let out = render_list(json, &["id", "status", "title"]).unwrap();
        assert!(!out.contains("line1\nline2"));
        assert!(out.contains("line1 line2"));
    }

    #[test]
    fn header_is_the_declared_column_list_not_derived_from_data() {
        // The record carries an extra key (`secret`) the caller never
        // declared — it must not leak into the header or the row.
        let json = r#"[{"id": 1, "title": "t", "secret": "should not appear"}]"#;
        let out = render_list(json, &["id", "title"]).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "id\ttitle");
        assert_eq!(lines[1], "1\tt");
        assert!(!out.contains("secret"));
    }

    #[test]
    fn empty_list_renders_header_only_not_a_human_sentence() {
        let out = render_list("[]", &["id", "title"]).unwrap();
        assert_eq!(out, "id\ttitle");
    }

    // ─── NIL rendering ──────────────────────────────────────────────────

    #[test]
    fn json_null_and_absent_key_both_render_nil() {
        let json = r#"[{"id": 1, "title": null}, {"id": 2}]"#;
        let out = render_list(json, &["id", "title"]).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[1], "1\tnil");
        assert_eq!(lines[2], "2\tnil");
    }

    #[test]
    fn empty_string_is_not_nil() {
        // A present-but-empty string is a real value, distinct from absence.
        let json = r#"[{"id": 1, "title": ""}]"#;
        let out = render_list(json, &["id", "title"]).unwrap();
        assert_eq!(out.lines().nth(1).unwrap(), "1\t");
    }

    #[test]
    fn empty_array_renders_a_count_not_nil() {
        let json = r#"[{"id": 1, "subtasks": []}]"#;
        let out = render_list(json, &["id", "subtasks"]).unwrap();
        assert_eq!(out.lines().nth(1).unwrap(), "1\t0 item(s)");
    }

    // ─── Record (single-record reads) ──────────────────────────────────

    #[test]
    fn record_renders_labelled_lines_in_declared_order() {
        let json = r#"{"id": 5, "status": "open", "title": "t", "description": null}"#;
        let out = render_record(json, &["id", "status", "title", "description"]).unwrap();
        assert_eq!(out, "id: 5\nstatus: open\ntitle: t\ndescription: nil");
    }

    #[test]
    fn record_omits_undeclared_fields() {
        let json = r#"{"id": 5, "secret": "nope"}"#;
        let out = render_record(json, &["id"]).unwrap();
        assert_eq!(out, "id: 5");
    }

    // ─── Tree ───────────────────────────────────────────────────────────

    #[test]
    fn tree_flattens_depth_first_with_injected_depth_column() {
        let json = r#"[
            {"id": 1, "title": "root", "children": [
                {"id": 2, "title": "child", "children": []}
            ]},
            {"id": 3, "title": "root2", "children": []}
        ]"#;
        let out = render_tree(json, &["depth", "id", "title"]).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "depth\tid\ttitle");
        assert_eq!(lines[1], "0\t1\troot");
        assert_eq!(lines[2], "1\t2\tchild");
        assert_eq!(lines[3], "0\t3\troot2");
    }

    // ─── Search ─────────────────────────────────────────────────────────

    #[test]
    fn search_renders_only_present_sections() {
        let json = r#"{"tasks": [{"id": 1, "title": "t", "status": "open"}]}"#;
        let out = render_search(json).unwrap();
        assert!(out.contains("== tasks =="));
        assert!(!out.contains("== docs =="));
        assert!(!out.contains("== warnings =="));
    }

    #[test]
    fn search_renders_warnings_as_plain_lines() {
        let json = r#"{"docs": [], "warnings": ["walk error: /x: denied"]}"#;
        let out = render_search(json).unwrap();
        assert!(out.contains("== warnings =="));
        assert!(out.contains("warning: walk error: /x: denied"));
    }

    // ─── Errors ─────────────────────────────────────────────────────────

    #[test]
    fn error_line_carries_the_fixed_prefix_and_the_message() {
        let err = BrainError::NotFound {
            entity: "task",
            id: 999,
        };
        let line = render_error(&err);
        assert!(line.starts_with(ERROR_PREFIX));
        assert!(line.contains("task not found"));
        assert!(line.contains("code=NOT_FOUND"));
        assert!(line.contains("id 999"));
    }

    #[test]
    fn error_prefix_cannot_collide_with_a_declared_header() {
        // No declared column list anywhere in this module starts with `!` —
        // structurally checked here rather than by convention: the prefix
        // itself is the only defense, so pin that it is distinctive.
        assert!(ERROR_PREFIX.starts_with('!'));
        assert!(!SEARCH_TASK_COLUMNS.join("\t").starts_with('!'));
        assert!(!SEARCH_DOC_COLUMNS.join("\t").starts_with('!'));
    }

    // Every `BrainError` variant carries `code` and `detail` today, so no variant can drive this
    // shape; the property is pinned on the renderer through a constructed error object.
    // Given an error object with only the `error` key, When it is rendered, Then the line is the
    // prefix and the headline, with no `code=` or `detail=` pair invented.
    #[test]
    fn error_object_without_code_or_detail_still_renders() {
        let line = render_error_json(r#"{"error":"something broke"}"#);
        assert_eq!(line, "!ERROR: something broke");
    }

    // Given an error object with no `error` key and one unrelated key, Then the headline
    // defaults to `error` and the key renders as `key=value`.
    #[test]
    fn error_object_without_headline_renders_the_default_headline_and_its_keys() {
        let line = render_error_json(r#"{"extra":"x"}"#);
        assert_eq!(line, "!ERROR: error extra=x");
    }
}
