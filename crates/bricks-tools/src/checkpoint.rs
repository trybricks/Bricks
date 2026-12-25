//! Content-addressed file checkpoints for undo that restores files.
//!
//! Backed by `<session>.files/checkpoints/`:
//! - `log.jsonl`: append-only log of `message` and `file` records.
//! - `<sha256>`: raw bytes before a change, named by their SHA-256 hex digest
//!   so identical contents are stored only once.
//!
//! The write tools (`Edit`, `Write`, `ApplyPatch`, `DocBuild`) and
//! `WorkspaceManager::apply` record copies while holding the file lock.
//! Nothing here ever blocks a tool call on a failed backup: failures log a
//! warning and record `"not kept"`.

use crate::ToolContext;
use crate::file_lock;
use crate::preview::sha256_hex;
use crate::tool_primitives::fs as pfs;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Maximum size of a single file kept in checkpoints (20 MB).
pub const MAX_CHECKPOINT_BYTES: u64 = 20 * 1024 * 1024;
/// Marker when a file did not exist before or after a change.
pub const ABSENT: &str = "absent";
/// Marker when the previous content could not be kept (too large or I/O error).
pub const NOT_KEPT: &str = "not kept";

const LOG_FILE: &str = "log.jsonl";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LogEntry {
    Message {
        run_id: String,
    },
    File {
        path: String,
        before: String,
        after: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        mode: Option<u32>,
    },
}

/// Captured pre-write state, committed after the write succeeds.
#[derive(Debug, Clone)]
pub struct PendingChange {
    pub path: PathBuf,
    pub before: String,
    pub mode: Option<u32>,
}

/// Result of restoring files from a checkpointed run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreOutcome {
    pub restored: Vec<String>,
    pub kept: Vec<String>,
}

/// Extension wrapper placed in `ToolContext::extensions`.
#[derive(Clone)]
pub struct CheckpointsHandle(pub Arc<FileCheckpoints>);

/// Per-session checkpoint store backed by `<session>.files/checkpoints/`.
pub struct FileCheckpoints {
    dir: PathBuf,
    lock: Mutex<()>,
}

impl FileCheckpoints {
    /// Opens or prepares the checkpoint directory inside a session's files dir.
    pub fn in_dir(session_files_dir: &Path) -> Self {
        Self {
            dir: session_files_dir.join("checkpoints"),
            lock: Mutex::new(()),
        }
    }

    /// Directory where `log.jsonl` and SHA-256 blobs live.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Retrieves the handle from `ctx.extensions`, if checkpointing is enabled.
    pub fn from_ctx(ctx: &ToolContext) -> Option<Arc<FileCheckpoints>> {
        ctx.extensions
            .get::<CheckpointsHandle>()
            .map(|h| Arc::clone(&h.0))
    }

    /// Appends a `message` marker before a run starts.
    pub fn record_message(&self, run_id: &str) -> std::io::Result<()> {
        let entry = LogEntry::Message {
            run_id: run_id.to_string(),
        };
        self.append_entry(&entry)
    }

