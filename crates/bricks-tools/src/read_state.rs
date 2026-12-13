//! Per-session read file state memoization.
//!
//! Tracks `(canonical_path, offset, limit) -> (mtime_nanos, size, bounded bytes)`
//! so repeated identical `Read` calls in a session return a short
//! `[file_unchanged]` notice while the file is unchanged on disk and has not
//! been invalidated by a write, edit, patch, or `clear()`.

use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

/// Maximum file size (4 MiB) for which exact bytes are cached in [`ReadStamp`]
/// for byte-for-byte comparison. Larger files fall back on `(mtime_nanos, size)`.
pub const MAX_CACHED_COMPARE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ReadKey {
    canonical_path: PathBuf,
    offset: usize,
    limit: usize,
}

/// Content fingerprint of a file on disk: modification timestamp, size, and
/// bounded exact bytes (up to [`MAX_CACHED_COMPARE_BYTES`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadStamp {
    pub mtime_nanos: u128,
    pub size: u64,
    pub bytes: Option<Arc<[u8]>>,
}

/// A recently read file window revalidated against its on-disk fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentRead {
    pub path: PathBuf,
    pub offset: usize,
    pub limit: usize,
    pub stamp: ReadStamp,
    pub order: u64,
}

#[derive(Debug, Clone)]
struct ReadEntry {
    stamp: ReadStamp,
    order: u64,
}

#[derive(Debug, Default)]
struct StateInner {
    entries: HashMap<ReadKey, ReadEntry>,
    next_order: u64,
}

/// Thread-safe per-session cache of files read by `Read`.
#[derive(Debug, Default)]
pub struct ReadFileState {
    inner: Mutex<StateInner>,
}

