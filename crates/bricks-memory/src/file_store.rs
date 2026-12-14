//! Markdown file-based long-term memory (`MEMORY.md`), scoped to `project`
//! and `global`.
//!
//! Layout under a scope directory:
//! - `MEMORY.md`: freeform Markdown memory, updated atomically on write.
//! - Legacy `note_*.md` files (from earlier note-per-file versions): read once
//!   as a clean bullet list if `MEMORY.md` does not exist yet; once `MEMORY.md`
//!   is written, only `MEMORY.md` is authoritative.
//!
//! Reading never creates directories or files on disk. Writes use temp-file +
//! atomic rename serialized per store.

use crate::{LongTermMemory, MemoryPaths, MemoryScope, MemorySnapshot, RecalledContext};
use async_trait::async_trait;
use bricks_types::{BricksError, Result};
use parking_lot::RwLock;
use sha2::Digest;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Default maximum lines injected from each `MEMORY.md` index.
pub const DEFAULT_MAX_INDEX_LINES: usize = 200;

/// Default maximum estimated tokens for the injected memory index.
pub const DEFAULT_MAX_INDEX_TOKENS: usize = 1500;

const MEMORY_FILE: &str = "MEMORY.md";
const PROJECT_HEADER: &str = "## Project memory\n";
const GLOBAL_HEADER: &str = "## Global memory\n";

/// Contents and metadata of one `MEMORY.md` store.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MemoryDocument {
    pub content: String,
    /// Last modification time in milliseconds since the Unix epoch.
    pub updated_at: Option<i64>,
    pub bytes: usize,
    pub lines: usize,
    pub sha256: Option<[u8; 32]>,
}

/// Summary statistics for one `MEMORY.md` store.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MemoryStats {
    pub bytes: usize,
    pub lines: usize,
    /// Last modification time in milliseconds since the Unix epoch.
    pub updated_at: Option<i64>,
    pub exists: bool,
}

/// Result of deterministic line-and-character truncation of Markdown content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TruncatedContent {
    pub text: String,
    pub included_lines: usize,
    pub total_lines: usize,
    pub truncated: bool,
}

/// File-backed `MEMORY.md` store for one scope (`global` or one project).
pub struct MarkdownMemoryStore {
    dir: PathBuf,
    lock: RwLock<()>,
}

