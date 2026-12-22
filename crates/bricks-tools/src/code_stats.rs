//! CodeStats: the code, comment and blank lines of a file or a tree, counted
//! in process with KodeStats.
//!
//! The walk is the one shared with workspace search (`.gitignore` and
//! `.ignore` rules, also outside a git checkout and nested), plus
//! `.kodestatsignore` and `.tokeignore`; hidden files are counted, VCS metadata directories are not,
//! and directory links are never followed. A requested file goes through the
//! same rules: its parent is walked. Every file is opened without following
//! a final link and checked against what the walk saw (same device and
//! inode, a regular file inside the analysed root) before a byte of it is
//! read; hard links are counted once.
//!
//! Totals always cover the whole analysis: `top_n` only limits the rows
//! shown. Identical analyses running at the same time in one session share
//! one walk; nothing is kept once it ends.

use super::*;
use crate::tool_primitives::lexical::{WalkFilters, walk_builder};
use crate::tool_report::{ToolBody, ToolReport, ToolStatus};
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use kodestats::{Config, LanguageType};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use rayon::prelude::*;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{File, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

/// Cancellation token of the run a tool call belongs to (set by the runner).
#[derive(Clone)]
pub struct RunCancel(pub CancellationToken);

/// Ignore files read for this tool only (`.kodestatsignore` in kodestats 0.2+,
/// plus `.tokeignore` for backwards compatibility).
const TOKEIGNORE: &str = ".tokeignore";
const KODESTATSIGNORE: &str = ".kodestatsignore";
/// Glob patterns excluded when `no_tests` is enabled (matching `kodestats` 0.3).
const NO_TESTS_EXCLUDES: &[&str] = &[
    "tests/",
    "test/",
    "__tests__/",
    "*.test.*",
    "*.spec.*",
    "*_test.*",
    "test_*.*",
];
/// Bytes a shebang is looked for in (KodeStats's own limit).
const SHEBANG_BYTES: usize = 128;
/// Paths quoted per warning cause.
const EXAMPLES: usize = 3;
/// Usually generated: counted unless a rule excludes them, and named once
/// in a diagnostic when they were.
const GENERATED_DIRS: &[&str] = &["target", "node_modules", "dist", "coverage"];

pub struct CodeStatsTool;

/// A probe called on the analysis thread.
#[doc(hidden)]
pub type Hook = Arc<dyn Fn() + Send + Sync>;
/// A probe called with the path of an opened file.
#[doc(hidden)]
pub type PathHook = Arc<dyn Fn(&Path) + Send + Sync>;

/// Test probes, called on the analysis thread (not part of the contract).
#[doc(hidden)]
#[derive(Clone, Default)]
pub struct CodeStatsProbe {
    /// After the walk, before any file is opened.
    pub walked: Option<Hook>,
    /// A file opened and checked, before its text is read.
    pub opened: Option<PathHook>,
    /// A file counted.
    pub counted: Option<Hook>,
}

#[derive(Deserialize, Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
#[serde(rename_all = "lowercase")]
enum Detail {
    Summary,
    #[default]
    Languages,
    Dirs,
    Files,
}

impl Detail {
    fn as_str(self) -> &'static str {
        match self {
            Detail::Summary => "summary",
            Detail::Languages => "languages",
            Detail::Dirs => "dirs",
            Detail::Files => "files",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    path: Option<String>,
    #[serde(default)]
    detail: Detail,
    dir_depth: Option<i64>,
    language: Option<String>,
    top_n: Option<i64>,
    #[serde(default)]
    exclude: Vec<String>,
    min_lines: Option<i64>,
    max_lines: Option<i64>,
    max_file_size: Option<i64>,
    timeout_secs: Option<f64>,
    #[serde(default)]
    code_only: bool,
    #[serde(default)]
    no_tests: bool,
    #[serde(default)]
    tracked_only: bool,
    #[serde(default)]
    changed: bool,
    git_ref: Option<String>,
    format: Option<String>,
}

/// A validated request: what identifies an analysis.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Params {
    /// The requested file or directory, canonical.
    target: PathBuf,
    is_file: bool,
    detail: Detail,
    dir_depth: usize,
    language: Option<LanguageType>,
    top_n: usize,
    /// Sorted and deduplicated.
    exclude: Vec<String>,
    /// Files whose lines (code, comments and blanks) are outside these
    /// bounds are left out of the analysis, as KodeStats does.
    min_lines: Option<u64>,
    max_lines: Option<u64>,
    max_file_size: Option<u64>,
    timeout: Option<std::time::Duration>,
    code_only: bool,
    no_tests: bool,
    tracked_only: bool,
    changed: bool,
    git_ref: Option<String>,
    /// The answer as a Markdown table instead of JSON.
    markdown: bool,
}

/// Session, the directory paths are shown from, and the request.
type Key = (String, PathBuf, Params);
type SharedOutcome = Shared<BoxFuture<'static, Arc<Outcome>>>;

enum Outcome {
    Done(Value),
    Cancelled,
    TimedOut(std::time::Duration),
    Failed(String),
}

struct Inflight {
    id: u64,
    fut: SharedOutcome,
    waiters: Arc<AtomicUsize>,
    cancel: CancellationToken,
}

static INFLIGHT: Lazy<Mutex<HashMap<Key, Inflight>>> = Lazy::new(Default::default);
static NEXT_ID: AtomicU64 = AtomicU64::new(0);
/// Analyses still on the blocking pool, wanted or not.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Callers waiting on the analyses of a session (tests).
#[doc(hidden)]
pub fn waiting_in_session(session: &str) -> usize {
    INFLIGHT
        .lock()
        .iter()
        .filter(|((s, _, _), _)| s == session)
        .map(|(_, e)| e.waiters.load(Ordering::SeqCst))
        .sum()
}

/// Analyses of this process still running on the blocking pool (tests).
#[doc(hidden)]
pub fn analyses_running() -> usize {
    RUNNING.load(Ordering::SeqCst)
}

/// The last caller gone, nobody needs the analysis: it is stopped and
/// forgotten.
struct WaiterGuard {
    key: Key,
    id: u64,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        let mut inflight = INFLIGHT.lock();
        let last = match inflight.get(&self.key) {
            Some(e) if e.id == self.id => e.waiters.fetch_sub(1, Ordering::SeqCst) == 1,
            _ => false,
        };
        if last && let Some(e) = inflight.remove(&self.key) {
            e.cancel.cancel();
        }
    }
}

#[async_trait]
impl Tool for CodeStatsTool {
    fn name(&self) -> &str {
        "CodeStats"
    }

    fn description(&self) -> &str {
        "Code statistics: count the lines of code, comments and blank lines of a file or a \
         directory tree, in total, per language, per directory or per file (KodeStats 0.3.1, in \
         process). Follows .gitignore, .ignore, .kodestatsignore and .tokeignore (also under \
         tracked_only/changed/git_ref), counts hidden files, never follows directory links, and \
         leaves out what .gitattributes marks linguist-generated, -vendored or -documentation; a \
         file mixing languages counts for its primary language. Each row gives its share of the \
         code (`percent`). `detail: \"dirs\"` with `dir_depth` groups by directory; \
         `detail: \"files\"` with `top_n` gives the largest files. `code_only` excludes \
         documentation/data/config formats, `no_tests` excludes test directories and test files, \
         and `tracked_only`/`changed`/`git_ref` scope the count to Git-tracked or changed files. \
         `min_lines`/`max_lines` leave out files outside those line bounds, `max_file_size` skips \
         files larger than N bytes, and `timeout_secs` aborts if scanning exceeds a wall-clock \
         limit. `format: \"markdown\"` answers with a table. `top_n` only limits the rows shown: \
         totals always cover the whole analysis. Check `partial` (and `warnings`) before \
         presenting totals as complete."
    }

