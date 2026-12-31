//! Global Markdown file-based long-term memory (`MEMORY.md`).
//!
//! Layout under the global memory directory (`~/.bricks/memory/global/`):
//! - `MEMORY.md`: freeform Markdown memory, updated atomically on write.
//!
//! Reading never creates directories or files on disk. Writes use temp-file +
//! atomic rename serialized across clones of the same store.

use crate::{LongTermMemory, MemoryPaths, MemorySnapshot, RecalledContext};
use async_trait::async_trait;
use bricks_types::{BricksError, Result};
use parking_lot::RwLock;
use sha2::Digest;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Default maximum lines injected from `MEMORY.md`.
pub const DEFAULT_MAX_INDEX_LINES: usize = 200;

/// Default maximum estimated tokens for the injected memory index.
pub const DEFAULT_MAX_INDEX_TOKENS: usize = 1500;

const MEMORY_FILE: &str = "MEMORY.md";
const GLOBAL_HEADER: &str = "## Global memory\n";

/// Contents and metadata of `MEMORY.md`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MemoryDocument {
    pub content: String,
    /// Last modification time in milliseconds since the Unix epoch.
    pub updated_at: Option<i64>,
    pub bytes: usize,
    pub lines: usize,
    pub sha256: Option<[u8; 32]>,
}

/// Summary statistics for `MEMORY.md`.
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

/// File-backed global `MEMORY.md` store.
///
/// Cloning shares the internal read-write lock so concurrent callers
/// serialize writes even when using different recall limits.
#[derive(Clone)]
pub struct MarkdownMemoryStore {
    dir: PathBuf,
    lock: Arc<RwLock<()>>,
    max_lines: usize,
    max_tokens: usize,
}

impl MarkdownMemoryStore {
    /// Open a store backed by `dir`. Does not create `dir` until the first write.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            lock: Arc::new(RwLock::new(())),
            max_lines: DEFAULT_MAX_INDEX_LINES,
            max_tokens: DEFAULT_MAX_INDEX_TOKENS,
        }
    }

    /// Override the maximum line and estimated token limits for recall and snapshots.
    pub fn with_limits(mut self, max_lines: usize, max_tokens: usize) -> Self {
        self.max_lines = max_lines.max(1);
        self.max_tokens = max_tokens.max(1);
        self
    }

    /// Directory on disk.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Path to `MEMORY.md` inside this store directory.
    pub fn path(&self) -> PathBuf {
        self.dir.join(MEMORY_FILE)
    }

    /// Read `MEMORY.md`. Never creates directories or files.
    pub fn read(&self) -> Result<MemoryDocument> {
        let _g = self.lock.read();
        self.read_unlocked()
    }

    /// Write `content` (after trimming trailing whitespace) atomically to
    /// `MEMORY.md`. If empty after trimming, deletes `MEMORY.md`.
    pub fn write(&self, content: &str) -> Result<MemoryDocument> {
        let trimmed = content.trim_end();
        let _g = self.lock.write();
        if trimmed.is_empty() {
            self.remove_memory_file_unlocked()?;
            return Ok(MemoryDocument::default());
        }

        atomic_write(&self.dir, MEMORY_FILE, trimmed.as_bytes())?;
        let updated_at = std::fs::metadata(self.path())
            .ok()
            .and_then(|m| modified_millis(&m))
            .or_else(now_millis);
        Ok(document_from_content(trimmed.to_string(), updated_at))
    }

    /// Remove `MEMORY.md` from this store. Returns `true` if it was removed.
    pub fn clear(&self) -> Result<bool> {
        let _g = self.lock.write();
        self.remove_memory_file_unlocked()
    }

    /// Return byte/line/timestamp/existence stats without modifying disk.
    pub fn stats(&self) -> Result<MemoryStats> {
        let _g = self.lock.read();
        let exists = self.path().is_file();
        let doc = self.read_unlocked()?;
        Ok(MemoryStats {
            bytes: doc.bytes,
            lines: doc.lines,
            updated_at: doc.updated_at,
            exists,
        })
    }

    /// Read global `MEMORY.md` synchronously, returning its hash, bounded
    /// content for delta checks, and the rendered [`RecalledContext`].
    pub fn build_snapshot(&self, max_tokens: usize) -> Result<MemorySnapshot> {
        let token_budget = max_tokens.min(self.max_tokens);
        let char_budget = token_budget.saturating_mul(4);
        let mut warnings = Vec::new();

        let (global_hash, global_raw) = match self.read() {
            Ok(doc) => {
                let content = (!doc.content.trim().is_empty()).then_some(doc.content);
                (doc.sha256, content)
            }
            Err(e) => {
                warnings.push(format!("global memory unavailable: {e}"));
                (None, None)
            }
        };

        let global_content = global_raw
            .as_deref()
            .map(|raw| truncate_markdown(raw, self.max_lines, char_budget))
            .and_then(|t| (!t.text.is_empty()).then_some(t.text));

        let recalled =
            render_recalled(global_raw.as_deref(), self.max_lines, char_budget, warnings);

        Ok(MemorySnapshot {
            global_hash,
            global_content,
            recalled,
        })
    }

    fn read_unlocked(&self) -> Result<MemoryDocument> {
        let memory_path = self.path();
        if !memory_path.is_file() {
            return Ok(MemoryDocument::default());
        }
        let content = std::fs::read_to_string(&memory_path).map_err(BricksError::Io)?;
        let meta = std::fs::metadata(&memory_path).map_err(BricksError::Io)?;
        Ok(document_from_content(content, modified_millis(&meta)))
    }

    fn remove_memory_file_unlocked(&self) -> Result<bool> {
        let memory_path = self.path();
        if memory_path.is_file() {
            std::fs::remove_file(&memory_path).map_err(BricksError::Io)?;
            return Ok(true);
        }
        Ok(false)
    }
}

