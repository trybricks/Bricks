//! The long-term memory of the desktop: each run's `MEMORY.md` store,
//! from the preference and configured projects. Reading, editing and clearing
//! work whatever the preference.

use super::AppState;
use crate::contract::*;
use crate::i18n::{msg, tr};
use crate::services::error;
use crate::services::prefs::PrefsStore;
use crate::services::projects::ProjectStore;
use bricks_agent::control::{MemoryResolver, RunMemory};
use bricks_config::MemoryService;
use bricks_memory::MemoryScope as BackendScope;
use std::path::Path;
use std::sync::Arc;

fn to_backend_scope(s: MemoryScope) -> BackendScope {
    match s {
        MemoryScope::Project => BackendScope::Project,
        MemoryScope::Global => BackendScope::Global,
    }
}

fn memory_err(e: impl std::fmt::Display) -> IpcError {
    error(IpcErrorCode::Invalid, e.to_string())
}

fn clamp_u32(n: usize) -> u32 {
    n.min(u32::MAX as usize) as u32
}

/// The memory of each run of one session of `project_id`.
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
        // The conversations of no project have no project memory.
        let project = self
            .projects
            .get(&self.project_id)
            .ok()
            .filter(|p| !p.chats);
        self.service.for_run_in_project(project.as_ref().map(|p| {
            (
                p.id.as_str(),
                p.name.as_str(),
                p.folders.first().map(Path::new),
            )
        }))
    }
}

impl AppState {
    /// The project id a memory command uses: none for the conversations of
    /// no project.
    fn memory_project(&self, project_id: Option<&str>) -> IpcResult<Option<String>> {
        match project_id {
            None => Ok(None),
            Some(id) => {
                let p = self.projects.get(id)?;
                Ok((!p.chats).then_some(p.id))
            }
        }
    }

    /// The project id of a scope: a project scope needs a project.
    fn scoped_project(
        &self,
        s: MemoryScope,
        project_id: Option<&str>,
    ) -> IpcResult<Option<String>> {
        let project = self.memory_project(project_id)?;
        if s == MemoryScope::Project && project.is_none() {
            return Err(error(IpcErrorCode::Invalid, tr!(msg::NO_OPEN_PROJECT)));
        }
        Ok(project)
    }

    fn scope_stats(&self, s: MemoryScope, project_id: Option<&str>) -> IpcResult<MemoryStats> {
        let stats = self
            .memory
            .stats(to_backend_scope(s), project_id)
            .map_err(memory_err)?;
        Ok(MemoryStats {
            bytes: clamp_u32(stats.bytes),
            lines: clamp_u32(stats.lines),
            updated_at: stats.updated_at,
        })
    }

    fn to_contract_doc(
        &self,
        s: MemoryScope,
        project_id: Option<&str>,
        doc: bricks_memory::MemoryDocument,
    ) -> IpcResult<MemoryDocument> {
        let path = self
            .memory
            .path(to_backend_scope(s), project_id)
            .map_err(memory_err)?;
        Ok(MemoryDocument {
            content: doc.content,
            bytes: clamp_u32(doc.bytes),
            lines: clamp_u32(doc.lines),
            updated_at: doc.updated_at,
            path: path.display().to_string(),
        })
    }

    pub async fn memory_overview(&self, project_id: Option<String>) -> IpcResult<MemoryOverview> {
        let project = self.memory_project(project_id.as_deref())?;
        let known: Vec<String> = self.projects.list().into_iter().map(|p| p.id).collect();
        let retired = self
            .memory
            .retired(&known)
            .into_iter()
            .map(|r| RetiredMemory {
                project_id: r.project_id,
                name: r.name,
            })
            .collect();
        let global = self.scope_stats(MemoryScope::Global, None)?;
        let project_stats = match project.as_deref() {
            Some(pid) => Some(self.scope_stats(MemoryScope::Project, Some(pid))?),
            None => None,
        };
        Ok(MemoryOverview {
            global,
            project: project_stats,
            retired,
        })
    }

    /// Reads the `MEMORY.md` document of a scope.
    pub async fn memory_read(
        &self,
        s: MemoryScope,
        project_id: Option<String>,
    ) -> IpcResult<MemoryDocument> {
        let project = self.scoped_project(s, project_id.as_deref())?;
        let doc = self
            .memory
            .read(to_backend_scope(s), project.as_deref())
            .map_err(memory_err)?;
        self.to_contract_doc(s, project.as_deref(), doc)
    }

    /// Saves `MEMORY.md` in a scope (empty clears the store).
    pub async fn memory_save(
        &self,
        s: MemoryScope,
        project_id: Option<String>,
        content: String,
    ) -> IpcResult<MemoryDocument> {
        let project = self.scoped_project(s, project_id.as_deref())?;
        let doc = self
            .memory
            .write(to_backend_scope(s), project.as_deref(), &content)
            .map_err(memory_err)?;
        self.to_contract_doc(s, project.as_deref(), doc)
    }