    fn is_read_only(&self, _input: &Value, _ctx: &ToolContext) -> bool {
        true
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::FileSystem
    }

    fn input_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File or directory, relative to the working directory (default: the working directory)." },
                "detail": { "type": "string", "enum": ["summary", "languages", "dirs", "files"], "description": "summary: totals only; languages (default): one row per language; dirs: one row per directory up to `dir_depth`; files: one row per file." },
                "dir_depth": { "type": "integer", "minimum": 1, "default": 1, "description": "Directory grouping depth when `detail` is `dirs` (default: 1)." },
                "language": { "type": "string", "description": "Count only the files of this primary language (KodeStats name: `Rust`, `TypeScript`, `Jupyter Notebooks`)." },
                "top_n": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20, "description": "Rows shown, sorted by code lines. Does not limit the analysis." },
                "exclude": { "type": "array", "items": { "type": "string" }, "description": "Gitignore-style globs to leave out, relative to the analysed directory. Exclusions only: no `!`." },
                "min_lines": { "type": "integer", "minimum": 0, "description": "Leave out files with fewer lines (code, comments and blanks)." },
                "max_lines": { "type": "integer", "minimum": 0, "description": "Leave out files with more lines (code, comments and blanks)." },
                "max_file_size": { "type": "integer", "minimum": 0, "description": "Leave out files larger than this size in bytes." },
                "timeout_secs": { "type": "number", "exclusiveMinimum": 0, "maximum": crate::jobs::MAX_JOB_WAIT_SECS, "description": "Maximum wall-clock duration in seconds before aborting the scan (max 600)." },
                "code_only": { "type": "boolean", "default": false, "description": "Exclude non-code formats such as documentation, data, and config files." },
                "no_tests": { "type": "boolean", "default": false, "description": "Exclude common test directories and test files (`tests/`, `test/`, `__tests__/`, `*.test.*`, `*.spec.*`, `*_test.*`, `test_*.*`)." },
                "tracked_only": { "type": "boolean", "default": false, "description": "Count only files tracked by Git (fails outside a Git repository). When combined with `changed`, excludes untracked files." },
                "changed": { "type": "boolean", "default": false, "description": "Count only files with uncommitted Git working-tree changes, or changed relative to `git_ref` when set (fails outside a Git repository)." },
                "git_ref": { "type": "string", "description": "Compare against this Git revision (implies `changed: true`, e.g. `main` or `HEAD~1`)." },
                "format": { "type": "string", "enum": ["json", "markdown"], "default": "json", "description": "json: structured answer; markdown: the same as a table." }
            }
        })
    }

    async fn execute(&self, raw: Value, ctx: &ToolContext) -> ToolResult {
        let input: Input = match crate::tool_feedback::parse_input(self, &raw) {
            Ok(i) => i,
            Err(e) => return e,
        };
        let params = match validate(input, &ctx.working_dir) {
            Ok(p) => p,
            Err(msg) => return crate::tool_feedback::invalid_input(self, &raw, msg),
        };
        let markdown_wanted = params.markdown;
        let run_cancel = ctx.extensions.get::<RunCancel>().map(|c| c.0.clone());
        if run_cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return cancelled();
        }
        let base = std::fs::canonicalize(&ctx.working_dir).unwrap_or(ctx.working_dir.clone());
        let probe = ctx
            .extensions
            .get::<CodeStatsProbe>()
            .map(|p| (*p).clone())
            .unwrap_or_default();
        let key: Key = (ctx.session_id.clone(), base.clone(), params.clone());

        let (fut, id) = {
            let mut inflight = INFLIGHT.lock();
            let (fut, id, waiters) = match inflight.get(&key) {
                Some(e) => (e.fut.clone(), e.id, Arc::clone(&e.waiters)),
                None => {
                    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                    let cancel = CancellationToken::new();
                    let fut = start(key.clone(), id, params, base, probe, cancel.clone());
                    let waiters = Arc::new(AtomicUsize::new(0));
                    inflight.insert(
                        key.clone(),
                        Inflight {
                            id,
                            fut: fut.clone(),
                            waiters: Arc::clone(&waiters),
                            cancel,
                        },
                    );
                    (fut, id, waiters)
                }
            };
            waiters.fetch_add(1, Ordering::SeqCst);
            (fut, id)
        };
        let _guard = WaiterGuard { key, id };

        let outcome = match run_cancel {
            Some(c) => tokio::select! {
                o = fut => Some(o),
                _ = c.cancelled() => None,
            },
            None => Some(fut.await),
        };
        match outcome.as_deref() {
            Some(Outcome::Done(v)) if markdown_wanted => {
                ToolResult::success(markdown(v)).with_metadata(v.clone())
            }
            Some(Outcome::Done(v)) => ToolResult::success(v.to_string()).with_metadata(v.clone()),
            Some(Outcome::TimedOut(t)) => timed_out_result(*t),
            Some(Outcome::Failed(e)) => ToolResult::error(format!("CodeStats failed: {e}")),
            Some(Outcome::Cancelled) | None => cancelled(),
        }
    }
}

/// No totals once stopped: files already being parsed may have finished,
/// the next ones were not opened.
fn cancelled() -> ToolResult {
    let mut r = ToolReport::new(
        ToolStatus::Cancelled,
        ToolBody::Text("CodeStats annulé : aucun total rendu.".into()),
    );
    r.termination = Some("annulé".into());
    ToolResult::from_report(r)
}

fn timed_out_result(timeout: std::time::Duration) -> ToolResult {
    let mut r = ToolReport::new(
        ToolStatus::TimedOut,
        ToolBody::Text(format!(
            "CodeStats timed out after {:.3}s: no totals returned.",
            timeout.as_secs_f64()
        )),
    );
    r.timeout = Some(timeout);
    r.termination = Some("timeout".into());
    ToolResult::from_report(r)
}

/// The shared analysis: started on the blocking pool when first polled,
/// forgotten when it ends.
fn start(
    key: Key,
    id: u64,
    params: Params,
    base: PathBuf,
    probe: CodeStatsProbe,
    cancel: CancellationToken,
) -> SharedOutcome {
    let fut: BoxFuture<'static, Arc<Outcome>> = async move {
        RUNNING.fetch_add(1, Ordering::SeqCst);
        let out = tokio::task::spawn_blocking(move || {
            let out = analyse(&params, &base, &probe, &cancel);
            RUNNING.fetch_sub(1, Ordering::SeqCst);
            out
        })
        .await
        .unwrap_or_else(|e| Outcome::Failed(e.to_string()));
        let mut inflight = INFLIGHT.lock();
        if inflight.get(&key).is_some_and(|e| e.id == id) {
            inflight.remove(&key);
        }
        Arc::new(out)
    }
    .boxed();
    fut.shared()
}

