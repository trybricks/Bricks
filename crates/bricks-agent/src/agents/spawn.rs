//! The shared spawner: validates a request, resolves profile, model and
//! reasoning, admits the child into the workspace, runs it in a fresh
//! context with its parent's policy and tools, and returns a compact
//! result.
//!
//! Everything that can be refused is refused before a provider, a shell or a
//! request exists. A child is a regular [`Agent`] running the regular loop:
//! there is no second agentic loop.

use super::profile::{
    AgentProfile, ProfilePermissions, ProfileScope, ProfileSource, ToolPolicy, WorkspaceMode,
    parse_effort,
};
use super::registry::ProfileCatalog;
use crate::control::{ModelCatalog, ModelChoice};
use crate::events::AgentEvent;
use crate::subagent;
use crate::{Agent, AgentOutput, BricksConfig, Termination};
use bricks_tools::permissions::{
    CallFacts, PermissionDecision, PermissionPolicy, PermissionRequest,
};
use bricks_tools::{Tool, ToolContext};
use bricks_types::Usage;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

// ─── Settings ────────────────────────────────────────────────────────────────

/// `[agents]` in `bricks.toml`: the runtime's own limits (never a
/// profile's business rule).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DelegationSettings {
    /// Register the `Agent` tool in the agents of the CLI and controller.
    pub enabled: bool,
    /// Characters of the child's answer returned to the parent (the full
    /// transcript stays on disk).
    pub summary_chars: usize,
    /// Descendants active at once in the session (slots).
    pub max_concurrent: usize,
    /// Children waiting for a slot at most.
    pub max_queued: usize,
    /// How long a child may wait for a slot, in seconds (`0` = wait until
    /// cancelled; default 3600 = 1 hour loop-guard). Expired, the child is
    /// refused with `AgentAdmissionTimeout` and nothing is left reserved.
    pub admission_timeout_secs: u64,
    /// Bytes of profile skills preloaded into a child, in total. A profile
    /// whose skills exceed it is refused (nothing is cut).
    pub skills_max_bytes: usize,
    /// Allow sub-agents to write to long-term memory by default (profiles can
    /// explicitly set `memory: off | read_only | read_write`).
    pub subagent_memory_write: bool,
}

impl Default for DelegationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            summary_chars: 30_000,
            max_concurrent: 16,
            max_queued: 64,
            admission_timeout_secs: super::runtime::DEFAULT_ADMISSION_TIMEOUT_SECS,
            skills_max_bytes: 24_000,
            subagent_memory_write: false,
        }
    }
}

// ─── Context the runner provides ─────────────────────────────────────────────

/// Who an agent is: put in its tool context by the runner (top level) or
/// the spawner (children).
#[derive(Debug, Clone)]
pub struct AgentIdentity {
    pub agent_id: String,
    pub parent_id: Option<String>,
    /// The top-level run this agent works for.
    pub root_run_id: String,
}

/// The conversation a sub-agent works in: the session that started its root
/// run. Model requests name it to gateways that route or cache by
/// conversation.
#[derive(Debug, Clone)]
pub struct ConversationId(pub String);

/// Marker extension inserted on the session agent by [`crate::control::Controller`].
/// When present, `main` ends its turn immediately and is resumed by the
/// controller when sub-agent reports arrive. When absent (SDK `Agent::run`),
/// `main` stays open while sub-agents run and consumes their reports directly.
#[derive(Debug, Clone, Copy)]
pub struct ControllerManaged;

/// Who opened (or joined) a sub-agent turn.
///
/// * `Main` / `Peer`: when the turn ends, a short report is sent to `main`
///   (never automatically back to a peer).
/// * `User`: when a turn opened only by `User` ends (Step 6), no report goes
///   to `main`. If `Main` or `Peer` joins the same turn, the report is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOrigin {
    Main,
    Peer,
    User,
}

impl TurnOrigin {
    pub fn reports_to_main(self) -> bool {
        matches!(self, Self::Main | Self::Peer)
    }
}

/// The parent's model and reasoning profile, as of the current run.
#[derive(Debug, Clone)]
pub struct ParentModel {
    pub selection: String,
    pub reasoning: Option<String>,
}

/// Where a parent's run reports its children's lifecycle.
#[derive(Clone)]
pub struct SubAgentSink(pub Arc<dyn Fn(AgentEvent) + Send + Sync>);

// ─── Requests, instances, results ────────────────────────────────────────────

/// Reserved names that a sub-agent cannot take.
const RESERVED_AGENT_NAMES: &[&str] = &["main", "team", "user"];

/// Validate a sub-agent name: 1..=32 ASCII lowercase letters, digits, or `-`,
/// and not one of `main`, `team`, or `user`.
pub fn validate_agent_name(raw: &str) -> Result<String, String> {
    let valid_chars = raw
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if raw.is_empty() || raw.len() > 32 || !valid_chars {
        return Err(format!(
            "`name` `{raw}` is invalid: expected 1 to 32 characters in [a-z0-9-]."
        ));
    }
    if RESERVED_AGENT_NAMES.contains(&raw) {
        return Err(format!(
            "`name` `{raw}` is reserved (cannot be `main`, `team`, or `user`)."
        ));
    }
    Ok(raw.to_string())
}

/// A delegation. Only `task` is required.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSpawnRequest {
    /// The complete, self-contained mission instructions.
    pub task: String,
    /// Optional sub-agent name (1..=32 `[a-z0-9-]`, not `main`, `team`, or `user`).
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
    /// `inherit` (default) or `share` (isolated git worktree).
    #[serde(default)]
    pub workspace: Option<String>,
    /// Optional reasoning effort/profile id. Inherits `main`'s effort when omitted.
    #[serde(default)]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceState {
    /// Working, or waiting for a free execution slot.
    Running,
    /// Paused. Holds no execution slot. A message wakes it with its whole context.
    Idle,
    /// Ended for good. Background jobs stopped, transcript kept. Messages refused.
    Killed,
}

impl InstanceState {
    pub fn is_live(self) -> bool {
        self == Self::Running
    }

    pub fn is_idle(self) -> bool {
        self == Self::Idle
    }

    pub fn is_killed(self) -> bool {
        self == Self::Killed
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Idle => "idle",
            Self::Killed => "killed",
        }
    }
}

/// How an `idle` sub-agent's last turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LastOutcome {
    Completed,
    Incomplete,
    Failed,
    Interrupted,
}

impl LastOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Incomplete => "incomplete",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }
}

/// What was chosen and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub requested: String,
    pub applied: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A started child, as frontends see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpawnInfo {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub root_run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub profile: String,
    pub profile_source: String,
    pub profile_revision: String,
    pub model: Choice,
    pub reasoning: Choice,
    pub workspace: String,
    /// `shared` in this phase.
    pub isolation: String,
    /// The task, shortened for displays.
    pub task: String,
    /// UTC time of creation (RFC 3339), for records only.
    pub created_at: String,
    /// Position among the missions of one `Agent` call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_index: Option<usize>,
    #[serde(default)]
    pub background: bool,
    /// Its worktree's branch (isolated children).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The profile's skills as loaded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<SkillLoad>,
}

/// A command the child actually ran, and how it ended (evidence, not a
/// claim of the model).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRun {
    pub tool: String,
    pub command: String,
    pub is_error: bool,
    pub duration_ms: u64,
}

/// The compact result of a child.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentResult {
    pub agent_id: String,
    pub profile: String,
    /// `completed`, `incomplete`, `failed` or `cancelled`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination: Option<Termination>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The child's final (or last partial) answer, bounded.
    pub summary: String,
    pub summary_truncated: bool,
    /// Files written by approved, applied changes.
    pub files_changed: Vec<String>,
    /// Shell commands run, with their outcome.
    pub commands: Vec<CommandRun>,
    pub warnings: Vec<String>,
    pub turns: u32,
    pub tool_calls: usize,
    pub usage: Usage,
    pub duration_ms: u64,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    pub workspace: String,
    /// The child's full conversation (JSON), when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The profile's skills as loaded (known once the child is built).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<SkillLoad>,
    /// The execution this result ends (1 at launch, more after resumes).
    #[serde(default = "first_execution")]
    pub execution: u32,
}

pub(crate) fn first_execution() -> u32 {
    1
}

/// What a launch asked for, kept with the instance from its start: whatever
/// happens to its first turn, a message can wake it with the same profile,
/// reasoning, tools and workspace. Never a secret value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaunchRecord {
    /// The whole mission, given again when no turn of it was ever stored.
    pub task: String,
    pub profile: String,
    pub profile_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// The tools the child had, by name.
    pub tools: Vec<String>,
    /// `shared` or `worktree`.
    pub isolation: String,
}

impl AgentResult {
    /// A result for a child that never ran (or whose task was lost).
    pub fn lost(info: &SpawnInfo) -> Self {
        Self {
            agent_id: info.agent_id.clone(),
            profile: info.profile.clone(),
            status: "failed".into(),
            termination: None,
            error: Some("the sub-agent's task ended without a result".into()),
            summary: String::new(),
            summary_truncated: false,
            files_changed: Vec::new(),
            commands: Vec::new(),
            warnings: Vec::new(),
            turns: 0,
            tool_calls: 0,
            usage: Usage::default(),
            duration_ms: 0,
            model: info.model.applied.clone(),
            reasoning: None,
            workspace: info.workspace.clone(),
            transcript: None,
            branch: info.branch.clone(),
            skills: info.skills.clone(),
            execution: 1,
        }
    }
}

/// Lifecycle events of children, for the parent's event stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SubAgentEvent {
    Spawned(Box<SpawnInfo>),
    State {
        agent_id: String,
        state: InstanceState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_outcome: Option<LastOutcome>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// The execution this state belongs to (1 at launch, more after
        /// resumes).
        #[serde(default = "first_execution")]
        execution: u32,
    },
    /// A text delta streamed by the child.
    TextDelta {
        agent_id: String,
        text: String,
    },
    /// A thinking delta streamed by the child.
    ThinkingDelta {
        agent_id: String,
        text: String,
    },
    /// A live focus summary set by `UpdateFocus` inside the child.
    FocusUpdated {
        agent_id: String,
        focus: String,
    },
    /// A child's streaming response failed mid-stream before any tool ran and
    /// is being retried from the start.
    /// `main` or another sub-agent wrote to it, and it reads the message now.
    /// Those of the person are told when they are sent.
    Message {
        agent_id: String,
        sender: String,
        text: String,
    },
    StreamRetry {
        agent_id: String,
        attempt: u32,
        max: u32,
        reason: String,
        delay_ms: u64,
    },
    ToolStarted {
        agent_id: String,
        tool_call_id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolFinished {
        agent_id: String,
        tool_call_id: String,
        name: String,
        is_error: bool,
        duration_ms: u64,
        /// See `control::Event::ToolFinished::executed`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        executed: Option<bool>,
        /// See `control::Event::ToolFinished::status`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
        /// The output, cut to `control::MAX_SUBAGENT_OUTPUT_BYTES`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        output_truncated: bool,
    },
    Finished(Box<AgentResult>),
    /// A skill was activated in a child (`origin`: `profile`, `model`).
    SkillActivated {
        agent_id: String,
        name: String,
        source: String,
        revision: String,
        origin: String,
    },
    /// A child's skill was not activated.
    SkillNotActivated {
        agent_id: String,
        name: String,
        reason: String,
    },
    /// A change was applied to the session's workspace by a child working
    /// in it, or by applying a living workspace.
    EditApplied {
        agent_id: String,
        tool_call_id: String,
        tool: String,
        files: Vec<crate::control::WrittenFile>,
    },
    /// Usage of a root run: the session agent's own, its descendants', and
    /// the total; `final_total` once every descendant ended.
    RunUsage {
        root_run_id: String,
        own: Box<Usage>,
        descendants: Box<Usage>,
        total: Box<Usage>,
        pending_agents: usize,
        final_total: bool,
    },
}

/// Why nothing was started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnError {
    Invalid(String),
    /// Parsed, understood, but not available in this phase.
    FeatureUnavailable(String),
    Refused(String),
}

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(m) => write!(f, "{m} Nothing was started."),
            Self::FeatureUnavailable(m) => {
                write!(f, "not available yet: {m} Nothing was started.")
            }
            Self::Refused(m) => write!(f, "{m} Nothing was started."),
        }
    }
}

// ─── Resolution ──────────────────────────────────────────────────────────────