    /// Clears a scope's store.
    pub async fn memory_delete(&self, s: MemoryScope, project_id: Option<String>) -> IpcResult<()> {
        let project = self.scoped_project(s, project_id.as_deref())?;
        self.memory
            .clear(to_backend_scope(s), project.as_deref())
            .map_err(memory_err)?;
        Ok(())
    }

    /// Deletes the store of a project no longer in the list.
    pub async fn memory_delete_retired(&self, project_id: String) -> IpcResult<()> {
        if self.projects.get(&project_id).is_ok() {
            return Err(error(
                IpcErrorCode::Invalid,
                tr!(msg::THIS_PROJECT_IS_STILL_IN_THE),
            ));
        }
        self.memory
            .delete_retired(&project_id)
            .map_err(memory_err)?;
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
    async fn read_save_delete_and_overview_work_across_scopes() {
        let home = tempfile::tempdir().unwrap();
        let proj_dir = tempfile::tempdir().unwrap();
        let wd = std::fs::canonicalize(proj_dir.path()).unwrap();
        let (state, pid) = test_state(home.path(), &wd);

        // Reading empty global and project scopes returns empty documents with paths.
        let empty_global = state.memory_read(MemoryScope::Global, None).await.unwrap();
        assert_eq!(empty_global.content, "");
        assert_eq!(empty_global.bytes, 0);
        assert_eq!(empty_global.lines, 0);
        assert_eq!(empty_global.updated_at, None);
        assert!(empty_global.path.ends_with("MEMORY.md"));

        // Project scope without a project (or on the built-in chats project) is rejected.
        let err = state
            .memory_read(MemoryScope::Project, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, IpcErrorCode::Invalid);

        // Save project and global documents even when memory_enabled is false.
        assert!(!state.prefs.get().memory_enabled);
        let saved_proj = state
            .memory_save(
                MemoryScope::Project,
                Some(pid.clone()),
                "- Uses Rust.\n- Uses React.  ".into(),
            )
            .await
            .unwrap();
        assert_eq!(saved_proj.content, "- Uses Rust.\n- Uses React.");
        assert_eq!(saved_proj.lines, 2);
        assert!(saved_proj.bytes > 0);
        assert!(saved_proj.updated_at.is_some());

        let saved_global = state
            .memory_save(MemoryScope::Global, None, "- Concise answers.".into())
            .await
            .unwrap();
        assert_eq!(saved_global.lines, 1);

        let overview = state.memory_overview(Some(pid.clone())).await.unwrap();
        assert_eq!(overview.global.lines, 1);
        assert_eq!(overview.global.bytes, saved_global.bytes);
        let proj_stats = overview.project.expect("project stats");
        assert_eq!(proj_stats.lines, 2);
        assert_eq!(proj_stats.bytes, saved_proj.bytes);
        assert!(overview.retired.is_empty());

        // Saving whitespace/empty clears the store.
        let cleared_global = state
            .memory_save(MemoryScope::Global, None, "   \n ".into())
            .await
            .unwrap();
        assert_eq!(cleared_global.content, "");
        assert_eq!(cleared_global.lines, 0);
        assert_eq!(cleared_global.updated_at, None);

        // Delete clears project store.
        state
            .memory_delete(MemoryScope::Project, Some(pid.clone()))
            .await
            .unwrap();
        let after = state
            .memory_read(MemoryScope::Project, Some(pid.clone()))
            .await
            .unwrap();
        assert_eq!(after.content, "");
        assert_eq!(after.lines, 0);
    }

    #[tokio::test]
    async fn retired_project_stores_are_listed_and_removable() {
        let home = tempfile::tempdir().unwrap();
        let proj_dir = tempfile::tempdir().unwrap();
        let wd = std::fs::canonicalize(proj_dir.path()).unwrap();
        let (state, pid) = test_state(home.path(), &wd);

        state
            .memory_save(MemoryScope::Project, Some(pid.clone()), "- Keep me".into())
            .await
            .unwrap();
        // Record project name via resolver (as a run does) and verify active project cannot be deleted as retired.
        let resolver = DesktopMemory {
            service: Arc::clone(&state.memory),
            prefs: Arc::clone(&state.prefs),
            projects: Arc::clone(&state.projects),
            project_id: pid.clone(),
        };
        assert!(resolver.resolve("s1").memory.is_none());
        let mut p = state.prefs.get();
        p.memory_enabled = true;
        state.prefs.set(p).unwrap();
        assert!(resolver.resolve("s1").memory.is_some());

        let active_err = state.memory_delete_retired(pid.clone()).await.unwrap_err();
        assert_eq!(active_err.code, IpcErrorCode::Invalid);

        // Remove project from list -> shows up as retired, then delete_retired removes it.
        state.projects.remove(&pid).unwrap();
        let overview = state.memory_overview(None).await.unwrap();
        assert_eq!(overview.retired.len(), 1);
        assert_eq!(overview.retired[0].project_id, pid);

        state.memory_delete_retired(pid.clone()).await.unwrap();
        let after = state.memory_overview(None).await.unwrap();
        assert!(after.retired.is_empty());
    }
}