fn validate(input: Input, working_dir: &Path) -> std::result::Result<Params, String> {
    let top_n = match input.top_n {
        None => 20,
        Some(n) if (1..=100).contains(&n) => n as usize,
        Some(n) => return Err(format!("`top_n` must be between 1 and 100, got {n}")),
    };
    let dir_depth = match input.dir_depth {
        None => 1,
        Some(n) if n >= 1 => n as usize,
        Some(n) => return Err(format!("`dir_depth` must be 1 or more, got {n}")),
    };
    let bound = |name: &str, v: Option<i64>| match v {
        None => Ok(None),
        Some(n) if n >= 0 => Ok(Some(n as u64)),
        Some(n) => Err(format!("`{name}` must be 0 or more, got {n}")),
    };
    let min_lines = bound("min_lines", input.min_lines)?;
    let max_lines = bound("max_lines", input.max_lines)?;
    if let (Some(min), Some(max)) = (min_lines, max_lines)
        && min > max
    {
        return Err(format!(
            "`min_lines` ({min}) is more than `max_lines` ({max})"
        ));
    }
    let max_file_size = bound("max_file_size", input.max_file_size)?;
    crate::jobs::validate_timeout_secs(input.timeout_secs)?;
    let timeout = input.timeout_secs.map(std::time::Duration::from_secs_f64);
    let markdown = match input.format.as_deref().map(str::trim) {
        None | Some("") | Some("json") => false,
        Some("markdown") => true,
        Some(other) => return Err(format!("`format` is json or markdown, not `{other}`")),
    };
    let language = match input.language.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(name) => Some(language_named(name)?),
    };
    let git_ref = match input.git_ref.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(r) if r.starts_with('-') => return Err("`git_ref` cannot start with `-`".into()),
        Some(r) => Some(r.to_string()),
    };
    let changed = input.changed || git_ref.is_some();
    let mut exclude = Vec::new();
    for g in input.exclude {
        let g = g.trim();
        if g.is_empty() {
            return Err("`exclude` holds an empty pattern".into());
        }
        if g.starts_with('!') {
            return Err(format!(
                "`exclude` only excludes: `{g}` would re-include files (remove the `!`)"
            ));
        }
        exclude.push(g.to_string());
    }
    exclude.sort();
    exclude.dedup();

    let requested = match input.path.as_deref() {
        None | Some("") => working_dir.to_path_buf(),
        Some(p) => working_dir.join(p),
    };
    let target =
        std::fs::canonicalize(&requested).map_err(|e| format!("`{}`: {e}", requested.display()))?;
    let meta = std::fs::metadata(&target).map_err(|e| format!("`{}`: {e}", target.display()))?;
    let is_file = if meta.is_dir() {
        false
    } else if meta.is_file() {
        true
    } else {
        return Err(format!(
            "`{}` is neither a regular file nor a directory",
            requested.display()
        ));
    };
    // Bad globs are refused before any walk.
    let root = analysis_root(&target, is_file);
    let mut ob = ignore::overrides::OverrideBuilder::new(root);
    for g in &exclude {
        ob.add(&format!("!{g}"))
            .map_err(|e| format!("`exclude`: {e}"))?;
    }
    ob.build().map_err(|e| format!("`exclude`: {e}"))?;

    Ok(Params {
        target,
        is_file,
        detail: input.detail,
        dir_depth,
        language,
        top_n,
        exclude,
        min_lines,
        max_lines,
        max_file_size,
        timeout,
        code_only: input.code_only,
        no_tests: input.no_tests,
        tracked_only: input.tracked_only,
        changed,
        git_ref,
        markdown,
    })
}

/// A KodeStats language from its display name or its identifier, any case.
fn language_named(name: &str) -> std::result::Result<LanguageType, String> {
    let found = LanguageType::list().iter().map(|(l, _)| *l).find(|l| {
        l.name().eq_ignore_ascii_case(name) || format!("{l:?}").eq_ignore_ascii_case(name)
    });
    found.ok_or_else(|| {
        let needle = name.to_lowercase();
        let close: Vec<&str> = LanguageType::list()
            .iter()
            .map(|(l, _)| l.name())
            .filter(|n| n.to_lowercase().contains(&needle) || needle.contains(&n.to_lowercase()))
            .take(5)
            .collect();
        if close.is_empty() {
            format!("unknown language `{name}` (KodeStats names: `Rust`, `TypeScript`, `Python`…)")
        } else {
            format!(
                "unknown language `{name}`; did you mean {}?",
                close.join(", ")
            )
        }
    })
}

/// The directory walked: the target itself, or a file's parent.
fn analysis_root(target: &Path, is_file: bool) -> &Path {
    if is_file {
        target.parent().unwrap_or(target)
    } else {
        target
    }
}

/// How a file's language is known.
#[derive(Clone, Copy)]
enum Detect {
    Lang(LanguageType),
    /// No extension and no known name: the first line may say.
    Shebang,
}

/// A file to count, as the walk saw it.
struct Candidate {
    shown: String,
    /// Directory grouping key relative to the analysed root.
    dir: String,
    /// What is opened: the entry itself, or a file link's canonical target.
    open: PathBuf,
    detect: Detect,
    #[cfg_attr(not(unix), allow(dead_code))]
    dev: u64,
    #[cfg_attr(not(unix), allow(dead_code))]
    ino: u64,
}

enum FileOutcome {
    Counted {
        lang: LanguageType,
        code: u64,
        comments: u64,
        blanks: u64,
        changed: bool,
    },
    NotCode,
    Oversized,
    Skipped(&'static str),
    Cancelled,
    TimedOut,
}

#[derive(Default, Clone, Copy)]
struct Tally {
    files: u64,
    code: u64,
    comments: u64,
    blanks: u64,
}

impl Tally {
    /// Adds a file; `false` on overflow (the tally then saturates).
    fn add(&mut self, code: u64, comments: u64, blanks: u64) -> bool {
        let mut ok = true;
        let mut add = |a: &mut u64, b: u64| match a.checked_add(b) {
            Some(v) => *a = v,
            None => {
                *a = u64::MAX;
                ok = false;
            }
        };
        add(&mut self.files, 1);
        add(&mut self.code, code);
        add(&mut self.comments, comments);
        add(&mut self.blanks, blanks);
        ok
    }

    fn lines(&self) -> Option<u64> {
        self.code
            .checked_add(self.comments)
            .and_then(|v| v.checked_add(self.blanks))
    }

    fn json(&self, warnings: &mut Warnings) -> Value {
        Value::Object(self.fields(true, warnings))
    }

    /// A result row: the file or the language, and its counters.
    fn row(
        &self,
        path: Option<&str>,
        lang: LanguageType,
        files: bool,
        warnings: &mut Warnings,
    ) -> Value {
        let mut m = serde_json::Map::new();
        if let Some(p) = path {
            m.insert("path".into(), p.into());
        }
        m.insert("language".into(), lang.name().into());
        m.extend(self.fields(files, warnings));
        Value::Object(m)
    }

    /// A directory grouping row and its counters.
    fn dir_row(&self, dir: &str, warnings: &mut Warnings) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("directory".into(), dir.into());
        m.extend(self.fields(true, warnings));
        Value::Object(m)
    }

    fn fields(&self, files: bool, warnings: &mut Warnings) -> serde_json::Map<String, Value> {
        let lines = self.lines().unwrap_or_else(|| {
            warnings.add("overflow", None);
            u64::MAX
        });
        let mut m = serde_json::Map::new();
        if files {
            m.insert("files".into(), self.files.into());
        }
        m.insert("code".into(), self.code.into());
        m.insert("comments".into(), self.comments.into());
        m.insert("blanks".into(), self.blanks.into());
        m.insert("lines".into(), lines.into());
        m
    }
}