impl ReadFileState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Retrieve `Arc<ReadFileState>` from `Extensions` (supporting either
    /// `Arc<ReadFileState>` or `ReadFileState` inserted directly).
    pub(crate) fn from_extensions(ext: &crate::Extensions) -> Option<Arc<Self>> {
        ext.get::<Arc<Self>>()
            .map(|wrapped| Arc::clone(&*wrapped))
            .or_else(|| ext.get::<Self>())
    }

    /// Invalidate `path` in `ctx`'s `ReadFileState`, if one is attached.
    pub(crate) fn invalidate_in_ctx(ctx: &crate::ToolContext, path: &Path) {
        if let Some(state) = Self::from_extensions(&ctx.extensions) {
            state.invalidate_path(path);
        }
    }

    /// Verify that if `ctx`'s `ReadFileState` has a recorded read for `path`,
    /// `current_bytes` still matches the most recently recorded read window's
    /// exact bytes (or `(mtime_nanos, size)` when the file exceeds
    /// [`MAX_CACHED_COMPARE_BYTES`]).
    ///
    /// Returns `Ok(())` when no `ReadFileState` is attached to `ctx`, or when
    /// no prior read was recorded for `path`.
    pub fn ensure_unchanged_since_read(
        ctx: &crate::ToolContext,
        path: &Path,
        shown_path: &str,
        current_bytes: Option<&[u8]>,
    ) -> Result<(), crate::ToolResult> {
        if let Some(approved) = ctx.extensions.get::<crate::preview::ApprovedState>()
            && approved.is_reapproved()
            && approved.expected(path).is_some()
        {
            return Ok(());
        }
        let Some(state) = Self::from_extensions(&ctx.extensions) else {
            return Ok(());
        };
        let target = canonical_key_path(path);
        let latest_stamp = {
            let inner = state.inner.lock();
            inner
                .entries
                .iter()
                .filter(|(k, _)| k.canonical_path == target)
                .max_by_key(|(_, entry)| entry.order)
                .map(|(_, entry)| entry.stamp.clone())
        };
        let Some(expected_stamp) = latest_stamp else {
            return Ok(());
        };
        let Some(bytes) = current_bytes else {
            return Err(crate::ToolResult::error(format!(
                "{shown_path} was deleted or changed on disk since you last read it (possibly by another agent or external process). Read or inspect it again before writing; nothing was written."
            )));
        };
        let changed = match &expected_stamp.bytes {
            Some(expected_bytes) => bytes != expected_bytes.as_ref(),
            None => {
                if bytes.len() as u64 != expected_stamp.size {
                    true
                } else {
                    match std::fs::metadata(path) {
                        Ok(meta) => {
                            let mtime = meta_mtime_nanos(&meta);
                            mtime != expected_stamp.mtime_nanos || meta.len() != expected_stamp.size
                        }
                        Err(_) => true,
                    }
                }
            }
        };
        if changed {
            return Err(crate::ToolResult::error(format!(
                "{shown_path} has changed on disk since you last read it (modified by another agent or external process). Read it again before editing; nothing was written."
            )));
        }
        Ok(())
    }

    /// Returns `true` if `(path, offset, limit)` was previously recorded with the
    /// exact same fingerprint.
    pub fn check_unchanged(
        &self,
        path: &Path,
        offset: usize,
        limit: usize,
        current: &ReadStamp,
    ) -> bool {
        let key = ReadKey {
            canonical_path: canonical_key_path(path),
            offset,
            limit,
        };
        let mut inner = self.inner.lock();
        let hit = inner
            .entries
            .get(&key)
            .is_some_and(|prev| prev.stamp == *current);
        if hit {
            inner.next_order += 1;
            let order = inner.next_order;
            if let Some(entry) = inner.entries.get_mut(&key) {
                entry.order = order;
            }
        }
        hit
    }

    /// Record the fingerprint for `(path, offset, limit)`.
    pub fn record(&self, path: &Path, offset: usize, limit: usize, stamp: ReadStamp) {
        let key = ReadKey {
            canonical_path: canonical_key_path(path),
            offset,
            limit,
        };
        let mut inner = self.inner.lock();
        inner.next_order += 1;
        let order = inner.next_order;
        inner.entries.insert(key, ReadEntry { stamp, order });
    }

    /// Remove all cached windows for `path`.
    pub fn invalidate_path(&self, path: &Path) {
        let target = canonical_key_path(path);
        self.inner
            .lock()
            .entries
            .retain(|k, _| k.canonical_path != target);
    }

    /// Remove all cached windows for every path in `paths`.
    pub fn invalidate_paths(&self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let targets: HashSet<PathBuf> = paths.iter().map(|p| canonical_key_path(p)).collect();
        self.inner
            .lock()
            .entries
            .retain(|k, _| !targets.contains(&k.canonical_path));
    }

    /// Return up to `limit` most recently read files whose on-disk fingerprint
    /// still matches their recorded `ReadStamp`.
    ///
    /// Missing, unreadable, or modified files are skipped. When multiple line
    /// windows were recorded for the same file, only the most recent read
    /// window is returned.
    pub fn recent_valid(&self, limit: usize) -> Vec<RecentRead> {
        if limit == 0 {
            return Vec::new();
        }
        let mut snapshot: Vec<(ReadKey, ReadEntry)> = {
            let inner = self.inner.lock();
            inner
                .entries
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        };
        snapshot.sort_by_key(|(_, entry)| std::cmp::Reverse(entry.order));

        let mut seen_paths = HashSet::new();
        let mut valid = Vec::with_capacity(limit.min(snapshot.len()));
        for (key, entry) in snapshot {
            if !seen_paths.insert(key.canonical_path.clone()) {
                continue;
            }
            if let Some(current) = file_fingerprint(&key.canonical_path)
                && current == entry.stamp
            {
                valid.push(RecentRead {
                    path: key.canonical_path,
                    offset: key.offset,
                    limit: key.limit,
                    stamp: entry.stamp,
                    order: entry.order,
                });
                if valid.len() >= limit {
                    break;
                }
            }
        }
        valid
    }

    /// Clear all memoized entries (for example after history compaction).
    pub fn clear(&self) {
        self.inner.lock().entries.clear();
    }
}

fn canonical_key_path(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    crate::tool_primitives::fs::canonical_or_missing(&abs)
}