impl MarkdownMemoryStore {
    /// Open a store backed by `dir`. Does not create `dir` until the first write.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            lock: RwLock::new(()),
        }
    }

    /// Directory on disk.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Path to `MEMORY.md` inside this store directory.
    pub fn path(&self) -> PathBuf {
        self.dir.join(MEMORY_FILE)
    }

    /// Read `MEMORY.md` (or synthesize from legacy `note_*.md` files if
    /// `MEMORY.md` does not exist yet). Never creates directories or files.
    pub fn read(&self) -> Result<MemoryDocument> {
        let _g = self.lock.read();
        self.read_unlocked()
    }

    /// Write `content` (after trimming trailing whitespace) atomically to
    /// `MEMORY.md`. If empty after trimming, deletes `MEMORY.md` and any
    /// legacy `note_*.md` files so the scope is genuinely empty.
    pub fn write(&self, content: &str) -> Result<MemoryDocument> {
        let trimmed = content.trim_end();
        let _g = self.lock.write();
        if trimmed.is_empty() {
            self.remove_memory_files_unlocked()?;
            return Ok(MemoryDocument::default());
        }

        atomic_write(&self.dir, MEMORY_FILE, trimmed.as_bytes())?;
        let updated_at = std::fs::metadata(self.path())
            .ok()
            .and_then(|m| modified_millis(&m))
            .or_else(now_millis);
        Ok(document_from_content(trimmed.to_string(), updated_at))
    }

    /// Remove `MEMORY.md` and any legacy `note_*.md` files from this store.
    /// Returns `true` if any file was removed.
    pub fn clear(&self) -> Result<bool> {
        let _g = self.lock.write();
        self.remove_memory_files_unlocked()
    }

    /// Return byte/line/timestamp/existence stats without modifying disk.
    pub fn stats(&self) -> Result<MemoryStats> {
        let _g = self.lock.read();
        let exists_on_disk = self.path().is_file();
        let doc = self.read_unlocked()?;
        Ok(MemoryStats {
            bytes: doc.bytes,
            lines: doc.lines,
            updated_at: doc.updated_at,
            exists: exists_on_disk || !doc.content.is_empty(),
        })
    }

    fn read_unlocked(&self) -> Result<MemoryDocument> {
        let memory_path = self.path();
        if memory_path.is_file() {
            let content = std::fs::read_to_string(&memory_path).map_err(BricksError::Io)?;
            let meta = std::fs::metadata(&memory_path).map_err(BricksError::Io)?;
            return Ok(document_from_content(content, modified_millis(&meta)));
        }

        if !self.dir.is_dir() {
            return Ok(MemoryDocument::default());
        }

        self.read_legacy_notes_unlocked()
    }

    fn read_legacy_notes_unlocked(&self) -> Result<MemoryDocument> {
        struct LegacyNote {
            name: String,
            sort_ts: i64,
            updated_at: Option<i64>,
            text: String,
        }

        let mut notes = Vec::new();
        for entry in std::fs::read_dir(&self.dir).map_err(BricksError::Io)? {
            let entry = entry.map_err(BricksError::Io)?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !is_legacy_note_filename(name) || !path.is_file() {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let file_mtime = std::fs::metadata(&path)
                .ok()
                .and_then(|m| modified_millis(&m));
            let fm_updated = parse_frontmatter_timestamp(&raw);
            let body = strip_note_frontmatter(&raw);
            let collapsed = collapse_note_body(body);
            if collapsed.is_empty() {
                continue;
            }
            let updated_at = match (fm_updated, file_mtime) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            let sort_ts = fm_updated.or(file_mtime).unwrap_or(0);
            notes.push(LegacyNote {
                name: name.to_string(),
                sort_ts,
                updated_at,
                text: collapsed,
            });
        }

        if notes.is_empty() {
            return Ok(MemoryDocument::default());
        }

        notes.sort_by(|a, b| b.sort_ts.cmp(&a.sort_ts).then_with(|| a.name.cmp(&b.name)));
        let max_updated = notes.iter().filter_map(|n| n.updated_at).max();
        let synthesized = notes
            .into_iter()
            .map(|n| format!("- {}", n.text))
            .collect::<Vec<_>>()
            .join("\n");
        Ok(document_from_content(synthesized, max_updated))
    }

    fn remove_memory_files_unlocked(&self) -> Result<bool> {
        if !self.dir.exists() {
            return Ok(false);
        }
        let mut removed = false;
        let memory_path = self.path();
        if memory_path.is_file() {
            std::fs::remove_file(&memory_path).map_err(BricksError::Io)?;
            removed = true;
        }
        for entry in std::fs::read_dir(&self.dir).map_err(BricksError::Io)? {
            let entry = entry.map_err(BricksError::Io)?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if is_legacy_note_filename(name) && path.is_file() {
                std::fs::remove_file(&path).map_err(BricksError::Io)?;
                removed = true;
            }
        }
        Ok(removed)
    }
}

/// Combined `project` + `global` Markdown long-term memory exposed to an agent.
pub struct ScopedMarkdownMemory {
    project: Option<Arc<MarkdownMemoryStore>>,
    global: Option<Arc<MarkdownMemoryStore>>,
    max_tokens: usize,
    max_lines: usize,
}

impl ScopedMarkdownMemory {
    pub fn new(
        project: Option<Arc<MarkdownMemoryStore>>,
        global: Option<Arc<MarkdownMemoryStore>>,
    ) -> Self {
        Self {
            project,
            global,
            max_tokens: DEFAULT_MAX_INDEX_TOKENS,
            max_lines: DEFAULT_MAX_INDEX_LINES,
        }
    }

    /// Override the maximum line and estimated token limits for recall and snapshots.
    pub fn with_limits(mut self, max_lines: usize, max_tokens: usize) -> Self {
        self.max_lines = max_lines.max(1);
        self.max_tokens = max_tokens.max(1);
        self
    }

    /// Underlying store for `scope`, when configured.
    pub fn store(&self, scope: MemoryScope) -> Option<&Arc<MarkdownMemoryStore>> {
        match scope {
            MemoryScope::Project => self.project.as_ref(),
            MemoryScope::Global => self.global.as_ref(),
        }
    }