/// Warnings grouped by cause, a few paths each.
#[derive(Default)]
struct Warnings(BTreeMap<&'static str, (u64, Vec<String>)>);

impl Warnings {
    fn add(&mut self, cause: &'static str, path: Option<&str>) {
        let e = self.0.entry(cause).or_default();
        e.0 += 1;
        if let Some(p) = path
            && e.1.len() < EXAMPLES
        {
            e.1.push(p.to_string());
        }
    }

    /// Causes that leave something uncounted.
    fn partial(&self) -> bool {
        self.0.keys().any(|c| {
            matches!(
                *c,
                "unreadable"
                    | "vanished"
                    | "changed"
                    | "changed_during_read"
                    | "invalid_notebook"
                    | "walk_error"
                    | "overflow"
            )
        })
    }

    fn json(&self) -> Value {
        Value::Array(
            self.0
                .iter()
                .map(|(cause, (count, examples))| {
                    serde_json::json!({ "cause": cause, "count": count, "examples": examples })
                })
                .collect(),
        )
    }
}

fn shown(path: &Path, base: &Path) -> String {
    match path.strip_prefix(base) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".into(),
        Ok(rel) => rel.to_string_lossy().into_owned(),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

fn effective_excludes(params: &Params) -> Vec<String> {
    let mut exclude = params.exclude.clone();
    if params.no_tests {
        exclude.extend(NO_TESTS_EXCLUDES.iter().map(|s| (*s).to_string()));
    }
    exclude
}

fn dir_key(entry_path: &Path, root: &Path, is_file: bool, depth: usize) -> String {
    if is_file {
        return ".".to_string();
    }
    let rel = entry_path.strip_prefix(root).unwrap_or(entry_path);
    let Some(parent) = rel.parent() else {
        return ".".to_string();
    };
    let parts: Vec<String> = parent
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .take(depth)
        .collect();
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

struct WalkContext<'a> {
    params: &'a Params,
    root: &'a Path,
    base: &'a Path,
    absent: &'a Path,
    attributes: &'a GitAttributes,
    seen: &'a mut HashSet<(u64, u64)>,
    warnings: &'a mut Warnings,
}

#[allow(clippy::too_many_arguments)]
fn consider_path(
    ctx: &mut WalkContext<'_>,
    path: &Path,
    is_symlink: bool,
    is_file_entry: bool,
    entry_meta: Option<Metadata>,
) -> Option<Candidate> {
    if ctx.attributes.excludes(path) {
        return None;
    }
    let shown_path = shown(path, ctx.base);
    let detect = match detect_by_name(ctx.absent, path) {
        Some(d) => d,
        None => {
            if ctx.params.is_file {
                ctx.warnings.add("unrecognized", Some(&shown_path));
            }
            return None;
        }
    };
    if let Detect::Lang(l) = detect {
        if ctx.params.code_only && !l.is_code() {
            return None;
        }
        if ctx.params.language.is_some_and(|want| l != want) {
            return None;
        }
    }
    let (open, meta) = if is_symlink {
        // Directory links are never followed; a file link counts when
        // its target is a regular file inside the analysed root.
        let Some((target, meta)) = std::fs::canonicalize(path)
            .ok()
            .and_then(|t| std::fs::symlink_metadata(&t).ok().map(|m| (t, m)))
        else {
            ctx.warnings.add("broken_link", Some(&shown_path));
            return None;
        };
        if meta.is_dir() {
            ctx.warnings.add("directory_link", Some(&shown_path));
            return None;
        }
        if !meta.is_file() {
            ctx.warnings.add("not_regular", Some(&shown_path));
            return None;
        }
        if !target.starts_with(ctx.root) {
            ctx.warnings.add("link_outside_root", Some(&shown_path));
            return None;
        }
        (target, meta)
    } else if is_file_entry {
        match entry_meta {
            Some(m) => (path.to_path_buf(), m),
            None => {
                ctx.warnings.add("vanished", Some(&shown_path));
                return None;
            }
        }
    } else {
        // FIFOs, sockets, devices: never opened.
        ctx.warnings.add("not_regular", Some(&shown_path));
        return None;
    };
    let (dev, ino) = identity(&meta);
    if !ctx.seen.insert((dev, ino)) {
        ctx.warnings.add("duplicate", Some(&shown_path));
        return None;
    }
    Some(Candidate {
        shown: shown_path,
        dir: dir_key(path, ctx.root, ctx.params.is_file, ctx.params.dir_depth),
        open,
        detect,
        dev,
        ino,
    })
}

fn run_git(
    dir: &Path,
    args: &[&str],
    pathspec: Option<&Path>,
) -> std::result::Result<Vec<u8>, String> {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    if let Some(ps) = pathspec
        && !ps.as_os_str().is_empty()
    {
        cmd.arg("--").arg(ps);
    }
    let output = cmd.output().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            "git binary not found in PATH.".to_string()
        } else {
            format!("failed to execute git: {err}")
        }
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("git {:?} exited with {}", args, output.status)
        } else {
            stderr
        });
    }
    Ok(output.stdout)
}

fn bytes_to_path(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        PathBuf::from(OsStr::from_bytes(bytes))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn parse_nul_paths(stdout: &[u8]) -> Vec<PathBuf> {
    stdout
        .split(|&b| b == b'\0')
        .filter(|slice| !slice.is_empty())
        .map(bytes_to_path)
        .collect()
}

fn parse_porcelain_z(stdout: &[u8]) -> Vec<PathBuf> {
    let mut tokens = stdout.split(|&b| b == b'\0').filter(|s| !s.is_empty());
    let mut paths = Vec::new();
    while let Some(entry) = tokens.next() {
        if entry.len() < 4 {
            continue;
        }
        let x = entry[0];
        let y = entry[1];
        let path_bytes = &entry[3..];
        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            let _ = tokens.next();
        }
        if x == b'D' || y == b'D' {
            continue;
        }
        paths.push(bytes_to_path(path_bytes));
    }
    paths
}

fn is_overridden(ov: &ignore::overrides::Override, rel: &Path) -> bool {
    if ov.matched(rel, false).is_ignore() {
        return true;
    }
    let mut ancestor = rel.parent();
    while let Some(dir) = ancestor {
        if dir.as_os_str().is_empty() || dir == Path::new(".") {
            break;
        }
        if ov.matched(dir, true).is_ignore() {
            return true;
        }
        ancestor = dir.parent();
    }
    false
}

struct DotIgnoreCache {
    cache: HashMap<PathBuf, Option<ignore::gitignore::Gitignore>>,
}

impl DotIgnoreCache {
    fn new() -> Self {
        Self {
            cache: HashMap::new(),
        }
    }

    fn load_dir(dir: &Path) -> Option<ignore::gitignore::Gitignore> {
        let dot_ignore = dir.join(".ignore");
        let kodestats_ignore = dir.join(KODESTATSIGNORE);
        let toke_ignore = dir.join(TOKEIGNORE);
        let has_ignore = dot_ignore.is_file();
        let has_kodestats = kodestats_ignore.is_file();
        let has_toke = toke_ignore.is_file();
        if !has_ignore && !has_kodestats && !has_toke {
            return None;
        }
        let mut builder = ignore::gitignore::GitignoreBuilder::new(dir);
        if has_ignore {
            let _ = builder.add(&dot_ignore);
        }
        if has_kodestats {
            let _ = builder.add(&kodestats_ignore);
        }
        if has_toke {
            let _ = builder.add(&toke_ignore);
        }
        builder.build().ok()
    }