    /// Captures the pre-write state from bytes already read under the file lock.
    pub fn stage_before_bytes(&self, target: &Path, existing: Option<&[u8]>) -> PendingChange {
        let (before, mode) = match existing {
            None => match std::fs::symlink_metadata(target) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (ABSENT.to_string(), None),
                Err(_) => (NOT_KEPT.to_string(), None),
                Ok(_) => (NOT_KEPT.to_string(), file_mode(target)),
            },
            Some(bytes) => {
                let mode = file_mode(target);
                if bytes.len() as u64 > MAX_CHECKPOINT_BYTES {
                    (NOT_KEPT.to_string(), mode)
                } else {
                    (self.store_blob(bytes), mode)
                }
            }
        };
        PendingChange {
            path: target.to_path_buf(),
            before,
            mode,
        }
    }

    /// Captures the pre-write state directly from disk without loading oversized
    /// files into memory.
    pub fn stage_before_file(&self, target: &Path) -> PendingChange {
        let meta = match std::fs::metadata(target) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return PendingChange {
                    path: target.to_path_buf(),
                    before: ABSENT.to_string(),
                    mode: None,
                };
            }
            Err(e) => {
                tracing::warn!("checkpoint stat failed for {}: {e}", target.display());
                return PendingChange {
                    path: target.to_path_buf(),
                    before: NOT_KEPT.to_string(),
                    mode: None,
                };
            }
        };
        let mode = mode_from_meta(&meta);
        if !meta.is_file() || meta.len() > MAX_CHECKPOINT_BYTES {
            return PendingChange {
                path: target.to_path_buf(),
                before: NOT_KEPT.to_string(),
                mode,
            };
        }
        let before = match std::fs::read(target) {
            Ok(bytes) => self.store_blob(&bytes),
            Err(e) => {
                tracing::warn!("checkpoint read failed for {}: {e}", target.display());
                NOT_KEPT.to_string()
            }
        };
        PendingChange {
            path: target.to_path_buf(),
            before,
            mode,
        }
    }

    /// Records the completed write using the exact bytes written (`None` for delete).
    pub fn commit(&self, pending: PendingChange, after_bytes: Option<&[u8]>) {
        let after = after_bytes
            .map(sha256_hex)
            .unwrap_or_else(|| ABSENT.to_string());
        self.commit_digest(pending, after);
    }

    /// Records the completed write by hashing the file currently on disk.
    pub fn commit_from_disk(&self, pending: PendingChange) {
        let after = match hash_file_on_disk(&pending.path) {
            Ok(Some(hash)) => hash,
            Ok(None) => ABSENT.to_string(),
            Err(e) => {
                tracing::warn!(
                    "checkpoint post-hash failed for {}: {e}",
                    pending.path.display()
                );
                NOT_KEPT.to_string()
            }
        };
        self.commit_digest(pending, after);
    }

    fn commit_digest(&self, pending: PendingChange, after: String) {
        if pending.before == after && pending.before != NOT_KEPT {
            return;
        }
        let entry = LogEntry::File {
            path: pending.path.display().to_string(),
            before: pending.before,
            after,
            mode: pending.mode,
        };
        if let Err(e) = self.append_entry(&entry) {
            tracing::warn!(
                "checkpoint log append failed for {}: {e}",
                pending.path.display()
            );
        }
    }

    /// Returns whether `run_id` has a `message` entry in `log.jsonl`.
    pub fn has_run(&self, run_id: &str) -> bool {
        let _guard = self.lock.lock();
        let Ok(entries) = self.read_entries_unlocked() else {
            return false;
        };
        entries
            .iter()
            .any(|e| matches!(e, LogEntry::Message { run_id: id } if id == run_id))
    }

    /// Counts distinct file paths touched after `run_id`'s `message` entry.
    pub fn count_files_since(&self, run_id: &str) -> usize {
        let _guard = self.lock.lock();
        let Ok(entries) = self.read_entries_unlocked() else {
            return 0;
        };
        let Some(pos) = entries
            .iter()
            .position(|e| matches!(e, LogEntry::Message { run_id: id } if id == run_id))
        else {
            return 0;
        };
        let mut seen = HashSet::new();
        for entry in &entries[pos + 1..] {
            if let LogEntry::File { path, .. } = entry {
                seen.insert(path.as_str());
            }
        }
        seen.len()
    }

    /// Reads all log entries (for tests and inspection).
    pub fn entries(&self) -> Vec<LogEntry> {
        let _guard = self.lock.lock();
        self.read_entries_unlocked().unwrap_or_default()
    }

    /// Restores every file touched after `run_id`'s `message` entry when its
    /// checkpoint chain is intact and the file on disk still matches what
    /// Bricks last wrote. Rewrites `log.jsonl` atomically without the consumed
    /// lines and removes unused blobs.
    pub async fn restore_from(&self, run_id: &str) -> Result<RestoreOutcome, String> {
        let (cut_index, consumed_entries) = {
            let _guard = self.lock.lock();
            let all = self
                .read_entries_unlocked()
                .map_err(|e| format!("failed to read checkpoint log: {e}"))?;
            let Some(pos) = all
                .iter()
                .position(|e| matches!(e, LogEntry::Message { run_id: id } if id == run_id))
            else {
                return Err(format!("run {run_id} is not recorded in checkpoints"));
            };
            (pos, all[pos + 1..].to_vec())
        };

        // Group file entries by path in order of appearance.
        let mut order: Vec<String> = Vec::new();
        let mut by_path: HashMap<String, Vec<(String, String, Option<u32>)>> = HashMap::new();
        for entry in consumed_entries {
            if let LogEntry::File {
                path,
                before,
                after,
                mode,
            } = entry
            {
                let list = by_path.entry(path.clone()).or_insert_with(|| {
                    order.push(path);
                    Vec::new()
                });
                list.push((before, after, mode));
            }
        }

        let lock_targets: Vec<PathBuf> = order.iter().map(PathBuf::from).collect();
        let _file_locks = file_lock::lock_paths(&lock_targets).await;

        let mut outcome = RestoreOutcome::default();
        for path_str in order {
            let chain = by_path.remove(&path_str).unwrap_or_default();
            if chain.is_empty() {
                continue;
            }
            let path = PathBuf::from(&path_str);
            match self.restore_one(&path, &chain).await {
                Ok(true) => outcome.restored.push(path_str),
                Ok(false) => outcome.kept.push(path_str),
                Err(e) => {
                    tracing::warn!("checkpoint restore failed for {}: {e}", path.display());
                    outcome.kept.push(path_str);
                }
            }
        }

        // Rewrite the log without the consumed message and its following entries,
        // then remove blobs that no remaining entry references.
        let _guard = self.lock.lock();
        let all = self
            .read_entries_unlocked()
            .map_err(|e| format!("failed to re-read checkpoint log: {e}"))?;
        let keep_len = cut_index.min(all.len());
        let kept = &all[..keep_len];
        self.rewrite_entries_unlocked(kept)
            .map_err(|e| format!("failed to rewrite checkpoint log: {e}"))?;
        self.gc_blobs_unlocked(kept);
        Ok(outcome)
    }

    async fn restore_one(
        &self,
        path: &Path,
        chain: &[(String, String, Option<u32>)],
    ) -> Result<bool, String> {
        let (target_before, _, target_mode) = &chain[0];
        if target_before == NOT_KEPT {
            return Ok(false);
        }
        // Verify consecutive links and ensure no step was marked "not kept".
        let mut prev_after = &chain[0].1;
        if prev_after == NOT_KEPT {
            return Ok(false);
        }
        for (before, after, _) in &chain[1..] {
            if before == NOT_KEPT || after == NOT_KEPT || before != prev_after {
                return Ok(false);
            }
            prev_after = after;
        }
        // Verify the file on disk currently matches the last recorded state.
        let disk_state = match hash_file_on_disk(path) {
            Ok(Some(hash)) => hash,
            Ok(None) => ABSENT.to_string(),
            Err(e) => return Err(format!("could not hash current file: {e}")),
        };
        if disk_state != *prev_after {
            return Ok(false);
        }

        // Apply restoration.
        if target_before == ABSENT {
            match tokio::fs::remove_file(path).await {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
                Err(e) => Err(format!("could not remove created file: {e}")),
            }
        } else {
            let blob_path = self.dir.join(target_before);
            let bytes = tokio::fs::read(&blob_path)
                .await
                .map_err(|e| format!("could not read checkpoint blob {target_before}: {e}"))?;
            if sha256_hex(&bytes) != *target_before {
                return Err(format!("checkpoint blob {target_before} hash mismatch"));
            }
            if let Some(parent) = path.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            pfs::write_atomic(path, &bytes)
                .await
                .map_err(|e| format!("could not write restored file: {e}"))?;
            if let Some(mode) = *target_mode {
                set_file_mode(path, mode);
            }
            Ok(true)
        }
    }

    fn store_blob(&self, bytes: &[u8]) -> String {
        let hash = sha256_hex(bytes);
        let blob_path = self.dir.join(&hash);
        if blob_path.exists() {
            return hash;
        }
        if let Err(e) = std::fs::create_dir_all(&self.dir) {
            tracing::warn!("checkpoint mkdir failed: {e}");
            return NOT_KEPT.to_string();
        }
        let tmp = self
            .dir
            .join(format!(".{hash}.{}.tmp", uuid::Uuid::new_v4().simple()));
        if let Err(e) = std::fs::write(&tmp, bytes) {
            tracing::warn!("checkpoint blob write failed: {e}");
            let _ = std::fs::remove_file(&tmp);
            return NOT_KEPT.to_string();
        }
        if let Err(e) = std::fs::rename(&tmp, &blob_path) {
            let _ = std::fs::remove_file(&tmp);
            if !blob_path.exists() {
                tracing::warn!("checkpoint blob rename failed: {e}");
                return NOT_KEPT.to_string();
            }
        }
        hash
    }

    fn log_path(&self) -> PathBuf {
        self.dir.join(LOG_FILE)
    }

    fn append_entry(&self, entry: &LogEntry) -> std::io::Result<()> {
        let _guard = self.lock.lock();
        std::fs::create_dir_all(&self.dir)?;
        let line = serde_json::to_string(entry)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_path())?;
        file.write_all(format!("{line}\n").as_bytes())?;
        file.sync_data()
    }

    fn read_entries_unlocked(&self) -> std::io::Result<Vec<LogEntry>> {
        let text = match std::fs::read_to_string(self.log_path()) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut entries = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match serde_json::from_str::<LogEntry>(trimmed) {
                Ok(entry) => entries.push(entry),
                Err(e) => {
                    tracing::warn!("skipping damaged checkpoint log line: {e}");
                }
            }
        }
        Ok(entries)
    }

    fn rewrite_entries_unlocked(&self, entries: &[LogEntry]) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.log_path();
        if entries.is_empty() {
            match std::fs::remove_file(&path) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e),
            }
        }
        let mut buf = String::new();
        for entry in entries {
            let line = serde_json::to_string(entry)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            buf.push_str(&line);
            buf.push('\n');
        }
        let tmp = self
            .dir
            .join(format!(".{LOG_FILE}.{}.tmp", uuid::Uuid::new_v4().simple()));
        std::fs::write(&tmp, buf.as_bytes())?;
        std::fs::rename(&tmp, &path).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }

    fn gc_blobs_unlocked(&self, kept: &[LogEntry]) {
        let mut live: HashSet<&str> = HashSet::new();
        for entry in kept {
            if let LogEntry::File { before, .. } = entry
                && before != ABSENT
                && before != NOT_KEPT
            {
                live.insert(before.as_str());
            }
        }
        let Ok(read_dir) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for item in read_dir.flatten() {
            let name = item.file_name();
            let name_str = name.to_string_lossy();
            if name_str == LOG_FILE || name_str.starts_with('.') {
                continue;
            }
            if !live.contains(name_str.as_ref()) {
                let _ = std::fs::remove_file(item.path());
            }
        }
    }
}