/// The neutral profile used when `general` is unavailable.
pub fn neutral_profile() -> Arc<AgentProfile> {
    Arc::new(AgentProfile {
        name: "general".into(),
        description:
            "General-purpose sub-agent for coding, debugging, research, and multi-step execution."
                .into(),
        tools: ToolPolicy::Inherit,
        permissions: ProfilePermissions::Inherit,
        effort: None,
        workspace: WorkspaceMode::Inherit,
        memory: None,
        skills: Vec::new(),
        instructions: String::new(),
        source: ProfileSource {
            scope: ProfileScope::BuiltIn,
            path: None,
            label: "builtin:general (internal default)".into(),
            revision: "internal".into(),
        },
    })
}

/// Model and reasoning chosen for a child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub model: Choice,
    pub reasoning: Choice,
    pub warnings: Vec<String>,
}

/// A sub-agent always uses `main`'s model at launch and keeps it. Effort
/// precedence: request > profile > parent > model default. An explicit
/// effort the model does not support is refused with the list of efforts it
/// does support.
pub fn resolve(
    req: &AgentSpawnRequest,
    profile: &AgentProfile,
    parent: &ParentModel,
    models: &[ModelChoice],
) -> Result<Resolved, String> {
    let mut warnings = Vec::new();
    let find = |sel: &str| models.iter().find(|m| m.selection == sel);

    let model = parent.selection.clone();
    let model_info = find(&model);
    let ids: Vec<String> = model_info
        .map(|m| m.profiles.iter().map(|p| p.id.clone()).collect())
        .unwrap_or_default();
    let model_default = model_info.and_then(|m| m.default_profile.clone());
    let has = |id: &str| ids.iter().any(|x| x == id);
    let inherited = || -> (Option<String>, String) {
        match &parent.reasoning {
            Some(r) if model_info.is_none() || has(r) => (Some(r.clone()), "inherited".into()),
            Some(r) => (
                model_default.clone(),
                format!("the parent's `{r}` is not a profile of `{model}`: model default"),
            ),
            None => (model_default.clone(), "model default".into()),
        }
    };

    // Effort.
    let (reasoning_requested, reasoning, reasoning_reason) = match req
        .effort
        .as_deref()
        .map(str::trim)
    {
        Some(r) if !r.is_empty() => match parse_effort(r) {
            Ok(parsed) if parsed == "inherit" => {
                let (a, why) = inherited();
                (parsed, a, why)
            }
            Ok(id) => {
                if model_info.is_some() && !has(&id) {
                    return Err(format!(
                        "model `{model}` does not support effort `{id}`; supported efforts: {}.",
                        if ids.is_empty() {
                            "(none)".to_string()
                        } else {
                            ids.join(", ")
                        }
                    ));
                }
                (r.to_string(), Some(id), "requested".into())
            }
            Err(e) => return Err(format!("{e}.")),
        },
        _ => match profile.requested_effort() {
            None => {
                let (a, why) = inherited();
                ("inherit".into(), a, why)
            }
            Some(id) if model_info.is_none() || has(id) => (
                id.to_string(),
                Some(id.to_string()),
                format!("profile `{}`", profile.name),
            ),
            Some(id) => {
                let (a, why) = inherited();
                warnings.push(format!(
                        "profile `{}` prefers effort `{id}`, which `{model}` does not support ({}); {why}",
                        profile.name,
                        if ids.is_empty() {
                            "no efforts".to_string()
                        } else {
                            ids.join(", ")
                        }
                    ));
                (id.to_string(), a, format!("`{id}` unavailable: {why}"))
            }
        },
    };

    Ok(Resolved {
        model: Choice {
            requested: "inherit".into(),
            applied: model,
            reason: Some("inherited".into()),
        },
        reasoning: Choice {
            requested: reasoning_requested,
            applied: reasoning.clone().unwrap_or_else(|| "(none)".into()),
            reason: Some(reasoning_reason),
        },
        warnings,
    })
}

// ─── The child's policy ──────────────────────────────────────────────────────

/// The parent's policy, scoped to the child's identity and enforced under
/// the profile's `permissions` mode (`inherit`, `read_only`, `ask`, `run`).
/// A child never gains permissions its parent policy denies.
struct ChildPolicy {
    inner: Arc<dyn PermissionPolicy>,
    agent_id: String,
    profile_name: String,
    permissions: ProfilePermissions,
}

impl ChildPolicy {
    /// The identity a call is decided under, or the profile's refusal.
    fn identity(&self, call: &CallFacts<'_>) -> Result<Option<&str>, PermissionDecision> {
        match self.permissions {
            ProfilePermissions::ReadOnly if !call.is_read_only => {
                Err(PermissionDecision::Deny(format!(
                    "profile `{}` has `read_only` permissions: `{}` is not allowed",
                    self.profile_name, call.tool_name
                )))
            }
            // Without the child's identity, what the policy requests is asked
            // to the session's approver instead of let through.
            ProfilePermissions::Ask => Ok(None),
            _ => Ok(Some(&self.agent_id)),
        }
    }
}

#[async_trait::async_trait]
impl PermissionPolicy for ChildPolicy {
    async fn check(&self, request: &PermissionRequest) -> PermissionDecision {
        let agent_id = match self.identity(&request.facts()) {
            Ok(id) => id.map(String::from),
            Err(refused) => return refused,
        };
        let mut request = request.clone();
        request.agent_id = agent_id;
        self.inner.check(&request).await
    }

    fn settle(&self, call: &CallFacts<'_>) -> Option<PermissionDecision> {
        match self.identity(call) {
            Ok(agent_id) => self.inner.settle(&CallFacts { agent_id, ..*call }),
            Err(refused) => Some(refused),
        }
    }

    fn requires_stream(&self) -> bool {
        self.inner.requires_stream()
    }
}

// ─── The spawner ─────────────────────────────────────────────────────────────

/// Builds the tools of a child (the parent's real factory).
pub type ChildTools = Arc<dyn Fn() -> Vec<Box<dyn Tool>> + Send + Sync>;

/// A request validated and resolved, nothing built yet.
struct Prepared {
    req: AgentSpawnRequest,
    profile: Arc<AgentProfile>,
    resolved: Resolved,
    workspace: WorkspaceMode,
    /// The profile's skills, read and checked before anything starts.
    skills: Vec<bricks_skills::Activation>,
}

/// What a child takes from the context of the agent that starts it.
fn parent_ctx(ctx: &ToolContext) -> ParentCtx {
    ParentCtx {
        skills: ctx
            .extensions
            .get::<bricks_tools::skill_tool::SkillSession>()
            .map(|s| s.access.clone()),
        working_dir: ctx.working_dir.clone(),
        permissions: Arc::clone(&ctx.permissions),
        mcp_manager: ctx.mcp_manager.clone(),
        mcp_policy: ctx
            .extensions
            .get::<crate::InheritedMcpPolicy>()
            .map(|p| (*p).clone()),
        web: ctx
            .extensions
            .get::<bricks_tools::web_runtime::WebRuntime>()
            .map(|w| (*w).clone()),
        sink: ctx.extensions.get::<SubAgentSink>().map(|s| (*s).clone()),
        jobs: ctx
            .extensions
            .get::<bricks_tools::jobs::JobsHandle>()
            .map(|j| (*j).clone()),
        shell: ctx
            .extensions
            .get::<bricks_tools::shell::ShellConfig>()
            .map(|c| (*c).clone()),
        long_term_memory: ctx
            .extensions
            .get::<crate::memory_files::RunLongTermMemory>()
            .and_then(|m| m.0.clone()),
        checkpoints: ctx
            .extensions
            .get::<bricks_tools::checkpoint::CheckpointsHandle>()
            .map(|c| (*c).clone()),
        extra_folders: ctx
            .extensions
            .get::<ExtraFolders>()
            .map(|e| e.0.clone())
            .unwrap_or_default(),
    }
}

/// How an execution starts: a launch (execution 1), or a wake that continues
/// the stored conversation with coalesced `<agent_message>` notes, in its
/// worktree when it still exists.
#[derive(Clone)]
struct ChildStart {
    execution: u32,
    history: Option<Vec<bricks_types::Message>>,
    worktree: Option<(PathBuf, Option<String>)>,
    initial_messages: Vec<super::messagent::AgentMessage>,
}

/// What a child task takes from its parent's context.
#[derive(Clone)]
struct ParentCtx {
    working_dir: PathBuf,
    permissions: Arc<dyn PermissionPolicy>,
    mcp_manager: Option<Arc<bricks_mcp::McpManager>>,
    mcp_policy: Option<crate::InheritedMcpPolicy>,
    web: Option<bricks_tools::web_runtime::WebRuntime>,
    sink: Option<SubAgentSink>,
    jobs: Option<bricks_tools::jobs::JobsHandle>,
    /// The shell settings of the parent (`[bash]`).
    shell: Option<bricks_tools::shell::ShellConfig>,
    /// The parent's skills service and trust (its project's sources, read
    /// in place: a worktree child uses its origin project's skills). The
    /// parent's activations are not passed on.
    skills: Option<bricks_skills::SkillAccess>,
    /// The parent's long-term memory handle for this run, if active.
    long_term_memory: Option<Arc<dyn bricks_memory::LongTermMemory>>,
    /// The parent's file checkpoint handle (only inserted into shared-folder children).
    checkpoints: Option<bricks_tools::checkpoint::CheckpointsHandle>,
    /// Additional folders belonging to the parent's project.
    extra_folders: Vec<PathBuf>,
}

/// Extension carrying a project's secondary folders so sub-agents receive them too.
#[derive(Clone, Default)]
pub struct ExtraFolders(pub Vec<PathBuf>);

/// The shared spawner of the agent whose tool context this is.
#[derive(Clone)]
pub struct SpawnerHandle(pub Arc<AgentSpawner>);

/// Wraps a host [`crate::ToolLender`] under a sub-agent profile's [`ToolPolicy`].
///
/// Direct `Browser` control is exposed only to profiles that explicitly allow it
/// (`ToolPolicy::Allow`). `browser_use` is always withheld from sub-agents since
/// sub-agents never start other sub-agents.
struct ProfileFilteredLender {
    inner: Arc<dyn crate::ToolLender>,
    policy: ToolPolicy,
}

impl crate::ToolLender for ProfileFilteredLender {
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        let explicit_allow = matches!(self.policy, ToolPolicy::Allow(_));
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for t in self.inner.tools() {
            if t.name() == "browser_use" || t.name() == "Extensions" {
                continue;
            }
            if t.name() == "Browser" && !explicit_allow {
                continue;
            }
            if self.policy.allows_tool(t.name()) && seen.insert(t.name().to_string()) {
                out.push(t);
            }
        }
        out
    }

    fn mcp_instructions(&self) -> Vec<(String, String)> {
        self.inner.mcp_instructions()
    }
}

/// One per session (or embedding): shared by every delegation tool.
pub struct AgentSpawner {
    catalog: Arc<dyn ModelCatalog>,
    profiles: Arc<ProfileCatalog>,
    tools: ChildTools,
    tool_lender: Option<Arc<dyn crate::ToolLender>>,
    bricks: BricksConfig,
    settings: DelegationSettings,
    /// Where children's transcripts are stored.
    artifacts_dir: Option<PathBuf>,
    session_id: String,
    runtime: Arc<super::runtime::AgentRuntime>,
    /// Live session context captured from `main` (or installed by `Controller`)
    /// so waking an `idle` sub-agent (including by a peer or after restart)
    /// always gets the live `PolicyCell`, `JobsHandle`, MCP manager, etc.
    session_ctx: parking_lot::Mutex<Option<ParentCtx>>,
    /// One writer of transcripts at a time.
    transcripts: Arc<parking_lot::Mutex<()>>,
}

struct WeakWaker(std::sync::Weak<AgentSpawner>);

#[async_trait::async_trait]
impl super::runtime::AgentWaker for WeakWaker {
    async fn wake(
        &self,
        name: &str,
        msg: super::messagent::AgentMessage,
        origin: TurnOrigin,
    ) -> Result<(), String> {
        let Some(sp) = self.0.upgrade() else {
            return Err("the session spawner is no longer available.".into());
        };
        sp.wake_with_message(name, msg, origin).await
    }

    async fn wake_from_inbox(&self, name: &str) {
        if let Some(sp) = self.0.upgrade() {
            sp.wake_from_inbox_inner(name).await;
        }
    }