    fn is_ignored(&mut self, abs_file: &Path) -> bool {
        let mut curr_opt = abs_file.parent();
        while let Some(curr) = curr_opt {
            if !self.cache.contains_key(curr) {
                self.cache.insert(curr.to_path_buf(), Self::load_dir(curr));
            }
            if let Some(Some(gi)) = self.cache.get(curr)
                && abs_file.starts_with(curr)
            {
                match gi.matched_path_or_any_parents(abs_file, false) {
                    ignore::Match::Ignore(_) => return true,
                    ignore::Match::Whitelist(_) => return false,
                    ignore::Match::None => {}
                }
            }
            curr_opt = curr.parent();
        }
        false
    }
}

enum GitCollectError {
    TimedOut,
    Failed(String),
}

impl From<String> for GitCollectError {
    fn from(s: String) -> Self {
        Self::Failed(s)
    }
}

fn collect_git_candidates(
    ctx: &mut WalkContext<'_>,
    excludes: &[String],
    cancel: &CancellationToken,
    deadline: Option<std::time::Instant>,
) -> std::result::Result<Vec<Candidate>, GitCollectError> {
    if deadline.is_some_and(|dl| std::time::Instant::now() >= dl) {
        return Err(GitCollectError::TimedOut);
    }
    let scope_target = if ctx.params.is_file {
        &ctx.params.target
    } else {
        ctx.root
    };
    let anchor = if scope_target.is_dir() {
        scope_target
    } else {
        scope_target.parent().unwrap_or(ctx.root)
    };
    let toplevel = std::process::Command::new("git")
        .arg("-C")
        .arg(anchor)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                "git binary not found in PATH.".to_string()
            } else {
                format!("failed to execute git: {err}")
            }
        })?;
    if !toplevel.status.success() {
        return Err(GitCollectError::Failed(format!(
            "'{}' is not inside a git repository.",
            shown(&ctx.params.target, ctx.base)
        )));
    }
    let raw_repo = String::from_utf8_lossy(&toplevel.stdout).trim().to_string();
    let canon_repo = std::fs::canonicalize(&raw_repo).map_err(|e| {
        GitCollectError::Failed(format!("failed to resolve git repository root: {e}"))
    })?;

    if let Some(ref git_ref) = ctx.params.git_ref {
        let rev_out = std::process::Command::new("git")
            .arg("-C")
            .arg(&canon_repo)
            .args(["rev-parse", "--verify", "--quiet", git_ref])
            .output()
            .map_err(|e| GitCollectError::Failed(format!("failed to execute git: {e}")))?;
        if !rev_out.status.success() {
            return Err(GitCollectError::Failed(format!(
                "unknown git revision '{git_ref}'."
            )));
        }
    }

    let rel_prefix = scope_target
        .strip_prefix(&canon_repo)
        .unwrap_or_else(|_| Path::new(""));
    let pathspec = (!rel_prefix.as_os_str().is_empty()).then_some(rel_prefix);

    let repo_rels = if ctx.params.changed {
        if let Some(ref git_ref) = ctx.params.git_ref {
            let out = run_git(
                &canon_repo,
                &["diff", "--name-only", "--diff-filter=ACMR", "-z", git_ref],
                pathspec,
            )?;
            parse_nul_paths(&out)
        } else {
            let untracked_flag = if ctx.params.tracked_only {
                "--untracked-files=no"
            } else {
                "--untracked-files=all"
            };
            let out = run_git(
                &canon_repo,
                &["status", "--porcelain=v1", "-z", untracked_flag],
                pathspec,
            )?;
            parse_porcelain_z(&out)
        }
    } else {
        let out = run_git(&canon_repo, &["ls-files", "-z"], pathspec)?;
        parse_nul_paths(&out)
    };

    let ov = if excludes.is_empty() {
        None
    } else {
        let mut ob = ignore::overrides::OverrideBuilder::new(ctx.root);
        for g in excludes {
            ob.add(&format!("!{g}")).map_err(|e| e.to_string())?;
        }
        Some(ob.build().map_err(|e| e.to_string())?)
    };

    let mut sorted_rels = repo_rels;
    sorted_rels.sort();
    sorted_rels.dedup();

    let mut dot_ignores = DotIgnoreCache::new();
    let mut candidates = Vec::new();
    for repo_rel in sorted_rels {
        if cancel.is_cancelled() {
            return Ok(Vec::new());
        }
        if deadline.is_some_and(|dl| std::time::Instant::now() >= dl) {
            return Err(GitCollectError::TimedOut);
        }
        let abs = canon_repo.join(&repo_rel);
        if !abs.starts_with(ctx.root) {
            continue;
        }
        if ctx.params.is_file && abs != ctx.params.target {
            continue;
        }
        let rel_to_root = abs.strip_prefix(ctx.root).unwrap_or(&abs);
        if (ov.as_ref().is_some_and(|o| is_overridden(o, rel_to_root)))
            || dot_ignores.is_ignored(&abs)
        {
            if ctx.params.is_file && abs == ctx.params.target {
                ctx.warnings
                    .add("ignored", Some(&shown(&ctx.params.target, ctx.base)));
            }
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&abs) else {
            continue;
        };
        if meta.is_dir() {
            continue;
        }
        let is_sym = meta.file_type().is_symlink();
        let is_file_entry = meta.is_file();
        if let Some(c) = consider_path(ctx, &abs, is_sym, is_file_entry, Some(meta)) {
            candidates.push(c);
        }
    }
    Ok(candidates)
}

