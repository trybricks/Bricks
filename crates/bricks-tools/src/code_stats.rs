//! CodeStats: the code, comment and blank lines of a file or a tree, counted
//! in process by delegating scanning, Git discovery, `.gitattributes`, safety
//! checks, and diagnostics to `kodestats 0.4.0`.
//!
//! Totals always cover the whole analysis: `top_n` only limits the rows
//! shown. Identical analyses running at the same time in one session share
//! one scan; nothing is kept once it ends.

use super::*;
use crate::tool_report::{ToolBody, ToolReport, ToolStatus};
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use kodestats::{Config, LanguageType, Languages};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

/// Cancellation token of the run a tool call belongs to (set by the runner).
#[derive(Clone)]
pub struct RunCancel(pub CancellationToken);

pub struct CodeStatsTool;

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
    /// Files whose total lines (code, comments and blanks) fall outside these
    /// bounds are left out of the analysis.
    min_lines: Option<usize>,
    max_lines: Option<usize>,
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

/// Optional test hook invoked on the analysis thread before scanning begins.
#[doc(hidden)]
#[derive(Clone, Default)]
pub struct CodeStatsProbe {
    pub started: Option<Arc<dyn Fn() + Send + Sync>>,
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
         directory tree, in total, per language, per directory or per file (KodeStats 0.4.0, in \
         process). Follows .gitignore, .ignore and .kodestatsignore (also under \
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

struct RunningGuard;
impl Drop for RunningGuard {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Runs the shared analysis on the blocking pool and bridges `cancel` to `Config::cancel`.
fn start(
    key: Key,
    id: u64,
    params: Params,
    base: PathBuf,
    probe: CodeStatsProbe,
    cancel: CancellationToken,
) -> SharedOutcome {
    let fut: BoxFuture<'static, Arc<Outcome>> = async move {
        let cancel_flag = Arc::new(AtomicBool::new(cancel.is_cancelled()));
        let bridge_flag = Arc::clone(&cancel_flag);
        let bridge_cancel = cancel.clone();
        let _bridge = AbortOnDrop(tokio::spawn(async move {
            bridge_cancel.cancelled().await;
            bridge_flag.store(true, Ordering::Relaxed);
        }));

        RUNNING.fetch_add(1, Ordering::SeqCst);
        let out = tokio::task::spawn_blocking(move || {
            let _running = RunningGuard;
            analyse(&params, &base, &probe, &cancel_flag)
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
        Some(n) if n >= 0 => usize::try_from(n)
            .map(Some)
            .map_err(|_| format!("`{name}` is too large")),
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
    let max_file_size = match input.max_file_size {
        None => None,
        Some(n) if n >= 0 => Some(n as u64),
        Some(n) => return Err(format!("`max_file_size` must be 0 or more, got {n}")),
    };
    crate::jobs::validate_timeout_secs(input.timeout_secs)?;
    let timeout = input.timeout_secs.map(std::time::Duration::from_secs_f64);
    let markdown = match input.format.as_deref().map(str::trim) {
        None | Some("") | Some("json") => false,
        Some("markdown") => true,
        Some(other) => return Err(format!("`format` is json or markdown, not `{other}`")),
    };
    let language = match input.language.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(name) => Some(LanguageType::find(name)?),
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

    // Refuse invalid globs before starting any scan.
    let root = if is_file {
        target.parent().unwrap_or(&target)
    } else {
        &target
    };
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

#[derive(Default, Clone, Copy)]
struct Tally {
    files: u64,
    code: u64,
    comments: u64,
    blanks: u64,
}

impl Tally {
    fn add(&mut self, files: u64, code: u64, comments: u64, blanks: u64) {
        self.files = self.files.saturating_add(files);
        self.code = self.code.saturating_add(code);
        self.comments = self.comments.saturating_add(comments);
        self.blanks = self.blanks.saturating_add(blanks);
    }

    fn lines(&self) -> u64 {
        self.code
            .saturating_add(self.comments)
            .saturating_add(self.blanks)
    }

    fn fields(&self, include_files: bool) -> serde_json::Map<String, Value> {
        let mut m = serde_json::Map::new();
        if include_files {
            m.insert("files".into(), self.files.into());
        }
        m.insert("code".into(), self.code.into());
        m.insert("comments".into(), self.comments.into());
        m.insert("blanks".into(), self.blanks.into());
        m.insert("lines".into(), self.lines().into());
        m
    }

    fn json(&self) -> Value {
        Value::Object(self.fields(true))
    }

    fn row(&self, path: Option<&str>, lang: LanguageType, include_files: bool) -> Value {
        let mut m = serde_json::Map::new();
        if let Some(p) = path {
            m.insert("path".into(), p.into());
        }
        m.insert("language".into(), lang.name().into());
        m.extend(self.fields(include_files));
        Value::Object(m)
    }

    fn dir_row(&self, dir: &str) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("directory".into(), dir.into());
        m.extend(self.fields(true));
        Value::Object(m)
    }
}

fn shown(path: &Path, base: &Path) -> String {
    match path.strip_prefix(base) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".into(),
        Ok(rel) => rel.to_string_lossy().into_owned(),
        Err(_) => path.to_string_lossy().into_owned(),
    }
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
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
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

/// Checks whether a single requested file is ignored by `.ignore`,
/// `.kodestatsignore`, or (outside Git-scoped modes) `.gitignore`, matching
/// `kodestats` parent traversal rules.
fn single_file_is_ignored(file: &Path, stop_dir: &Path, git_scoped: bool) -> bool {
    let in_repo = file.ancestors().skip(1).any(|d| d.join(".git").exists());
    let mut curr = file.parent();
    while let Some(dir) = curr {
        let mut builder = ignore::gitignore::GitignoreBuilder::new(dir);
        let mut any = false;
        let files: &[&str] = if git_scoped {
            &[".ignore", ".kodestatsignore"]
        } else {
            &[".gitignore", ".ignore", ".kodestatsignore"]
        };
        for name in files {
            let p = dir.join(name);
            if p.is_file() {
                let _ = builder.add(&p);
                any = true;
            }
        }
        if any && let Ok(gi) = builder.build() {
            match gi.matched_path_or_any_parents(file, false) {
                ignore::Match::Ignore(_) => return true,
                ignore::Match::Whitelist(_) => return false,
                ignore::Match::None => {}
            }
        }
        if in_repo {
            if dir.join(".git").exists() {
                break;
            }
        } else if dir == stop_dir {
            break;
        }
        curr = dir.parent();
    }
    false
}

/// Counts a single `Report` without double-counting `kodestats`'s Jupyter cell
/// blobs (the root counters already include each cell's own lines, while
/// nested fenced blocks inside cells live inside each cell language's `blobs`).
fn report_tally(
    lang_type: LanguageType,
    path: &Path,
    stats: &kodestats::CodeStats,
) -> (u64, u64, u64) {
    if lang_type != LanguageType::Jupyter {
        let s = stats.summarise();
        return (s.code as u64, s.comments as u64, s.blanks as u64);
    }
    let mut code = stats.code as u64;
    let mut comments = stats.comments as u64;
    let mut blanks = stats.blanks as u64;
    let mut cell_langs = vec![LanguageType::Markdown];
    if stats.blobs.len() > 1 {
        let kernel_lang = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|v| {
                v.pointer("/metadata/kernelspec/language")
                    .and_then(Value::as_str)
                    .and_then(|s| LanguageType::find(s).ok())
                    .or_else(|| {
                        v.pointer("/metadata/language_info/file_extension")
                            .and_then(Value::as_str)
                            .and_then(LanguageType::from_file_extension)
                    })
            })
            .unwrap_or(LanguageType::Python);
        if kernel_lang != LanguageType::Markdown {
            cell_langs.push(kernel_lang);
        }
    }
    for l in cell_langs {
        if let Some(cell) = stats.blobs.get(&l) {
            for nested in cell.blobs.values() {
                let n = nested.summarise();
                code = code.saturating_add(n.code as u64);
                comments = comments.saturating_add(n.comments as u64);
                blanks = blanks.saturating_add(n.blanks as u64);
            }
        }
    }
    (code, comments, blanks)
}

fn analyse(
    params: &Params,
    base: &Path,
    probe: &CodeStatsProbe,
    cancel_flag: &Arc<AtomicBool>,
) -> Outcome {
    if cancel_flag.load(Ordering::Relaxed) {
        return Outcome::Cancelled;
    }
    if let Some(f) = &probe.started {
        f();
    }
    if cancel_flag.load(Ordering::Relaxed) {
        return Outcome::Cancelled;
    }

    let root = if params.is_file {
        params.target.parent().unwrap_or(&params.target)
    } else {
        params.target.as_path()
    };

    if params.is_file
        && single_file_is_ignored(&params.target, base, params.tracked_only || params.changed)
    {
        return Outcome::Done(serde_json::json!({
            "path": shown(&params.target, base),
            "detail": params.detail.as_str(),
            "language": params.language.map(|l| l.name()),
            "totals": Tally::default().json(),
            "results": [],
            "truncated": false,
            "omitted": 0,
            "partial": false,
            "warnings": [{
                "cause": "ignored",
                "count": 1,
                "examples": [shown(&params.target, base)],
            }],
        }));
    }

    let config = Config {
        hidden: Some(true),
        types: params.language.map(|l| vec![l]),
        min_lines: params.min_lines,
        max_lines: params.max_lines,
        max_file_size: params.max_file_size,
        timeout: params.timeout,
        code_only: Some(params.code_only),
        no_tests: Some(params.no_tests),
        summary_only: Some(false),
        cancel: Some(Arc::clone(cancel_flag)),
        ..Config::default()
    };

    let excludes: Vec<&str> = Vec::new();
    let targets = [params.target.as_path()];
    let mut languages = Languages::new();

    let exclude_ov = if params.exclude.is_empty() {
        None
    } else {
        let mut ob = ignore::overrides::OverrideBuilder::new(root);
        for g in &params.exclude {
            if let Err(err) = ob.add(&format!("!{g}")) {
                return Outcome::Failed(format!("`exclude`: {err}"));
            }
        }
        match ob.build() {
            Ok(ov) => Some(ov),
            Err(err) => return Outcome::Failed(format!("`exclude`: {err}")),
        }
    };
    let is_excluded = |path: &Path| {
        let Some(ref ov) = exclude_ov else {
            return false;
        };
        if ov.matched(path, false).is_ignore() {
            return true;
        }
        let mut ancestor = path.parent();
        while let Some(dir) = ancestor {
            if dir == root || !dir.starts_with(root) {
                break;
            }
            if ov.matched(dir, true).is_ignore() {
                return true;
            }
            ancestor = dir.parent();
        }
        false
    };

    if params.is_file && is_excluded(&params.target) {
        return Outcome::Done(serde_json::json!({
            "path": shown(&params.target, base),
            "detail": params.detail.as_str(),
            "language": params.language.map(|l| l.name()),
            "totals": Tally::default().json(),
            "results": [],
            "truncated": false,
            "omitted": 0,
            "partial": false,
            "warnings": [],
        }));
    }

    let scan_result = if params.tracked_only || params.changed {
        let changed = params.changed.then_some(params.git_ref.as_deref());
        languages.get_git_statistics(&targets, &excludes, &config, params.tracked_only, changed)
    } else {
        languages.get_statistics_checked(&targets, &excludes, &config)
    };

    if let Err(err) = scan_result {
        if err == "cancelled" || cancel_flag.load(Ordering::Relaxed) {
            return Outcome::Cancelled;
        }
        if err.starts_with("timed out after") {
            return Outcome::TimedOut(params.timeout.unwrap_or_default());
        }
        return Outcome::Failed(err);
    }

    let mut totals = Tally::default();
    let mut lang_rows: Vec<(LanguageType, Tally)> = Vec::new();
    let mut dirs_map: BTreeMap<String, Tally> = BTreeMap::new();
    let mut file_rows: Vec<(String, LanguageType, Tally)> = Vec::new();

    for (&lang_type, lang) in &languages {
        if lang.file_count() == 0 {
            continue;
        }
        let mut lang_tally = Tally::default();
        for report in &lang.reports {
            if is_excluded(&report.name) {
                continue;
            }
            let (code, comments, blanks) = report_tally(lang_type, &report.name, &report.stats);
            lang_tally.add(1, code, comments, blanks);
            match params.detail {
                Detail::Summary | Detail::Languages => {}
                Detail::Dirs => {
                    let key = dir_key(&report.name, root, params.is_file, params.dir_depth);
                    dirs_map
                        .entry(key)
                        .or_default()
                        .add(1, code, comments, blanks);
                }
                Detail::Files => {
                    let mut ft = Tally::default();
                    ft.add(1, code, comments, blanks);
                    file_rows.push((shown(&report.name, base), lang_type, ft));
                }
            }
        }
        if lang_tally.files == 0 {
            continue;
        }
        totals.add(
            lang_tally.files,
            lang_tally.code,
            lang_tally.comments,
            lang_tally.blanks,
        );
        if params.detail == Detail::Languages {
            lang_rows.push((lang_type, lang_tally));
        }
    }

    let (results, total_rows): (Vec<Value>, usize) = match params.detail {
        Detail::Summary => (Vec::new(), 0),
        Detail::Languages => {
            lang_rows.sort_by(|a, b| {
                b.1.code
                    .cmp(&a.1.code)
                    .then_with(|| a.0.name().as_bytes().cmp(b.0.name().as_bytes()))
            });
            let total = lang_rows.len();
            let shown_rows = lang_rows
                .into_iter()
                .take(params.top_n)
                .map(|(l, t)| t.row(None, l, true))
                .collect();
            (shown_rows, total)
        }
        Detail::Dirs => {
            let mut rows: Vec<(String, Tally)> = dirs_map.into_iter().collect();
            rows.sort_by(|a, b| {
                b.1.code
                    .cmp(&a.1.code)
                    .then_with(|| a.0.as_bytes().cmp(b.0.as_bytes()))
            });
            let total = rows.len();
            let shown_rows = rows
                .into_iter()
                .take(params.top_n)
                .map(|(d, t)| t.dir_row(&d))
                .collect();
            (shown_rows, total)
        }
        Detail::Files => {
            file_rows.sort_by(|a, b| {
                b.2.code
                    .cmp(&a.2.code)
                    .then_with(|| a.0.as_bytes().cmp(b.0.as_bytes()))
            });
            let total = file_rows.len();
            let shown_rows = file_rows
                .into_iter()
                .take(params.top_n)
                .map(|(p, l, t)| t.row(Some(&p), l, false))
                .collect();
            (shown_rows, total)
        }
    };

    let omitted = total_rows.saturating_sub(results.len());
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

    let diag = languages.diagnostics();
    let warnings_json: Value = Value::Array(
        diag.warnings
            .iter()
            .filter_map(|w| {
                let mut examples: Vec<String> = Vec::new();
                for ex in &w.examples {
                    let ex_path = Path::new(ex);
                    if w.cause != kodestats::WarningCause::GitattributesPattern
                        && exclude_ov.is_some()
                        && is_excluded(ex_path)
                    {
                        continue;
                    }
                    examples.push(shown(ex_path, base));
                }
                if !w.examples.is_empty() && examples.is_empty() {
                    return None;
                }
                Some(serde_json::json!({
                    "cause": w.cause.as_str(),
                    "count": w.count,
                    "examples": examples,
                }))
            })
            .collect(),
    );

    let mut out = serde_json::json!({
        "path": shown(&params.target, base),
        "detail": params.detail.as_str(),
        "language": params.language.map(|l| l.name()),
        "totals": totals.json(),
        "results": results,
        "truncated": omitted > 0,
        "omitted": omitted,
        "partial": diag.partial,
        "warnings": warnings_json,
    });
    if let Some(m) = out.as_object_mut() {
        if let Some(count) = diag.outside_line_bounds {
            m.insert("min_lines".into(), params.min_lines.into());
            m.insert("max_lines".into(), params.max_lines.into());
            m.insert("outside_line_bounds".into(), count.into());
        }
        if let Some(count) = diag.oversized {
            m.insert("max_file_size".into(), params.max_file_size.into());
            m.insert("oversized".into(), count.into());
        }
        if !diag.gitattributes_excluded.is_empty() {
            m.insert(
                "gitattributes_excluded".into(),
                diag.gitattributes_excluded.clone().into(),
            );
        }
    }
    Outcome::Done(out)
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