    async fn wake_for_jobs(&self, name: &str) {
        if let Some(sp) = self.0.upgrade() {
            sp.wake_for_jobs_inner(name).await;
        }
    }
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// At most `max` characters (Unicode scalar values), the ellipsis of a
/// cut text included; whether it was cut.
fn shorten(s: &str, max: usize) -> (String, bool) {
    if s.chars().count() <= max {
        (s.to_string(), false)
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        (t, true)
    }
}

fn limits_of(s: &DelegationSettings) -> super::runtime::Limits {
    super::runtime::Limits {
        max_concurrent: s.max_concurrent.max(1),
        max_queued: s.max_queued,
        admission_timeout: (s.admission_timeout_secs > 0)
            .then(|| std::time::Duration::from_secs(s.admission_timeout_secs)),
    }
}

impl AgentSpawner {
    pub fn new(
        catalog: Arc<dyn ModelCatalog>,
        profiles: Arc<ProfileCatalog>,
        tools: ChildTools,
        bricks: BricksConfig,
    ) -> Self {
        let settings = bricks.agents.clone();
        let runtime = super::runtime::AgentRuntime::new(
            limits_of(&settings),
            Arc::new(super::workspace::WorkspaceManager::new(
                None,
                Default::default(),
            )),
            None,
        );
        Self {
            catalog,
            profiles,
            tools,
            tool_lender: None,
            bricks,
            settings,
            artifacts_dir: None,
            session_id: String::new(),
            runtime,
            session_ctx: parking_lot::Mutex::new(None),
            transcripts: Arc::default(),
        }
    }

    /// Ensure the runtime's wake hook points at this spawner (weakly, so no
    /// reference cycle is formed).
    pub fn ensure_waker(self: &Arc<Self>) {
        self.runtime
            .set_waker(Arc::new(WeakWaker(Arc::downgrade(self))));
    }

    /// Store the live session context from `main` so peer-triggered or
    /// post-restart wakes inherit the current permissions, jobs, and services.
    #[allow(clippy::too_many_arguments)]
    pub fn set_session_context(
        &self,
        working_dir: PathBuf,
        permissions: Arc<dyn PermissionPolicy>,
        mcp_manager: Option<Arc<bricks_mcp::McpManager>>,
        web: Option<bricks_tools::web_runtime::WebRuntime>,
        sink: Option<SubAgentSink>,
        jobs: Option<bricks_tools::jobs::JobsHandle>,
        shell: Option<bricks_tools::shell::ShellConfig>,
        skills: Option<bricks_skills::SkillAccess>,
        long_term_memory: Option<Arc<dyn bricks_memory::LongTermMemory>>,
        checkpoints: Option<bricks_tools::checkpoint::CheckpointsHandle>,
        extra_folders: Vec<PathBuf>,
    ) {
        if let Some(j) = &jobs {
            self.runtime.set_jobs(j.clone());
        }
        *self.session_ctx.lock() = Some(ParentCtx {
            working_dir,
            permissions,
            mcp_manager,
            mcp_policy: None,
            web,
            sink,
            jobs,
            shell,
            skills,
            long_term_memory,
            checkpoints,
            extra_folders,
        });
    }

    /// Store children's transcripts, the instance manifest, worktrees,
    /// snapshots and ChangeSets under `dir` (the session's files).
    pub fn with_artifacts_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let ws = Arc::new(super::workspace::WorkspaceManager::new(
            Some(dir.join("workspaces")),
            Default::default(),
        ));
        self.runtime = super::runtime::AgentRuntime::new(
            limits_of(&self.settings),
            ws,
            Some(dir.join("manifest.json")),
        );
        self.artifacts_dir = Some(dir);
        self
    }

    pub fn with_session_id(mut self, id: impl Into<String>) -> Self {
        self.session_id = id.into();
        self
    }

    pub fn with_tool_lender(mut self, lender: Arc<dyn crate::ToolLender>) -> Self {
        self.tool_lender = Some(lender);
        self
    }

    pub fn with_tool_lender_opt(mut self, lender: Option<Arc<dyn crate::ToolLender>>) -> Self {
        self.tool_lender = lender;
        self
    }

    pub fn profiles(&self) -> &Arc<ProfileCatalog> {
        &self.profiles
    }

    pub fn settings(&self) -> &DelegationSettings {
        &self.settings
    }

    pub fn runtime(&self) -> &Arc<super::runtime::AgentRuntime> {
        &self.runtime
    }

    /// Children started by this spawner and their last state.
    pub fn instances(&self) -> Vec<(SpawnInfo, InstanceState)> {
        self.runtime
            .records()
            .into_iter()
            .map(|r| (r.info, r.state))
            .collect()
    }

    fn emit(&self, sink: &Option<SubAgentSink>, ev: SubAgentEvent) {
        if self.runtime.has_session_sink() {
            self.runtime.emit(AgentEvent::SubAgent(ev));
        } else if let Some(s) = sink {
            (s.0)(AgentEvent::SubAgent(ev));
        }
    }