/// The whole analysis, on a blocking thread.
fn analyse(
    params: &Params,
    base: &Path,
    probe: &CodeStatsProbe,
    cancel: &CancellationToken,
) -> Outcome {
    if cancel.is_cancelled() {
        return Outcome::Cancelled;
    }
    let deadline = params.timeout.map(|d| std::time::Instant::now() + d);
    let timed_out_flag = AtomicBool::new(false);
    let is_timed_out = || {
        if timed_out_flag.load(Ordering::Relaxed) {
            return true;
        }
        if deadline.is_some_and(|dl| std::time::Instant::now() >= dl) {
            timed_out_flag.store(true, Ordering::Relaxed);
            return true;
        }
        false
    };
    if is_timed_out() {
        return Outcome::TimedOut(params.timeout.unwrap_or_default());
    }
    let root = analysis_root(&params.target, params.is_file).to_path_buf();
    let mut warnings = Warnings::default();
    // An empty private directory: language detection by name looks at a
    // path that does not exist, so KodeStats never opens anything itself.
    let scratch = match tempfile::Builder::new()
        .prefix("bricks-codestats")
        .tempdir()
    {
        Ok(d) => d,
        Err(e) => return Outcome::Failed(e.to_string()),
    };
    let absent = scratch.path().join("absent");

    // What .gitattributes marks generated, vendored or documentation is
    // left out, as KodeStats does, with git's rules: each file's patterns
    // are relative to its own folder, a deeper file wins over its parents,
    // and the last matching line wins.
    let attributes = GitAttributes::read(&root, &mut warnings);
    let excludes = effective_excludes(params);
    let mut seen: HashSet<(u64, u64)> = HashSet::new();

    let candidates = if params.tracked_only || params.changed {
        let mut walk_ctx = WalkContext {
            params,
            root: &root,
            base,
            absent: &absent,
            attributes: &attributes,
            seen: &mut seen,
            warnings: &mut warnings,
        };
        let list = match collect_git_candidates(&mut walk_ctx, &excludes, cancel, deadline) {
            Ok(list) => list,
            Err(GitCollectError::TimedOut) => {
                return Outcome::TimedOut(params.timeout.unwrap_or_default());
            }
            Err(GitCollectError::Failed(e)) => return Outcome::Failed(e),
        };
        if cancel.is_cancelled() {
            return Outcome::Cancelled;
        }
        if is_timed_out() {
            return Outcome::TimedOut(params.timeout.unwrap_or_default());
        }
        list
    } else {
        let filters = WalkFilters {
            exclude: excludes,
            hidden: true,
            ..Default::default()
        };
        let mut wb = match walk_builder(&root, &filters) {
            Ok(b) => b,
            Err(e) => return Outcome::Failed(e),
        };
        // Sorted: the first of several paths to one file is always the same.
        wb.add_custom_ignore_filename(KODESTATSIGNORE)
            .add_custom_ignore_filename(TOKEIGNORE)
            .follow_links(false)
            .sort_by_file_name(|a, b| a.cmp(b));
        if params.is_file
            && let Some(name) = params.target.file_name().map(|n| n.to_os_string())
        {
            wb.max_depth(Some(1));
            wb.filter_entry(move |e| e.depth() == 0 || e.file_name() == name.as_os_str());
        }

        let mut candidates: Vec<Candidate> = Vec::new();
        let mut requested_seen = false;
        let mut walk_ctx = WalkContext {
            params,
            root: &root,
            base,
            absent: &absent,
            attributes: &attributes,
            seen: &mut seen,
            warnings: &mut warnings,
        };
        for entry in wb.build() {
            if cancel.is_cancelled() {
                return Outcome::Cancelled;
            }
            if is_timed_out() {
                return Outcome::TimedOut(params.timeout.unwrap_or_default());
            }
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    walk_ctx.warnings.add("walk_error", Some(&e.to_string()));
                    continue;
                }
            };
            if entry.depth() == 0 {
                continue;
            }
            let Some(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                continue;
            }
            requested_seen = true;
            let meta = entry.metadata().ok();
            if let Some(c) = consider_path(
                &mut walk_ctx,
                entry.path(),
                ft.is_symlink(),
                ft.is_file(),
                meta,
            ) {
                candidates.push(c);
            }
        }
        if params.is_file && !requested_seen {
            warnings.add("ignored", Some(&shown(&params.target, base)));
        }
        candidates
    };
    if let Some(f) = &probe.walked {
        f();
    }

    let config = Config::default();
    let outcomes: Vec<FileOutcome> = candidates
        .par_iter()
        .map(|c| {
            let o = count_file(
                c,
                &root,
                &config,
                params,
                scratch.path(),
                probe,
                cancel,
                deadline,
                &timed_out_flag,
            );
            if let (FileOutcome::Counted { .. }, Some(f)) = (&o, &probe.counted) {
                f();
            }
            o
        })
        .collect();
    drop(scratch);

    let mut totals = Tally::default();
    let mut languages: BTreeMap<LanguageType, Tally> = BTreeMap::new();
    let mut dirs: BTreeMap<String, Tally> = BTreeMap::new();
    let mut files: Vec<(String, LanguageType, Tally)> = Vec::new();
    let mut generated: (u64, Vec<String>) = (0, Vec::new());
    let mut out_of_bounds: u64 = 0;
    let mut oversized: u64 = 0;
    for (c, o) in candidates.iter().zip(outcomes) {
        let (lang, code, comments, blanks, changed) = match o {
            FileOutcome::Cancelled => return Outcome::Cancelled,
            FileOutcome::TimedOut => {
                return Outcome::TimedOut(params.timeout.unwrap_or_default());
            }
            FileOutcome::NotCode => {
                if params.is_file {
                    warnings.add("unrecognized", Some(&c.shown));
                }
                continue;
            }
            FileOutcome::Oversized => {
                oversized += 1;
                continue;
            }
            FileOutcome::Skipped(cause) => {
                warnings.add(cause, Some(&c.shown));
                continue;
            }
            FileOutcome::Counted {
                lang,
                code,
                comments,
                blanks,
                changed,
            } => (lang, code, comments, blanks, changed),
        };
        let lines = code.saturating_add(comments).saturating_add(blanks);
        if params.min_lines.is_some_and(|min| lines < min)
            || params.max_lines.is_some_and(|max| lines > max)
        {
            out_of_bounds += 1;
            continue;
        }
        if changed {
            warnings.add("changed_during_read", Some(&c.shown));
        }
        let ok = totals.add(code, comments, blanks)
            & languages
                .entry(lang)
                .or_default()
                .add(code, comments, blanks);
        if !ok {
            warnings.add("overflow", None);
        }
        if let Some(dir) = generated_dir(&c.shown) {
            generated.0 += 1;
            if generated.1.len() < EXAMPLES && !generated.1.contains(&dir) {
                generated.1.push(dir);
            }
        }
        if params.detail == Detail::Dirs {
            dirs.entry(c.dir.clone())
                .or_default()
                .add(code, comments, blanks);
        }
        if params.detail == Detail::Files {
            let mut t = Tally::default();
            t.add(code, comments, blanks);
            files.push((c.shown.clone(), lang, t));
        }
    }
    if generated.0 > 0 {
        warnings.0.insert("generated_dirs", generated);
    }

    let (results, rows): (Vec<Value>, usize) = match params.detail {
        Detail::Summary => (Vec::new(), 0),
        Detail::Languages => {
            let mut rows: Vec<(LanguageType, Tally)> = languages.into_iter().collect();
            rows.sort_by(|a, b| {
                b.1.code
                    .cmp(&a.1.code)
                    .then_with(|| a.0.name().as_bytes().cmp(b.0.name().as_bytes()))
            });
            let shown = rows
                .iter()
                .take(params.top_n)
                .map(|(l, t)| t.row(None, *l, true, &mut warnings))
                .collect();
            (shown, rows.len())
        }
        Detail::Dirs => {
            let mut rows: Vec<(String, Tally)> = dirs.into_iter().collect();
            rows.sort_by(|a, b| {
                b.1.code
                    .cmp(&a.1.code)
                    .then_with(|| a.0.as_bytes().cmp(b.0.as_bytes()))
            });
            let shown = rows
                .iter()
                .take(params.top_n)
                .map(|(d, t)| t.dir_row(d, &mut warnings))
                .collect();
            (shown, rows.len())
        }
        Detail::Files => {
            files.sort_by(|a, b| {
                b.2.code
                    .cmp(&a.2.code)
                    .then_with(|| a.0.as_bytes().cmp(b.0.as_bytes()))
            });
            let shown = files
                .iter()
                .take(params.top_n)
                .map(|(p, l, t)| t.row(Some(p), *l, false, &mut warnings))
                .collect();
            (shown, files.len())
        }
    };
    let omitted = rows - results.len();
    // Each row's share of all the code counted, to one decimal.
    let all_code = totals.code;
    let results: Vec<Value> = results
        .into_iter()
        .map(|mut row| {
            let code = row.get("code").and_then(Value::as_u64).unwrap_or(0);
            let percent = if all_code == 0 {
                0.0
            } else {
                (code as f64 * 1000.0 / all_code as f64).round() / 10.0
            };
            if let Some(m) = row.as_object_mut() {
                m.insert("percent".into(), percent.into());
            }
            row
        })
        .collect();
    let totals = totals.json(&mut warnings);
    let mut out = serde_json::json!({
        "path": shown(&params.target, base),
        "detail": params.detail.as_str(),
        "language": params.language.map(|l| l.name()),
        "totals": totals,
        "results": results,
        "truncated": omitted > 0,
        "omitted": omitted,
        "partial": warnings.partial(),
        "warnings": warnings.json(),
    });
    if let Some(m) = out.as_object_mut() {
        if params.min_lines.is_some() || params.max_lines.is_some() {
            m.insert("min_lines".into(), params.min_lines.into());
            m.insert("max_lines".into(), params.max_lines.into());
            m.insert("outside_line_bounds".into(), out_of_bounds.into());
        }
        if let Some(max_size) = params.max_file_size {
            m.insert("max_file_size".into(), max_size.into());
            m.insert("oversized".into(), oversized.into());
        }
        if !attributes.patterns.is_empty() {
            m.insert(
                "gitattributes_excluded".into(),
                attributes.patterns.clone().into(),
            );
        }
    }
    Outcome::Done(out)
}