#[async_trait]
impl LongTermMemory for MarkdownMemoryStore {
    async fn recall_context(
        &self,
        _query: &str,
        max_tokens: usize,
    ) -> Result<Option<RecalledContext>> {
        Ok(self.build_snapshot(max_tokens)?.recalled)
    }

    fn paths(&self) -> MemoryPaths {
        MemoryPaths {
            global: Some(self.path()),
        }
    }

    async fn snapshot(&self, max_tokens: usize) -> Result<MemorySnapshot> {
        self.build_snapshot(max_tokens)
    }
}

fn render_recalled(
    global: Option<&str>,
    max_lines: usize,
    char_budget: usize,
    warnings: Vec<String>,
) -> Option<RecalledContext> {
    let Some(raw) = global else {
        return (!warnings.is_empty()).then_some(RecalledContext {
            warnings,
            ..RecalledContext::default()
        });
    };

    let trimmed = raw.trim_end();
    let total_lines = count_lines(trimmed);
    let body_budget = char_budget.saturating_sub(GLOBAL_HEADER.len());
    let truncated = if body_budget == 0 {
        TruncatedContent {
            text: String::new(),
            included_lines: 0,
            total_lines,
            truncated: total_lines > 0,
        }
    } else {
        truncate_markdown(trimmed, max_lines, body_budget)
    };

    let items = truncated.included_lines;
    let omitted = truncated
        .total_lines
        .saturating_sub(truncated.included_lines);
    let text = if truncated.text.is_empty() {
        String::new()
    } else {
        format!("{GLOBAL_HEADER}{}", truncated.text)
    };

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
    async fn global_memory_paths_snapshot_hashes_and_line_limits() {
        let dir = tempfile::tempdir().unwrap();
        let store = MarkdownMemoryStore::new(dir.path().join("global"));

        assert_eq!(
            store.paths(),
            MemoryPaths {
                global: Some(dir.path().join("global").join("MEMORY.md")),
            }
        );

        // Empty store yields empty snapshot and None recalled.
        let snap0 = store.snapshot(1000).await.unwrap();
        assert_eq!(snap0, MemorySnapshot::default());
        assert!(
            store
                .recall_context("anything", 1000)
                .await
                .unwrap()
                .is_none()
        );

        let g_doc = store.write("- User prefers French replies.").unwrap();

        let snap1 = store.snapshot(1000).await.unwrap();
        assert_eq!(snap1.global_hash, g_doc.sha256);
        assert_eq!(
            snap1.global_content.as_deref(),
            Some("- User prefers French replies.")
        );

        let recalled = snap1.recalled.unwrap();
        assert_eq!(recalled.items, 1);
        assert_eq!(recalled.omitted, 0);
        assert!(recalled.text.contains("## Global memory"));
        assert!(recalled.text.contains("User prefers French replies."));

        // Updating changes global_hash.
        let g_doc2 = store.write("- User prefers concise replies.").unwrap();
        let snap2 = store.snapshot(1000).await.unwrap();
        assert_ne!(snap2.global_hash, snap1.global_hash);
        assert_eq!(snap2.global_hash, g_doc2.sha256);

        // Line limits truncate cleanly and share the lock when cloned.
        let big = (1..=15)
            .map(|i| format!("- G{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        store.write(&big).unwrap();
        let limited = store.clone().with_limits(5, 1500);
        assert!(Arc::ptr_eq(&store.lock, &limited.lock));
        let snap_lim = limited.snapshot(1500).await.unwrap();
        let rec_lim = snap_lim.recalled.unwrap();
        assert_eq!(rec_lim.items, 5);
        assert_eq!(rec_lim.omitted, 10);
        assert!(rec_lim.text.contains("- G5"));
        assert!(!rec_lim.text.contains("- G6"));
        assert!(rec_lim.text.contains("truncated"));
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
        assert!(snap.global_hash.is_none());
        assert_eq!(snap.recalled.unwrap().text, "- minimal");
    }

    #[tokio::test]
    async fn global_memory_enforces_token_budget_on_recall_and_deltas() {
        let dir = tempfile::tempdir().unwrap();
        let store = MarkdownMemoryStore::new(dir.path().join("global")).with_limits(200, 120);
        let body = (1..=20)
            .map(|i| format!("- Global memory line {i} padding"))
            .collect::<Vec<_>>()
            .join("\n");
        store.write(&body).unwrap();

        let snap = store.snapshot(100).await.unwrap();
        let delta = snap.global_content.unwrap();
        assert!(delta.len() <= 400);

        let recalled = snap.recalled.unwrap();
        assert!(recalled.text.len() <= 400);
        assert!(recalled.tokens <= 100);
        assert!(recalled.omitted > 0);
        assert!(recalled.text.contains("truncated"));
    }
}
