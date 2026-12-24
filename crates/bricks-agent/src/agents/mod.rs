//! Native sub-agents: profiles, their registry, the shared spawner, the
//! `Agent` tool and Messagent.

pub mod messagent;
pub mod profile;
pub mod registry;
pub mod runtime;
pub mod spawn;
pub mod tool;
pub mod workspace;

pub use messagent::{AgentMessage, MAIN, MessagentTool};
pub use profile::{
    AgentProfile, MemoryAccess, ProfilePermissions, ProfileScope, ProfileSource, ToolPolicy,
    WorkspaceMode,
};
pub use registry::{
    ProfileCatalog, ProfileDiagnostic, ProfileListing, ProfileRegistry, ProfileSources,
};
pub use runtime::{AgentRuntime, InstanceRecord, RunUsage, RuntimeHandle};
pub use spawn::{
    AgentIdentity, AgentResult, AgentSpawnRequest, AgentSpawner, ChildTools, Choice, CommandRun,
    ControllerManaged, ConversationId, DelegationSettings, InstanceState, LastOutcome, ParentModel,
    SkillLoad, SpawnError, SpawnInfo, SpawnerHandle, SubAgentEvent, SubAgentSink, TurnOrigin,
    render_result, validate_agent_name,
};
pub use tool::{ManagentTool, NativeAgentTool};
pub use workspace::{
    ApplyResult, ChangedFile, ManagedWorktree, SavedPatch, Snapshot, SnapshotLimits, WorkspaceDiff,
    WorkspaceManager, WsError,
};