/// What the `.gitattributes` files of the analysed folder and of its
/// parents (up to the folder holding `.git`) mark `linguist-generated`,
/// `linguist-vendored` or `linguist-documentation`, read with git's rules.
struct GitAttributes {
    /// Outermost first: a deeper file decides over its parents.
    matchers: Vec<ignore::gitignore::Gitignore>,
    /// The patterns that leave files out, as written.
    patterns: Vec<String>,
}

impl GitAttributes {
    fn read(root: &Path, warnings: &mut Warnings) -> Self {
        let mut dirs = Vec::new();
        let mut dir = Some(root);
        while let Some(d) = dir {
            dirs.push(d.to_path_buf());
            if d.join(".git").exists() {
                break;
            }
            dir = d.parent();
        }
        dirs.reverse();
        let mut matchers = Vec::new();
        let mut patterns = Vec::new();
        for d in dirs {
            let Ok(text) = std::fs::read_to_string(d.join(".gitattributes")) else {
                continue;
            };
            // Patterns are relative to this folder; `!` re-includes, and the
            // last matching line wins, as in a .gitignore.
            let mut builder = ignore::gitignore::GitignoreBuilder::new(&d);
            let mut any = false;
            for line in text.lines().map(str::trim) {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let mut parts = line.split_whitespace();
                let Some(pattern) = parts.next() else {
                    continue;
                };
                let mut decided: Option<bool> = None;
                for attr in parts {
                    let (name, value) = match attr.split_once('=') {
                        Some((k, v)) => (k, Some(v)),
                        None => (attr, None),
                    };
                    let (unset, key) = match name.strip_prefix('-') {
                        Some(rest) => (true, rest),
                        None => (false, name),
                    };
                    if matches!(
                        key,
                        "linguist-generated" | "linguist-vendored" | "linguist-documentation"
                    ) {
                        decided = Some(!unset && !matches!(value, Some("false" | "0")));
                    }
                }
                let Some(excluded) = decided else { continue };
                let rule = if excluded {
                    pattern.to_string()
                } else {
                    format!("!{pattern}")
                };
                if builder.add_line(None, &rule).is_err() {
                    warnings.add("gitattributes_pattern", Some(pattern));
                    continue;
                }
                any = true;
                if excluded && !patterns.iter().any(|p| p == pattern) {
                    patterns.push(pattern.to_string());
                }
            }
            if any {
                match builder.build() {
                    Ok(m) => matchers.push(m),
                    Err(e) => warnings.add("gitattributes_pattern", Some(&e.to_string())),
                }
            }
        }
        Self { matchers, patterns }
    }

    /// Whether `path` (a file) is left out: the deepest file that says
    /// something about it decides.
    fn excludes(&self, path: &Path) -> bool {
        for m in self.matchers.iter().rev() {
            match m.matched_path_or_any_parents(path, false) {
                ignore::Match::Ignore(_) => return true,
                ignore::Match::Whitelist(_) => return false,
                ignore::Match::None => {}
            }
        }
        false
    }
}

