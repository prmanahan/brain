//! `disclosure-check` (R-69): matches the private-terms classes and the path forms over
//! HEAD's committed tree, or over the files named as arguments. It is a control, so every
//! inability to evaluate is a refusal (exit status 2), never a pass; a refusal prints nothing on
//! stdout and its message never holds terms-file content: any text of any terms-file line, comment
//! lines included, and any matched text in a path name. A refusal about a terms-file line holds
//! `terms line <n>`, one about a form holds `form <id>`, and the others name neither.
//!
//! Command line: `disclosure-check [--require-terms] [PATH...]`. `DISCLOSURE_TERMS` names the
//! terms file (`class<TAB>regex<TAB>seed[<TAB>seed ...]`; `#` comments and blank lines skipped).

use regex::{Regex, RegexBuilder};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// One run's inputs, injected so tests drive the real code without touching process globals.
struct Invocation {
    /// Command-line arguments after the program name.
    args: Vec<OsString>,
    /// The value of `DISCLOSURE_TERMS`, if set.
    terms_var: Option<OsString>,
    /// The repository whose HEAD tree is read when no path arguments are given.
    repo: PathBuf,
}

/// A refusal (exit status 2). Its text never holds terms-file content. The variants carrying a
/// `line` print `terms line <n>`, [`Refusal::FormControl`] prints `form <id>`, and no other variant
/// names either.
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    /// A built-in form did not match its seed (or did not compile).
    FormControl(String),
    /// A terms class did not match a seed, or its upper-case or title-case form.
    TermsControl { line: usize },
    /// `--require-terms` with `DISCLOSURE_TERMS` unset.
    TermsUnset,
    /// The terms file is absent or unreadable, with the OS error's kind (never the path).
    TermsUnreadable(std::io::ErrorKind),
    /// The terms file is not UTF-8.
    TermsNotUtf8,
    /// A terms line repeats an earlier line's class name.
    TermsDuplicateClass { line: usize },
    /// A terms line lacks a class name, a regex or a seed.
    TermsMalformed { line: usize },
    /// A terms regex does not compile.
    TermsBadRegex { line: usize },
    /// The terms file loaded zero classes.
    TermsNoClasses,
    /// Zero files were read.
    ZeroFiles,
    /// The path argument at this 1-based position cannot be read as a file.
    PathArgUnreadable { position: usize },
    /// A git command failed or answered in a shape this program does not know.
    Git(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::FormControl(id) => write!(f, "control failed for form {id}"),
            Refusal::TermsControl { line } => write!(f, "control failed for terms line {line}"),
            Refusal::TermsUnset => {
                f.write_str("--require-terms given and DISCLOSURE_TERMS is unset")
            }
            Refusal::TermsUnreadable(kind) => write!(f, "the terms file cannot be read ({kind})"),
            Refusal::TermsNotUtf8 => f.write_str("the terms file is not UTF-8"),
            Refusal::TermsDuplicateClass { line } => {
                write!(f, "terms line {line} repeats an earlier class name")
            }
            Refusal::TermsMalformed { line } => write!(f, "terms line {line} is malformed"),
            Refusal::TermsBadRegex { line } => {
                write!(f, "the regex on terms line {line} does not compile")
            }
            Refusal::TermsNoClasses => f.write_str("the terms file holds zero classes"),
            Refusal::ZeroFiles => f.write_str("zero files were read"),
            Refusal::PathArgUnreadable { position } => {
                write!(
                    f,
                    "path argument {position} does not exist or cannot be read"
                )
            }
            Refusal::Git(what) => write!(f, "git error: {what}"),
        }
    }
}

/// A built-in form: an id, its case-sensitive pattern and the seed it must match.
struct Form {
    id: String,
    regex: String,
    seed: String,
}

/// F-1 (the macOS home root) and F-2 (its dash-encoded form). Written from fragments so this source
/// holds no instance of either (R-69, W2): the check run over this file must find nothing.
fn forms() -> Vec<Form> {
    let f1 = ["/", "Users", "/"].concat();
    let f2 = ["-", "Users", "-"].concat();
    vec![
        Form {
            id: "F-1".into(),
            seed: format!("{f1}seed"),
            regex: regex::escape(&f1),
        },
        Form {
            id: "F-2".into(),
            seed: format!("{f2}seed"),
            regex: regex::escape(&f2),
        },
    ]
}

/// Each form is compiled case-sensitively with `^`/`$` at line boundaries, as the terms are (less the case rule).
fn compile_forms(forms: &[Form]) -> Result<Vec<(String, Regex)>, Refusal> {
    forms
        .iter()
        .map(|form| {
            let re = RegexBuilder::new(&form.regex)
                .multi_line(true)
                .build()
                .map_err(|_cause| Refusal::FormControl(form.id.clone()))?;
            if !re.is_match(&form.seed) {
                return Err(Refusal::FormControl(form.id.clone()));
            }
            Ok((form.id.clone(), re))
        })
        .collect()
}

/// Python's `str.title()`: the first cased letter of each run of letters upper-cased, the rest
/// lower-cased, every uncased character (digits, apostrophes) ending a run.
///
/// Equivalent to Python for ASCII and for characters with a simple one-to-one case mapping. It
/// differs where Python uses a titlecase mapping or context: U+01C5-style digraphs (Python's
/// `title()` yields the titlecase form, this yields the upper-case one), `ß` and ligatures (Python
/// titlecases to `Ss`/`Fi`, this upper-cases to `SS`/`FI`), the final-sigma rule (Python lowers a
/// word-final capital sigma to `ς`, this lowers it to `σ`), the Greek iota-subscript letters such as
/// U+1FB3 (Python's `title()` yields one titlecase character, this the two-character upper-case
/// form) and the Georgian letters such as U+10D0 (Python's `title()` leaves them, this yields the
/// Mtavruli capital). For a class that names one of these letters, this control and a Python implementation can
/// disagree; case-insensitive matching does not remove every such difference, since a two-character
/// mapping is not a case fold of one character. Titlecase letters such as U+01C5 are neither lower
/// nor upper in Rust, so they count as uncased here (Python counts them as cased).
fn title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_cased = false;
    for c in s.chars() {
        let cased = c.is_lowercase() || c.is_uppercase();
        match (cased, prev_cased) {
            (true, true) => out.extend(c.to_lowercase()),
            (true, false) => out.extend(c.to_uppercase()),
            (false, _) => out.push(c),
        }
        prev_cased = cased;
    }
    out
}

/// A terms class: its line number in the terms file and its compiled regex.
struct Class {
    line: usize,
    regex: Regex,
}

/// Parses the terms file and runs each class's control: it must match each seed, and each seed's
/// `str.upper()` and `str.title()` form. The first line that fails refuses.
/// Only an empty line is blank: a whitespace-only line or an empty seed field is malformed.
fn load_terms(text: &str) -> Result<Vec<Class>, Refusal> {
    let mut classes = Vec::new();
    let mut names = BTreeSet::new();
    for (index, raw) in text.lines().enumerate() {
        let line = index + 1;
        if raw.starts_with('#') || raw.is_empty() {
            continue;
        }
        let mut fields = raw.split('\t');
        let (name, pattern) = (
            fields.next().unwrap_or_default(),
            fields.next().unwrap_or_default(),
        );
        let seeds: Vec<&str> = fields.collect();
        if name.is_empty() || pattern.is_empty() || seeds.is_empty() || seeds.contains(&"") {
            return Err(Refusal::TermsMalformed { line });
        }
        if !names.insert(name) {
            return Err(Refusal::TermsDuplicateClass { line });
        }
        let regex = RegexBuilder::new(pattern)
            .case_insensitive(true)
            .multi_line(true)
            .build()
            .map_err(|_cause| Refusal::TermsBadRegex { line })?;
        for seed in seeds {
            let held = [seed.to_owned(), seed.to_uppercase(), title_case(seed)]
                .iter()
                .all(|form| regex.is_match(form));
            if !held {
                return Err(Refusal::TermsControl { line });
            }
        }
        classes.push(Class { line, regex });
    }
    if classes.is_empty() {
        return Err(Refusal::TermsNoClasses);
    }
    Ok(classes)
}

/// What to scan: every path name, and the bytes of every file read.
struct Input {
    /// `(path name, contents)`; a name with no contents is a path listed but with no blob to read.
    entries: Vec<(String, Option<Vec<u8>>)>,
}

fn read_args(args: &[OsString]) -> Result<Input, Refusal> {
    let mut entries = Vec::new();
    for (index, arg) in args.iter().enumerate() {
        let bytes = std::fs::read(arg).map_err(|_cause| Refusal::PathArgUnreadable {
            position: index + 1,
        })?;
        entries.push((arg.to_string_lossy().into_owned(), Some(bytes)));
    }
    Ok(Input { entries })
}

fn git_failure(what: &str, status: std::process::ExitStatus) -> Refusal {
    Refusal::Git(format!("{what} failed ({status})"))
}

/// `git <args>` reading the repository that holds `repo`, found from that directory (R-69: HEAD of
/// the repository it runs in). git takes its repository, refs and objects from `GIT_` variables too,
/// and naming the ones that do has missed some, so every inherited one is dropped unless
/// [`drops_variable`] permits it. git sets `GIT_DIR` for hooks.
fn git_command(repo: &Path, args: &[&str]) -> Command {
    git_command_from(repo, args, std::env::vars_os().map(|(name, _value)| name))
}