    fn prepare(
        &self,
        req: &AgentSpawnRequest,
        ext: &bricks_tools::Extensions,
    ) -> Result<Prepared, SpawnError> {
        if subagent::is_blank(&req.task) {
            return Err(SpawnError::Invalid(
                "`task` is empty: give the sub-agent a precise, self-contained task.".into(),
            ));
        }
        if let Some(raw_name) = req.name.as_deref() {
            let name = validate_agent_name(raw_name).map_err(SpawnError::Invalid)?;
            if self.runtime.is_name_used(&name) {
                return Err(SpawnError::Invalid(format!(
                    "`name` `{name}` is already used in this session (names are never reused, even after kill)."
                )));
            }
        }
        let req_workspace = match req.workspace.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(s) => Some(WorkspaceMode::parse(s).map_err(SpawnError::Invalid)?),
        };
        let snapshot = self.profiles.snapshot();
        let profile = match req.profile.as_deref().map(str::trim) {
            None | Some("") => match snapshot.get("general") {
                Ok(p) => p,
                Err(e) if e.starts_with("no profile `general`") => neutral_profile(),
                Err(e) => return Err(SpawnError::Invalid(format!("{e}."))),
            },
            Some(name) => snapshot
                .get(name)
                .map_err(|e| SpawnError::Invalid(format!("{e}.")))?,
        };
        if subagent::run_token(ext).is_some_and(|t| t.is_cancelled()) {
            return Err(SpawnError::Refused("the run was cancelled.".into()));
        }
        let parent = ext.get::<ParentModel>().ok_or_else(|| {
            SpawnError::Refused("the parent's model is unknown (not started by a run).".into())
        })?;
        let resolved =
            resolve(req, &profile, &parent, &self.catalog.models()).map_err(SpawnError::Invalid)?;
        let workspace = req_workspace.unwrap_or(profile.workspace);
        let skills = self.profile_skills(&profile, ext)?;
        Ok(Prepared {
            req: req.clone(),
            profile,
            resolved,
            workspace,
            skills,
        })
    }

    /// Read and check a profile's skills with the parent's service and
    /// trust: every one usable and the whole within `skills_max_bytes`, or
    /// the launch is refused before any provider call.
    fn profile_skills(
        &self,
        profile: &AgentProfile,
        ext: &bricks_tools::Extensions,
    ) -> Result<Vec<bricks_skills::Activation>, SpawnError> {
        if profile.skills.is_empty() {
            return Ok(Vec::new());
        }
        let Some(session) = ext.get::<bricks_tools::skill_tool::SkillSession>() else {
            return Err(SpawnError::Invalid(format!(
                "profile `{}` needs skills ({}), but skills are not available to this agent.",
                profile.name,
                profile.skills.join(", ")
            )));
        };
        let mut out: Vec<bricks_skills::Activation> = Vec::new();
        for name in &profile.skills {
            let a = session
                .access
                .activate(name)
                .map_err(|e| SpawnError::Invalid(format!("profile `{}`: {e}.", profile.name)))?;
            if !out.iter().any(|o| o.same_revision(&a.source, &a.revision)) {
                out.push(a);
            }
        }
        let total: usize = out.iter().map(|a| a.body.len()).sum();
        if total > self.settings.skills_max_bytes {
            return Err(SpawnError::Invalid(format!(
                "profile `{}`: its skills total {total} bytes, over [agents] skills_max_bytes \
                 ({}); nothing is cut, so the sub-agent is not started.",
                profile.name, self.settings.skills_max_bytes
            )));
        }
        Ok(out)
    }

    /// Launch one sub-agent asynchronously and return its handle at once.
    pub async fn launch(
        self: &Arc<Self>,
        req: AgentSpawnRequest,
        ctx: &ToolContext,
    ) -> Result<SpawnInfo, SpawnError> {
        let mut handles = self.spawn_batch(vec![req], ctx).await?;
        handles
            .pop()
            .ok_or_else(|| SpawnError::Refused("no handle".into()))
    }

    /// Everything about one request that can be refused without building
    /// anything.
    pub fn check(
        &self,
        req: &AgentSpawnRequest,
        ext: &bricks_tools::Extensions,
    ) -> Result<(Arc<AgentProfile>, Resolved), SpawnError> {
        let p = self.prepare(req, ext)?;
        Ok((p.profile, p.resolved))
    }

    /// Validate the whole batch, start every child asynchronously in its own
    /// supervised task, and return their handles at once.
    pub async fn spawn_batch(
        self: &Arc<Self>,
        reqs: Vec<AgentSpawnRequest>,
        ctx: &ToolContext,
    ) -> Result<Vec<SpawnInfo>, SpawnError> {
        if reqs.is_empty() {
            return Err(SpawnError::Invalid("`missions` is empty.".into()));
        }
        let is_batch = reqs.len() > 1;
        if ctx
            .extensions
            .get::<AgentIdentity>()
            .is_some_and(|i| i.parent_id.is_some())
        {
            return Err(SpawnError::Refused(
                "sub-agents cannot start other sub-agents.".into(),
            ));
        }
        self.ensure_waker();
        let mut seen_names = std::collections::HashSet::new();
        let mut prepared = Vec::with_capacity(reqs.len());
        for (i, r) in reqs.iter().enumerate() {
            match self.prepare(r, &ctx.extensions) {
                Ok(p) => {
                    if let Some(name) = p.req.name.as_deref()
                        && !seen_names.insert(name.to_string())
                    {
                        let msg = format!("duplicate `name` `{name}` in batch.");
                        return Err(if is_batch {
                            SpawnError::Invalid(format!("missions[{i}]: {msg}"))
                        } else {
                            SpawnError::Invalid(msg)
                        });
                    }
                    prepared.push(p);
                }
                Err(e) if is_batch => {
                    return Err(match e {
                        SpawnError::Invalid(m) => {
                            SpawnError::Invalid(format!("missions[{i}]: {m}"))
                        }
                        other => other,
                    });
                }
                Err(e) => return Err(e),
            }
        }
        let parent = ctx.extensions.get::<AgentIdentity>();
        let root = parent
            .as_ref()
            .map(|p| p.root_run_id.clone())
            .unwrap_or_else(|| "detached".into());

        let workspaces: Vec<WorkspaceMode> = prepared.iter().map(|p| p.workspace).collect();
        // One capture of the parent's state for every isolated child.
        let snapshot = if workspaces.contains(&WorkspaceMode::Share) {
            Some(
                self.runtime
                    .workspaces
                    .snapshot(&ctx.working_dir)
                    .await
                    .map(Arc::new),
            )
        } else {
            None
        };
        if let Some(Err(e)) = &snapshot {
            return Err(SpawnError::Refused(format!(
                "{e}. Sub-agents with `workspace: \"share\"` run in their own git worktree; \
                 here, pass `workspace: \"inherit\"` to let them work in this folder."
            )));
        }

        let pctx = parent_ctx(ctx);
        if let Some(j) = &pctx.jobs {
            self.runtime.set_jobs(j.clone());
        }
        *self.session_ctx.lock() = Some(pctx.clone());
        let sink = pctx.sink.clone();
        let call_id = ctx
            .extensions
            .get::<bricks_tools::CurrentToolCall>()
            .map(|c| c.0.clone());

        let mut handles_info = Vec::new();
        let mut ids: Vec<String> = Vec::new();
        for (i, (p, ws)) in prepared.into_iter().zip(workspaces).enumerate() {
            let agent_id = match self
                .runtime
                .allocate_name(&p.profile.name, p.req.name.as_deref())
            {
                Ok(id) => id,
                Err(e) => {
                    for id in &ids {
                        self.runtime
                            .stop(id, Some("batch allocation failed".into()));
                    }
                    return Err(SpawnError::Invalid(e));
                }
            };
            let reasoning = (p.resolved.reasoning.applied != "(none)")
                .then(|| p.resolved.reasoning.applied.clone());
            let info = SpawnInfo {
                agent_id: agent_id.clone(),
                parent_id: parent.as_ref().map(|x| x.agent_id.clone()),
                root_run_id: root.clone(),
                tool_call_id: call_id.clone(),
                profile: p.profile.name.clone(),
                profile_source: p.profile.source.label.clone(),
                profile_revision: p.profile.source.revision.clone(),
                model: p.resolved.model.clone(),
                reasoning: p.resolved.reasoning.clone(),
                workspace: ctx.working_dir.display().to_string(),
                isolation: match ws {
                    WorkspaceMode::Share => "worktree".into(),
                    WorkspaceMode::Inherit => "shared".into(),
                },
                task: shorten(p.req.task.trim(), 4_000).0,
                created_at: now_rfc3339(),
                batch_index: is_batch.then_some(i),
                background: true,
                branch: None,
                skills: Vec::new(),
            };
            let cancel = self.runtime.session_token.child_token();
            self.runtime
                .register(info.clone(), cancel.clone(), TurnOrigin::Main);
            self.runtime.update_launch(
                &info,
                Some(LaunchRecord {
                    task: p.req.task.trim().to_string(),
                    profile: p.profile.name.clone(),
                    profile_revision: p.profile.source.revision.clone(),
                    reasoning: reasoning.clone(),
                    tools: self
                        .build_child_tools(&p.profile)
                        .iter()
                        .map(|t| t.name().to_string())
                        .collect(),
                    isolation: info.isolation.clone(),
                }),
            );
            self.emit(&sink, SubAgentEvent::Spawned(Box::new(info.clone())));
            let this = Arc::clone(self);
            let snap = snapshot.clone();
            let pc = pctx.clone();
            let child_info = info.clone();
            let handle = tokio::spawn(async move {
                let _ = this
                    .run_one(
                        p,
                        child_info,
                        ws,
                        reasoning,
                        snap,
                        pc,
                        cancel,
                        ChildStart {
                            execution: 1,
                            history: None,
                            worktree: None,
                            initial_messages: Vec::new(),
                        },
                    )
                    .await;
            });
            self.runtime.attach_task(&agent_id, handle);
            ids.push(agent_id);
            handles_info.push(info);
        }

        Ok(handles_info)
    }

    /// Validate that an `idle` sub-agent can be woken with its launch profile,
    /// required tools, skills, transcript, and worktree. Returns a clear error
    /// to the sender if anything required is missing.
    async fn prepare_wake(
        self: &Arc<Self>,
        id: &str,
        rec: &super::runtime::InstanceRecord,
        pc: &ParentCtx,
    ) -> Result<
        (
            Prepared,
            WorkspaceMode,
            Option<(PathBuf, Option<String>)>,
            Option<Result<Arc<super::workspace::Snapshot>, super::workspace::WsError>>,
            Option<Vec<bricks_types::Message>>,
            Option<String>,
        ),
        String,
    > {
        let Some(launch) = rec.launch.clone() else {
            return Err(format!(
                "`{id}` has no recorded launch configuration and cannot be woken."
            ));
        };
        let profile = if launch.profile == neutral_profile().name
            && launch.profile_revision == neutral_profile().source.revision
        {
            neutral_profile()
        } else {
            self.profiles
                .snapshot()
                .get(&launch.profile)
                .map_err(|e| format!("`{id}` cannot be woken: {e}."))?
        };
        // Every tool from launch must still exist (never change silently).
        let child_tools = self.build_child_tools(&profile);
        let available: Vec<String> = child_tools.iter().map(|t| t.name().to_string()).collect();
        if let Some(missing) = launch.tools.iter().find(|t| !available.contains(t)) {
            return Err(format!(
                "`{id}` cannot be woken: required tool `{missing}` is no longer available."
            ));
        }
        // Validate skills using live skill session when profile requires them.
        let skills = if profile.skills.is_empty() {
            Vec::new()
        } else {
            let Some(access) = &pc.skills else {
                return Err(format!(
                    "`{id}` cannot be woken: profile `{}` requires skills ({}), which are not available.",
                    profile.name,
                    profile.skills.join(", ")
                ));
            };
            let mut out: Vec<bricks_skills::Activation> = Vec::new();
            for name in &profile.skills {
                let a = access.activate(name).map_err(|e| {
                    format!("`{id}` cannot be woken: profile `{}`: {e}.", profile.name)
                })?;
                if !out.iter().any(|o| o.same_revision(&a.source, &a.revision)) {
                    out.push(a);
                }
            }
            let total: usize = out.iter().map(|a| a.body.len()).sum();
            if total > self.settings.skills_max_bytes {
                return Err(format!(
                    "`{id}` cannot be woken: profile `{}` skills total {total} bytes, over limit ({}).",
                    profile.name, self.settings.skills_max_bytes
                ));
            }
            out
        };
        // Stopped, failed or lost before its first turn was stored: it starts
        // its mission, with the message that wakes it.
        let ran = rec.result.as_ref().is_some_and(|r| r.transcript.is_some());
        let history = self
            .stored_history(id)
            .and_then(|h| match h {
                None if ran => Err(format!("the transcript of `{id}` is missing")),
                h => Ok(h),
            })
            .map_err(|e| format!("`{id}` cannot be woken: {e}."))?;
        let ws = if launch.isolation == "worktree" {
            WorkspaceMode::Share
        } else {
            WorkspaceMode::Inherit
        };
        let worktree = match (ws, self.runtime.workspaces.worktree(id)) {
            (WorkspaceMode::Share, Some(w)) if w.state == "active" && w.cwd.is_dir() => {
                Some((w.cwd.clone(), Some(w.base_ref.clone())))
            }
            _ => None,
        };
        let snapshot = if ws == WorkspaceMode::Share && worktree.is_none() {
            Some(
                self.runtime
                    .workspaces
                    .snapshot(&pc.working_dir)
                    .await
                    .map(Arc::new),
            )
        } else {
            None
        };
        let resolved = Resolved {
            model: rec.info.model.clone(),
            reasoning: rec.info.reasoning.clone(),
            warnings: Vec::new(),
        };
        let prepared = Prepared {
            req: AgentSpawnRequest {
                task: if history.is_some() {
                    String::new()
                } else {
                    launch.task
                },
                ..Default::default()
            },
            profile,
            resolved,
            workspace: ws,
            skills,
        };
        Ok((prepared, ws, worktree, snapshot, history, launch.reasoning))
    }

    /// Wake an `idle` sub-agent (or coalesce into an in-flight wake / running
    /// turn) with `msg` and `origin`. Returns a clear error if `id` is killed
    /// or its launch profile/tools/transcript are unavailable.
    pub async fn wake_with_message(
        self: &Arc<Self>,
        id: &str,
        msg: super::messagent::AgentMessage,
        origin: TurnOrigin,
    ) -> Result<(), String> {
        let claim = self
            .runtime
            .claim_wake(id, msg, origin)
            .map_err(|e| e.describe(id))?;
        let Some(claim) = claim else {
            // Delivered to running turn or coalesced into an in-flight wake!
            return Ok(());
        };
        self.execute_wake_claim(claim).await
    }

    /// Drain messages left in `agent_inbox[id]` (e.g. arrived right during
    /// teardown) or finished background jobs awaiting delivery, and start a
    /// follow-up turn.
    async fn wake_from_inbox_inner(self: &Arc<Self>, id: &str) {
        if let Some(claim) = self
            .runtime
            .claim_wake_from_inbox(id)
            .or_else(|| self.runtime.claim_wake_for_jobs(id))
        {
            let _ = self.execute_wake_claim(claim).await;
        }
    }

    /// Wake `id` when one of its background jobs finished while it was `idle`
    /// after a completed turn.
    async fn wake_for_jobs_inner(self: &Arc<Self>, id: &str) {
        if let Some(claim) = self.runtime.claim_wake_for_jobs(id) {
            let _ = self.execute_wake_claim(claim).await;
        }
    }

    async fn execute_wake_claim(
        self: &Arc<Self>,
        mut claim: super::runtime::WakeClaim,
    ) -> Result<(), String> {
        let id = claim.id.clone();
        let Some(rec) = self.runtime.record(&id) else {
            self.runtime.abort_wake(&mut claim);
            return Err(format!("no sub-agent `{id}` in this team"));
        };
        if rec.state == InstanceState::Killed {
            self.runtime.abort_wake(&mut claim);
            return Err(format!("`{id}` is killed and cannot receive messages"));
        }
        let Some(pc) = self.session_ctx.lock().clone() else {
            self.runtime.abort_wake(&mut claim);
            return Err(format!(
                "`{id}` cannot be woken: no live session context is available."
            ));
        };
        let (prepared, ws, worktree, snapshot, history, reasoning) =
            match self.prepare_wake(&id, &rec, &pc).await {
                Ok(ok) => ok,
                Err(e) => {
                    self.runtime.abort_wake(&mut claim);
                    return Err(e);
                }
            };
        let start = match self.runtime.commit_wake(&mut claim) {
            Ok(s) => s,
            Err(e) => {
                self.runtime.abort_wake(&mut claim);
                return Err(e.describe(&id));
            }
        };
        let info = rec.info;
        let this = Arc::clone(self);
        let child_start = ChildStart {
            execution: start.execution,
            history,
            worktree,
            initial_messages: start.messages,
        };
        let cancel = start.cancel;
        let handle = tokio::spawn(async move {
            let _ = this
                .run_one(
                    prepared,
                    info,
                    ws,
                    reasoning,
                    snapshot,
                    pc,
                    cancel,
                    child_start,
                )
                .await;
        });
        self.runtime.attach_task(&id, handle);
        Ok(())
    }

    /// One child, from its workspace to its terminal state.
    #[allow(clippy::too_many_arguments)]
    async fn run_one(
        self: Arc<Self>,
        p: Prepared,
        mut info: SpawnInfo,
        ws: WorkspaceMode,
        reasoning: Option<String>,
        snapshot: Option<Result<Arc<super::workspace::Snapshot>, super::workspace::WsError>>,
        pc: ParentCtx,
        cancel: CancellationToken,
        start: ChildStart,
    ) -> AgentResult {
        let started = Instant::now();
        let id = info.agent_id.clone();
        let sink = pc.sink.clone();
        let execution = start.execution;
        let fail = |this: &Arc<Self>,
                    info: &SpawnInfo,
                    outcome: LastOutcome,
                    err: String|
         -> AgentResult {
            let mut r = this.finish_without_run(
                info,
                &p.resolved,
                outcome.as_str(),
                Some(err.clone()),
                started,
            );
            r.execution = execution;
            let more = this
                .runtime
                .finish_turn(&info.agent_id, r.clone(), outcome, Some(err));
            if more && let Some(waker) = this.runtime.waker() {
                let wake_id = info.agent_id.clone();
                tokio::spawn(async move {
                    waker.wake_from_inbox(&wake_id).await;
                });
            }
            r
        };

        // Workspace: a woken child keeps its worktree when it still exists.
        let mut cwd = pc.working_dir.clone();
        if let Some((dir, branch)) = &start.worktree {
            cwd = dir.clone();
            info.branch = branch.clone();
            info.workspace = dir.display().to_string();
        } else if ws == WorkspaceMode::Share {
            self.runtime
                .set_running_reason(&id, Some("preparing its worktree".into()));
            let snap = match snapshot {
                Some(Ok(s)) => s,
                Some(Err(e)) => return fail(&self, &info, LastOutcome::Failed, e.to_string()),
                None => return fail(&self, &info, LastOutcome::Failed, "no snapshot".into()),
            };
            match self.runtime.workspaces.create(&snap, &id).await {
                Ok(wt) => {
                    cwd = wt.cwd.clone();
                    info.branch = Some(wt.base_ref.clone());
                    info.workspace = wt.cwd.display().to_string();
                }
                Err(e) => return fail(&self, &info, LastOutcome::Failed, e.to_string()),
            }
        }
        if cancel.is_cancelled() {
            return self
                .close_isolated(
                    fail(
                        &self,
                        &info,
                        LastOutcome::Interrupted,
                        "cancelled before starting".into(),
                    ),
                    ws,
                )
                .await;
        }

        // Provider, once everything else is ready.
        let provider = match self
            .catalog
            .build(&p.resolved.model.applied, reasoning.as_deref())
        {
            Ok(pr) => pr,
            Err(e) => {
                return self
                    .close_isolated(fail(&self, &info, LastOutcome::Failed, e), ws)
                    .await;
            }
        };

        // A slot (waiting while `running` when none is free). Held only for
        // the duration of this turn; dropped BEFORE transitioning to `idle`.
        let id2 = id.clone();
        let rt2 = Arc::clone(&self.runtime);
        let permit = match self
            .runtime
            .scheduler
            .acquire(&cancel, move || {
                rt2.set_running_reason(
                    &id2,
                    Some("waiting for a free slot ([agents] max_concurrent)".into()),
                );
            })
            .await
        {
            Ok(p) => p,
            Err(super::runtime::AdmissionError::Cancelled) => {
                return self
                    .close_isolated(
                        fail(
                            &self,
                            &info,
                            LastOutcome::Interrupted,
                            "cancelled while waiting for a slot".into(),
                        ),
                        ws,
                    )
                    .await;
            }
            Err(e) => {
                return self
                    .close_isolated(fail(&self, &info, LastOutcome::Failed, e.to_string()), ws)
                    .await;
            }
        };

        self.runtime.set_running_reason(&id, None);

        let (child, skills) = match self
            .build_child(
                &info,
                &p.profile,
                &p.skills,
                &p.resolved,
                reasoning,
                provider,
                &pc,
                &cwd,
                &cancel,
                start.history.clone(),
            )
            .await
        {
            Ok(c) => c,
            Err(e) => {
                drop(permit);
                return self
                    .close_isolated(fail(&self, &info, LastOutcome::Failed, e), ws)
                    .await;
            }
        };
        for l in &skills {
            self.emit(
                &sink,
                SubAgentEvent::SkillActivated {
                    agent_id: info.agent_id.clone(),
                    name: l.name.clone(),
                    source: l.source.clone().unwrap_or_default(),
                    revision: l.revision.clone().unwrap_or_default(),
                    origin: "profile".into(),
                },
            );
        }
        info.skills = skills;
        // What `list` and `inspect` read: the real workspace, branch, skills.
        self.runtime.update_launch(&info, None);

        let prompt = p.req.task.trim().to_string();
        let mut r = self
            .run_child(
                child,
                prompt,
                &start.initial_messages,
                &info,
                &p.resolved,
                sink.clone(),
                started,
                execution,
            )
            .await;
        r.skills = info.skills.clone();
        r.execution = execution;
        // Release execution slot BEFORE transitioning to `idle`.
        drop(permit);

        // Living worktree: stays alive until `kill`; report changed files
        // since the current starting point ref.
        if ws == WorkspaceMode::Share {
            match self.runtime.workspaces.changed_files(&id).await {
                Ok(files) => {
                    r.files_changed = files.into_iter().map(|f| f.path).collect();
                }
                Err(e) => r
                    .warnings
                    .push(format!("changes of {id} could not be listed: {e}")),
            }
        }
        let outcome = match r.status.as_str() {
            "completed" => LastOutcome::Completed,
            "incomplete" => LastOutcome::Incomplete,
            "cancelled" | "interrupted" => LastOutcome::Interrupted,
            _ => LastOutcome::Failed,
        };
        let more_inbox = self
            .runtime
            .finish_turn(&id, r.clone(), outcome, r.error.clone());
        if more_inbox && let Some(waker) = self.runtime.waker() {
            let wake_id = id.clone();
            tokio::spawn(async move {
                waker.wake_from_inbox(&wake_id).await;
            });
        }
        r
    }

    /// Living worktrees stay alive until `kill`.
    async fn close_isolated(&self, r: AgentResult, _ws: WorkspaceMode) -> AgentResult {
        r
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_child(
        &self,
        child: Arc<Agent>,
        prompt: String,
        initial_messages: &[super::messagent::AgentMessage],
        info: &SpawnInfo,
        resolved: &Resolved,
        sink: Option<SubAgentSink>,
        started: Instant,
        execution: u32,
    ) -> AgentResult {
        let agent_id = info.agent_id.clone();
        let (tx, rx) = tokio::sync::mpsc::channel::<AgentEvent>(256);
        // Writes of a child in the session's workspace are changes of that
        // workspace; a worktree's count only once applied (its ChangeSet).
        let shared = info.isolation == "shared";
        let forward = tokio::spawn(forward_child_events(
            rx,
            agent_id.clone(),
            shared,
            Arc::clone(&self.runtime),
            sink.clone(),
            self.turn_saver(&agent_id, &child),
        ));
        let input = (!prompt.is_empty()).then(|| crate::UserInput::text(prompt));
        // Its message queue, reachable by its name while it runs:
        // Messagent delivers there, at the next model request (never between
        // a tool call and its result).
        let run_cancel = child.begin_run();
        let controls = Arc::new(crate::events::StreamControls::new(run_cancel.clone()));
        for msg in initial_messages {
            let _ = controls.try_inject_agent_message(msg.clone(), false);
        }
        self.runtime
            .set_controls(&agent_id, execution, Some(Arc::clone(&controls)));
        let policy = Arc::clone(&child.permission_policy);
        let result = crate::runner::run_prepared_controlled(
            &child,
            input.as_ref(),
            tx,
            run_cancel,
            Some(Arc::clone(&controls)),
            policy,
        )
        .await;
        controls.finish();
        self.runtime.set_controls(&agent_id, execution, None);
        let partial = subagent::partial_text(&child);
        // What it spent, also when it failed or was cancelled.
        let spent = child.usage();
        let transcript = self
            .artifacts_dir
            .as_deref()
            .and_then(|dir| store_transcript(dir, &self.transcripts, &agent_id, &child));
        // NOTE: Do NOT stop background jobs here! `stop` leaves background jobs
        // running; only `AgentRuntime::kill` stops jobs owned by this sub-agent.
        child.close().await;
        drop(child);
        let files = forward.await.unwrap_or_default();
        self.result_of(
            info,
            resolved,
            result,
            (partial, spent),
            files,
            transcript,
            started,
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn build_child(
        self: &Arc<Self>,
        info: &SpawnInfo,
        profile: &AgentProfile,
        preload: &[bricks_skills::Activation],
        resolved: &Resolved,
        reasoning: Option<String>,
        provider: Box<dyn bricks_provider::Provider>,
        pc: &ParentCtx,
        cwd: &Path,
        cancel: &CancellationToken,
        history: Option<Vec<bricks_types::Message>>,
    ) -> Result<(Arc<Agent>, Vec<SkillLoad>), String> {
        // The parent's tools (rebuilt) and delegation tools of this runtime.
        let tools = self.build_child_tools(profile);
        let (memory_access, child_memory) =
            self.resolve_child_memory(profile, pc.long_term_memory.as_ref());
        let parent_memory_paths = pc
            .long_term_memory
            .as_ref()
            .map(|m| m.paths())
            .unwrap_or_default();
        let ext = subagent::child_extensions();
        // Services: the web context. The shell is the child's.
        if let Some(w) = &pc.web {
            ext.insert(w.clone());
        }
        if let Some(c) = &pc.shell {
            ext.insert(c.clone());
        }
        if !self.session_id.is_empty() {
            ext.insert(ConversationId(self.session_id.clone()));
        }
        ext.insert(AgentIdentity {
            agent_id: info.agent_id.clone(),
            parent_id: info.parent_id.clone(),
            root_run_id: info.root_run_id.clone(),
        });
        if let Some(j) = &pc.jobs {
            ext.insert(j.clone());
        }
        ext.insert(super::runtime::RuntimeHandle(Arc::clone(&self.runtime)));
        // Shared-folder sub-agents share the parent's checkpoints; worktree
        // sub-agents must never record until applied.
        if same_dir(cwd, &pc.working_dir)
            && let Some(cp) = &pc.checkpoints
        {
            ext.insert(cp.clone());
        }
        if !pc.extra_folders.is_empty() {
            ext.insert(ExtraFolders(pc.extra_folders.clone()));
        }
        // The profile's skills, as validated before the launch: whole, in
        // the system prompt (where compaction never removes them).
        // Assembled for each of its requests, from its own tools, model,
        // directory and plan.
        let mut prompt = child_prompt_options_with_extras(profile, cwd, &pc.extra_folders);
        prompt.has_memory = child_memory.is_some();
        let mut skills = Vec::new();
        let mut preloaded = Vec::new();
        for a in preload {
            let id = bricks_skills::Ledger::new_id();
            let section = prompt.profile_section.get_or_insert_with(String::new);
            if !section.is_empty() {
                section.push_str("\n\n");
            }
            section.push_str(&bricks_skills::render_activation(a, &id, Some(cwd)));
            skills.push(SkillLoad {
                name: a.name.clone(),
                state: "loaded".into(),
                source: Some(a.source.clone()),
                revision: Some(a.revision.clone()),
                bytes: a.body.len(),
            });
            preloaded.push((id, a.clone()));
        }
        let mut b = Agent::builder()
            .provider_boxed(provider)
            .tools(tools)
            .model(resolved.model.applied.clone())
            .permission_engine_arc(Arc::new(ChildPolicy {
                inner: Arc::clone(&pc.permissions),
                agent_id: info.agent_id.clone(),
                profile_name: profile.name.clone(),
                permissions: profile.permissions,
            }))
            .working_dir(cwd)
            .bricks_config(self.bricks.clone())
            .extensions(ext)
            .system_prompt_options(prompt)
            .capture_memory(false)
            .memory_access(memory_access)
            .protected_memory_paths(parent_memory_paths)
            .cancel_token(cancel.child_token());
        if let Some(ltm) = child_memory {
            b = b.long_term_memory(ltm);
        }
        if let Some(r) = reasoning {
            b = b.reasoning_profile(r);
        }
        // `[agent] max_tokens` applies to the sub-agents too; without it,
        // each one writes up to its own model's declared output limit.
        if let Some(t) = self.bricks.agent.max_tokens {
            b = b.max_tokens(t);
        }
        // A resumed child continues its own conversation: past tool calls
        // stay results, nothing is run again.
        if let Some(h) = history {
            b = b.with_messages(h);
        }
        if let Some(access) = &pc.skills {
            b = b.skills(access.clone()).preloaded_skills(preloaded);
        }
        if let Some(lender) = &self.tool_lender {
            b = b.tool_lender(Arc::new(ProfileFilteredLender {
                inner: Arc::clone(lender),
                policy: profile.tools.clone(),
            }));
        }
        if let Some(mcp_policy) = &pc.mcp_policy {
            if let Some(trusted) = &mcp_policy.trusted {
                b = b.trusted_mcp_servers(trusted.clone());
            }
            b = b.mcp_defer_threshold_bytes(mcp_policy.defer_threshold_bytes);
        }
        let agent = Arc::new(
            b.build()
                .map_err(|e| format!("cannot build the sub-agent: {e}"))?,
        );
        if let Some(m) = &pc.mcp_manager {
            agent.adopt_mcp(Arc::clone(m)).await;
        }
        Ok((agent, skills))
    }

    /// Stores the child's conversation after each of its responses, so a crash
    /// of Bricks loses the current step at most.
    fn turn_saver(&self, id: &str, child: &Arc<Agent>) -> impl Fn() + Send + 'static {
        let (dir, lock) = (self.artifacts_dir.clone(), Arc::clone(&self.transcripts));
        let (id, child) = (id.to_string(), Arc::downgrade(child));
        move || {
            if let (Some(dir), Some(child)) = (&dir, child.upgrade()) {
                store_transcript(dir, &lock, &id, &child);
            }
        }
    }

    /// The history a wake continues; `None` when no turn was stored. Tool calls
    /// a crash left without a result are answered as interrupted.
    fn stored_history(&self, id: &str) -> Result<Option<Vec<bricks_types::Message>>, String> {
        let dir = self
            .artifacts_dir
            .as_ref()
            .ok_or("this session keeps no sub-agent transcripts")?;
        let text = match std::fs::read(dir.join(format!("{id}.json"))) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("the transcript of `{id}` cannot be read: {e}")),
        };
        let mut history: Vec<bricks_types::Message> = serde_json::from_slice(&text)
            .map_err(|e| format!("the transcript of `{id}` is unreadable: {e}"))?;
        history.extend(crate::runner::interrupted_results(
            &history,
            "interrupted by the end of Bricks",
        ));
        Ok(Some(history))
    }

    fn finish_without_run(
        &self,
        info: &SpawnInfo,
        resolved: &Resolved,
        status: &str,
        error: Option<String>,
        started: Instant,
    ) -> AgentResult {
        let mut r = AgentResult::lost(info);
        r.status = status.into();
        r.error = error;
        r.warnings = resolved.warnings.clone();
        r.duration_ms = started.elapsed().as_millis() as u64;
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn result_of(
        &self,
        info: &SpawnInfo,
        resolved: &Resolved,
        result: bricks_types::Result<AgentOutput>,
        (partial, spent): (String, Usage),
        files: Vec<String>,
        transcript: Option<String>,
        started: Instant,
    ) -> AgentResult {
        let status = subagent::status_of(&result);
        let (text, termination, turns, tool_calls, usage, commands) = match &result {
            Ok(out) => (
                out.text().to_string(),
                Some(out.termination.clone()),
                out.turns,
                out.tool_calls.len(),
                out.usage.clone(),
                commands_of(out),
            ),
            Err(_) => (partial, None, 0, 0, spent, Vec::new()),
        };
        let (summary, truncated) = shorten(text.trim(), self.settings.summary_chars);
        let error = match &status {
            subagent::ChildStatus::Failed(e) => Some(e.clone()),
            subagent::ChildStatus::Incomplete(t) => Some(t.describe()),
            _ => None,
        };
        AgentResult {
            agent_id: info.agent_id.clone(),
            profile: info.profile.clone(),
            status: status.label().into(),
            termination,
            error,
            summary,
            summary_truncated: truncated,
            files_changed: files,
            commands,
            warnings: resolved.warnings.clone(),
            turns,
            tool_calls,
            usage,
            duration_ms: started.elapsed().as_millis() as u64,
            model: resolved.model.applied.clone(),
            reasoning: (resolved.reasoning.applied != "(none)")
                .then(|| resolved.reasoning.applied.clone()),
            workspace: info.workspace.clone(),
            transcript,
            branch: info.branch.clone(),
            skills: info.skills.clone(),
            execution: 1,
        }
    }
}

