//! Global long-term memory service backed by `<bricks_home>/memory/global/MEMORY.md`.

use crate::MemoryConfig;
use bricks_agent::control::RunMemory;
use bricks_memory::{MarkdownMemoryStore, MemoryDocument, MemoryStats};
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Result<T> = std::result::Result<T, String>;

/// File-backed global memory service managing `<home>/memory/global/MEMORY.md`.
pub struct MemoryService {
    dir: PathBuf,
    shared_store: Arc<MarkdownMemoryStore>,
}

impl MemoryService {
    /// The memory directory under `<home>/memory`.
    pub fn in_home(home: &Path) -> Self {
        let dir = home.join("memory");
        let shared_store = Arc::new(MarkdownMemoryStore::new(dir.join("global")));
        Self { dir, shared_store }
    }

    /// Root memory directory (`<home>/memory`).
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Path to the global `MEMORY.md` file.
    pub fn path(&self) -> PathBuf {
        self.shared_store.path()
    }

    /// The global memory of a run starting now, optionally reading `memory`
    /// index limits from `<project_dir>/.bricks/config.json`.
    pub fn for_run(&self, project_dir: Option<&Path>) -> RunMemory {
        let mut warnings = Vec::new();
        let mut cfg = MemoryConfig::default();

        if let Some(d) = project_dir
            && let Ok(text) = std::fs::read_to_string(crate::project_config_file(d))
        {
            match MemoryConfig::from_config_json(&text) {
                Ok(parsed) => cfg = parsed,
                Err(e) => warnings.push(format!(".bricks/config.json: {e}")),
            }
        }

        let mem = Arc::new(
            self.shared_store
                .as_ref()
                .clone()
                .with_limits(cfg.max_index_lines, cfg.max_index_tokens),
        );
        RunMemory {
            memory: Some(mem),
            warnings,
            guard: None,
        }
    }

    /// Read global `MEMORY.md`.
    pub fn read(&self) -> Result<MemoryDocument> {
        self.shared_store.read().map_err(|e| e.to_string())
    }

    /// Write global `MEMORY.md` (trims trailing whitespace; empty clears).
    pub fn write(&self, content: &str) -> Result<MemoryDocument> {
        self.shared_store.write(content).map_err(|e| e.to_string())
    }

    /// Clear global `MEMORY.md`. Returns `true` if the file was removed.
    pub fn clear(&self) -> Result<bool> {
        self.shared_store.clear().map_err(|e| e.to_string())
    }

    /// Stats for global `MEMORY.md`.
    pub fn stats(&self) -> Result<MemoryStats> {
        self.shared_store.stats().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn global_memory_is_shared_and_respects_config_limits() {
        let home = tempfile::tempdir().unwrap();
        let svc = MemoryService::in_home(home.path());

        assert_eq!(svc.path(), home.path().join("memory/global/MEMORY.md"));

        let a = svc.for_run(None).memory.unwrap();
        let b = svc.for_run(None).memory.unwrap();

        let written = svc.write("- Prefers concise replies.  ").unwrap();
        assert_eq!(written.content, "- Prefers concise replies.");
        assert_eq!(svc.read().unwrap().content, "- Prefers concise replies.");

        let snap_a = a.snapshot(1000).await.unwrap();
        let snap_b = b.snapshot(1000).await.unwrap();
        assert_eq!(snap_a.global_hash, snap_b.global_hash);
        assert!(
            snap_b
                .recalled
                .unwrap()
                .text
                .contains("Prefers concise replies.")
        );

        let stats = svc.stats().unwrap();
        assert!(stats.exists);
        assert_eq!(stats.lines, 1);

        // Project config limits are respected by for_run when provided.
        let proj_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(proj_dir.path().join(".bricks")).unwrap();
        std::fs::write(
            proj_dir.path().join(".bricks/config.json"),
            r#"{"memory":{"enabled":true,"max_index_lines":2,"max_index_tokens":500}}"#,
        )
        .unwrap();
        svc.write("- L1\n- L2\n- L3\n- L4").unwrap();
        let run_c = svc.for_run(Some(proj_dir.path()));
        let rec_c = run_c
            .memory
            .unwrap()
            .recall_context("", 1000)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rec_c.items, 2);
        assert_eq!(rec_c.omitted, 2);
        assert!(rec_c.text.contains("truncated"));

        assert!(svc.clear().unwrap());
        assert!(!svc.clear().unwrap());
    }
}
