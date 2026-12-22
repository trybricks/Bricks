//! Typed orchestration and tool-scoped context handles for a single run.
//!
//! These structs group the typed values installed into `agent.extensions` at
//! run start while keeping `agent.extensions`, `ToolContext::with_local`, and
//! `for_call` 100% compatible for all existing tools and callers.

use super::RootRunHint;
use crate::agents::spawn::LiveChildren;
use crate::agents::{AgentIdentity, ParentModel};
use crate::memory_files::RunLongTermMemory;
use crate::subagent::RunCancellation;
use bricks_tools::jobs::JobOwner;
use bricks_tools::shell::ProgressSink;
use bricks_tools::web_runtime::NativeWebSearchHandle;
use bricks_tools::{Extensions, ReadFileState, RunCancel, VideoSupport};
use std::sync::Arc;

/// Orchestration handles scoped to a single agent run.
pub(crate) struct RuntimeContext {
    pub(crate) cancellation: RunCancellation,
    pub(crate) job_owner: Option<JobOwner>,
    pub(crate) agent_identity: Option<AgentIdentity>,
    pub(crate) parent_model: Option<ParentModel>,
    pub(crate) live_children: Option<LiveChildren>,
    pub(crate) long_term_memory: Option<RunLongTermMemory>,
    pub(crate) root_run_hint: Option<String>,
}

impl RuntimeContext {
    /// Install orchestration handles into `extensions` so tools, sub-agents,
    /// and background job managers observe them through the existing extension
    /// lookup path.
    pub(crate) fn install_into_extensions(&self, extensions: &Extensions) {
        extensions.insert(self.cancellation.clone());
        extensions.insert(RunCancel(self.cancellation.0.clone()));
        if let Some(job_owner) = &self.job_owner {
            extensions.insert(job_owner.clone());
        }
        if let Some(agent_identity) = &self.agent_identity {
            extensions.insert(agent_identity.clone());
        }
        if let Some(parent_model) = &self.parent_model {
            extensions.insert(parent_model.clone());
        }
        if let Some(live_children) = &self.live_children {
            extensions.insert(live_children.clone());
        }
        if let Some(long_term_memory) = &self.long_term_memory {
            extensions.insert(long_term_memory.clone());
        }
        if let Some(hint) = &self.root_run_hint {
            extensions.insert(RootRunHint(hint.clone()));
        }
    }
}

/// Tool-scoped handles installed alongside [`RuntimeContext`] for a run.
pub(crate) struct ToolsContext {
    pub(crate) read_file_state: Arc<ReadFileState>,
    pub(crate) video_support: VideoSupport,
    pub(crate) native_web_search: NativeWebSearchHandle,
    pub(crate) progress_sink: ProgressSink,
}

impl ToolsContext {
    /// Install tool-scoped handles into `extensions` for compatibility with
    /// existing tool implementations and `ToolContext` cloning/layering.
    pub(crate) fn install_into_extensions(&self, extensions: &Extensions) {
        extensions.insert(self.progress_sink.clone());
        extensions.insert(self.video_support);
        extensions.insert(self.native_web_search.clone());
        extensions.insert(Arc::clone(&self.read_file_state));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_util::sync::CancellationToken;

    #[test]
    fn runtime_context_preserves_root_run_hint() {
        let ctx = RuntimeContext {
            cancellation: RunCancellation(CancellationToken::new()),
            job_owner: None,
            agent_identity: None,
            parent_model: None,
            live_children: None,
            long_term_memory: None,
            root_run_hint: Some("run_abc123".into()),
        };

        assert_eq!(ctx.root_run_hint.as_deref(), Some("run_abc123"));

        let ext = Extensions::default();
        ctx.install_into_extensions(&ext);

        assert_eq!(
            ext.get::<RootRunHint>().map(|h| h.0.clone()),
            Some("run_abc123".to_string())
        );
        assert!(ext.get::<RunCancellation>().is_some());
        assert!(ext.get::<RunCancel>().is_some());

        let ctx_no_hint = RuntimeContext {
            cancellation: RunCancellation(CancellationToken::new()),
            job_owner: None,
            agent_identity: None,
            parent_model: None,
            live_children: None,
            long_term_memory: None,
            root_run_hint: None,
        };
        let ext_no_hint = Extensions::default();
        ctx_no_hint.install_into_extensions(&ext_no_hint);
        assert!(ext_no_hint.get::<RootRunHint>().is_none());
    }
}