    /// Filesystem paths to each configured scope's `MEMORY.md`.
    pub fn paths(&self) -> MemoryPaths {
        MemoryPaths {
            project: self.project.as_ref().map(|s| s.path()),
            global: self.global.as_ref().map(|s| s.path()),
        }
    }

    /// Read both scopes synchronously, returning per-scope hashes, bounded
    /// contents for delta checks, and the combined [`RecalledContext`].
    pub fn build_snapshot(&self, max_tokens: usize) -> Result<MemorySnapshot> {
        let token_budget = max_tokens.min(self.max_tokens);
        let char_budget = token_budget.saturating_mul(4);
        let mut warnings = Vec::new();

        let (project_hash, project_raw) =
            read_scope(self.project.as_deref(), "project", &mut warnings);
        let (global_hash, global_raw) = read_scope(self.global.as_deref(), "global", &mut warnings);

        let project_content = project_raw
            .as_deref()
            .map(|raw| truncate_markdown(raw, self.max_lines, char_budget))
            .and_then(|t| (!t.text.is_empty()).then_some(t.text));
        let global_content = global_raw
            .as_deref()
            .map(|raw| truncate_markdown(raw, self.max_lines, char_budget))
            .and_then(|t| (!t.text.is_empty()).then_some(t.text));

        let recalled = render_recalled(
            project_raw.as_deref(),
            global_raw.as_deref(),
            self.max_lines,
            char_budget,
            warnings,
        );

        Ok(MemorySnapshot {
            project_hash,
            global_hash,
            project_content,
            global_content,
            recalled,
        })
    }
}

#[async_trait]
impl LongTermMemory for ScopedMarkdownMemory {
    async fn recall_context(
        &self,
        _query: &str,
        max_tokens: usize,
    ) -> Result<Option<RecalledContext>> {
        Ok(self.build_snapshot(max_tokens)?.recalled)
    }

    fn paths(&self) -> MemoryPaths {
        Self::paths(self)
    }

    async fn snapshot(&self, max_tokens: usize) -> Result<MemorySnapshot> {
        self.build_snapshot(max_tokens)
    }
}

fn read_scope(
    store: Option<&MarkdownMemoryStore>,
    label: &str,
    warnings: &mut Vec<String>,
) -> (Option<[u8; 32]>, Option<String>) {
    let Some(store) = store else {
        return (None, None);
    };
    match store.read() {
        Ok(doc) => {
            let content = (!doc.content.trim().is_empty()).then_some(doc.content);
            (doc.sha256, content)
        }
        Err(e) => {
            warnings.push(format!("{label} memory unavailable: {e}"));
            (None, None)
        }
    }
}

fn render_recalled(
    project: Option<&str>,
    global: Option<&str>,
    max_lines: usize,
    char_budget: usize,
    warnings: Vec<String>,
) -> Option<RecalledContext> {
    if project.is_none() && global.is_none() {
        return (!warnings.is_empty()).then_some(RecalledContext {
            warnings,
            ..RecalledContext::default()
        });
    }

    let (p_trunc, g_trunc) = match (project, global) {
        (Some(p), None) => (
            Some(truncate_single_scope(
                p,
                max_lines,
                char_budget,
                PROJECT_HEADER,
            )),
            None,
        ),
        (None, Some(g)) => (
            None,
            Some(truncate_single_scope(
                g,
                max_lines,
                char_budget,
                GLOBAL_HEADER,
            )),
        ),
        (Some(p), Some(g)) => {
            let (pt, gt) = truncate_both_scopes(p, g, max_lines, char_budget);
            (Some(pt), Some(gt))
        }
        (None, None) => unreachable!(),
    };

    let mut sections = Vec::new();
    let mut items = 0usize;
    let mut omitted = 0usize;

    if let Some(pt) = p_trunc {
        items += pt.included_lines;
        omitted += pt.total_lines.saturating_sub(pt.included_lines);
        if !pt.text.is_empty() {
            sections.push(format!("{PROJECT_HEADER}{}", pt.text));
        }
    }
    if let Some(gt) = g_trunc {
        items += gt.included_lines;
        omitted += gt.total_lines.saturating_sub(gt.included_lines);
        if !gt.text.is_empty() {
            sections.push(format!("{GLOBAL_HEADER}{}", gt.text));
        }
    }

    let text = sections.join("\n\n");
    if text.is_empty() && warnings.is_empty() {
        return None;
    }

    let tokens = text.len().div_ceil(4) as u64;
    Some(RecalledContext {
        text,
        tokens,
        items,
        omitted,
        warnings,
    })
}