/// Whether an inherited variable of this name is dropped from the check's git: every `GIT_` name but
/// `GIT_CEILING_DIRECTORIES`, which only stops the search for a repository, so it can make the check
/// refuse and cannot point it elsewhere.
fn drops_variable(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"GIT_") && name != "GIT_CEILING_DIRECTORIES"
}

/// [`git_command`] with the inherited variable names passed in.
fn git_command_from(
    repo: &Path,
    args: &[&str],
    inherited: impl Iterator<Item = OsString>,
) -> Command {
    let mut cmd = Command::new("git");
    for name in inherited.filter(|name| drops_variable(name)) {
        cmd.env_remove(name);
    }
    // The two that redirect most are removed whether or not they are inherited.
    cmd.args(args)
        .current_dir(repo)
        .env_remove("GIT_DIR")
        .env_remove("GIT_COMMON_DIR")
        // Replace refs would show other content than what is committed; read what lands.
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        // git's stderr is dropped, not forwarded: its messages can carry path names, and a
        // refusal prints only the exit status.
        .stderr(Stdio::null());
    cmd
}

/// HEAD's committed tree: `git ls-tree --full-tree -r -z HEAD` for the entries (NUL-separated, so no name is
/// quoted), then each blob, a symlink's target string included, through one `git cat-file --batch`.
fn read_head(repo: &Path) -> Result<Input, Refusal> {
    // --full-tree: from a subdirectory, list the whole tree, not that subtree.
    let listing = git_command(repo, &["ls-tree", "--full-tree", "-r", "-z", "HEAD"])
        .output()
        .map_err(|e| Refusal::Git(format!("cannot run git ls-tree: {}", e.kind())))?;
    if !listing.status.success() {
        return Err(git_failure("git ls-tree", listing.status));
    }
    let mut names = Vec::new();
    let mut shas = Vec::new();
    for record in listing.stdout.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let malformed = || Refusal::Git("unrecognised git ls-tree record".into());
        let tab = record
            .iter()
            .position(|b| *b == b'\t')
            .ok_or_else(malformed)?;
        let (meta, path) = (
            record.get(..tab).ok_or_else(malformed)?,
            record.get(tab + 1..).ok_or_else(malformed)?,
        );
        let meta = std::str::from_utf8(meta).map_err(|_cause| malformed())?;
        let mut parts = meta.split(' ');
        let (_mode, kind, sha) = (
            parts.next(),
            parts.next().ok_or_else(malformed)?,
            parts.next().ok_or_else(malformed)?,
        );
        let name = String::from_utf8_lossy(path).into_owned();
        match kind {
            "blob" => shas.push(Some(sha.to_owned())),
            // A gitlink (submodule) has no blob in this repository: its name is still checked.
            "commit" => shas.push(None),
            _ => return Err(malformed()),
        }
        names.push(name);
    }
    let blobs = read_blobs(repo, shas.iter().flatten())?;
    let mut blobs = blobs.into_iter();
    let mut entries = Vec::with_capacity(names.len());
    for (name, sha) in names.into_iter().zip(shas) {
        let bytes = match sha {
            Some(_) => Some(
                blobs
                    .next()
                    .ok_or_else(|| Refusal::Git("fewer blobs than entries".into()))?,
            ),
            None => None,
        };
        entries.push((name, bytes));
    }
    Ok(Input { entries })
}

/// Reads the blobs of `shas`, in order, through one `git cat-file --batch`. Stdin is fed from a
/// thread so a large tree cannot deadlock against the output pipe.
fn read_blobs<'a>(
    repo: &Path,
    shas: impl Iterator<Item = &'a String>,
) -> Result<Vec<Vec<u8>>, Refusal> {
    let shas: Vec<&String> = shas.collect();
    if shas.is_empty() {
        return Ok(Vec::new());
    }
    let mut child = git_command(repo, &["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| Refusal::Git(format!("cannot run git cat-file: {}", e.kind())))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| Refusal::Git("no stdin for git cat-file".into()))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| Refusal::Git("no stdout from git cat-file".into()))?;
    let request: String = shas.iter().map(|s| format!("{s}\n")).collect();
    let (written, read) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(request.as_bytes()));
        let mut buf = Vec::new();
        let read = stdout.read_to_end(&mut buf).map(|_n| buf);
        (writer.join(), read)
    });
    let status = child
        .wait()
        .map_err(|e| Refusal::Git(format!("cannot wait for git cat-file: {}", e.kind())))?;
    if !status.success() {
        return Err(git_failure("git cat-file", status));
    }
    match written {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            return Err(Refusal::Git(format!(
                "cannot feed git cat-file: {}",
                e.kind()
            )));
        }
        Err(_panic) => return Err(Refusal::Git("the git cat-file feeder panicked".into())),
    }
    let output =
        read.map_err(|e| Refusal::Git(format!("cannot read git cat-file: {}", e.kind())))?;
    parse_batch(&output, shas.len())
}

/// Parses `git cat-file --batch` output: `<sha> <type> <size>\n<size bytes>\n`, `count` times, nothing after.
fn parse_batch(mut rest: &[u8], count: usize) -> Result<Vec<Vec<u8>>, Refusal> {
    let bad = || Refusal::Git("unrecognised git cat-file output".into());
    let mut blobs = Vec::with_capacity(count);
    for _ in 0..count {
        let nl = rest.iter().position(|b| *b == b'\n').ok_or_else(bad)?;
        let header =
            std::str::from_utf8(rest.get(..nl).ok_or_else(bad)?).map_err(|_cause| bad())?;
        let mut parts = header.split(' ');
        let (_sha, kind, size) = (
            parts.next(),
            parts.next().ok_or_else(bad)?,
            parts.next().ok_or_else(bad)?,
        );
        if kind != "blob" || parts.next().is_some() {
            return Err(bad());
        }
        let size: usize = size.parse().map_err(|_cause| bad())?;
        let body_start = nl + 1;
        let body_end = body_start.checked_add(size).ok_or_else(bad)?;
        blobs.push(rest.get(body_start..body_end).ok_or_else(bad)?.to_vec());
        if rest.get(body_end) != Some(&b'\n') {
            return Err(bad());
        }
        let next = body_end.checked_add(1).ok_or_else(bad)?;
        rest = rest.get(next..).ok_or_else(bad)?;
    }
    if rest.is_empty() {
        Ok(blobs)
    } else {
        Err(bad())
    }
}

/// Escapes every character of `text` that is not permitted to print literally. Permitted: an ASCII
/// graphic character other than a backslash, a space, and a character `char::is_alphanumeric`
/// accepts (so `\u{e9}`, CJK letters and `"` print as they are). Everything else is escaped:
/// `\xNN` up to U+00FF, `\u{XXXX}` above, and a backslash as `\\`, so an escape is unambiguous.
/// The four Hangul fillers (U+115F, U+1160, U+3164, U+FFA0), which render blank, are carved out of
/// the alphanumeric branch and escape. This is an allowlist and says nothing of which escaped
/// characters are dangerous. Combining marks that are Other_Alphabetic (for example U+0345 and
/// Indic vowel signs) count as alphanumeric and print literally; the other combining marks print
/// escaped, an accepted cost.
fn escape_controls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let cp = u32::from(c);
        if c == '\\' {
            out.push_str("\\\\");
        } else if (c.is_ascii_graphic() || c == ' ' || c.is_alphanumeric())
            // Hangul fillers are alphanumeric to Rust and render blank.
            && !matches!(cp, 0x115f | 0x1160 | 0x3164 | 0xffa0)
        {
            out.push(c);
        } else if cp <= 0xff {
            out.push_str(&format!("\\x{cp:02x}"));
        } else {
            out.push_str(&format!("\\u{{{cp:04x}}}"));
        }
    }
    out
}

/// What a run found, before printing.
struct Outcome {
    hits: Vec<String>,
    classes: usize,
    files: usize,
    non_utf8: usize,
}

/// Where in an entry a hit lies; a path-name hit sorts before any line.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Where {
    Path,
    Line(usize),
}

/// Which class hit: a built-in form by id, or a terms class by its terms-file line number.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Which {
    Form(String),
    Terms(usize),
}

impl fmt::Display for Which {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Which::Form(id) => write!(f, "form {id}"),
            Which::Terms(line) => write!(f, "terms {line}"),
        }
    }
}

/// The matchers a run holds: the forms and the terms classes.
struct Matchers {
    forms: Vec<(String, Regex)>,
    classes: Vec<Class>,
}

impl Matchers {
    fn all(&self) -> impl Iterator<Item = (Which, &Regex)> {
        let forms = self
            .forms
            .iter()
            .map(|(id, re)| (Which::Form(id.clone()), re));
        let terms = self
            .classes
            .iter()
            .map(|c| (Which::Terms(c.line), &c.regex));
        forms.chain(terms)
    }