fn hash_file_on_disk(path: &Path) -> std::io::Result<Option<String>> {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(Some(hex))
}

#[cfg(unix)]
fn file_mode(path: &Path) -> Option<u32> {
    std::fs::metadata(path)
        .ok()
        .and_then(|m| mode_from_meta(&m))
}

#[cfg(not(unix))]
fn file_mode(_path: &Path) -> Option<u32> {
    None
}

#[cfg(unix)]
fn mode_from_meta(meta: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(meta.permissions().mode())
}

#[cfg(not(unix))]
fn mode_from_meta(_meta: &std::fs::Metadata) -> Option<u32> {
    None
}

#[cfg(unix)]
fn set_file_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn set_file_mode(_path: &Path, _mode: u32) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn create_modify_delete_and_binary_round_trip() {
        let root = tempfile::tempdir().unwrap();
        let sess = tempfile::tempdir().unwrap();
        let cp = FileCheckpoints::in_dir(sess.path());
        cp.record_message("r1").unwrap();

        let created = root.path().join("new.txt");
        let p = cp.stage_before_bytes(&created, None);
        std::fs::write(&created, b"hello").unwrap();
        cp.commit(p, Some(b"hello"));

        let modified = root.path().join("mod.bin");
        let before_bin = b"\x00\x01\x02\xff";
        let after_bin = b"\x00\x09\x08\xfe";
        std::fs::write(&modified, before_bin).unwrap();
        let p = cp.stage_before_bytes(&modified, Some(before_bin));
        std::fs::write(&modified, after_bin).unwrap();
        cp.commit(p, Some(after_bin));

        let deleted = root.path().join("del.txt");
        std::fs::write(&deleted, b"bye").unwrap();
        let p = cp.stage_before_bytes(&deleted, Some(b"bye"));
        std::fs::remove_file(&deleted).unwrap();
        cp.commit(p, None);

        assert_eq!(cp.count_files_since("r1"), 3);
        let outcome = cp.restore_from("r1").await.unwrap();
        assert_eq!(outcome.restored.len(), 3);
        assert!(outcome.kept.is_empty());
        assert!(!created.exists());
        assert_eq!(std::fs::read(&modified).unwrap(), before_bin);
        assert_eq!(std::fs::read(&deleted).unwrap(), b"bye");
        assert!(cp.entries().is_empty());
    }

    #[tokio::test]
    async fn externally_modified_file_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let sess = tempfile::tempdir().unwrap();
        let cp = FileCheckpoints::in_dir(sess.path());
        cp.record_message("r1").unwrap();

        let file = root.path().join("a.txt");
        std::fs::write(&file, b"v1").unwrap();
        let p = cp.stage_before_bytes(&file, Some(b"v1"));
        std::fs::write(&file, b"v2").unwrap();
        cp.commit(p, Some(b"v2"));
        // External edit after Bricks wrote v2.
        std::fs::write(&file, b"manual").unwrap();

        let outcome = cp.restore_from("r1").await.unwrap();
        assert!(outcome.restored.is_empty());
        assert_eq!(outcome.kept, vec![file.display().to_string()]);
        assert_eq!(std::fs::read(&file).unwrap(), b"manual");
    }

    #[tokio::test]
    async fn oversized_file_is_marked_not_kept() {
        let root = tempfile::tempdir().unwrap();
        let sess = tempfile::tempdir().unwrap();
        let cp = FileCheckpoints::in_dir(sess.path());
        cp.record_message("r1").unwrap();

        let file = root.path().join("big.bin");
        let f = std::fs::File::create(&file).unwrap();
        f.set_len(MAX_CHECKPOINT_BYTES + 1).unwrap();
        let p = cp.stage_before_file(&file);
        assert_eq!(p.before, NOT_KEPT);
        cp.commit(p, Some(b"after"));
        let outcome = cp.restore_from("r1").await.unwrap();
        assert!(outcome.restored.is_empty());
        assert_eq!(outcome.kept.len(), 1);
    }

    #[tokio::test]
    async fn identical_content_is_stored_once() {
        let root = tempfile::tempdir().unwrap();
        let sess = tempfile::tempdir().unwrap();
        let cp = FileCheckpoints::in_dir(sess.path());
        cp.record_message("r1").unwrap();

        let a = root.path().join("a.txt");
        let b = root.path().join("b.txt");
        std::fs::write(&a, b"same").unwrap();
        std::fs::write(&b, b"same").unwrap();
        let pa = cp.stage_before_bytes(&a, Some(b"same"));
        let pb = cp.stage_before_bytes(&b, Some(b"same"));
        assert_eq!(pa.before, pb.before);
        assert_ne!(pa.before, NOT_KEPT);
        std::fs::write(&a, b"1").unwrap();
        std::fs::write(&b, b"2").unwrap();
        cp.commit(pa, Some(b"1"));
        cp.commit(pb, Some(b"2"));

        let blobs: Vec<_> = std::fs::read_dir(cp.dir())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name() != LOG_FILE)
            .collect();
        assert_eq!(blobs.len(), 1);
    }
}