fn truncate_single_scope(
    raw: &str,
    max_lines: usize,
    char_budget: usize,
    header: &str,
) -> TruncatedContent {
    let trimmed = raw.trim_end();
    let total_lines = count_lines(trimmed);
    let body_budget = char_budget.saturating_sub(header.len());
    if body_budget == 0 {
        return TruncatedContent {
            text: String::new(),
            included_lines: 0,
            total_lines,
            truncated: total_lines > 0,
        };
    }
    truncate_markdown(trimmed, max_lines, body_budget)
}

fn truncate_both_scopes(
    project: &str,
    global: &str,
    max_lines: usize,
    char_budget: usize,
) -> (TruncatedContent, TruncatedContent) {
    let p_trimmed = project.trim_end();
    let g_trimmed = global.trim_end();
    let p_total = count_lines(p_trimmed);
    let g_total = count_lines(g_trimmed);

    let overhead = PROJECT_HEADER.len() + 2 + GLOBAL_HEADER.len();
    if char_budget <= overhead {
        let p = truncate_single_scope(p_trimmed, max_lines, char_budget, PROJECT_HEADER);
        let g = TruncatedContent {
            text: String::new(),
            included_lines: 0,
            total_lines: g_total,
            truncated: g_total > 0,
        };
        return (p, g);
    }

    let body_budget = char_budget - overhead;
    if p_total + g_total <= max_lines && p_trimmed.len() + g_trimmed.len() <= body_budget {
        return (
            TruncatedContent {
                text: p_trimmed.to_string(),
                included_lines: p_total,
                total_lines: p_total,
                truncated: false,
            },
            TruncatedContent {
                text: g_trimmed.to_string(),
                included_lines: g_total,
                total_lines: g_total,
                truncated: false,
            },
        );
    }

    let half_lines = max_lines / 2;
    let p_half_lines = max_lines - half_lines;
    let half_chars = body_budget / 2;
    let p_half_chars = body_budget - half_chars;

    // Give each scope a guaranteed half share and roll unused budget to the other.
    if g_total <= half_lines && g_trimmed.len() <= half_chars {
        let g = TruncatedContent {
            text: g_trimmed.to_string(),
            included_lines: g_total,
            total_lines: g_total,
            truncated: false,
        };
        let p = truncate_markdown(
            p_trimmed,
            max_lines.saturating_sub(g_total),
            body_budget.saturating_sub(g_trimmed.len()),
        );
        return (p, g);
    }

    if p_total <= p_half_lines && p_trimmed.len() <= p_half_chars {
        let p = TruncatedContent {
            text: p_trimmed.to_string(),
            included_lines: p_total,
            total_lines: p_total,
            truncated: false,
        };
        let g = truncate_markdown(
            g_trimmed,
            max_lines.saturating_sub(p_total),
            body_budget.saturating_sub(p_trimmed.len()),
        );
        return (p, g);
    }

    let p = truncate_markdown(p_trimmed, p_half_lines, p_half_chars);
    let g_line_budget = max_lines.saturating_sub(p.included_lines);
    let g_char_budget = body_budget.saturating_sub(p.text.len());
    let g = truncate_markdown(g_trimmed, g_line_budget, g_char_budget);
    (p, g)
}