fn meta_mtime_nanos(meta: &std::fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Compute `(mtime_nanos, size, bounded bytes)` for `path`.
pub fn file_fingerprint(path: &Path) -> Option<ReadStamp> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_nanos = meta_mtime_nanos(&meta);
    let size = meta.len();

    if size > MAX_CACHED_COMPARE_BYTES {
        return Some(ReadStamp {
            mtime_nanos,
            size,
            bytes: None,
        });
    }

    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(size as usize);
    file.take(MAX_CACHED_COMPARE_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > MAX_CACHED_COMPARE_BYTES {
        let actual_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(size);
        return Some(ReadStamp {
            mtime_nanos,
            size: actual_size,
            bytes: None,
        });
    }
    let actual_len = buf.len() as u64;
    Some(ReadStamp {
        mtime_nanos,
        size: actual_len,
        bytes: Some(Arc::from(buf)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_check_invalidate_and_clear() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "hello\n").unwrap();

        let state = ReadFileState::default();
        let stamp = file_fingerprint(&file).unwrap();

        assert!(!state.check_unchanged(&file, 0, 100, &stamp));
        state.record(&file, 0, 100, stamp.clone());
        state.record(&file, 10, 50, stamp.clone());

        assert!(state.check_unchanged(&file, 0, 100, &stamp));
        assert!(state.check_unchanged(&file, 10, 50, &stamp));
        assert!(!state.check_unchanged(&file, 0, 50, &stamp));

        std::fs::write(&file, "changed\n").unwrap();
        let stamp2 = file_fingerprint(&file).unwrap();
        assert!(!state.check_unchanged(&file, 0, 100, &stamp2));

        state.invalidate_path(&file);
        assert!(!state.check_unchanged(&file, 0, 100, &stamp));
        assert!(!state.check_unchanged(&file, 10, 50, &stamp));

        state.record(&file, 0, 100, stamp2.clone());
        assert!(state.check_unchanged(&file, 0, 100, &stamp2));
        state.clear();
        assert!(!state.check_unchanged(&file, 0, 100, &stamp2));
    }

    #[test]
    fn invalidate_paths_removes_only_targeted_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        let c = dir.path().join("c.txt");
        std::fs::write(&a, "alpha\n").unwrap();
        std::fs::write(&b, "beta\n").unwrap();
        std::fs::write(&c, "gamma\n").unwrap();

        let state = ReadFileState::default();
        let sa = file_fingerprint(&a).unwrap();
        let sb = file_fingerprint(&b).unwrap();
        let sc = file_fingerprint(&c).unwrap();

        state.record(&a, 0, 100, sa.clone());
        state.record(&a, 10, 50, sa.clone());
        state.record(&b, 0, 100, sb.clone());
        state.record(&c, 0, 100, sc.clone());

        state.invalidate_paths(&[]);
        assert!(state.check_unchanged(&a, 0, 100, &sa));
        assert!(state.check_unchanged(&b, 0, 100, &sb));
        assert!(state.check_unchanged(&c, 0, 100, &sc));

        state.invalidate_paths(&[a.clone(), c.clone()]);
        assert!(!state.check_unchanged(&a, 0, 100, &sa));
        assert!(!state.check_unchanged(&a, 10, 50, &sa));
        assert!(state.check_unchanged(&b, 0, 100, &sb));
        assert!(!state.check_unchanged(&c, 0, 100, &sc));
    }

    #[test]
    fn recent_valid_orders_by_recency_dedupes_and_revalidates_disk() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        let c = dir.path().join("c.txt");
        let d = dir.path().join("d.txt");
        std::fs::write(&a, "a1\n").unwrap();
        std::fs::write(&b, "b1\n").unwrap();
        std::fs::write(&c, "c1\n").unwrap();
        std::fs::write(&d, "d1\n").unwrap();

        let sa = file_fingerprint(&a).unwrap();
        let sb = file_fingerprint(&b).unwrap();
        let sc = file_fingerprint(&c).unwrap();
        let sd = file_fingerprint(&d).unwrap();

        let state = ReadFileState::default();
        state.record(&a, 0, 50, sa.clone());
        state.record(&b, 0, 50, sb.clone());
        state.record(&a, 10, 20, sa.clone()); // newer window on `a`
        state.record(&c, 0, 50, sc.clone());
        state.record(&d, 0, 50, sd.clone());

        // Bumping `b` via check_unchanged moves `b` to most recent.
        assert!(state.check_unchanged(&b, 0, 50, &sb));

        // Modify `b` and delete `d` on disk: both should be skipped when revalidating.
        std::fs::write(&b, "b2-modified\n").unwrap();
        std::fs::remove_file(&d).unwrap();

        assert!(state.recent_valid(0).is_empty());

        let recent = state.recent_valid(2);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].path, std::fs::canonicalize(&c).unwrap());
        assert_eq!(recent[0].offset, 0);
        assert_eq!(recent[0].limit, 50);
        assert_eq!(recent[1].path, std::fs::canonicalize(&a).unwrap());
        assert_eq!(recent[1].offset, 10);
        assert_eq!(recent[1].limit, 20);
        assert!(recent[0].order > recent[1].order);
    }

    fn ctx_with_state(dir: &Path, state: Arc<ReadFileState>) -> crate::ToolContext {
        let ctx = crate::ToolContext {
            working_dir: dir.to_path_buf(),
            session_id: "read-state-test".into(),
            permissions: Arc::new(crate::permissions::AllowAll),
            cost_tracker: Arc::new(crate::CostTracker::new()),
            mcp_manager: None,
            extensions: crate::Extensions::default(),
        };
        ctx.extensions.insert(state);
        ctx
    }

    #[test]
    fn ensure_unchanged_since_read_checks_prior_read_and_disk_state() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("doc.txt");
        std::fs::write(&file, b"v1\n").unwrap();

        let state = Arc::new(ReadFileState::default());
        let ctx = ctx_with_state(dir.path(), Arc::clone(&state));

        // No prior read -> Ok even when file differs or is absent.
        assert!(
            ReadFileState::ensure_unchanged_since_read(&ctx, &file, "doc.txt", Some(b"v1\n"))
                .is_ok()
        );
        assert!(ReadFileState::ensure_unchanged_since_read(&ctx, &file, "doc.txt", None).is_ok());

        // Record a read, then check unchanged -> Ok.
        let stamp = file_fingerprint(&file).unwrap();
        state.record(&file, 0, 100, stamp);
        assert!(
            ReadFileState::ensure_unchanged_since_read(&ctx, &file, "doc.txt", Some(b"v1\n"))
                .is_ok()
        );

        // Prior read + modified -> Err.
        let err = ReadFileState::ensure_unchanged_since_read(&ctx, &file, "doc.txt", Some(b"v2\n"))
            .unwrap_err();
        assert!(err.is_error);
        assert!(
            err.content.contains("has changed on disk"),
            "{}",
            err.content
        );

        // Prior read + deleted -> Err.
        let err =
            ReadFileState::ensure_unchanged_since_read(&ctx, &file, "doc.txt", None).unwrap_err();
        assert!(err.is_error);
        assert!(
            err.content.contains("was deleted or changed on disk"),
            "{}",
            err.content
        );

        // Invalidated after write -> Ok even with new bytes or deleted.
        ReadFileState::invalidate_in_ctx(&ctx, &file);
        assert!(
            ReadFileState::ensure_unchanged_since_read(&ctx, &file, "doc.txt", Some(b"v2\n"))
                .is_ok()
        );
        assert!(ReadFileState::ensure_unchanged_since_read(&ctx, &file, "doc.txt", None).is_ok());
    }

    #[test]
    fn ensure_unchanged_since_read_picks_highest_order_window() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("doc.txt");
        std::fs::write(&file, b"v1\n").unwrap();
        let stamp1 = file_fingerprint(&file).unwrap();

        let state = Arc::new(ReadFileState::default());
        let ctx = ctx_with_state(dir.path(), Arc::clone(&state));
        state.record(&file, 0, 10, stamp1);

        std::fs::write(&file, b"v2\n").unwrap();
        let stamp2 = file_fingerprint(&file).unwrap();
        state.record(&file, 10, 20, stamp2);

        // Latest window was recorded on v2, so v2 is Ok and v1 is stale.
        assert!(
            ReadFileState::ensure_unchanged_since_read(&ctx, &file, "doc.txt", Some(b"v2\n"))
                .is_ok()
        );
        assert!(
            ReadFileState::ensure_unchanged_since_read(&ctx, &file, "doc.txt", Some(b"v1\n"))
                .is_err()
        );
    }

    #[test]
    fn ensure_unchanged_since_read_only_bypasses_when_reapproved() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("doc.txt");
        std::fs::write(&file, b"v1\n").unwrap();
        let stamp1 = file_fingerprint(&file).unwrap();

        let state = Arc::new(ReadFileState::default());
        state.record(&file, 0, 100, stamp1);

        // Disk moves to v2, and a non-reapproved ApprovedState is attached for v2.
        std::fs::write(&file, b"v2\n").unwrap();
        let preview = crate::preview::ChangePreview {
            files: vec![crate::preview::file_change(
                "doc.txt",
                &file,
                Some("v2\n"),
                Some("v3\n"),
            )],
            refusal: None,
        };

        let ctx_normal = ctx_with_state(dir.path(), Arc::clone(&state));
        ctx_normal
            .extensions
            .insert(crate::preview::ApprovedState::of(&preview));
        assert!(
            ReadFileState::ensure_unchanged_since_read(
                &ctx_normal,
                &file,
                "doc.txt",
                Some(b"v2\n")
            )
            .is_err(),
            "non-reapproved ApprovedState must not bypass ReadFileState"
        );

        let ctx_reapproved = ctx_with_state(dir.path(), Arc::clone(&state));
        ctx_reapproved
            .extensions
            .insert(crate::preview::ApprovedState::of(&preview).into_reapproved());
        assert!(
            ReadFileState::ensure_unchanged_since_read(
                &ctx_reapproved,
                &file,
                "doc.txt",
                Some(b"v2\n")
            )
            .is_ok(),
            "re-approved ApprovedState must supersede ReadFileState"
        );
    }

    #[test]
    fn byte_for_byte_comparison_detects_same_size_changes_and_large_files_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("same_len.txt");
        std::fs::write(&file, b"abcd").unwrap();

        let stamp1 = file_fingerprint(&file).unwrap();
        assert_eq!(stamp1.bytes.as_deref(), Some(&b"abcd"[..]));

        let state = Arc::new(ReadFileState::default());
        let ctx = ctx_with_state(dir.path(), Arc::clone(&state));
        state.record(&file, 0, 100, stamp1.clone());

        // Same byte length, different bytes -> must be caught even without SHA-256.
        std::fs::write(&file, b"abce").unwrap();
        let stamp2 = file_fingerprint(&file).unwrap();
        assert_ne!(stamp1, stamp2);
        assert!(!state.check_unchanged(&file, 0, 100, &stamp2));
        assert!(
            ReadFileState::ensure_unchanged_since_read(&ctx, &file, "same_len.txt", Some(b"abce"))
                .is_err()
        );

        // Giant-file stamp (bytes: None) falls back cleanly on (mtime_nanos, size).
        let big = dir.path().join("big.bin");
        std::fs::write(&big, b"12345").unwrap();
        let meta = std::fs::metadata(&big).unwrap();
        let big_stamp = ReadStamp {
            mtime_nanos: meta_mtime_nanos(&meta),
            size: MAX_CACHED_COMPARE_BYTES + 1,
            bytes: None,
        };
        state.record(&big, 0, 100, big_stamp.clone());
        assert!(state.check_unchanged(&big, 0, 100, &big_stamp));
        assert!(
            ReadFileState::ensure_unchanged_since_read(&ctx, &big, "big.bin", Some(b"12345"))
                .is_err(),
            "size mismatch must still fail when bytes are not cached"
        );
    }
}