    /// `text` with every non-empty match of every class replaced by `[#]`,
    /// so no printed path holds a matched text. If the matches cannot be laid over the text, the
    /// whole of it is masked rather than printed.
    fn mask(&self, text: &str) -> String {
        let mut ranges: Vec<(usize, usize)> = self
            .all()
            .flat_map(|(_which, re)| {
                re.find_iter(text)
                    .map(|m| (m.start(), m.end()))
                    .collect::<Vec<_>>()
            })
            .filter(|(start, end)| end > start)
            .collect();
        ranges.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (start, end) in ranges {
            match merged.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        let mut out = String::with_capacity(text.len());
        let mut pending = merged.into_iter().peekable();
        let mut masked_until = 0;
        for (i, c) in text.char_indices() {
            if i < masked_until {
                continue;
            }
            match pending.peek() {
                Some(&(start, end)) if start == i => {
                    out.push_str("[#]");
                    masked_until = end;
                    pending.next();
                }
                _ => out.push(c),
            }
        }
        if pending.next().is_some() {
            String::from("[#]")
        } else {
            out
        }
    }
}

fn scan(matchers: &Matchers, input: &Input) -> Outcome {
    let (mut hits, mut files, mut non_utf8) = (Vec::new(), 0, 0);
    for (name, bytes) in &input.entries {
        // A set: one line per distinct (location, class), in a stable order.
        let mut found: BTreeSet<(Where, Which)> = BTreeSet::new();
        for (which, re) in matchers.all() {
            if re.is_match(name) {
                found.insert((Where::Path, which));
            }
        }
        if let Some(bytes) = bytes {
            files += 1;
            let text = String::from_utf8_lossy(bytes);
            if matches!(text, Cow::Owned(_)) {
                non_utf8 += 1;
            }
            let newlines: Vec<usize> = text
                .bytes()
                .enumerate()
                .filter(|(_i, b)| *b == b'\n')
                .map(|(i, _b)| i)
                .collect();
            for (which, re) in matchers.all() {
                for m in re.find_iter(&text) {
                    let line = newlines.partition_point(|&at| at < m.start()) + 1;
                    found.insert((Where::Line(line), which.clone()));
                }
            }
        }
        if found.is_empty() {
            continue;
        }
        let shown = escape_controls(&matchers.mask(name));
        for (place, which) in found {
            hits.push(match place {
                Where::Path => format!("{shown}:path {which}"),
                Where::Line(line) => format!("{shown}:{line} {which}"),
            });
        }
    }
    Outcome {
        hits,
        classes: matchers.classes.len(),
        files,
        non_utf8,
    }
}

fn try_run(inv: &Invocation, err: &mut String) -> Result<Outcome, Refusal> {
    let mut require_terms = false;
    let mut paths = Vec::new();
    for arg in &inv.args {
        if arg == "--require-terms" {
            require_terms = true;
        } else {
            paths.push(arg.clone());
        }
    }
    let forms = compile_forms(&forms())?;
    let classes = match &inv.terms_var {
        None if require_terms => return Err(Refusal::TermsUnset),
        None => {
            err.push_str("terms: SKIPPED, DISCLOSURE_TERMS unset\n");
            Vec::new()
        }
        Some(path) => {
            let bytes = std::fs::read(path).map_err(|e| Refusal::TermsUnreadable(e.kind()))?;
            let text = String::from_utf8(bytes).map_err(|_cause| Refusal::TermsNotUtf8)?;
            load_terms(&text)?
        }
    };
    let input = if paths.is_empty() {
        read_head(&inv.repo)?
    } else {
        read_args(&paths)?
    };
    if input.entries.iter().all(|(_name, bytes)| bytes.is_none()) {
        return Err(Refusal::ZeroFiles);
    }
    Ok(scan(&Matchers { forms, classes }, &input))
}

/// Runs the check; returns the exit status. Output is appended to `out` (stdout) and `err` (stderr)
/// and a refusal leaves `out` empty.
fn run(inv: &Invocation, out: &mut String, err: &mut String) -> u8 {
    match try_run(inv, err) {
        Err(refusal) => {
            err.push_str(&format!("disclosure-check: refused: {refusal}\n"));
            2
        }
        Ok(outcome) => {
            err.push_str(&format!(
                "classes: {}, files: {}, non-utf8: {}\n",
                outcome.classes, outcome.files, outcome.non_utf8
            ));
            for hit in &outcome.hits {
                out.push_str(hit);
                out.push('\n');
            }
            u8::from(!outcome.hits.is_empty())
        }
    }
}

fn main() {
    let inv = Invocation {
        args: std::env::args_os().skip(1).collect(),
        terms_var: std::env::var_os("DISCLOSURE_TERMS"),
        repo: PathBuf::from("."),
    };
    let (mut out, mut err) = (String::new(), String::new());
    let status = run(&inv, &mut out, &mut err);
    // A report that cannot be written is a failure, never a pass: hits not shown would read as none.
    let stdout_ok = std::io::stdout().write_all(out.as_bytes()).is_ok();
    let stderr_ok = std::io::stderr().write_all(err.as_bytes()).is_ok();
    std::process::exit(if stdout_ok && stderr_ok {
        i32::from(status)
    } else {
        2
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::process::Command;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    use tempfile::TempDir;

    // Every form instance and every term below is assembled from fragments, so this source holds no
    // instance (R-69; `self_source_holds_no_form_instance` checks it).
    fn inst1() -> String {
        ["/", "Users", "/"].concat()
    }
    fn inst2() -> String {
        ["-", "Users", "-"].concat()
    }

    /// Runs `git` in a fixture repository with no inherited `GIT_` variable and none of the host's git
    /// configuration reaching it: an inherited `GIT_DIR` would otherwise turn a fixture's commit onto
    /// a real repository.
    fn fixture_git(dir: &Path, args: &[&str]) -> std::process::Output {
        let home = TempDir::new().unwrap();
        let mut cmd = Command::new("git");
        // Every inherited `GIT_` variable goes first; the ones the fixture needs are set after.
        for (name, _value) in std::env::vars_os() {
            if name.as_encoded_bytes().starts_with(b"GIT_") {
                cmd.env_remove(name);
            }
        }
        cmd.args(args)
            .current_dir(dir)
            .env_remove("XDG_CONFIG_HOME")
            .env("HOME", home.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid");
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        out
    }

    fn git(dir: &Path, args: &[&str]) {
        fixture_git(dir, args);
    }

    /// A fixture repository in a temporary directory.
    struct Fx {
        dir: TempDir,
    }
    impl Fx {
        fn new() -> Fx {
            let dir = TempDir::new().unwrap();
            git(dir.path(), &["init", "-q", "-b", "main"]);
            Fx { dir }
        }
        fn path(&self) -> &Path {
            self.dir.path()
        }
        fn write(&self, name: &str, bytes: &[u8]) {
            let p = self.path().join(name);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(p, bytes).unwrap();
        }
        fn symlink(&self, name: &str, target: &str) {
            std::os::unix::fs::symlink(target, self.path().join(name)).unwrap();
        }
        fn commit(&self) {
            git(self.path(), &["add", "-A"]);
            git(self.path(), &["commit", "-q", "--allow-empty", "-m", "x"]);
        }
        /// A repository holding `files`, committed.
        fn with(files: &[(&str, &str)]) -> Fx {
            let fx = Fx::new();
            for (n, c) in files {
                fx.write(n, c.as_bytes());
            }
            fx.commit();
            fx
        }
    }

    struct Res {
        status: u8,
        out: String,
        err: String,
    }
    impl Res {
        fn out_lines(&self) -> Vec<&str> {
            self.out.lines().collect()
        }
    }

    fn go(repo: &Path, args: &[&OsStr], terms: Option<&OsStr>) -> Res {
        let inv = Invocation {
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            terms_var: terms.map(OsStr::to_owned),
            repo: repo.to_owned(),
        };
        let (mut out, mut err) = (String::new(), String::new());
        let status = run(&inv, &mut out, &mut err);
        Res { status, out, err }
    }

    /// A terms file outside the fixture repository.
    struct Terms {
        dir: TempDir,
    }
    impl Terms {
        fn new(content: &str) -> Terms {
            let dir = TempDir::new().unwrap();
            std::fs::write(dir.path().join("terms"), content).unwrap();
            Terms { dir }
        }
        fn path(&self) -> PathBuf {
            self.dir.path().join("terms")
        }
    }

    /// Run over `fx` with the terms content `terms` (None: `DISCLOSURE_TERMS` unset).
    fn check(fx: &Fx, terms: Option<&str>) -> Res {
        match terms {
            None => go(fx.path(), &[], None),
            Some(c) => {
                let t = Terms::new(c);
                go(fx.path(), &[], Some(t.path().as_os_str()))
            }
        }
    }

    const CLEAN: &[(&str, &str)] = &[
        ("a.txt", "alpha\n"),
        ("b.txt", "beta\n"),
        ("c.txt", "gamma\n"),
    ];

    // ---- Half 1: input, controls, counts, refusals (R-69 Input, Controls, Counts, statuses) ----

    #[test]
    fn refuses_terms_var_naming_dev_null() {
        // Given a clean repository and DISCLOSURE_TERMS=/dev/null
        // When it runs, Then it exits 2 (zero classes load) and prints no hit.
        let fx = Fx::with(CLEAN);
        let r = go(fx.path(), &[], Some(OsStr::new("/dev/null")));
        assert_eq!(r.status, 2, "{}", r.err);
        assert_eq!(r.out, "");
    }

    #[test]
    fn refuses_comments_only_terms_file() {
        let fx = Fx::with(CLEAN);
        let r = check(&fx, Some("# one\n\n# two\n"));
        assert_eq!(r.status, 2, "{}", r.err);
    }

    #[test]
    fn refuses_empty_head_tree() {
        // Given a repository whose HEAD tree is empty
        let fx = Fx::with(&[]);
        let r = check(&fx, None);
        assert_eq!(r.status, 2, "{}", r.err);
        assert_eq!(r.out, "");
    }

    #[test]
    fn refuses_when_not_a_git_repository() {
        let d = TempDir::new().unwrap();
        let r = go(d.path(), &[], None);
        assert_eq!(r.status, 2, "{}", r.err);
        // The refusal is the git error itself, not the empty listing it would otherwise leave.
        assert!(r.err.contains("git error"), "{}", r.err);
        assert_names_neither(&r);
    }

    #[test]
    fn refuses_absent_terms_path() {
        let fx = Fx::with(CLEAN);
        let r = go(
            fx.path(),
            &[],
            Some(OsStr::new("/nonexistent-dir-for-test/terms")),
        );
        assert_eq!(r.status, 2, "{}", r.err);
        assert_names_neither(&r);
    }

    #[test]
    fn refuses_path_argument_that_does_not_exist() {
        let d = TempDir::new().unwrap();
        let missing = d.path().join("nope");
        let r = go(d.path(), &[missing.as_os_str()], None);
        assert_eq!(r.status, 2, "{}", r.err);
        assert_eq!(r.out, "");
    }

    #[test]
    fn refuses_path_argument_naming_a_directory() {
        let d = TempDir::new().unwrap();
        let r = go(d.path(), &[d.path().as_os_str()], None);
        assert_eq!(r.status, 2, "{}", r.err);
    }

    #[test]
    fn refuses_class_that_misses_its_seed_and_names_the_line() {
        // Given a class on terms-file line 3 whose regex does not match its seed
        let fx = Fx::with(CLEAN);
        let r = check(
            &fx,
            Some("# c\nok\tqzx[0-9]+\tqzx1\nbad\tqzx[0-9]+\tqzy1\n"),
        );
        assert_eq!(r.status, 2, "{}", r.err);
        assert!(r.err.contains("terms line 3"), "{}", r.err);
        assert!(!r.err.contains("line 2"), "{}", r.err);
    }

    #[test]
    fn refuses_class_that_misses_its_upper_case_seed() {
        // Given a case-sensitive class: seed matches, its str.upper() form does not
        let fx = Fx::with(CLEAN);
        let r = check(&fx, Some("c\t(?-i)qzx\tqzx\n"));
        assert_eq!(r.status, 2, "{}", r.err);
        assert!(r.err.contains("terms line 1"), "{}", r.err);
    }

    #[test]
    fn refuses_class_that_misses_its_title_case_seed() {
        // Given a class matching the seed and its upper-case form but not its title-case form
        let fx = Fx::with(CLEAN);
        let r = check(&fx, Some("c\t(?-i)qzx kv|QZX KV\tqzx kv\n"));
        assert_eq!(r.status, 2, "{}", r.err);
        assert!(r.err.contains("terms line 1"), "{}", r.err);
    }

    #[test]
    fn every_seed_of_a_class_is_controlled() {
        // Given two seeds, the second missing
        let fx = Fx::with(CLEAN);
        let r = check(&fx, Some("c\tqzx[0-9]\tqzx1\tqzy2\n"));
        assert_eq!(r.status, 2, "{}", r.err);
    }

    #[test]
    fn refuses_regex_that_does_not_compile_and_never_prints_it() {
        let fx = Fx::with(CLEAN);
        let r = check(&fx, Some("c\tqzxmark(\tqzxmark\n"));
        assert_eq!(r.status, 2, "{}", r.err);
        assert!(r.err.contains("terms line 1"), "{}", r.err);
        assert!(!r.err.contains("qzxmark"), "{}", r.err);
    }

    #[test]
    fn refuses_malformed_line_without_a_seed_or_regex() {
        for body in ["c\tqzx\n", "c\n", "\tqzx\tqzx\n", "c\t\tqzx\n"] {
            let fx = Fx::with(CLEAN);
            let r = check(&fx, Some(body));
            assert_eq!(r.status, 2, "{body:?}: {}", r.err);
            assert!(r.err.contains("terms line 1"), "{body:?}: {}", r.err);
        }
    }

    #[test]
    fn refuses_terms_file_that_is_not_utf8() {
        let fx = Fx::with(CLEAN);
        let d = TempDir::new().unwrap();
        let p = d.path().join("terms");
        std::fs::write(&p, b"c\tqzx\tqzx\xff\n").unwrap();
        let r = go(fx.path(), &[], Some(p.as_os_str()));
        assert_eq!(r.status, 2, "{}", r.err);
    }

    #[test]
    fn refusal_messages_hold_no_terms_content() {
        // Property: whatever is wrong with a terms file, the refusal text holds none of its content.
        // Each marker is distinct per scenario; class name, regex and seed all carry it.
        let scenarios = [
            "# {m}\n{m}\t{m}(\t{m}\n",
            "{m}\t{m}x\t{m}\n",
            "{m}\t(?-i){m}\t{m}\n",
            "{m}\t{m}\n",
            "{m}\n",
        ];
        for (i, tpl) in scenarios.iter().enumerate() {
            let marker = format!("qzxmk{i}zz");
            let body = tpl.replace("{m}", &marker);
            let fx = Fx::with(CLEAN);
            let r = check(&fx, Some(&body));
            assert_eq!(r.status, 2, "scenario {i}: {}", r.err);
            assert!(!r.err.contains(&marker), "scenario {i}: {}", r.err);
            assert!(!r.out.contains(&marker), "scenario {i}: {}", r.out);
            assert!(r.err.contains("terms line "), "scenario {i}: {}", r.err);
        }
    }

    #[test]
    fn refusal_of_a_form_control_names_the_form_id() {
        // In-crate: a form whose seed does not match it refuses (R-69 Controls).
        let bad = Form {
            id: "F-9".into(),
            regex: "qzx".into(),
            seed: "qzy".into(),
        };
        let refusal = compile_forms(&[bad]).err().unwrap();
        assert_eq!(refusal, Refusal::FormControl("F-9".into()));
        assert!(refusal.to_string().contains("form F-9"), "{refusal}");
    }

    #[test]
    fn every_form_matches_its_own_seed() {
        assert_eq!(compile_forms(&forms()).err(), None);
        assert_eq!(forms().len(), 2);
    }

    #[test]
    fn exit_2_without_terms_when_required() {
        let fx = Fx::with(CLEAN);
        let r = go(fx.path(), &[OsStr::new("--require-terms")], None);
        assert_eq!(r.status, 2, "{}", r.err);
        assert_eq!(r.out, "");
        assert_names_neither(&r);
    }

    #[test]
    fn runs_forms_only_and_says_so_when_terms_unset() {
        let fx = Fx::with(CLEAN);
        let r = check(&fx, None);
        assert_eq!(r.status, 0, "{}", r.err);
        assert!(
            r.err
                .lines()
                .any(|l| l == "terms: SKIPPED, DISCLOSURE_TERMS unset"),
            "{}",
            r.err
        );
    }

    #[test]
    fn forms_still_hit_when_terms_unset() {
        let fx = Fx::with(&[("a.txt", &format!("x {}y\n", inst1()))]);
        let r = check(&fx, None);
        assert_eq!(r.status, 1, "{}", r.err);
    }

    #[test]
    fn require_terms_with_a_terms_file_runs_normally() {
        let fx = Fx::with(CLEAN);
        let t = Terms::new("c\tqzx[0-9]\tqzx1\n");
        let r = go(
            fx.path(),
            &[OsStr::new("--require-terms")],
            Some(t.path().as_os_str()),
        );
        assert_eq!(r.status, 0, "{}", r.err);
        assert!(!r.err.contains("SKIPPED"), "{}", r.err);
    }

    #[test]
    fn prints_counts_on_a_clean_fixture() {
        // Given three files and a terms file of two classes
        let fx = Fx::with(CLEAN);
        let r = check(
            &fx,
            Some("# comment\n\nc1\tqzx[0-9]\tqzx1\nc2\tqzw[0-9]\tqzw1\tqzw2\n"),
        );
        assert_eq!(r.status, 0, "{}", r.err);
        assert!(
            r.err
                .lines()
                .any(|l| l == "classes: 2, files: 3, non-utf8: 0"),
            "{}",
            r.err
        );
        assert_eq!(r.out, "");
    }

    #[test]
    fn counts_line_is_not_printed_with_a_term() {
        let fx = Fx::with(CLEAN);
        let r = check(&fx, Some("qzxname\tqzxre[0-9]\tqzxre1\n"));
        assert_eq!(r.status, 0, "{}", r.err);
        assert!(
            r.err
                .lines()
                .any(|l| l == "classes: 1, files: 3, non-utf8: 0"),
            "{}",
            r.err
        );
        for needle in ["qzxname", "qzxre"] {
            assert!(!r.err.contains(needle), "{}", r.err);
        }
    }

    #[test]
    fn counts_with_unset_terms_report_zero_classes() {
        let fx = Fx::with(CLEAN);
        let r = check(&fx, None);
        assert!(
            r.err
                .lines()
                .any(|l| l == "classes: 0, files: 3, non-utf8: 0"),
            "{}",
            r.err
        );
    }

    #[test]
    fn counts_each_committed_symlink_as_a_file() {
        let fx = Fx::new();
        fx.write("a.txt", b"alpha\n");
        fx.symlink("ln", "a.txt");
        fx.commit();
        let r = check(&fx, None);
        assert!(
            r.err
                .lines()
                .any(|l| l == "classes: 0, files: 2, non-utf8: 0"),
            "{}",
            r.err
        );
    }

    #[test]
    fn path_arguments_read_those_files_and_count_them() {
        // Given two files on disk, in no repository
        let d = TempDir::new().unwrap();
        std::fs::write(d.path().join("one"), "alpha\n").unwrap();
        std::fs::write(d.path().join("two"), b"beta\xff\n").unwrap();
        let (a, b) = (d.path().join("one"), d.path().join("two"));
        let r = go(d.path(), &[a.as_os_str(), b.as_os_str()], None);
        assert_eq!(r.status, 0, "{}", r.err);
        assert!(
            r.err
                .lines()
                .any(|l| l == "classes: 0, files: 2, non-utf8: 1"),
            "{}",
            r.err
        );
    }

    #[test]
    fn title_case_follows_python_str_title() {
        assert_eq!(title_case("abc def"), "Abc Def");
        assert_eq!(title_case("ABC dEF"), "Abc Def");
        assert_eq!(title_case("o'neil x1y"), "O'Neil X1Y");
        assert_eq!(
            title_case("caf\u{e9} \u{e9}t\u{e9}"),
            "Caf\u{e9} \u{c9}t\u{e9}"
        );
        assert_eq!(title_case(""), "");
    }

    // ---- Half 2: matching, output, masking ----

    #[test]
    fn prints_one_hit_line_per_form_instance_and_never_the_instance() {
        // Given a file with one instance of each form
        let body = format!("clean\nx {}y\nclean\nz{}w\n", inst1(), inst2());
        let fx = Fx::with(&[("a.txt", &body)]);
        let r = check(&fx, None);
        assert_eq!(r.status, 1, "{}", r.err);
        assert_eq!(r.out_lines(), ["a.txt:2 form F-1", "a.txt:4 form F-2"]);
    }

    #[test]
    fn forms_match_case_sensitively() {
        let lower = ["/", "users", "/"].concat();
        let upper = ["-", "USERS", "-"].concat();
        let fx = Fx::with(&[("a.txt", &format!("{lower} {upper}\n"))]);
        let r = check(&fx, None);
        assert_eq!(r.status, 0, "{}", r.err);
    }

    #[test]
    fn terms_hit_is_reported_under_the_terms_file_line_number() {
        // Given a class on terms-file line 4 (comment and blank lines count)
        let fx = Fx::with(&[("f.txt", "one\ntwo qzx7 three\n")]);
        let r = check(
            &fx,
            Some("# c\n\nqzw\tqzw[0-9]\tqzw1\nqzx\tqzx[0-9]\tqzx1\n"),
        );
        assert_eq!(r.status, 1, "{}", r.err);
        assert_eq!(r.out_lines(), ["f.txt:2 terms 4"]);
    }

    #[test]
    fn terms_classes_match_case_insensitively() {
        let fx = Fx::with(&[("f.txt", "QZX7\n")]);
        let r = check(&fx, Some("c\tqzx[0-9]\tqzx1\n"));
        assert_eq!(r.out_lines(), ["f.txt:1 terms 1"]);
    }

    #[test]
    fn terms_classes_match_unicode_other_case() {
        // Given a class holding a non-ASCII letter, and that letter's other case in the file
        let fx = Fx::with(&[("f.txt", "x \u{c9}t\u{c9} y\n")]);
        let r = check(&fx, Some("c\t\u{e9}t\u{e9}\t\u{e9}t\u{e9}\n"));
        assert_eq!(r.out_lines(), ["f.txt:1 terms 1"]);
    }

    #[test]
    fn match_across_a_line_break_is_reported_at_its_first_line() {
        let fx = Fx::with(&[("f.txt", "a\nb\nqzx\nqzy\nc\n")]);
        let r = check(&fx, Some("c\tqzx\\sqzy\tqzx qzy\n"));
        assert_eq!(r.out_lines(), ["f.txt:3 terms 1"]);
    }

    #[test]
    fn anchors_match_at_each_line_boundary() {
        // Given ^qzx$ : hit on a line that is exactly qzx, no hit inside a longer line
        let fx = Fx::with(&[("f.txt", "aqzxb\nqzx\nqzxb\n")]);
        let r = check(&fx, Some("c\t^qzx$\tqzx\n"));
        assert_eq!(r.out_lines(), ["f.txt:2 terms 1"]);
    }

    #[test]
    fn non_utf8_file_is_decoded_lossily_matched_and_counted() {
        let fx = Fx::new();
        let mut bytes = vec![0xff, 0xfe, b'\n'];
        bytes.extend_from_slice(format!("p {} q\n", inst1()).as_bytes());
        fx.write("bin.dat", &bytes);
        fx.commit();
        let r = check(&fx, None);
        assert_eq!(r.status, 1, "{}", r.err);
        assert_eq!(r.out_lines(), ["bin.dat:2 form F-1"]);
        assert!(
            r.err
                .lines()
                .any(|l| l == "classes: 0, files: 1, non-utf8: 1"),
            "{}",
            r.err
        );
    }

    #[test]
    fn invalid_bytes_become_replacement_characters_for_matching() {
        // Given a class that matches U+FFFD
        let fx = Fx::new();
        fx.write("bin.dat", b"a\xffb\n");
        fx.commit();
        let r = check(&fx, Some("c\t\u{fffd}\t\u{fffd}\n"));
        assert_eq!(r.out_lines(), ["bin.dat:1 terms 1"]);
    }

    #[test]
    fn hit_in_a_path_name_is_masked() {
        // Given a committed file whose name holds an instance of F-2
        let name = format!("a{}b.txt", inst2());
        let fx = Fx::with(&[(&name, "clean\n")]);
        let r = check(&fx, None);
        assert_eq!(r.status, 1, "{}", r.err);
        assert_eq!(r.out_lines(), ["a[#]b.txt:path form F-2"]);
    }

    #[test]
    fn hit_in_a_path_argument_string_is_masked() {
        // Given a file on disk under a directory whose name makes the argument string hold an F-1 instance
        let d = TempDir::new().unwrap();
        let sub = d.path().join("Users");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("f.txt"), "clean\n").unwrap();
        let arg = sub.join("f.txt");
        let r = go(d.path(), &[arg.as_os_str()], None);
        assert_eq!(r.status, 1, "{}", r.err);
        let want = format!(
            "{}[#]f.txt:path form F-1",
            arg.to_str().unwrap().split(&inst1()).next().unwrap()
        );
        assert_eq!(r.out_lines(), [want.as_str()]);
    }

    #[test]
    fn terms_matches_in_path_names_are_masked_too() {
        let fx = Fx::with(&[("fqzx12.txt", "clean\n")]);
        let r = check(&fx, Some("c\tqzx[0-9]+\tqzx1\n"));
        assert_eq!(r.out_lines(), ["f[#].txt:path terms 1"]);
    }

    #[test]
    fn each_of_two_separate_matches_in_a_path_name_is_masked_on_its_own() {
        // Given a name holding two matches of one class with other text between them (R-69 masking)
        let fx = Fx::with(&[("a-qzx1-mid-qzx2-b.txt", "clean\n")]);
        let r = check(&fx, Some("c\tqzx[0-9]\tqzx1\n"));
        assert_eq!(r.out_lines(), ["a-[#]-mid-[#]-b.txt:path terms 1"]);
    }

    #[test]
    fn overlapping_matches_in_a_path_name_leave_only_the_unmatched_text() {
        // Given two classes whose matches overlap inside one name
        let fx = Fx::with(&[("x-qzxabc-y.txt", "clean\n")]);
        let r = check(&fx, Some("one\tqzxab\tqzxab\ntwo\tabc\tabc\n"));
        assert_eq!(
            r.out_lines(),
            ["x-[#]-y.txt:path terms 1", "x-[#]-y.txt:path terms 2"]
        );
    }

    #[test]
    fn a_match_starting_at_a_line_end_is_reported_at_that_line() {
        // Given a match whose first character is the newline that ends line 2
        let fx = Fx::with(&[("f.txt", "a\nb\nqzx\n")]);
        let r = check(&fx, Some("c\t\\sqzx\t qzx\n"));
        assert_eq!(r.out_lines(), ["f.txt:2 terms 1"]);
    }

    #[test]
    fn content_hit_prints_the_masked_path_of_that_file() {
        // Given a file whose name and contents both hit
        let name = format!("a{}b.txt", inst2());
        let fx = Fx::with(&[(&name, &format!("{}\n", inst1()))]);
        let r = check(&fx, None);
        assert_eq!(r.out_lines().len(), 2, "{}", r.out);
        assert!(r.out_lines().contains(&"a[#]b.txt:1 form F-1"), "{}", r.out);
        assert!(
            r.out_lines().contains(&"a[#]b.txt:path form F-2"),
            "{}",
            r.out
        );
    }

    #[test]
    fn symlink_target_string_is_read_though_the_path_it_names_is_absent() {
        let fx = Fx::new();
        fx.symlink("ln", &format!("{}zz/missing", inst1()));
        fx.commit();
        let r = check(&fx, None);
        assert_eq!(r.status, 1, "{}", r.err);
        assert_eq!(r.out_lines(), ["ln:1 form F-1"]);
    }

    #[test]
    fn names_with_a_non_ascii_letter_and_a_quote_are_read_and_counted() {
        let body = format!("{}\n", inst1());
        let fx = Fx::with(&[("caf\u{e9}.txt", &body), ("q\"uote.txt", &body)]);
        let r = check(&fx, None);
        assert_eq!(r.status, 1, "{}", r.err);
        let mut lines = r.out_lines();
        lines.sort_unstable();
        assert_eq!(
            lines,
            ["caf\u{e9}.txt:1 form F-1", "q\"uote.txt:1 form F-1"]
        );
        assert!(
            r.err
                .lines()
                .any(|l| l == "classes: 0, files: 2, non-utf8: 0"),
            "{}",
            r.err
        );
    }

    #[test]
    fn working_tree_only_instance_is_no_hit_until_committed() {
        let fx = Fx::with(&[("a.txt", "clean\n")]);
        fx.write("a.txt", format!("{}\n", inst1()).as_bytes());
        assert_eq!(check(&fx, None).status, 0);
        fx.commit();
        assert_eq!(check(&fx, None).status, 1);
    }

    #[test]
    fn exit_0_when_there_is_no_hit() {
        let r = check(&Fx::with(CLEAN), Some("c\tqzx[0-9]\tqzx1\n"));
        assert_eq!((r.status, r.out.as_str()), (0, ""));
    }

    #[test]
    fn no_output_line_holds_a_matched_text() {
        // Property: over generated names and bodies, no stdout line holds a matched text (R-69 masking).
        let terms = "c\tqzx[0-9]+\tqzx1\n";
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..24 {
            let pieces = ["a", "dir/", "x-y", "qzx9", "7", &inst2(), "_"];
            let mut name = String::new();
            for _ in 0..(2 + next() % 4) {
                name.push_str(pieces[(next() % pieces.len() as u64) as usize]);
            }
            name.push_str(&format!("{}.txt", ["qzx5", "-Q"].concat()));
            name.push_str(&inst2());
            let fx = Fx::new();
            fx.write(&name, format!("l1 qzx{round} {}\n", inst1()).as_bytes());
            fx.commit();
            let r = check(&fx, Some(terms));
            assert_eq!(r.status, 1, "round {round}: {}", r.err);
            for line in r.out_lines() {
                for matched in [inst1(), inst2()] {
                    assert!(!line.contains(&matched), "round {round}: {line}");
                }
                let path = line.rsplit_once(':').map_or(line, |p| p.0);
                assert!(!path.contains("qzx"), "round {round}: {line}");
            }
        }
    }

    #[test]
    fn self_source_holds_no_form_instance() {
        // With DISCLOSURE_TERMS unset, the forms find nothing in this very file.
        // The path is relative (cargo runs tests from the package root): an absolute one would hold
        // whatever the checkout's own location holds.
        let r = go(Path::new("."), &[OsStr::new("main.rs")], None);
        assert_eq!((r.status, r.out.as_str()), (0, ""), "{}", r.err);
    }

    // ---- Further cases ----

    fn git_out(dir: &Path, args: &[&str]) -> String {
        let out = fixture_git(dir, args);
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn a_run_from_a_subdirectory_reports_the_same_hits_as_a_run_from_the_root() {
        // Given a subdirectory holding a tracked file with no instance, one instance in the content
        // of a file outside it, and one only in the name of another file outside it (R-69)
        let in_name = format!("other/a{}b.txt", inst2());
        let fx = Fx::with(&[
            ("sub/ok.txt", "clean\n"),
            ("outside/content.txt", &format!("{}\n", inst1())),
            (&in_name, "clean\n"),
        ]);
        // When it runs from the subdirectory and from the root
        let below = go(&fx.path().join("sub"), &[], None);
        let root = check(&fx, None);
        // Then both exit 1 and print both hits, paths relative to the repository's root
        for r in [&below, &root] {
            assert_eq!(r.status, 1, "{}", r.err);
            let mut lines = r.out_lines();
            lines.sort_unstable();
            assert_eq!(
                lines,
                [
                    "other/a[#]b.txt:path form F-2",
                    "outside/content.txt:1 form F-1",
                ]
            );
            assert!(
                r.err
                    .lines()
                    .any(|l| l == "classes: 0, files: 3, non-utf8: 0"),
                "{}",
                r.err
            );
        }
    }

    #[test]
    fn a_replace_ref_does_not_hide_committed_content() {
        // Given a committed blob holding an instance, replaced by a clean blob through a replace ref
        let fx = Fx::with(&[("a.txt", &format!("{}\n", inst1())), ("b.txt", "clean\n")]);
        let hot = git_out(fx.path(), &["rev-parse", "HEAD:a.txt"]);
        let clean = git_out(fx.path(), &["rev-parse", "HEAD:b.txt"]);
        git(fx.path(), &["replace", &hot, &clean]);
        let r = check(&fx, None);
        assert_eq!(r.status, 1, "{}", r.err);
        assert_eq!(r.out_lines(), ["a.txt:1 form F-1"]);
    }

    #[test]
    fn control_characters_in_printed_names_are_escaped() {
        // Given committed names holding LF, a C1 control, DEL and ESC, each with an instance inside
        let body = format!("{}\n", inst1());
        let fx = Fx::with(&[
            ("a\nb.txt", &body),
            ("c\u{85}d.txt", &body),
            ("d\u{7f}e.txt", &body),
            ("e\u{1b}f.txt", &body),
        ]);
        let r = check(&fx, None);
        assert_eq!(r.status, 1, "{}", r.err);
        assert_eq!(
            r.out_lines(),
            [
                "a\\x0ab.txt:1 form F-1",
                "c\\x85d.txt:1 form F-1",
                "d\\x7fe.txt:1 form F-1",
                "e\\x1bf.txt:1 form F-1",
            ]
        );
        assert!(
            !r.out.contains('\u{1b}') && !r.out.contains('\u{7f}') && !r.out.contains('\u{85}')
        );
    }

    #[test]
    fn non_ascii_letters_and_quotes_in_printed_names_stay_literal() {
        let body = format!("{}\n", inst1());
        let fx = Fx::with(&[("caf\u{e9}\"x.txt", &body)]);
        let r = check(&fx, None);
        assert_eq!(r.out_lines(), ["caf\u{e9}\"x.txt:1 form F-1"]);
    }

    #[test]
    fn a_bad_path_argument_after_a_readable_one_still_refuses() {
        // Given a readable clean file first, then a missing path or a directory second
        let d = TempDir::new().unwrap();
        let good = d.path().join("good");
        std::fs::write(&good, "clean\n").unwrap();
        let missing = d.path().join("nope");
        for bad in [missing.as_path(), d.path()] {
            let r = go(d.path(), &[good.as_os_str(), bad.as_os_str()], None);
            assert_eq!(r.status, 2, "{}", r.err);
            assert_eq!(r.out, "");
            assert!(r.err.contains("path argument 2"), "{}", r.err);
        }
    }

    #[test]
    fn control_fails_when_only_the_upper_case_form_misses() {
        let r = check(&Fx::with(CLEAN), Some("c\t(?-i)qzx|Qzx\tqzx\n"));
        assert_eq!(r.status, 2, "{}", r.err);
        assert!(r.err.contains("terms line 1"), "{}", r.err);
    }

    #[test]
    fn control_fails_when_only_the_seed_misses() {
        let r = check(&Fx::with(CLEAN), Some("c\t(?-i)QZX|Qzx\tqzx\n"));
        assert_eq!(r.status, 2, "{}", r.err);
        assert!(r.err.contains("terms line 1"), "{}", r.err);
    }

    #[test]
    fn control_fails_when_only_the_title_case_form_misses() {
        let r = check(&Fx::with(CLEAN), Some("c\t(?-i)qzx|QZX\tqzx\n"));
        assert_eq!(r.status, 2, "{}", r.err);
        assert!(r.err.contains("terms line 1"), "{}", r.err);
    }

    fn assert_git_refusal(bytes: &[u8], count: usize) {
        let r = parse_batch(bytes, count);
        assert!(matches!(r, Err(Refusal::Git(_))), "{r:?}");
    }

    #[test]
    fn parse_batch_accepts_well_formed_output() {
        let r = parse_batch(b"abc blob 3\nxyz\nabd blob 0\n\n", 2);
        assert_eq!(r.unwrap(), [b"xyz".to_vec(), Vec::new()]);
    }

    #[test]
    fn parse_batch_refuses_a_truncated_body() {
        assert_git_refusal(b"abc blob 10\nshort\n", 1);
    }

    #[test]
    fn parse_batch_refuses_a_missing_object() {
        assert_git_refusal(b"abc missing\n", 1);
    }

    #[test]
    fn parse_batch_refuses_a_non_blob_type() {
        assert_git_refusal(b"abc tree 3\nabc\n", 1);
    }

    #[test]
    fn parse_batch_refuses_trailing_bytes() {
        assert_git_refusal(b"abc blob 3\nabc\nx", 1);
    }

    #[test]
    fn parse_batch_refuses_fewer_blobs_than_entries() {
        assert_git_refusal(b"abc blob 3\nabc\n", 2);
    }

    #[test]
    fn parse_batch_refuses_a_body_without_its_terminator() {
        assert_git_refusal(b"abc blob 3\nabcX", 1);
    }

    #[test]
    fn parse_batch_refuses_a_size_that_overflows() {
        assert_git_refusal(b"abc blob 18446744073709551615\nabc\n", 1);
    }

    /// Adds a gitlink entry `name` to the index without a working-tree path behind it.
    fn add_gitlink(fx: &Fx, name: &str) {
        fx.write("seed.tmp", b"x");
        let sha = git_out(fx.path(), &["hash-object", "seed.tmp"]);
        git(
            fx.path(),
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{sha},{name}"),
            ],
        );
    }

    #[test]
    fn a_tree_holding_only_a_gitlink_refuses_as_zero_files() {
        let fx = Fx::new();
        add_gitlink(&fx, "sub");
        git(fx.path(), &["commit", "-q", "-m", "x"]);
        let r = check(&fx, None);
        assert_eq!(r.status, 2, "{}", r.err);
        assert!(r.err.contains("zero files"), "{}", r.err);
    }

    #[test]
    fn a_gitlink_name_is_matched_but_not_counted_as_a_file() {
        let fx = Fx::new();
        fx.write("a.txt", b"clean\n");
        git(fx.path(), &["add", "a.txt"]);
        add_gitlink(&fx, &format!("x{}sub", inst2()));
        git(fx.path(), &["commit", "-q", "-m", "x"]);
        let r = check(&fx, None);
        assert_eq!(r.status, 1, "{}", r.err);
        assert_eq!(r.out_lines(), ["x[#]sub:path form F-2"]);
        assert!(
            r.err
                .lines()
                .any(|l| l == "classes: 0, files: 1, non-utf8: 0"),
            "{}",
            r.err
        );
    }

    #[test]
    fn a_committed_blob_missing_from_the_object_store_refuses() {
        let fx = Fx::with(CLEAN);
        let sha = git_out(fx.path(), &["rev-parse", "HEAD:a.txt"]);
        let (dir, file) = sha.split_at(2);
        let loose = fx.path().join(".git/objects").join(dir).join(file);
        std::fs::remove_file(loose).unwrap();
        let r = check(&fx, None);
        assert_eq!(r.status, 2, "{}", r.err);
        assert_eq!(r.out, "");
        assert!(r.err.contains("git error"), "{}", r.err);
    }

    #[test]
    fn unreadable_terms_refusal_carries_the_error_kind() {
        let fx = Fx::with(CLEAN);
        let r = go(
            fx.path(),
            &[],
            Some(OsStr::new("/nonexistent-dir-for-test/terms")),
        );
        assert_eq!(r.status, 2, "{}", r.err);
        assert!(
            r.err.contains(&std::io::ErrorKind::NotFound.to_string()),
            "{}",
            r.err
        );
    }

    #[test]
    fn refuses_a_repeated_class_name_at_the_later_line() {
        let fx = Fx::with(CLEAN);
        let r = check(
            &fx,
            Some("qzxdup\tqzx[0-9]\tqzx1\n# c\nqzxdup\tqzw[0-9]\tqzw1\n"),
        );
        assert_eq!(r.status, 2, "{}", r.err);
        assert!(r.err.contains("terms line 3"), "{}", r.err);
        assert!(!r.err.contains("qzxdup"), "{}", r.err);
    }

    #[test]
    fn a_literal_backslash_in_a_printed_name_is_escaped_so_escapes_are_unambiguous() {
        // Given a name holding a literal backslash then x0a, and one holding a real LF
        let body = format!("{}\n", inst1());
        let fx = Fx::with(&[("p\\x0aq.txt", &body), ("p\nq.txt", &body)]);
        let r = check(&fx, None);
        assert_eq!(r.status, 1, "{}", r.err);
        assert_eq!(
            r.out_lines(),
            ["p\\x0aq.txt:1 form F-1", "p\\\\x0aq.txt:1 form F-1"]
        );
    }

    #[test]
    fn bidi_and_format_characters_in_printed_names_are_escaped() {
        // Given committed names holding a right-to-left override and a zero-width space
        let body = format!("{}\n", inst1());
        let fx = Fx::with(&[("a\u{202e}b.txt", &body), ("c\u{200b}d.txt", &body)]);
        let r = check(&fx, None);
        assert_eq!(r.status, 1, "{}", r.err);
        assert_eq!(
            r.out_lines(),
            ["a\\u{202e}b.txt:1 form F-1", "c\\u{200b}d.txt:1 form F-1"]
        );
    }

    #[test]
    fn a_replace_ref_on_a_tree_does_not_hide_committed_entries() {
        // Given a directory holding an instance, its tree replaced by another directory's clean tree
        let fx = Fx::with(&[
            ("d/a.txt", &format!("{}\n", inst1())),
            ("e/b.txt", "clean\n"),
        ]);
        let hot = git_out(fx.path(), &["rev-parse", "HEAD:d"]);
        let clean = git_out(fx.path(), &["rev-parse", "HEAD:e"]);
        git(fx.path(), &["replace", &hot, &clean]);
        let r = check(&fx, None);
        assert_eq!(r.status, 1, "{}", r.err);
        assert_eq!(r.out_lines(), ["d/a.txt:1 form F-1"]);
    }

    fn expected_escape(cp: u32) -> String {
        if cp <= 0xff {
            format!("\\x{cp:02x}")
        } else {
            format!("\\u{{{cp:04x}}}")
        }
    }

    #[test]
    fn escape_prints_only_permitted_characters_literally() {
        // Property over denylist ranges and named invisible and format characters
        let mut escaped: Vec<u32> = vec![
            0x00ad, 0x061c, 0x180e, 0xfeff, 0xe0001, 0x0301, 0x115f, 0x1160, 0x3164, 0xffa0,
        ];
        escaped.extend(0x200b..=0x200f);
        escaped.extend(0x2028..=0x202e);
        escaped.extend(0x2060..=0x206f);
        escaped.extend(0xfff9..=0xfffb);
        escaped.extend(0xfe00..=0xfe0f);
        escaped.extend(0xe0020..=0xe007f);
        escaped.extend(0xe0100..=0xe01ef);
        escaped.extend(0x00..=0x1f);
        escaped.extend(0x7f..=0xa0);
        for cp in escaped {
            let c = char::from_u32(cp).unwrap().to_string();
            assert_eq!(escape_controls(&c), expected_escape(cp), "U+{cp:04X}");
        }
        for literal in [
            "a",
            "Z",
            "7",
            " ",
            "\"",
            "/",
            ".",
            "[#]",
            "\u{e9}",
            "\u{65e5}\u{672c}",
            "\u{416}",
            "\u{df}",
        ] {
            assert_eq!(escape_controls(literal), literal, "{literal:?}");
        }
        assert_eq!(escape_controls("\\"), "\\\\");
    }

    #[test]
    fn refuses_a_whitespace_only_terms_line_as_malformed() {
        for body in ["   \nc\tqzx[0-9]\tqzx1\n", "\t\nc\tqzx[0-9]\tqzx1\n"] {
            let r = check(&Fx::with(CLEAN), Some(body));
            assert_eq!(r.status, 2, "{body:?}: {}", r.err);
            assert!(r.err.contains("terms line 1"), "{body:?}: {}", r.err);
        }
    }

    #[test]
    fn refuses_an_empty_seed_field_as_malformed() {
        // The regex matches the empty string, so only the malformed check, not the control, can refuse.
        for body in [
            "c\t(qzx1)?\tqzx1\t\n",
            "c\t(qzx1)?\t\tqzx1\n",
            "c\t(qzx1)?\t\n",
        ] {
            let r = check(&Fx::with(CLEAN), Some(body));
            assert_eq!(r.status, 2, "{body:?}: {}", r.err);
            assert!(r.err.contains("terms line 1"), "{body:?}: {}", r.err);
        }
    }

    #[test]
    fn an_empty_terms_line_is_still_skipped() {
        let r = check(&Fx::with(CLEAN), Some("\nc\tqzx[0-9]\tqzx1\n\n"));
        assert_eq!(r.status, 0, "{}", r.err);
    }

    // ---- The repository that is read is the one the check runs in ----

    #[test]
    fn the_git_command_drops_the_variables_that_select_another_repository() {
        // R-69 Input: HEAD of the repository it runs in, whatever the caller's environment names
        let cmd = git_command(Path::new("."), &["ls-tree"]);
        let envs: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
        for removed in ["GIT_DIR", "GIT_COMMON_DIR"] {
            assert_eq!(envs.get(OsStr::new(removed)), Some(&None), "{removed}");
        }
        assert_eq!(
            envs.get(OsStr::new("GIT_NO_REPLACE_OBJECTS")),
            Some(&Some(OsStr::new("1")))
        );
    }

    #[test]
    fn every_inherited_git_variable_is_dropped_but_the_one_that_only_stops_discovery() {
        for dropped in [
            OsStr::new("GIT_DIR"),
            OsStr::new("GIT_COMMON_DIR"),
            OsStr::new("GIT_REFERENCE_BACKEND"),
            OsStr::new("GIT_INVENTED_BY_THIS_TEST"),
            OsStr::from_bytes(b"GIT_\xff"),
        ] {
            assert!(drops_variable(dropped), "{dropped:?}");
        }
        for kept in [
            "GIT_CEILING_DIRECTORIES",
            "HOME",
            "PATH",
            "GITHUB_TOKEN",
            "XGIT_DIR",
        ] {
            assert!(!drops_variable(OsStr::new(kept)), "{kept}");
        }
    }

    #[test]
    fn the_git_command_applies_the_rule_to_the_inherited_variables() {
        let inherited = [
            "GIT_REFERENCE_BACKEND",
            "GIT_NO_REPLACE_OBJECTS",
            "GIT_CEILING_DIRECTORIES",
            "HOME",
        ];
        let cmd = git_command_from(
            Path::new("."),
            &["ls-tree"],
            inherited.map(OsString::from).into_iter(),
        );
        let envs: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
        assert_eq!(envs.get(OsStr::new("GIT_REFERENCE_BACKEND")), Some(&None));
        assert_eq!(envs.get(OsStr::new("GIT_CEILING_DIRECTORIES")), None);
        assert_eq!(envs.get(OsStr::new("HOME")), None);
        // Set again after the drop.
        assert_eq!(
            envs.get(OsStr::new("GIT_NO_REPLACE_OBJECTS")),
            Some(&Some(OsStr::new("1")))
        );
    }

    #[test]
    fn every_git_spawn_of_the_product_goes_through_the_helper() {
        // The product half of this file: one `Command::new` (the helper's) and both reads using it
        let source = std::fs::read_to_string("main.rs").unwrap();
        let (product, _tests) = source.split_once("\n#[cfg(test)]").unwrap();
        assert_eq!(product.matches("Command::new(").count(), 1);
        assert!(product.contains("std::env::vars_os()"));
        for spawn in [
            "git_command(repo, &[\"ls-tree\"",
            "git_command(repo, &[\"cat-file\"",
        ] {
            assert!(product.contains(spawn), "{spawn}");
        }
    }

    // ---- Token cases: one per refusal class that reads a terms file or could echo one. The
    // git-error case is an integration test. ----

    /// A lower-case alphanumeric token, unique within and across runs. The `z` on both ends keeps
    /// any one token from being a substring of another.
    fn token() -> String {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("zq{nanos:x}n{}z", NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// R-69's fixture terms file: a valid class on line 1, a comment on line 2, a second valid class
    /// on line 3 and a fourth comment line, a fresh token in every field.
    struct TokenFixture {
        class1: String,
        regex1: String,
        seed1: String,
        class2: String,
        regex2: String,
        seed2: String,
        comment2: String,
        comment4: String,
    }

    impl TokenFixture {
        fn new() -> TokenFixture {
            TokenFixture {
                class1: token(),
                regex1: token(),
                seed1: token(),
                class2: token(),
                regex2: token(),
                seed2: token(),
                comment2: token(),
                comment4: token(),
            }
        }

        fn line3(&self) -> String {
            let (c, r, s) = (&self.class2, &self.regex2, &self.seed2);
            format!("{c}\t{r}|{s}\t{s}")
        }

        fn with_line3(&self, line3: &str) -> String {
            let (c, r, s) = (&self.class1, &self.regex1, &self.seed1);
            format!(
                "{c}\t{r}|{s}\t{s}\n# {}\n{line3}\n# {}\n",
                self.comment2, self.comment4
            )
        }

        fn unbroken(&self) -> String {
            self.with_line3(&self.line3())
        }

        /// Every token of the fixture, plus any a case added.
        fn tokens<'a>(&'a self, added: &[&'a str]) -> Vec<&'a str> {
            let mut all = vec![
                self.class1.as_str(),
                &self.regex1,
                &self.seed1,
                &self.class2,
                &self.regex2,
                &self.seed2,
                &self.comment2,
                &self.comment4,
            ];
            all.extend_from_slice(added);
            all
        }
    }

    /// The fixture and a repository, after the baseline run that shows the unbroken fixture valid.
    fn baseline() -> (TokenFixture, Fx) {
        let (t, fx) = (TokenFixture::new(), Fx::with(CLEAN));
        let r = check(&fx, Some(&t.unbroken()));
        assert!(matches!(r.status, 0 | 1), "baseline: {}", r.err);
        assert_no_tokens(&r, &t.tokens(&[]));
        (t, fx)
    }

    /// Exit 2, a non-empty stderr (the positive control for the absence) and no token anywhere.
    fn assert_refused_without_tokens(r: &Res, tokens: &[&str]) {
        assert_eq!(r.status, 2, "{}", r.err);
        assert!(!r.err.is_empty());
        assert_no_tokens(r, tokens);
    }

    fn assert_no_tokens(r: &Res, tokens: &[&str]) {
        let (out, err) = (r.out.to_lowercase(), r.err.to_lowercase());
        for token in tokens {
            assert!(!out.contains(token), "stdout holds {token}: {}", r.out);
            assert!(!err.contains(token), "stderr holds {token}: {}", r.err);
        }
    }

    fn assert_names_neither(r: &Res) {
        assert!(!r.err.contains("line "), "{}", r.err);
        assert!(!r.err.contains("form "), "{}", r.err);
    }

    #[test]
    fn token_case_failing_control_names_terms_line_3_and_no_content() {
        let (t, fx) = baseline();
        let unmatched = token();
        let line3 = format!("{}\t{}|{}\t{unmatched}", t.class2, t.regex2, t.seed2);
        let r = check(&fx, Some(&t.with_line3(&line3)));
        assert_refused_without_tokens(&r, &t.tokens(&[&unmatched]));
        assert!(r.err.contains("terms line 3"), "{}", r.err);
    }

    #[test]
    fn token_case_bad_regex_names_terms_line_3_and_no_content() {
        let (t, fx) = baseline();
        let line3 = format!("{}\t{}(\t{}", t.class2, t.regex2, t.seed2);
        let r = check(&fx, Some(&t.with_line3(&line3)));
        assert_refused_without_tokens(&r, &t.tokens(&[]));
        assert!(r.err.contains("terms line 3"), "{}", r.err);
    }

    #[test]
    fn token_case_line_without_a_seed_names_terms_line_3_and_no_content() {
        let (t, fx) = baseline();
        let line3 = format!("{}\t{}", t.class2, t.regex2);
        let r = check(&fx, Some(&t.with_line3(&line3)));
        assert_refused_without_tokens(&r, &t.tokens(&[]));
        assert!(r.err.contains("terms line 3"), "{}", r.err);
    }

    #[test]
    fn token_case_repeated_class_name_names_terms_line_3_and_no_content() {
        let (t, fx) = baseline();
        let line3 = format!("{}\t{}|{}\t{}", t.class1, t.regex2, t.seed2, t.seed2);
        let r = check(&fx, Some(&t.with_line3(&line3)));
        assert_refused_without_tokens(&r, &t.tokens(&[]));
        assert!(r.err.contains("terms line 3"), "{}", r.err);
    }

    #[test]
    fn token_case_terms_file_not_utf8_names_no_line_and_no_content() {
        let (t, fx) = baseline();
        let terms = Terms::new(&t.unbroken());
        let mut bytes = std::fs::read(terms.path()).unwrap();
        bytes.push(0xff);
        std::fs::write(terms.path(), bytes).unwrap();
        let r = go(fx.path(), &[], Some(terms.path().as_os_str()));
        assert_refused_without_tokens(&r, &t.tokens(&[]));
        assert_names_neither(&r);
    }

    #[test]
    fn token_case_terms_var_naming_a_directory_names_no_line_and_no_content() {
        // The directory is the one holding the unbroken fixture.
        let (t, fx) = baseline();
        let terms = Terms::new(&t.unbroken());
        let r = go(fx.path(), &[], Some(terms.dir.path().as_os_str()));
        assert_refused_without_tokens(&r, &t.tokens(&[]));
        assert_names_neither(&r);
    }

    #[test]
    fn token_case_comments_only_terms_file_names_no_line_and_no_content() {
        let (t, fx) = baseline();
        let terms = format!("# {}\n# {}\n", t.comment2, t.comment4);
        let r = check(&fx, Some(&terms));
        assert_refused_without_tokens(&r, &t.tokens(&[]));
        assert_names_neither(&r);
    }

    #[test]
    fn token_case_empty_head_tree_names_no_line_and_no_content() {
        let (t, _) = baseline();
        let r = check(&Fx::with(&[]), Some(&t.unbroken()));
        assert_refused_without_tokens(&r, &t.tokens(&[]));
        assert_names_neither(&r);
    }

    #[test]
    fn token_case_absent_path_argument_names_no_line_and_no_content() {
        // The argument's name matches line 1's class.
        let (t, fx) = baseline();
        let terms = Terms::new(&t.unbroken());
        let arg = OsString::from(format!("{}-absent", t.seed1));
        let r = go(fx.path(), &[&arg], Some(terms.path().as_os_str()));
        assert_refused_without_tokens(&r, &t.tokens(&[]));
        assert_names_neither(&r);
    }
}