/// Deterministically truncate Markdown `content` to at most `max_lines` lines
/// and `max_chars` bytes, preserving complete lines and appending a concise
/// truncation notice when cut.
pub fn truncate_markdown(content: &str, max_lines: usize, max_chars: usize) -> TruncatedContent {
    let trimmed = content.trim_end();
    if trimmed.is_empty() {
        return TruncatedContent {
            text: String::new(),
            included_lines: 0,
            total_lines: 0,
            truncated: false,
        };
    }

    let lines: Vec<&str> = trimmed.lines().collect();
    let total_lines = lines.len();
    if total_lines <= max_lines && trimmed.len() <= max_chars {
        return TruncatedContent {
            text: trimmed.to_string(),
            included_lines: total_lines,
            total_lines,
            truncated: false,
        };
    }

    if max_chars == 0 {
        return TruncatedContent {
            text: String::new(),
            included_lines: 0,
            total_lines,
            truncated: true,
        };
    }

    let line_cap = max_lines.min(total_lines);
    let mut out = String::new();
    let mut included = 0usize;

    for (idx, line) in lines.iter().take(line_cap).enumerate() {
        let candidate_body_len = if out.is_empty() {
            line.len()
        } else {
            out.len() + 1 + line.len()
        };
        let omitted = total_lines - (idx + 1);
        let notice = truncation_notice(omitted);
        let total_needed = candidate_body_len + 1 + notice.len();
        if total_needed > max_chars {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
        included = idx + 1;
    }

    let omitted = total_lines - included;
    let notice = truncation_notice(omitted);
    if out.is_empty() {
        let notice_fit = fit_utf8(&notice, max_chars).to_string();
        return TruncatedContent {
            text: notice_fit,
            included_lines: 0,
            total_lines,
            truncated: true,
        };
    }

    out.push('\n');
    out.push_str(&notice);
    TruncatedContent {
        text: out,
        included_lines: included,
        total_lines,
        truncated: true,
    }
}

fn truncation_notice(omitted: usize) -> String {
    let unit = if omitted == 1 { "line" } else { "lines" };
    format!("... ({omitted} more {unit} truncated; read MEMORY.md for full content)")
}

fn fit_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn count_lines(content: &str) -> usize {
    if content.is_empty() {
        0
    } else {
        content.lines().count()
    }
}

fn document_from_content(content: String, updated_at: Option<i64>) -> MemoryDocument {
    let bytes = content.len();
    let lines = count_lines(&content);
    let sha256 = (!content.is_empty()).then(|| sha256_bytes(content.as_bytes()));
    MemoryDocument {
        content,
        updated_at,
        bytes,
        lines,
        sha256,
    }
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

fn modified_millis(meta: &std::fs::Metadata) -> Option<i64> {
    let dur = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    i64::try_from(dur.as_millis()).ok()
}

fn now_millis() -> Option<i64> {
    Some(chrono::Utc::now().timestamp_millis())
}

fn is_legacy_note_filename(name: &str) -> bool {
    name.starts_with("note_") && name.ends_with(".md")
}

fn strip_note_frontmatter(raw: &str) -> &str {
    let Some(rest) = raw
        .strip_prefix("---\n")
        .or_else(|| raw.strip_prefix("---\r\n"))
    else {
        return raw;
    };
    if let Some(after) = rest.strip_prefix("---")
        && (after.is_empty() || after.starts_with('\n') || after.starts_with("\r\n"))
    {
        return after.trim_start_matches(['\r', '\n']);
    }
    if let Some(idx) = rest.find("\n---") {
        let after = &rest[idx + 4..];
        if after.is_empty() || after.starts_with('\n') || after.starts_with("\r\n") {
            return after.trim_start_matches(['\r', '\n']);
        }
    }
    raw
}

fn parse_frontmatter_timestamp(raw: &str) -> Option<i64> {
    let rest = raw
        .strip_prefix("---\n")
        .or_else(|| raw.strip_prefix("---\r\n"))?;
    let fm = if rest.starts_with("---") {
        ""
    } else {
        let idx = rest.find("\n---")?;
        &rest[..idx]
    };

    let mut created_at: Option<i64> = None;
    let mut updated_at: Option<i64> = None;
    for line in fm.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "updated_at" => {
                if let Ok(n) = val.parse::<i64>()
                    && n > 0
                {
                    updated_at = Some(n);
                }
            }
            "created_at" => {
                if let Ok(n) = val.parse::<i64>()
                    && n > 0
                {
                    created_at = Some(n);
                }
            }
            _ => {}
        }
    }
    updated_at.or(created_at)
}