/// A skill named by a profile, as loaded for a child.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillLoad {
    pub name: String,
    /// `loaded` (a profile's skills are loaded whole, or the launch is
    /// refused; older records may say `truncated`, `missing`, `invalid` or
    /// `skipped`).
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    pub bytes: usize,
}

fn commands_of(out: &AgentOutput) -> Vec<CommandRun> {
    out.tool_calls
        .iter()
        .filter(|c| {
            matches!(c.name.as_str(), "Bash" | "PowerShell")
                && c.input
                    .get("action")
                    .and_then(|v| v.as_str())
                    .is_none_or(|a| a == "run")
        })
        .map(|c| CommandRun {
            tool: c.name.clone(),
            command: shorten(c.input["command"].as_str().unwrap_or(""), 200).0,
            is_error: c.is_error,
            duration_ms: c.duration.as_millis() as u64,
        })
        .take(50)
        .collect()
}

/// A fresh child's prompt, assembled for each of its requests: the Bricks
/// foundation with the guidance its own announced tools decide, the
/// sub-agent role, then the profile's instructions (stable); its own date,
/// environment, model and plan after the boundary. Never in the history,
/// so no compaction removes it.
pub fn child_prompt_options(
    profile: &AgentProfile,
    wd: &Path,
) -> crate::system_prompt::SystemPromptOptions {
    child_prompt_options_with_extras(profile, wd, &[])
}