/// The answer as Markdown: the totals, then a table of the rows shown.
fn markdown(out: &Value) -> String {
    let n = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let totals = &out["totals"];
    let mut text = format!(
        "**{}** — {} files, {} lines: {} code, {} comments, {} blanks.\n",
        out["path"].as_str().unwrap_or("."),
        n(totals, "files"),
        n(totals, "lines"),
        n(totals, "code"),
        n(totals, "comments"),
        n(totals, "blanks"),
    );
    let rows = out["results"].as_array().cloned().unwrap_or_default();
    if !rows.is_empty() {
        let detail = out["detail"].as_str().unwrap_or("languages");
        text.push('\n');
        text.push_str(match detail {
            "files" => {
                "| File | Language | Code | Comments | Blanks | Lines | % |\n|---|---|---:|---:|---:|---:|---:|\n"
            }
            "dirs" => {
                "| Directory | Files | Code | Comments | Blanks | Lines | % |\n|---|---:|---:|---:|---:|---:|---:|\n"
            }
            _ => {
                "| Language | Files | Code | Comments | Blanks | Lines | % |\n|---|---:|---:|---:|---:|---:|---:|\n"
            }
        });
        for r in &rows {
            let percent = r.get("percent").and_then(Value::as_f64).unwrap_or(0.0);
            let cell = |v: &Value| v.as_str().unwrap_or("").replace('|', "\\|");
            let first = match detail {
                "files" => format!("{} | {}", cell(&r["path"]), cell(&r["language"])),
                "dirs" => format!("{} | {}", cell(&r["directory"]), n(r, "files")),
                _ => format!("{} | {}", cell(&r["language"]), n(r, "files")),
            };
            text.push_str(&format!(
                "| {first} | {} | {} | {} | {} | {percent:.1} |\n",
                n(r, "code"),
                n(r, "comments"),
                n(r, "blanks"),
                n(r, "lines"),
            ));
        }
    }
    if n(out, "omitted") > 0 {
        text.push_str(&format!("\n{} more rows not shown.\n", n(out, "omitted")));
    }
    if let Some(patterns) = out["gitattributes_excluded"].as_array() {
        let list: Vec<&str> = patterns.iter().filter_map(Value::as_str).collect();
        text.push_str(&format!(
            "\nLeft out by .gitattributes: {}.\n",
            list.join(", ")
        ));
    }
    if out.get("outside_line_bounds").is_some() {
        text.push_str(&format!(
            "\n{} files outside the line bounds left out.\n",
            n(out, "outside_line_bounds")
        ));
    }
    if out.get("oversized").is_some() {
        text.push_str(&format!(
            "\n{} files over max_file_size left out.\n",
            n(out, "oversized")
        ));
    }
    if out["partial"] == true {
        let causes: Vec<String> = out["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|w| format!("{} ({})", w["cause"].as_str().unwrap_or("?"), n(w, "count")))
            .collect();
        text.push_str(&format!("\n**Partial:** {}.\n", causes.join(", ")));
    }
    text
}

/// The first usually generated directory a counted path goes through.
fn generated_dir(shown: &str) -> Option<String> {
    let path = Path::new(shown);
    let mut prefix = PathBuf::new();
    for c in path.parent()?.components() {
        prefix.push(c);
        if GENERATED_DIRS.iter().any(|d| c.as_os_str() == *d) {
            return Some(prefix.to_string_lossy().into_owned());
        }
    }
    None
}

/// The language a file's name gives, with no file access: `None` when the
/// extension is unknown (the file is not counted).
fn detect_by_name(absent: &Path, path: &Path) -> Option<Detect> {
    let name = path.file_name()?;
    // `absent` never exists: when the name says nothing, KodeStats's shebang
    // probe on it finds no file.
    if let Some(l) = LanguageType::from_path(absent.join(name), &Config::default()) {
        return Some(Detect::Lang(l));
    }
    Path::new(name)
        .extension()
        .is_none()
        .then_some(Detect::Shebang)
}

/// Opens, checks, reads and counts one file.
#[allow(clippy::too_many_arguments)]
fn count_file(
    c: &Candidate,
    root: &Path,
    config: &Config,
    params: &Params,
    scratch: &Path,
    probe: &CodeStatsProbe,
    cancel: &CancellationToken,
    deadline: Option<std::time::Instant>,
    timed_out_flag: &AtomicBool,
) -> FileOutcome {
    if cancel.is_cancelled() {
        return FileOutcome::Cancelled;
    }
    if timed_out_flag.load(Ordering::Relaxed)
        || deadline.is_some_and(|dl| std::time::Instant::now() >= dl)
    {
        timed_out_flag.store(true, Ordering::Relaxed);
        return FileOutcome::TimedOut;
    }
    let (file, before) = match open_checked(c, root) {
        Ok(f) => f,
        Err(cause) => return FileOutcome::Skipped(cause),
    };
    let lang = match c.detect {
        Detect::Lang(l) => l,
        Detect::Shebang => match shebang_language(&file, scratch) {
            Some(l) => l,
            None => return FileOutcome::NotCode,
        },
    };
    if params.code_only && !lang.is_code() {
        return FileOutcome::NotCode;
    }
    if params.language.is_some_and(|want| want != lang) {
        return FileOutcome::NotCode;
    }
    if params.max_file_size.is_some_and(|max| before.len() > max) {
        return FileOutcome::Oversized;
    }
    if let Some(f) = &probe.opened {
        f(&c.open);
    }
    let mut text = Vec::new();
    if encoding_rs_io::DecodeReaderBytesBuilder::new()
        .build(&file)
        .read_to_end(&mut text)
        .is_err()
    {
        return FileOutcome::Skipped("unreadable");
    }
    let changed = match file.metadata() {
        Ok(after) => after.len() != before.len() || after.modified().ok() != before.modified().ok(),
        Err(_) => true,
    };
    drop(file);
    if cancel.is_cancelled() {
        return FileOutcome::Cancelled;
    }
    let stats = lang.parse_from_slice(&text, config);
    let (code, comments, blanks) = if lang == LanguageType::Jupyter {
        // KodeStats reads an invalid notebook as an empty one: say so instead.
        let Ok(notebook) = serde_json::from_slice::<Notebook>(&text) else {
            return FileOutcome::Skipped("invalid_notebook");
        };
        // The root counters already add up every cell, and the entries of
        // the cell languages repeat them: only the blocks nested inside the
        // cells (code in a Markdown cell) come on top, taken from the cell
        // languages' entries alone (KodeStats also copies them to the top).
        let mut sum = (stats.code, stats.comments, stats.blanks);
        let mut cell_languages = vec![LanguageType::Markdown, notebook.language()];
        cell_languages.dedup();
        for cells in cell_languages.iter().filter_map(|l| stats.blobs.get(l)) {
            for nested in cells.blobs.values() {
                let n = nested.summarise();
                sum.0 += n.code;
                sum.1 += n.comments;
                sum.2 += n.blanks;
            }
        }
        sum
    } else {
        let s = stats.summarise();
        (s.code, s.comments, s.blanks)
    };
    FileOutcome::Counted {
        lang,
        code: code as u64,
        comments: comments as u64,
        blanks: blanks as u64,
        changed,
    }
}

/// The shape KodeStats requires of a notebook (its own `parse_jupyter`).
#[derive(Deserialize)]
#[allow(dead_code)]
struct Notebook {
    cells: Vec<NotebookCell>,
    metadata: NotebookMetadata,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct NotebookCell {
    cell_type: CellType,
    source: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum CellType {
    Markdown,
    Code,
}

#[derive(Deserialize)]
struct NotebookMetadata {
    kernelspec: Value,
    language_info: Value,
}

impl Notebook {
    /// The language of the code cells, chosen as KodeStats chooses it.
    fn language(&self) -> LanguageType {
        self.metadata
            .kernelspec
            .get("language")
            .and_then(Value::as_str)
            .and_then(|v| v.parse::<LanguageType>().ok())
            .or_else(|| {
                self.metadata
                    .language_info
                    .get("file_extension")
                    .and_then(Value::as_str)
                    .and_then(LanguageType::from_file_extension)
            })
            .unwrap_or(LanguageType::Python)
    }
}

/// The language a shebang names, read from the validated descriptor: its
/// first bytes are copied to a private file for KodeStats's probe.
fn shebang_language(file: &File, scratch: &Path) -> Option<LanguageType> {
    let mut head = [0u8; SHEBANG_BYTES];
    let len = read_head(file, &mut head)?;
    if !head[..len].starts_with(b"#!") {
        return None;
    }
    let mut copy = tempfile::NamedTempFile::new_in(scratch).ok()?;
    std::io::Write::write_all(&mut copy, &head[..len]).ok()?;
    LanguageType::from_shebang(copy.path())
}

#[cfg(unix)]
fn read_head(file: &File, buf: &mut [u8]) -> Option<usize> {
    use std::os::unix::fs::FileExt;
    let mut len = 0;
    while len < buf.len() {
        match file.read_at(&mut buf[len..], len as u64) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    Some(len)
}

#[cfg(not(unix))]
fn read_head(file: &File, buf: &mut [u8]) -> Option<usize> {
    use std::io::{Seek, SeekFrom};
    let mut f = file;
    let n = f.read(buf).ok()?;
    f.seek(SeekFrom::Start(0)).ok()?;
    Some(n)
}

#[cfg(unix)]
fn identity(meta: &Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn identity(_meta: &Metadata) -> (u64, u64) {
    static UNIQUE: AtomicU64 = AtomicU64::new(0);
    (u64::MAX, UNIQUE.fetch_add(1, Ordering::Relaxed))
}

/// Opens the file the walk validated, or says why it is not that file any
/// more: a final link is not followed, a FIFO swapped in does not block, and
/// what is open must be the same regular file, still inside the root.
fn open_checked(c: &Candidate, root: &Path) -> std::result::Result<(File, Metadata), &'static str> {
    let file = open_no_follow(&c.open).map_err(|e| match e.raw_os_error() {
        _ if e.kind() == std::io::ErrorKind::NotFound => "vanished",
        #[cfg(unix)]
        Some(libc::ELOOP) => "changed",
        _ => "unreadable",
    })?;
    let meta = file.metadata().map_err(|_| "unreadable")?;
    // The walk saw a regular file: anything else now is another entry.
    if !meta.is_file() {
        return Err("changed");
    }
    #[cfg(unix)]
    if identity(&meta) != (c.dev, c.ino) {
        return Err("changed");
    }
    if let Some(real) = fd_path(&file)
        && !real.starts_with(root)
    {
        // A hard link may be named by another of its paths: the one opened
        // must still resolve to itself.
        let still = std::fs::canonicalize(&c.open).is_ok_and(|p| p == c.open);
        if !still {
            return Err("changed");
        }
    }
    Ok((file, meta))
}

#[cfg(unix)]
fn open_no_follow(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

#[cfg(not(unix))]
fn open_no_follow(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

/// The path the kernel holds for an open file.
#[cfg(target_os = "macos")]
fn fd_path(file: &File) -> Option<PathBuf> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: F_GETPATH writes at most PATH_MAX bytes, NUL included.
    let r = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) };
    if r == -1 {
        return None;
    }
    let len = buf.iter().position(|&b| b == 0)?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&buf[..len])))
}

#[cfg(target_os = "linux")]
fn fd_path(file: &File) -> Option<PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn fd_path(_file: &File) -> Option<PathBuf> {
    None
}