fn collapse_note_body(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

fn atomic_write(dir: &Path, filename: &str, bytes: &[u8]) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(BricksError::Io)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(&format!(".{filename}."))
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(BricksError::Io)?;
    tmp.write_all(bytes).map_err(BricksError::Io)?;
    tmp.flush().map_err(BricksError::Io)?;
    tmp.as_file().sync_all().map_err(BricksError::Io)?;
    tmp.persist(dir.join(filename))
        .map_err(|e| BricksError::Io(e.error))?;
    sync_dir(dir);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crud_trimming_and_empty_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let store = MarkdownMemoryStore::new(dir.path().join("mem"));

        // Reading missing dir returns empty doc and never creates directories.
        let empty = store.read().unwrap();
        assert_eq!(empty, MemoryDocument::default());
        let empty_stats = store.stats().unwrap();
        assert_eq!(empty_stats, MemoryStats::default());
        assert!(!store.dir().exists(), "reading must not create directory");
        assert_eq!(store.path(), dir.path().join("mem").join("MEMORY.md"));
        assert!(!store.clear().unwrap());

        // Write trims trailing whitespace and writes atomically.
        let doc = store
            .write("# Notes\n- Use cargo nextest.  \n\n  ")
            .unwrap();
        assert!(store.path().is_file());
        assert_eq!(doc.content, "# Notes\n- Use cargo nextest.");
        assert_eq!(doc.bytes, doc.content.len());
        assert_eq!(doc.lines, 2);
        assert!(doc.updated_at.is_some());
        assert_eq!(doc.sha256, Some(sha256_bytes(doc.content.as_bytes())));

        let reread = store.read().unwrap();
        assert_eq!(reread, doc);

        let stats = store.stats().unwrap();
        assert_eq!(
            stats,
            MemoryStats {
                bytes: doc.bytes,
                lines: 2,
                updated_at: doc.updated_at,
                exists: true,
            }
        );

        // Writing whitespace-only removes MEMORY.md.
        let cleared_doc = store.write("   \n\t ").unwrap();
        assert_eq!(cleared_doc, MemoryDocument::default());
        assert!(!store.path().exists());
        assert!(!store.stats().unwrap().exists);

        // Write again and clear via clear().
        store.write("- Keep it brief.").unwrap();
        assert!(store.clear().unwrap());
        assert!(!store.clear().unwrap());
        assert_eq!(store.read().unwrap(), MemoryDocument::default());
    }

    #[test]
    fn legacy_notes_migrate_on_read_and_yield_to_memory_md() {
        let dir = tempfile::tempdir().unwrap();
        let mem_dir = dir.path().join("scope");
        std::fs::create_dir_all(&mem_dir).unwrap();

        std::fs::write(
            mem_dir.join("note_aaa111.md"),
            "---\nid: note_aaa111\ncreated_at: 100\nupdated_at: 200\n---\nUse cargo nextest.\n",
        )
        .unwrap();
        std::fs::write(
            mem_dir.join("note_bbb222.md"),
            "---\nid: note_bbb222\ncreated_at: 100\nupdated_at: 500\n---\nPrefer concise\nreplies.\n",
        )
        .unwrap();
        std::fs::write(
            mem_dir.join("note_empty.md"),
            "---\nid: note_empty\n---\n   \n",
        )
        .unwrap();
        std::fs::write(mem_dir.join("unrelated.md"), "Ignore me").unwrap();

        let store = MarkdownMemoryStore::new(&mem_dir);
        let doc = store.read().unwrap();
        assert_eq!(
            doc.content,
            "- Prefer concise replies.\n- Use cargo nextest."
        );
        assert_eq!(doc.lines, 2);
        assert_eq!(doc.bytes, doc.content.len());
        assert!(doc.sha256.is_some());
        assert!(doc.updated_at.is_some());
        // Read must not create MEMORY.md.
        assert!(!store.path().exists());
        assert!(store.stats().unwrap().exists);

        // Writing MEMORY.md makes it authoritative over legacy files.
        let written = store.write("# Memory\n- Authoritative entry").unwrap();
        assert_eq!(written.content, "# Memory\n- Authoritative entry");
        assert_eq!(
            store.read().unwrap().content,
            "# Memory\n- Authoritative entry"
        );

        // Writing empty deletes both MEMORY.md and legacy note_*.md files.
        store.write("   ").unwrap();
        assert!(!store.path().exists());
        assert!(!mem_dir.join("note_aaa111.md").exists());
        assert!(!mem_dir.join("note_bbb222.md").exists());
        assert!(mem_dir.join("unrelated.md").exists());
        assert_eq!(store.read().unwrap(), MemoryDocument::default());
        assert!(!store.stats().unwrap().exists);
    }

    #[test]
    fn clear_removes_legacy_notes_even_without_memory_md() {
        let dir = tempfile::tempdir().unwrap();
        let store = MarkdownMemoryStore::new(dir.path());
        std::fs::write(dir.path().join("note_1.md"), "Old fact").unwrap();
        assert!(store.stats().unwrap().exists);
        assert!(store.clear().unwrap());
        assert!(!store.stats().unwrap().exists);
        assert!(!dir.path().join("note_1.md").exists());
    }

    #[test]
    fn truncate_markdown_bounds_lines_and_chars_cleanly() {
        let text = "line 1\nline 2\nline 3\nline 4\nline 5";

        // Fits completely.
        let fit = truncate_markdown(text, 5, 500);
        assert!(!fit.truncated);
        assert_eq!(fit.included_lines, 5);
        assert_eq!(fit.total_lines, 5);
        assert_eq!(fit.text, text);

        // Bounded by line count.
        let by_lines = truncate_markdown(text, 3, 500);
        assert!(by_lines.truncated);
        assert_eq!(by_lines.included_lines, 3);
        assert_eq!(by_lines.total_lines, 5);
        assert!(by_lines.text.starts_with("line 1\nline 2\nline 3\n"));
        assert!(!by_lines.text.contains("line 4"));
        assert!(by_lines.text.contains("2 more lines truncated"));

        // Bounded by char budget (notice still fits inside max_chars).
        let long = (1..=10)
            .map(|i| format!("- fact number {i} with extra padding text"))
            .collect::<Vec<_>>()
            .join("\n");
        let by_chars = truncate_markdown(&long, 200, 160);
        assert!(by_chars.truncated);
        assert!(by_chars.text.len() <= 160);
        assert!(by_chars.included_lines > 0 && by_chars.included_lines < 10);
        assert!(by_chars.text.contains("truncated"));
        // Every included line is complete.
        for line in by_chars.text.lines() {
            assert!(
                line.starts_with("- fact number ") || line.starts_with("... ("),
                "unexpected partial line: {line}"
            );
        }
    }

    #[tokio::test]
    async fn scoped_memory_paths_snapshot_hashes_and_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let proj = Arc::new(MarkdownMemoryStore::new(dir.path().join("proj")));
        let glob = Arc::new(MarkdownMemoryStore::new(dir.path().join("global")));
        let mem = ScopedMarkdownMemory::new(Some(proj.clone()), Some(glob.clone()));

        assert_eq!(
            mem.paths(),
            MemoryPaths {
                project: Some(dir.path().join("proj").join("MEMORY.md")),
                global: Some(dir.path().join("global").join("MEMORY.md")),
            }
        );

        // Empty scopes yield empty snapshot and None recalled.
        let snap0 = mem.snapshot(1000).await.unwrap();
        assert_eq!(snap0, MemorySnapshot::default());
        assert!(
            mem.recall_context("anything", 1000)
                .await
                .unwrap()
                .is_none()
        );

        let p_doc = proj.write("- Project uses Svelte 5.").unwrap();
        let g_doc = glob.write("- User prefers French replies.").unwrap();

        let snap1 = mem.snapshot(1000).await.unwrap();
        assert_eq!(snap1.project_hash, p_doc.sha256);
        assert_eq!(snap1.global_hash, g_doc.sha256);
        assert_eq!(
            snap1.project_content.as_deref(),
            Some("- Project uses Svelte 5.")
        );
        assert_eq!(
            snap1.global_content.as_deref(),
            Some("- User prefers French replies.")
        );

        let recalled = snap1.recalled.unwrap();
        assert_eq!(recalled.items, 2);
        assert_eq!(recalled.omitted, 0);
        assert!(recalled.text.contains("## Project memory"));
        assert!(recalled.text.contains("Project uses Svelte 5."));
        assert!(recalled.text.contains("## Global memory"));
        assert!(recalled.text.contains("User prefers French replies."));

        // Updating project changes project_hash without changing global_hash.
        let p_doc2 = proj.write("- Project uses Svelte 5 + CTauri.").unwrap();
        let snap2 = mem.snapshot(1000).await.unwrap();
        assert_ne!(snap2.project_hash, snap1.project_hash);
        assert_eq!(snap2.project_hash, p_doc2.sha256);
        assert_eq!(snap2.global_hash, snap1.global_hash);

        // Budget rollover: small global does not limit large project when total fits.
        let big_proj = (1..=30)
            .map(|i| format!("- P{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        proj.write(&big_proj).unwrap();
        let limited =
            ScopedMarkdownMemory::new(Some(proj.clone()), Some(glob.clone())).with_limits(10, 1500);
        let snap_lim = limited.snapshot(1500).await.unwrap();
        let rec_lim = snap_lim.recalled.unwrap();
        assert_eq!(rec_lim.items, 10);
        assert_eq!(rec_lim.omitted, 21);
        assert!(rec_lim.text.contains("User prefers French replies."));
        assert!(rec_lim.text.contains("- P9"));
        assert!(!rec_lim.text.contains("- P10"));
    }

    #[test]
    fn concurrent_reads_do_not_block_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MarkdownMemoryStore::new(dir.path().join("mem")));
        let doc = store.write("- Concurrent read test.").unwrap();

        let _held_read = store.lock.read();
        let store_clone = Arc::clone(&store);
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let read_doc = store_clone.read().unwrap();
            let stats = store_clone.stats().unwrap();
            tx.send((read_doc, stats)).unwrap();
        });

        let (read_doc, stats) = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("concurrent reads blocked while a read lock was held");
        assert_eq!(read_doc.sha256, doc.sha256);
        assert_eq!(stats.lines, 1);

        drop(_held_read);
        handle.join().unwrap();
    }

    #[tokio::test]
    async fn long_term_memory_default_paths_and_snapshot_work_for_test_doubles() {
        struct MinimalDouble;

        #[async_trait]
        impl LongTermMemory for MinimalDouble {
            async fn recall_context(
                &self,
                _query: &str,
                _max_tokens: usize,
            ) -> Result<Option<RecalledContext>> {
                Ok(Some(RecalledContext {
                    text: "- minimal".into(),
                    tokens: 3,
                    items: 1,
                    omitted: 0,
                    warnings: Vec::new(),
                }))
            }
        }

        let dbl = MinimalDouble;
        assert_eq!(dbl.paths(), MemoryPaths::default());
        let snap = dbl.snapshot(256).await.unwrap();
        assert!(snap.project_hash.is_none());
        assert!(snap.global_hash.is_none());
        assert_eq!(snap.recalled.unwrap().text, "- minimal");
    }

    #[tokio::test]
    async fn scoped_memory_enforces_token_budget_on_recall_and_deltas() {
        let dir = tempfile::tempdir().unwrap();
        let proj = Arc::new(MarkdownMemoryStore::new(dir.path().join("proj")));
        let glob = Arc::new(MarkdownMemoryStore::new(dir.path().join("global")));
        let p_body = (1..=12)
            .map(|i| format!("- Project memory line {i} padding"))
            .collect::<Vec<_>>()
            .join("\n");
        let g_body = (1..=12)
            .map(|i| format!("- Global memory line {i} padding"))
            .collect::<Vec<_>>()
            .join("\n");
        proj.write(&p_body).unwrap();
        glob.write(&g_body).unwrap();

        let mem = ScopedMarkdownMemory::new(Some(proj), Some(glob)).with_limits(200, 120);
        let snap = mem.snapshot(100).await.unwrap();
        let p_delta = snap.project_content.unwrap();
        let g_delta = snap.global_content.unwrap();
        assert!(p_delta.len() <= 400);
        assert!(g_delta.len() <= 400);

        let recalled = snap.recalled.unwrap();
        assert!(recalled.text.len() <= 400);
        assert!(recalled.tokens <= 100);
        assert!(recalled.omitted > 0);
        assert!(recalled.text.contains("truncated"));
    }
}