pub fn child_prompt_options_with_extras(
    profile: &AgentProfile,
    wd: &Path,
    extra_folders: &[PathBuf],
) -> crate::system_prompt::SystemPromptOptions {
    crate::system_prompt::SystemPromptOptions {
        prefix: Some(crate::system_prompt::SystemPromptPrefix::SubAgent),
        is_non_interactive: true,
        working_directory: Some(wd.display().to_string()),
        additional_directories: extra_folders
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
        has_auto_compact: true,
        profile_section: (!subagent::is_blank(&profile.instructions)).then(|| {
            format!(
                "## Profile `{}` ({})\n\n{}",
                profile.name,
                profile.source.label,
                profile.instructions.trim()
            )
        }),
        ..Default::default()
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// [`child_prompt_options`] as text, for a child announcing `tools`, without
/// a request context.
pub fn child_system_prompt(profile: &AgentProfile, tools: &[String], wd: &Path) -> String {
    crate::system_prompt::build_system_prompt(&crate::system_prompt::SystemPromptOptions {
        tools_available: tools.to_vec(),
        ..child_prompt_options(profile, wd)
    })
}

/// The text returned to the parent: compact, never the child's transcript.
pub fn render_result(r: &AgentResult) -> String {
    let mut out = format!(
        "Sub-agent {} ({}, model {}{}) — {} in {}, {} turn(s), {} tool call(s)",
        r.agent_id,
        r.profile,
        r.model,
        r.reasoning
            .as_deref()
            .map(|x| format!(", reasoning {x}"))
            .unwrap_or_default(),
        r.status,
        bricks_types::duration::display_ms_u64(r.duration_ms),
        r.turns,
        r.tool_calls
    );
    if let Some(e) = &r.error {
        out.push_str(&format!("\nReason: {e}"));
    }
    if r.summary.is_empty() {
        out.push_str("\n(no answer)");
    } else {
        out.push_str(&format!(
            "\n\n{}{}",
            r.summary,
            match (r.summary_truncated, r.transcript.is_some()) {
                (true, true) => "\n[answer shortened; the full transcript is referenced below]",
                (true, false) => "\n[answer shortened]",
                _ => "",
            }
        ));
    }
    if !r.files_changed.is_empty() {
        out.push_str(&format!(
            "\n\nFiles changed: {}",
            r.files_changed.join(", ")
        ));
    }
    if !r.commands.is_empty() {
        let cmds: Vec<String> = r
            .commands
            .iter()
            .map(|c| {
                format!(
                    "`{}` ({}, {})",
                    c.command,
                    if c.is_error { "failed" } else { "ok" },
                    bricks_types::duration::display_ms_u64(c.duration_ms)
                )
            })
            .collect();
        out.push_str(&format!("\nCommands run: {}", cmds.join("; ")));
    }
    for w in &r.warnings {
        out.push_str(&format!("\nWarning: {w}"));
    }
    if let Some(t) = &r.transcript {
        out.push_str(&format!("\nTranscript: {t}"));
    }
    out
}

impl AgentSpawner {
    fn resolve_child_memory(
        &self,
        profile: &AgentProfile,
        parent_memory: Option<&Arc<dyn bricks_memory::LongTermMemory>>,
    ) -> (
        super::profile::MemoryAccess,
        Option<Arc<dyn bricks_memory::LongTermMemory>>,
    ) {
        let access = profile
            .memory
            .unwrap_or(if self.bricks.agents.subagent_memory_write {
                super::profile::MemoryAccess::ReadWrite
            } else {
                super::profile::MemoryAccess::ReadOnly
            });
        let memory = match access {
            super::profile::MemoryAccess::Off => None,
            super::profile::MemoryAccess::ReadOnly | super::profile::MemoryAccess::ReadWrite => {
                parent_memory.cloned()
            }
        };
        (access, memory)
    }

    fn build_child_tools(
        self: &Arc<Self>,
        profile: &AgentProfile,
    ) -> Vec<Box<dyn bricks_tools::Tool>> {
        let mut tools = subagent::child_tools((self.tools)(), &[]);
        if profile.allows_tool("Messagent") && !tools.iter().any(|t| t.name() == "Messagent") {
            tools.push(Box::new(super::messagent::MessagentTool));
        }
        tools.retain(|t| profile.allows_tool(t.name()));
        tools
    }
}

/// The child's conversation as it continues (`<id>.json`, the active history a
/// wake starts from) and complete (`<id>.history.json`, the raw history, never
/// shortened). Each file is written atomically, one writer at a time.
fn store_transcript(
    dir: &Path,
    lock: &parking_lot::Mutex<()>,
    id: &str,
    child: &Agent,
) -> Option<String> {
    let _one_writer = lock.lock();
    std::fs::create_dir_all(dir).ok()?;
    let write = |name: String, body: Vec<u8>| -> Option<()> {
        let path = dir.join(&name);
        let tmp = dir.join(format!("{name}.tmp"));
        std::fs::write(&tmp, body).ok()?;
        std::fs::rename(&tmp, &path).ok()
    };
    write(
        format!("{id}.history.json"),
        serde_json::to_vec_pretty(&child.raw_history()).ok()?,
    );
    write(
        format!("{id}.json"),
        serde_json::to_vec_pretty(&child.messages()).ok()?,
    )?;
    Some(dir.join(format!("{id}.json")).display().to_string())
}

/// Forward a child agent's stream events as `SubAgentEvent`s immediately.
/// `turn_done` is called after each response of the model.
async fn forward_child_events(
    mut rx: tokio::sync::mpsc::Receiver<AgentEvent>,
    agent_id: String,
    shared: bool,
    rt: Arc<super::runtime::AgentRuntime>,
    sink: Option<SubAgentSink>,
    turn_done: impl Fn(),
) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    let send = |e: SubAgentEvent| {
        if rt.has_session_sink() {
            rt.emit(AgentEvent::SubAgent(e));
        } else if let Some(s) = &sink {
            (s.0)(AgentEvent::SubAgent(e));
        }
    };
    while let Some(ev) = rx.recv().await {
        let out = match ev {
            AgentEvent::TurnComplete { .. } => {
                turn_done();
                None
            }
            AgentEvent::AgentMessage { sender, text, .. } if sender != "user" => {
                Some(SubAgentEvent::Message {
                    agent_id: agent_id.clone(),
                    sender,
                    text,
                })
            }
            AgentEvent::TextDelta(text) => Some(SubAgentEvent::TextDelta {
                agent_id: agent_id.clone(),
                text,
            }),
            AgentEvent::ThinkingDelta(text) => Some(SubAgentEvent::ThinkingDelta {
                agent_id: agent_id.clone(),
                text,
            }),
            AgentEvent::FocusUpdated { focus, .. } => Some(SubAgentEvent::FocusUpdated {
                agent_id: agent_id.clone(),
                focus,
            }),
            AgentEvent::StreamRetry {
                attempt,
                max,
                reason,
                delay_ms,
            } => Some(SubAgentEvent::StreamRetry {
                agent_id: agent_id.clone(),
                attempt,
                max,
                reason,
                delay_ms,
            }),
            AgentEvent::ToolStart { name, id, input } => {
                rt.record_last_action(&agent_id, format!("{name}..."));
                Some(SubAgentEvent::ToolStarted {
                    agent_id: agent_id.clone(),
                    tool_call_id: id,
                    name,
                    input,
                })
            }
            AgentEvent::ToolEnd {
                name,
                id,
                result,
                is_error,
                duration,
                executed,
                status,
                ..
            } => {
                let (output, output_truncated) =
                    crate::control::cap_text(&result, crate::control::MAX_SUBAGENT_OUTPUT_BYTES);
                Some(SubAgentEvent::ToolFinished {
                    agent_id: agent_id.clone(),
                    tool_call_id: id,
                    name,
                    is_error,
                    duration_ms: duration.as_millis() as u64,
                    executed: Some(executed),
                    status: Some(crate::control::tool_status_name(status).into()),
                    output: Some(output),
                    output_truncated,
                })
            }
            AgentEvent::SkillActivated {
                name,
                source,
                revision,
                origin,
                ..
            } => Some(SubAgentEvent::SkillActivated {
                agent_id: agent_id.clone(),
                name,
                source,
                revision,
                origin,
            }),
            AgentEvent::SkillNotActivated { name, reason, .. } => {
                Some(SubAgentEvent::SkillNotActivated {
                    agent_id: agent_id.clone(),
                    name,
                    reason,
                })
            }
            AgentEvent::EditApplied {
                tool_call_id,
                tool,
                files: f,
            } => {
                for w in &f {
                    if !files.contains(&w.path) {
                        files.push(w.path.clone());
                    }
                }
                shared.then(|| SubAgentEvent::EditApplied {
                    agent_id: agent_id.clone(),
                    tool_call_id,
                    tool,
                    files: f
                        .iter()
                        .map(crate::control::WrittenFile::from_change)
                        .collect(),
                })
            }
            _ => None,
        };
        if let Some(e) = out {
            send(e);
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::ProfileChoice;

    fn models() -> Vec<ModelChoice> {
        let m = |sel: &str, profiles: &[&str], default: Option<&str>| ModelChoice {
            selection: sel.into(),
            name: sel.into(),
            provider: "p".into(),
            profiles: profiles
                .iter()
                .map(|p| ProfileChoice {
                    id: p.to_string(),
                    label: p.to_string(),
                })
                .collect(),
            default_profile: default.map(String::from),
            max_input_tokens: 100_000,
            input: vec!["text".into()],
            priced: false,
        };
        vec![
            m("p/fast", &["quick", "deep"], Some("quick")),
            m("p/plain", &[], None),
            m("p/custom", &["réfléchi", "high"], Some("réfléchi")),
        ]
    }

    fn parent(reasoning: Option<&str>) -> ParentModel {
        ParentModel {
            selection: "p/fast".into(),
            reasoning: reasoning.map(String::from),
        }
    }

    fn prof(effort: Option<&str>) -> AgentProfile {
        let mut p = (*neutral_profile()).clone();
        p.name = "x".into();
        p.effort = effort.map(String::from);
        p
    }

    #[test]
    fn model_always_inherits_parent_and_effort_follows_request_profile_parent() {
        let p = prof(Some("high"));
        let r = resolve(
            &AgentSpawnRequest::default(),
            &p,
            &parent(Some("deep")),
            &models(),
        )
        .unwrap();
        assert_eq!(r.model.applied, "p/fast");
        // The profile's `high` is not a profile of p/fast: inherited `deep`.
        assert_eq!(r.reasoning.applied, "deep");
        assert!(r.warnings[0].contains("does not support"));

        let req = AgentSpawnRequest {
            effort: Some("réfléchi".into()),
            ..Default::default()
        };
        let custom_parent = ParentModel {
            selection: "p/custom".into(),
            reasoning: None,
        };
        let r = resolve(&req, &p, &custom_parent, &models()).unwrap();
        assert_eq!(r.model.applied, "p/custom");
        assert_eq!(r.reasoning.applied, "réfléchi");
    }

    #[test]
    fn unsupported_explicit_effort_is_refused_with_supported_list() {
        let p = prof(None);
        let bad_reasoning = AgentSpawnRequest {
            effort: Some("high".into()),
            ..Default::default()
        };
        let e = resolve(&bad_reasoning, &p, &parent(None), &models()).unwrap_err();
        assert!(
            e.contains("does not support effort `high`") && e.contains("quick, deep"),
            "{e}"
        );
        let invalid_effort = AgentSpawnRequest {
            effort: Some("very high".into()),
            ..Default::default()
        };
        let e = resolve(&invalid_effort, &p, &parent(None), &models()).unwrap_err();
        assert!(e.contains("effort"), "{e}");
    }

    #[test]
    fn validate_agent_name_enforces_format_and_reserved_names() {
        for ok in ["a", "auth-tests", "worker-1", &"x".repeat(32)] {
            assert_eq!(validate_agent_name(ok).unwrap(), ok);
        }
        for bad in [
            "",
            "Auth",
            "has_underscore",
            "has space",
            "main",
            "team",
            "user",
            &"x".repeat(33),
        ] {
            assert!(
                validate_agent_name(bad).is_err(),
                "expected err for `{bad}`"
            );
        }
    }

    #[test]
    fn removed_spawn_request_fields_are_refused() {
        for (field, val) in [
            ("prompt", serde_json::json!("hi")),
            ("description", serde_json::json!("lbl")),
            ("model", serde_json::json!("p/fast")),
            ("fork", serde_json::json!(true)),
            ("context", serde_json::json!("extra")),
            ("background", serde_json::json!(true)),
            ("isolation", serde_json::json!("shared")),
            ("reasoning", serde_json::json!("high")),
        ] {
            let mut obj = serde_json::json!({ "task": "do it" });
            obj.as_object_mut().unwrap().insert(field.into(), val);
            let err = serde_json::from_value::<AgentSpawnRequest>(obj).unwrap_err();
            assert!(
                err.to_string().contains("unknown field") && err.to_string().contains(field),
                "{field}: {err}"
            );
        }
    }

    #[test]
    fn removed_delegation_settings_fields_are_refused() {
        for (field, val) in [
            ("auto_model", serde_json::json!("p/fast")),
            ("reasoning_aliases", serde_json::json!({ "high": "deep" })),
            ("max_context_chars", serde_json::json!(16000)),
            ("max_depth", serde_json::json!(2)),
            ("background_drain_secs", serde_json::json!(600)),
            ("background_drain_ms", serde_json::json!(600000)),
            ("admission_timeout_ms", serde_json::json!(60000)),
        ] {
            let mut obj = serde_json::json!({});
            obj.as_object_mut().unwrap().insert(field.into(), val);
            let err = serde_json::from_value::<DelegationSettings>(obj).unwrap_err();
            assert!(
                err.to_string().contains("unknown field") && err.to_string().contains(field),
                "{field}: {err}"
            );
        }
    }

    /// A sub-agent's calls go through its parent's engine, read at each
    /// decision: a change of the session's policy reaches a running child.
    /// What it would request runs without asking anyone, interactive or not, and
    /// a refusal holds.
    #[tokio::test]
    async fn a_sub_agent_follows_the_policy_of_its_session() {
        use crate::control::{ApprovalBroker, BrokerApprover};
        use crate::permission::{PermissionEngine, PermissionMode, PolicyCell, SessionPolicy};
        use bricks_tools::ToolCategory;
        use bricks_tools::permissions::{PermissionDecision, PermissionPolicy, PermissionRequest};

        for interactive in [true, false] {
            let cell = PolicyCell::new(SessionPolicy::chosen(PermissionMode::Ask), 0);
            let broker = ApprovalBroker::new(interactive);
            let (tx, _rx) = tokio::sync::mpsc::channel(64);
            broker.begin_run(tx, tokio_util::sync::CancellationToken::new());
            let parent: Arc<dyn PermissionPolicy> = Arc::new(PermissionEngine::new(
                cell.clone(),
                Arc::new(BrokerApprover::new(broker.clone())),
            ));
            let child: Arc<dyn PermissionPolicy> = Arc::new(ChildPolicy {
                inner: parent,
                agent_id: "general-1".into(),
                profile_name: "general".into(),
                permissions: ProfilePermissions::Inherit,
            });
            let request = || PermissionRequest {
                tool_name: "Write".into(),
                tool_input: serde_json::json!({}),
                is_read_only: false,
                catastrophe: None,
                category: ToolCategory::FileSystem,
                description: "write".into(),
                id: "call".into(),
                preview: None,
                agent_id: None,
                policy_revision: None,
            };

            // Ask: the child's Write runs; nobody is asked.
            let d = child.check(&request()).await;
            assert!(
                matches!(d, PermissionDecision::Allow),
                "{interactive}: {d:?}"
            );
            assert!(broker.pending().is_empty(), "{interactive}");

            // Run, reached by the running child at its next decision.
            cell.set(SessionPolicy::chosen(PermissionMode::Run));
            let d = child.check(&request()).await;
            assert!(matches!(d, PermissionDecision::Allow));
            assert!(broker.pending().is_empty());

            // Choose with a refusal: refused, nobody asked.
            let mut custom = SessionPolicy::chosen(PermissionMode::Choose);
            custom
                .rules
                .tools
                .insert("write".into(), crate::permission::RuleEffect::Cannot);
            cell.set(custom);
            let d = child.check(&request()).await;
            assert!(matches!(d, PermissionDecision::Deny(r) if r.contains("own rule")));
            assert!(broker.pending().is_empty());
        }
    }

    #[tokio::test]
    async fn profile_permissions_read_only_and_ask_are_enforced_in_child_policy() {
        use crate::permission::{PermissionEngine, PermissionMode, PolicyCell, SessionPolicy};
        use bricks_tools::ToolCategory;
        use bricks_tools::permissions::{
            InteractivePolicy, PermissionDecision, PermissionPolicy, PermissionRequest,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        let make_req = |tool: &str, is_read_only: bool, cat: ToolCategory| PermissionRequest {
            tool_name: tool.into(),
            tool_input: serde_json::json!({}),
            is_read_only,
            catastrophe: None,
            category: cat,
            description: tool.into(),
            id: "call".into(),
            preview: None,
            agent_id: None,
            policy_revision: None,
        };

        let asks = Arc::new(AtomicUsize::new(0));
        let asks_c = Arc::clone(&asks);
        let approver = Arc::new(InteractivePolicy::new(move |_| {
            asks_c.fetch_add(1, Ordering::SeqCst);
            PermissionDecision::AllowOnce
        }));
        let cell = PolicyCell::new(SessionPolicy::chosen(PermissionMode::Ask), 1);
        let engine: Arc<dyn PermissionPolicy> =
            Arc::new(PermissionEngine::new(cell.clone(), approver));

        // ReadOnly: allows Read, denies Write and Bash without asking.
        let ro = ChildPolicy {
            inner: Arc::clone(&engine),
            agent_id: "ro-1".into(),
            profile_name: "ro".into(),
            permissions: ProfilePermissions::ReadOnly,
        };
        assert!(matches!(
            ro.check(&make_req("Read", true, ToolCategory::FileSystem))
                .await,
            PermissionDecision::Allow
        ));
        assert!(matches!(
            ro.check(&make_req("Write", false, ToolCategory::FileSystem)).await,
            PermissionDecision::Deny(r) if r.contains("read_only")
        ));
        assert!(matches!(
            ro.check(&make_req("Bash", false, ToolCategory::Shell)).await,
            PermissionDecision::Deny(r) if r.contains("read_only")
        ));
        assert_eq!(asks.load(Ordering::SeqCst), 0);

        // Ask: local Read does not ask; Write asks the approver.
        let ask = ChildPolicy {
            inner: Arc::clone(&engine),
            agent_id: "ask-1".into(),
            profile_name: "ask_prof".into(),
            permissions: ProfilePermissions::Ask,
        };
        assert!(matches!(
            ask.check(&make_req("Read", true, ToolCategory::FileSystem))
                .await,
            PermissionDecision::Allow
        ));
        assert_eq!(asks.load(Ordering::SeqCst), 0);
        assert!(matches!(
            ask.check(&make_req("Write", false, ToolCategory::FileSystem))
                .await,
            PermissionDecision::AllowOnce
        ));
        assert_eq!(asks.load(Ordering::SeqCst), 1);

        // A read its session's rules request is asked too, by both paths.
        let mut choose = SessionPolicy::chosen(PermissionMode::Choose);
        choose.rules.web = crate::permission::RuleEffect::Request;
        cell.set(choose);
        let fetch = make_req("WebFetch", true, ToolCategory::Web);
        assert!(ask.settle(&fetch.facts()).is_none());
        assert!(matches!(
            ask.check(&fetch).await,
            PermissionDecision::AllowOnce
        ));
        assert_eq!(asks.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn resolve_child_memory_respects_profile_and_setting() {
        use super::super::profile::{
            AgentProfile, MemoryAccess, ProfilePermissions, ProfileScope, ProfileSource,
            ToolPolicy, WorkspaceMode,
        };
        use bricks_memory::{LongTermMemory, MemoryPaths, RecalledContext};

        struct StubMem(MemoryPaths);
        #[async_trait::async_trait]
        impl LongTermMemory for StubMem {
            async fn recall_context(
                &self,
                _: &str,
                _: usize,
            ) -> bricks_types::Result<Option<RecalledContext>> {
                Ok(None)
            }
            fn paths(&self) -> MemoryPaths {
                self.0.clone()
            }
        }

        let make_profile = |memory: Option<MemoryAccess>| AgentProfile {
            name: "p".into(),
            description: "d".into(),
            tools: ToolPolicy::Inherit,
            permissions: ProfilePermissions::Inherit,
            effort: None,
            workspace: WorkspaceMode::Inherit,
            memory,
            skills: Vec::new(),
            instructions: String::new(),
            source: ProfileSource {
                scope: ProfileScope::BuiltIn,
                path: None,
                label: "builtin:p.md".into(),
                revision: "0".into(),
            },
        };

        let catalog: Arc<dyn ModelCatalog> = crate::control::scripted::ScriptedCatalog::new(
            &["a"],
            crate::control::scripted::Script::new(vec![]),
        );
        let profiles = Arc::new(ProfileCatalog::new(super::super::ProfileSources::default()));
        let parent_mem: Arc<dyn LongTermMemory> = Arc::new(StubMem(MemoryPaths {
            project: Some(PathBuf::from("/p/MEMORY.md")),
            global: Some(PathBuf::from("/g/MEMORY.md")),
        }));

        // Default subagent_memory_write = false -> ReadOnly, keeps parent_memory.
        let spawner_ro = AgentSpawner::new(
            catalog.clone(),
            profiles.clone(),
            Arc::new(Vec::new),
            BricksConfig::default(),
        );
        let (acc, mem) = spawner_ro.resolve_child_memory(&make_profile(None), Some(&parent_mem));
        assert_eq!(acc, MemoryAccess::ReadOnly);
        assert!(mem.is_some());

        // Profile Off drops memory handle even when parent has memory.
        let (acc, mem) = spawner_ro
            .resolve_child_memory(&make_profile(Some(MemoryAccess::Off)), Some(&parent_mem));
        assert_eq!(acc, MemoryAccess::Off);
        assert!(mem.is_none());

        // Profile ReadWrite overrides default.
        let (acc, mem) = spawner_ro.resolve_child_memory(
            &make_profile(Some(MemoryAccess::ReadWrite)),
            Some(&parent_mem),
        );
        assert_eq!(acc, MemoryAccess::ReadWrite);
        assert!(mem.is_some());

        // subagent_memory_write = true -> ReadWrite by default.
        let mut cfg_rw = BricksConfig::default();
        cfg_rw.agents.subagent_memory_write = true;
        let spawner_rw = AgentSpawner::new(catalog, profiles, Arc::new(Vec::new), cfg_rw);
        let (acc, mem) = spawner_rw.resolve_child_memory(&make_profile(None), Some(&parent_mem));
        assert_eq!(acc, MemoryAccess::ReadWrite);
        assert!(mem.is_some());
    }

    #[tokio::test]
    async fn forward_relays_text_thinking_deltas_and_stream_retry_in_order() {
        let ws = Arc::new(super::super::workspace::WorkspaceManager::new(
            None,
            Default::default(),
        ));
        let rt = super::super::runtime::AgentRuntime::new(
            super::super::runtime::Limits {
                max_concurrent: 2,
                max_queued: 10,
                admission_timeout: Some(std::time::Duration::from_secs(1)),
            },
            ws,
            None,
        );
        let events = Arc::new(parking_lot::Mutex::new(Vec::<SubAgentEvent>::new()));
        let captured = Arc::clone(&events);
        let sink = SubAgentSink(Arc::new(move |ev| {
            if let AgentEvent::SubAgent(sub) = ev {
                captured.lock().push(sub);
            }
        }));

        let (tx, rx) = tokio::sync::mpsc::channel(32);
        let handle = tokio::spawn(forward_child_events(
            rx,
            "ag-1".into(),
            false,
            rt,
            Some(sink),
            || {},
        ));

        tx.send(AgentEvent::ThinkingDelta("plan ".into()))
            .await
            .unwrap();
        tx.send(AgentEvent::ThinkingDelta("step".into()))
            .await
            .unwrap();
        tx.send(AgentEvent::TextDelta("bad ".into())).await.unwrap();
        tx.send(AgentEvent::StreamRetry {
            attempt: 1,
            max: 5,
            reason: "Stream interrupted: network".into(),
            delay_ms: 250,
        })
        .await
        .unwrap();
        tx.send(AgentEvent::TextDelta("good".into())).await.unwrap();
        tx.send(AgentEvent::ToolStart {
            name: "Read".into(),
            id: "tc-1".into(),
            input: serde_json::json!({ "file_path": "a.rs" }),
        })
        .await
        .unwrap();
        drop(tx);

        let files = handle.await.unwrap();
        assert!(files.is_empty());

        let got = events.lock().clone();
        assert_eq!(
            got,
            vec![
                SubAgentEvent::ThinkingDelta {
                    agent_id: "ag-1".into(),
                    text: "plan ".into(),
                },
                SubAgentEvent::ThinkingDelta {
                    agent_id: "ag-1".into(),
                    text: "step".into(),
                },
                SubAgentEvent::TextDelta {
                    agent_id: "ag-1".into(),
                    text: "bad ".into(),
                },
                SubAgentEvent::StreamRetry {
                    agent_id: "ag-1".into(),
                    attempt: 1,
                    max: 5,
                    reason: "Stream interrupted: network".into(),
                    delay_ms: 250,
                },
                SubAgentEvent::TextDelta {
                    agent_id: "ag-1".into(),
                    text: "good".into(),
                },
                SubAgentEvent::ToolStarted {
                    agent_id: "ag-1".into(),
                    tool_call_id: "tc-1".into(),
                    name: "Read".into(),
                    input: serde_json::json!({ "file_path": "a.rs" }),
                },
            ]
        );
    }

    struct StubLendedTool {
        name: &'static str,
    }

    #[async_trait::async_trait]
    impl Tool for StubLendedTool {
        fn name(&self) -> &str {
            self.name
        }
        fn description(&self) -> &str {
            "stub lended tool"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        fn is_read_only(&self, _: &serde_json::Value, _: &ToolContext) -> bool {
            true
        }
        async fn execute(&self, _: serde_json::Value, _: &ToolContext) -> bricks_tools::ToolResult {
            bricks_tools::ToolResult::success("ok")
        }
    }

    struct StubToolLender {
        active: Vec<Arc<dyn Tool>>,
        instructions: Vec<(String, String)>,
    }

    impl crate::ToolLender for StubToolLender {
        fn tools(&self) -> Vec<Arc<dyn Tool>> {
            self.active.clone()
        }

        fn mcp_instructions(&self) -> Vec<(String, String)> {
            self.instructions.clone()
        }
    }

    #[test]
    fn profile_filtered_lender_handles_allow_deny_and_inherit() {
        use crate::ToolLender as _;

        let stub_tool = |name: &'static str| -> Arc<dyn Tool> { Arc::new(StubLendedTool { name }) };
        let inner: Arc<dyn crate::ToolLender> = Arc::new(StubToolLender {
            active: vec![
                stub_tool("browser_use"),
                stub_tool("Browser"),
                stub_tool("mcp__demo__ping"),
                stub_tool("ExtraActive"),
            ],
            instructions: vec![("demo".into(), "Use demo carefully.".into())],
        });

        let names_of = |tools: Vec<Arc<dyn Tool>>| -> Vec<String> {
            tools.into_iter().map(|t| t.name().to_string()).collect()
        };

        // Allow: exposes explicitly allowed tools including `Browser`, never `browser_use`.
        let allow_lender = ProfileFilteredLender {
            inner: Arc::clone(&inner),
            policy: ToolPolicy::Allow(vec!["Browser".into(), "Read".into(), "mcp__*".into()]),
        };
        assert_eq!(
            names_of(allow_lender.tools()),
            vec!["Browser", "mcp__demo__ping"]
        );
        assert_eq!(
            allow_lender.mcp_instructions(),
            vec![("demo".into(), "Use demo carefully.".into())]
        );

        // Deny: filters out denied tools, hides direct `Browser`, and always withholds `browser_use`.
        let deny_lender = ProfileFilteredLender {
            inner: Arc::clone(&inner),
            policy: ToolPolicy::Deny(vec!["ExtraActive".into()]),
        };
        assert_eq!(names_of(deny_lender.tools()), vec!["mcp__demo__ping"]);

        // Inherit: passes through active tools except direct `Browser` and `browser_use`.
        let inherit_lender = ProfileFilteredLender {
            inner: Arc::clone(&inner),
            policy: ToolPolicy::Inherit,
        };
        assert_eq!(
            names_of(inherit_lender.tools()),
            vec!["mcp__demo__ping", "ExtraActive"]
        );
    }

    #[tokio::test]
    async fn spawner_with_tool_lender_exposes_browser_for_browser_profile_and_no_delegation_tools()
    {
        let stub_tool = |name: &'static str| -> Arc<dyn Tool> { Arc::new(StubLendedTool { name }) };
        let lender: Arc<dyn crate::ToolLender> = Arc::new(StubToolLender {
            active: vec![stub_tool("browser_use"), stub_tool("Browser")],
            instructions: Vec::new(),
        });

        let catalog: Arc<dyn ModelCatalog> = crate::control::scripted::ScriptedCatalog::new(
            &["a"],
            crate::control::scripted::Script::new(vec![]),
        );
        let profiles = Arc::new(ProfileCatalog::new(super::super::ProfileSources::default()));
        let bricks = BricksConfig::default();
        let spawner = Arc::new(
            AgentSpawner::new(
                Arc::clone(&catalog),
                Arc::clone(&profiles),
                Arc::new(bricks_tools::filesystem),
                bricks,
            )
            .with_tool_lender(lender),
        );

        let build_child_for = |profile_name: &str| {
            let spawner = Arc::clone(&spawner);
            let catalog = Arc::clone(&catalog);
            let profile = profiles.get(profile_name).unwrap();
            let agent_id = profile_name.to_string();
            async move {
                let dir = tempfile::tempdir().unwrap();
                let info = SpawnInfo {
                    agent_id,
                    parent_id: Some("main".into()),
                    root_run_id: "run_1".into(),
                    tool_call_id: None,
                    profile: profile.name.clone(),
                    profile_source: profile.source.label.clone(),
                    profile_revision: profile.source.revision.clone(),
                    model: Choice {
                        requested: "inherit".into(),
                        applied: "test/a".into(),
                        reason: None,
                    },
                    reasoning: Choice {
                        requested: "inherit".into(),
                        applied: "(none)".into(),
                        reason: None,
                    },
                    workspace: dir.path().display().to_string(),
                    isolation: "shared".into(),
                    task: "browse".into(),
                    created_at: "now".into(),
                    batch_index: None,
                    background: true,
                    branch: None,
                    skills: Vec::new(),
                };
                let resolved = Resolved {
                    model: info.model.clone(),
                    reasoning: info.reasoning.clone(),
                    warnings: Vec::new(),
                };
                let pc = ParentCtx {
                    working_dir: dir.path().to_path_buf(),
                    permissions: Arc::new(bricks_tools::permissions::AllowAll),
                    mcp_manager: None,
                    mcp_policy: None,
                    web: None,
                    sink: None,
                    jobs: None,
                    shell: None,
                    skills: None,
                    long_term_memory: None,
                    checkpoints: None,
                    extra_folders: Vec::new(),
                };
                let cancel = CancellationToken::new();
                let _permit = spawner
                    .runtime
                    .scheduler
                    .acquire(&cancel, || {})
                    .await
                    .unwrap();
                let provider = catalog.build("test/a", None).unwrap();
                let (agent, _) = spawner
                    .build_child(
                        &info,
                        &profile,
                        &[],
                        &resolved,
                        None,
                        provider,
                        &pc,
                        dir.path(),
                        &cancel,
                        None,
                    )
                    .await
                    .unwrap();
                agent.refresh_lent_tools();
                agent
            }
        };

        // `browser` profile: Browser promoted upfront, no browser_use, no SpawnerHandle.
        let browser_agent = build_child_for("browser").await;
        let browser_tools: Vec<String> = browser_agent
            .tool_list()
            .iter()
            .map(|t| t.name().to_string())
            .collect();
        assert!(
            browser_tools.contains(&"Browser".to_string()),
            "browser profile must expose Browser upfront: {browser_tools:?}"
        );
        assert!(
            !browser_tools.contains(&"browser_use".to_string()),
            "browser profile must not expose browser_use: {browser_tools:?}"
        );
        assert!(browser_agent.extensions.get::<SpawnerHandle>().is_none());

        // `general` profile: neither browser_use nor Browser, no SpawnerHandle, has Messagent.
        let general_agent = build_child_for("general").await;
        let general_tools: Vec<String> = general_agent
            .tool_list()
            .iter()
            .map(|t| t.name().to_string())
            .collect();
        assert!(
            !general_tools.contains(&"browser_use".to_string()),
            "general sub-agent must not expose browser_use: {general_tools:?}"
        );
        assert!(!general_tools.contains(&"Browser".to_string()));
        assert!(!general_tools.contains(&"Agent".to_string()));
        assert!(general_tools.contains(&"Messagent".to_string()));
        assert!(general_agent.extensions.get::<SpawnerHandle>().is_none());
    }
}
