//! The global long-term memory of the desktop: each run's `MEMORY.md` store,
//! from the preference and optional project configuration limits. Reading,
//! editing, and clearing work whatever the preference.

use super::AppState;
use crate::contract::*;
use crate::services::error;
use crate::services::prefs::PrefsStore;
use crate::services::projects::ProjectStore;
use bricks_agent::control::{MemoryResolver, RunMemory};
use bricks_config::MemoryService;
use std::path::Path;
use std::sync::Arc;

fn memory_err(e: impl std::fmt::Display) -> IpcError {
    error(IpcErrorCode::Invalid, e.to_string())
}

fn clamp_u32(n: usize) -> u32 {
    n.min(u32::MAX as usize) as u32
}

/// The global memory of each run of one session of `project_id`.
pub(crate) struct DesktopMemory {
    pub service: Arc<MemoryService>,
    pub prefs: Arc<PrefsStore>,
    pub projects: Arc<ProjectStore>,
    pub project_id: String,
}

impl MemoryResolver for DesktopMemory {
    fn resolve(&self, _session_id: &str) -> RunMemory {
        if !self.prefs.get().memory_enabled {
            return RunMemory::default();
        }
        // Pass the current non-chats project's first folder so `.bricks/config.json` limits apply.
        let project = self
            .projects
            .get(&self.project_id)
            .ok()
            .filter(|p| !p.chats);
        let project_dir = project
            .as_ref()
            .and_then(|p| p.folders.first().map(Path::new));
        self.service.for_run(project_dir)
    }
}

impl AppState {
    fn to_contract_doc(&self, doc: bricks_memory::MemoryDocument) -> MemoryDocument {
        let path = self.memory.path();
        MemoryDocument {
            content: doc.content,
            bytes: clamp_u32(doc.bytes),
            lines: clamp_u32(doc.lines),
            updated_at: doc.updated_at,
            path: path.display().to_string(),
        }
    }

    pub async fn memory_overview(&self) -> IpcResult<MemoryOverview> {
        let stats = self.memory.stats().map_err(memory_err)?;
        Ok(MemoryOverview {
            global: MemoryStats {
                bytes: clamp_u32(stats.bytes),
                lines: clamp_u32(stats.lines),
                updated_at: stats.updated_at,
            },
        })
    }

    /// Reads the global `MEMORY.md` document.
    pub async fn memory_read(&self) -> IpcResult<MemoryDocument> {
        let doc = self.memory.read().map_err(memory_err)?;
        Ok(self.to_contract_doc(doc))
    }

    /// Saves the global `MEMORY.md` document (empty clears the store).
    pub async fn memory_save(&self, content: String) -> IpcResult<MemoryDocument> {
        let doc = self.memory.write(&content).map_err(memory_err)?;
        Ok(self.to_contract_doc(doc))
    }

    /// Clears the global memory store.
    pub async fn memory_delete(&self) -> IpcResult<()> {
        self.memory.clear().map_err(memory_err)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state(home: &Path, project_dir: &Path) -> (AppState, String) {
        let state = AppState::assemble(home.to_path_buf(), Err("no registry in test".into()));
        let project = state
            .projects
            .create(None, &[project_dir.to_str().unwrap().to_string()])
            .expect("add project");
        (state, project.id)
    }

    #[tokio::test]
    async fn read_save_delete_and_overview_manage_global_memory() {
        let home = tempfile::tempdir().unwrap();
        let proj_dir = tempfile::tempdir().unwrap();
        let wd = std::fs::canonicalize(proj_dir.path()).unwrap();
        let (state, _pid) = test_state(home.path(), &wd);

        // Reading empty global memory returns an empty document with its path.
        let empty_global = state.memory_read().await.unwrap();
        assert_eq!(empty_global.content, "");
        assert_eq!(empty_global.bytes, 0);
        assert_eq!(empty_global.lines, 0);
        assert_eq!(empty_global.updated_at, None);
        assert!(empty_global.path.ends_with("MEMORY.md"));

        // Save global document even when memory_enabled is false.
        assert!(!state.prefs.get().memory_enabled);
        let saved_global = state
            .memory_save("- Concise answers.\n- Uses Rust.  ".into())
            .await
            .unwrap();
        assert_eq!(saved_global.content, "- Concise answers.\n- Uses Rust.");
        assert_eq!(saved_global.lines, 2);
        assert!(saved_global.bytes > 0);
        assert!(saved_global.updated_at.is_some());

        let overview = state.memory_overview().await.unwrap();
        assert_eq!(overview.global.lines, 2);
        assert_eq!(overview.global.bytes, saved_global.bytes);

        // Saving whitespace/empty clears the store.
        let cleared_global = state.memory_save("   \n ".into()).await.unwrap();
        assert_eq!(cleared_global.content, "");
        assert_eq!(cleared_global.lines, 0);
        assert_eq!(cleared_global.updated_at, None);

        // Save again, then delete clears the global store.
        state.memory_save("- Keep me".into()).await.unwrap();
        state.memory_delete().await.unwrap();
        let after = state.memory_read().await.unwrap();
        assert_eq!(after.content, "");
        assert_eq!(after.lines, 0);
        assert_eq!(after.updated_at, None);
    }

    #[tokio::test]
    async fn resolver_respects_memory_enabled_preference() {
        let home = tempfile::tempdir().unwrap();
        let proj_dir = tempfile::tempdir().unwrap();
        let wd = std::fs::canonicalize(proj_dir.path()).unwrap();
        let (state, pid) = test_state(home.path(), &wd);

        state.memory_save("- Keep me".into()).await.unwrap();

        let resolver = DesktopMemory {
            service: Arc::clone(&state.memory),
            prefs: Arc::clone(&state.prefs),
            projects: Arc::clone(&state.projects),
            project_id: pid,
        };
        assert!(resolver.resolve("s1").memory.is_none());

        let mut p = state.prefs.get();
        p.memory_enabled = true;
        state.prefs.set(p).unwrap();
        assert!(resolver.resolve("s1").memory.is_some());
    }
}
