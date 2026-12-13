//! The shared spawner: validates a request, resolves profile, model and
//! reasoning, admits the child into the workspace, runs it in a fresh
//! context with its parent's policy and tools, and returns a compact
//! result.
//!
//! Everything that can be refused is refused before a provider, a shell or a
//! request exists. A child is a regular [`Agent`] running the regular loop:
//! there is no second agentic loop.

use super::profile::{
    AgentProfile, Isolation, ModelPref, ProfilePermissions, ProfileScope, ProfileSource,
    ToolPolicy, parse_effort,
};
use super::registry::ProfileCatalog;
use crate::control::{ModelCatalog, ModelChoice};
use crate::events::AgentEvent;
use crate::subagent;
use crate::{Agent, AgentOutput, BricksConfig, Termination};
use bricks_tools::permissions::{PermissionDecision, PermissionPolicy, PermissionRequest};
use bricks_tools::{Tool, ToolContext};
use bricks_types::Usage;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

// ─── Settings ────────────────────────────────────────────────────────────────

/// Default drain timeout for background sub-agents in headless runs (10 minutes).
pub const DEFAULT_BACKGROUND_DRAIN_SECS: u64 = 600;

/// `[agents]` in `bricks.toml`: the runtime's own limits (never a
/// profile's business rule).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DelegationSettings {
    /// Register the `Agent` tool in the agents of the CLI and controller.
    pub enabled: bool,
    /// The model `model: auto` means. Without it, `auto` inherits.
    pub auto_model: Option<String>,
    /// A profile's reasoning preference → an id of the model's catalogue
    /// (`high = "deep"`), used only when the model has no profile with the
    /// preferred id itself.
    pub reasoning_aliases: BTreeMap<String, String>,
    /// Largest explicit `context` a request may pass, in characters.
    pub max_context_chars: usize,
    /// Characters of the child's answer returned to the parent (the full
    /// transcript stays on disk).
    pub summary_chars: usize,
    /// Descendants active at once in the session (slots).
    pub max_concurrent: usize,
    /// Deepest generation: the session's agent is 0, its children 1.
    pub max_depth: u32,
    /// Children waiting for a slot at most.
    pub max_queued: usize,
    /// How long a child may wait for a slot, in seconds (`0` = wait until
    /// cancelled; default 3600 = 1 hour loop-guard). Expired, the child is
    /// refused with `AgentAdmissionTimeout` and nothing is left reserved.
    pub admission_timeout_secs: u64,
    /// Headless: how long sub-agents still running may go on after the
    /// main run finished, in seconds (counted from that end, and concurrent
    /// with the memory maintenance); the run waits for them. What is still
    /// running then is cancelled and reported. `0`: cancelled at once.
    pub background_drain_secs: u64,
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
            auto_model: None,
            reasoning_aliases: BTreeMap::new(),
            max_context_chars: 16_000,
            summary_chars: 30_000,
            max_concurrent: 16,
            max_depth: 1,
            max_queued: 64,
            admission_timeout_secs: super::runtime::DEFAULT_ADMISSION_TIMEOUT_SECS,
            background_drain_secs: DEFAULT_BACKGROUND_DRAIN_SECS,
            skills_max_bytes: 24_000,
            subagent_memory_write: false,
        }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawDelegationSettings {
    enabled: bool,
    auto_model: Option<String>,
    reasoning_aliases: BTreeMap<String, String>,
    max_context_chars: usize,
    summary_chars: usize,
    max_concurrent: usize,
    max_depth: u32,
    max_queued: usize,
    admission_timeout_secs: Option<u64>,
    background_drain_secs: Option<u64>,
    admission_timeout_ms: Option<u64>,
    background_drain_ms: Option<u64>,
    skills_max_bytes: usize,
    subagent_memory_write: bool,
}

impl Default for RawDelegationSettings {
    fn default() -> Self {
        let d = DelegationSettings::default();
        Self {
            enabled: d.enabled,
            auto_model: d.auto_model,
            reasoning_aliases: d.reasoning_aliases,
            max_context_chars: d.max_context_chars,
            summary_chars: d.summary_chars,
            max_concurrent: d.max_concurrent,
            max_depth: d.max_depth,
            max_queued: d.max_queued,
            admission_timeout_secs: None,
            background_drain_secs: None,
            admission_timeout_ms: None,
            background_drain_ms: None,
            skills_max_bytes: d.skills_max_bytes,
            subagent_memory_write: d.subagent_memory_write,
        }
    }
}

impl<'de> Deserialize<'de> for DelegationSettings {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawDelegationSettings::deserialize(deserializer)?;
        let admission_timeout_secs = raw.admission_timeout_secs.unwrap_or_else(|| {
            raw.admission_timeout_ms
                .map(|ms| ms.div_ceil(1000))
                .unwrap_or(super::runtime::DEFAULT_ADMISSION_TIMEOUT_SECS)
        });
        let background_drain_secs = raw.background_drain_secs.unwrap_or_else(|| {
            raw.background_drain_ms
                .map(|ms| ms.div_ceil(1000))
                .unwrap_or(DEFAULT_BACKGROUND_DRAIN_SECS)
        });
        Ok(Self {
            enabled: raw.enabled,
            auto_model: raw.auto_model,
            reasoning_aliases: raw.reasoning_aliases,
            max_context_chars: raw.max_context_chars,
            summary_chars: raw.summary_chars,
            max_concurrent: raw.max_concurrent,
            max_depth: raw.max_depth,
            max_queued: raw.max_queued,
            admission_timeout_secs,
            background_drain_secs,
            skills_max_bytes: raw.skills_max_bytes,
            subagent_memory_write: raw.subagent_memory_write,
        })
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

/// The parent's model and reasoning profile, as of the current run.
#[derive(Debug, Clone)]
pub struct ParentModel {
    pub selection: String,
    pub reasoning: Option<String>,
}

/// Snapshot of the parent agent's active conversation history, used when
/// `fork: true` to seed a child agent's history cleanly.
#[derive(Clone)]
pub struct ParentHistory(pub Arc<dyn Fn() -> Vec<bricks_types::Message> + Send + Sync>);

/// Truncates `history` cleanly BEFORE the assistant turn containing
/// `in_flight_tool_call_id` (and any trailing assistant turn with unanswered
/// `ToolUse` blocks) so a forked child never inherits an unanswered `ToolUse`
/// that would trigger an HTTP 400.
pub fn truncate_fork_history(
    mut history: Vec<bricks_types::Message>,
    in_flight_tool_call_id: Option<&str>,
) -> Vec<bricks_types::Message> {
    if let Some(call_id) = in_flight_tool_call_id
        && let Some(idx) = history.iter().rposition(|m| {
            m.role == bricks_types::Role::Assistant
                && m.content_blocks().iter().any(|b| {
                    matches!(b, bricks_types::ContentBlock::ToolUse { id, .. } if id == call_id)
                })
        })
    {
        history.truncate(idx);
    }
    loop {
        let unanswered = crate::compact::find_unanswered_tool_uses(&history);
        if unanswered.is_empty() {
            break;
        }
        let Some(idx) = history.iter().rposition(|m| {
            m.role == bricks_types::Role::Assistant
                && m.content_blocks().iter().any(|b| {
                    matches!(b, bricks_types::ContentBlock::ToolUse { id, .. } if unanswered.contains(id))
                })
        }) else {
            break;
        };
        history.truncate(idx);
    }
    history
}

/// Where a parent's run reports its children's lifecycle.
#[derive(Clone)]
pub struct SubAgentSink(pub Arc<dyn Fn(AgentEvent) + Send + Sync>);

// ─── Requests, instances, results ────────────────────────────────────────────

/// A delegation. Only `prompt` (or alias `task`) is required.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSpawnRequest {
    /// The complete, self-contained mission prompt (`task` accepted as alias).
    #[serde(alias = "task")]
    pub prompt: String,
    /// A short label (3–5 words) for UI & `Managent list/status`.
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
    /// `inherit` (default) or `provider_id/model_id`.
    #[serde(default)]
    pub model: Option<String>,
    /// `inherit` (default) or a reasoning effort/profile id (`reasoning` accepted as alias).
    #[serde(default, alias = "reasoning")]
    pub effort: Option<String>,
    /// Clone parent's active history (truncated before the current assistant turn).
    #[serde(default)]
    pub fork: Option<bool>,
    /// Extra context passed explicitly (bounded).
    #[serde(default)]
    pub context: Option<String>,
    /// Run in the background (a handle is returned at once).
    #[serde(default)]
    pub background: Option<bool>,
    /// `shared` (default) or `worktree`.
    #[serde(default)]
    pub isolation: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceState {
    Created,
    /// Waiting for a free slot.
    Queued,
    /// Waiting for the shared workspace's writer lease.
    WaitingAdmission,
    Starting,
    Running,
    Cancelling,
    Completed,
    /// Stopped at a limit before a final answer: not completed.
    Incomplete,
    Failed,
    Cancelled,
    /// The process that ran it ended first (found in the manifest).
    Interrupted,
}

impl InstanceState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Incomplete | Self::Failed | Self::Cancelled | Self::Interrupted
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Queued => "queued",
            Self::WaitingAdmission => "waiting_admission",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Cancelling => "cancelling",
            Self::Completed => "completed",
            Self::Incomplete => "incomplete",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// UTC time of creation (RFC 3339), for records only.
    pub created_at: String,
    /// Position among the missions of one `Agent` call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_index: Option<usize>,
    #[serde(default)]
    pub background: bool,
    /// 1 for a child of the session's agent.
    #[serde(default)]
    pub depth: u32,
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
    /// Its ChangeSet (isolated children that changed files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changeset: Option<String>,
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

/// What a launch really used, kept with the instance so a resume runs with
/// the same profile, model, reasoning, tools, skills and workspace. Names,
/// revisions and paths only: never a secret value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaunchRecord {
    /// The profile's name, source and revision (a resume refuses a profile
    /// changed since).
    pub profile: String,
    pub profile_source: String,
    pub profile_revision: String,
    /// The model selection and reasoning profile applied.
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// The tools the child had, by name.
    pub tools: Vec<String>,
    /// Skills loaded with the profile: name and revision.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<SkillLoad>,
    /// `shared` or `worktree`, and where it worked.
    pub isolation: String,
    pub workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Its permissions: the parent's policy, scoped to this agent (asked
    /// again at each call; never widened by a resume).
    pub permissions: String,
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
            changeset: None,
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
    /// A child's streaming response failed mid-stream before any tool ran and
    /// is being retried from the start.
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
    /// in it (`changeset_id: None`), or by applying a ChangeSet.
    EditApplied {
        agent_id: String,
        tool_call_id: String,
        tool: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        changeset_id: Option<String>,
        files: Vec<crate::control::WrittenFile>,
    },
    /// An isolated child's work is ready for review.
    ChangesReady(Box<super::workspace::ChangeSet>),
    /// A ChangeSet was applied, discarded, or hit a conflict.
    ChangesUpdated {
        changeset_id: String,
        state: super::workspace::ChangeSetState,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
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

/// The children of the current run, so that a cancelled run can wait
/// for their cleanup (put in the tool context by the runner).
#[derive(Clone, Default)]
pub struct LiveChildren(pub Arc<parking_lot::Mutex<Vec<tokio::task::JoinHandle<()>>>>);

/// Wait (at most `timeout`) for the children of a run to finish.
pub async fn settle_children(ext: &bricks_tools::Extensions, timeout: std::time::Duration) {
    let Some(live) = ext.get::<LiveChildren>() else {
        return;
    };
    let handles: Vec<_> = std::mem::take(&mut *live.0.lock());
    if handles.is_empty() {
        return;
    }
    let _ = tokio::time::timeout(timeout, futures::future::join_all(handles)).await;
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
        model: ModelPref::Inherit,
        effort: None,
        isolation: Isolation::Shared,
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

fn known_models(models: &[ModelChoice]) -> String {
    let v: Vec<&str> = models
        .iter()
        .map(|m| m.selection.as_str())
        .take(20)
        .collect();
    if v.is_empty() {
        "(none configured)".into()
    } else {
        v.join(", ")
    }
}

/// Precedence: request > profile > parent > model default. An explicit
/// request that does not fit is refused; a profile preference that does
/// not fit falls back, with a warning. Reasoning ids are the model's own
/// (free identifiers): no closed list, no "closest level".
pub fn resolve(
    req: &AgentSpawnRequest,
    profile: &AgentProfile,
    parent: &ParentModel,
    models: &[ModelChoice],
    settings: &DelegationSettings,
) -> Result<Resolved, String> {
    let mut warnings = Vec::new();
    let find = |sel: &str| models.iter().find(|m| m.selection == sel);

    // Model.
    let (model_requested, model, model_reason) = match req.model.as_deref().map(str::trim) {
        Some(m) if !m.is_empty() => match ModelPref::parse(m) {
            Ok(ModelPref::Inherit) => (
                m.to_string(),
                parent.selection.clone(),
                Some("inherited".into()),
            ),
            Ok(ModelPref::Explicit(sel)) => {
                if find(&sel).is_none() {
                    return Err(format!(
                        "model `{sel}` is not configured; configured models: {}.",
                        known_models(models)
                    ));
                }
                (m.to_string(), sel, Some("requested".into()))
            }
            Err(e) => return Err(format!("{e}.")),
        },
        _ => match &profile.model {
            ModelPref::Inherit => (
                "inherit".into(),
                parent.selection.clone(),
                Some("inherited".into()),
            ),
            ModelPref::Explicit(sel) => {
                if find(sel).is_some() {
                    (
                        sel.clone(),
                        sel.clone(),
                        Some(format!("profile `{}`", profile.name)),
                    )
                } else {
                    warnings.push(format!(
                        "profile `{}` asks for model `{sel}`, which is not configured: the parent's model is used",
                        profile.name
                    ));
                    (
                        sel.clone(),
                        parent.selection.clone(),
                        Some("profile model unavailable, inherited".into()),
                    )
                }
            }
        },
    };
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

    // Reasoning / effort.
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
                        "model `{model}` has no reasoning profile `{id}`; its profiles: {}.",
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
            Some(id) => match settings.reasoning_aliases.get(id) {
                Some(alias) if has(alias) => (
                    id.to_string(),
                    Some(alias.clone()),
                    format!("alias `{id}` → `{alias}` ([agents.reasoning_aliases])"),
                ),
                _ => {
                    let (a, why) = inherited();
                    warnings.push(format!(
                            "profile `{}` prefers effort `{id}`, which `{model}` does not have ({}); {why}",
                            profile.name,
                            if ids.is_empty() {
                                "no profiles".to_string()
                            } else {
                                ids.join(", ")
                            }
                        ));
                    (id.to_string(), a, format!("`{id}` unavailable: {why}"))
                }
            },
        },
    };

    Ok(Resolved {
        model: Choice {
            requested: model_requested,
            applied: model,
            reason: model_reason,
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
/// the profile's `permissions` mode (`inherit`, `read_only`, `ask`, `execute`).
/// A child never gains permissions its parent policy denies.
struct ChildPolicy {
    inner: Arc<dyn PermissionPolicy>,
    agent_id: String,
    profile_name: String,
    permissions: ProfilePermissions,
}

#[async_trait::async_trait]
impl PermissionPolicy for ChildPolicy {
    async fn check(&self, request: &PermissionRequest) -> PermissionDecision {
        let mut r = request.clone();
        match self.permissions {
            ProfilePermissions::Inherit | ProfilePermissions::Execute => {
                r.agent_id = Some(self.agent_id.clone());
            }
            ProfilePermissions::ReadOnly => {
                let allowed_level = matches!(
                    request.permission_level,
                    bricks_tools::PermissionLevel::None | bricks_tools::PermissionLevel::ReadOnly
                );
                if !allowed_level {
                    return PermissionDecision::Deny(format!(
                        "profile `{}` has `read_only` permissions: `{}` is not allowed",
                        self.profile_name, request.tool_name
                    ));
                }
                r.agent_id = Some(self.agent_id.clone());
            }
            ProfilePermissions::Ask => {
                let local_read = matches!(
                    crate::permission::ActionClass::of(request.permission_level, request.category,),
                    Some(crate::permission::ActionClass::Read)
                );
                if local_read {
                    r.agent_id = Some(self.agent_id.clone());
                } else {
                    // Leave agent_id unset so PermissionEngine asks the session approver
                    // instead of auto-allowing a sub-agent Ask.
                    r.agent_id = None;
                }
            }
        }
        self.inner.check(&r).await
    }
}

// ─── The spawner ─────────────────────────────────────────────────────────────

/// Builds the tools of a child (the parent's real factory).
pub type ChildTools = Arc<dyn Fn() -> Vec<Box<dyn Tool>> + Send + Sync>;

/// How a batch runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BatchOptions {
    pub background: bool,
    pub fail_fast: bool,
    /// Several missions in one call (children carry their position).
    pub batch: bool,
}

/// What a call gets back.
#[derive(Debug, Clone)]
pub enum Spawned {
    /// Foreground: every result, in the order asked.
    Results(Vec<AgentResult>),
    /// Background: the admitted handles (the work goes on).
    Handles(Vec<SpawnInfo>),
}

/// A request validated and resolved, nothing built yet.
struct Prepared {
    req: AgentSpawnRequest,
    profile: Arc<AgentProfile>,
    resolved: Resolved,
    background: bool,
    isolation: Isolation,
    fork: bool,
    /// The profile's skills, read and checked before anything starts.
    skills: Vec<bricks_skills::Activation>,
}

/// What a child takes from the context of the agent that starts it.
fn parent_ctx(ctx: &ToolContext, depth: u32) -> ParentCtx {
    ParentCtx {
        skills: ctx
            .extensions
            .get::<bricks_tools::skill_tool::SkillSession>()
            .map(|s| s.access.clone()),
        working_dir: ctx.working_dir.clone(),
        permissions: Arc::clone(&ctx.permissions),
        mcp_manager: ctx.mcp_manager.clone(),
        web: ctx
            .extensions
            .get::<bricks_tools::web_runtime::WebRuntime>()
            .map(|w| (*w).clone()),
        depth,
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
    }
}

/// How an execution starts: a launch (execution 1), or a resume that
/// continues the stored conversation, in its worktree when it still exists.
#[derive(Clone)]
struct ChildStart {
    execution: u32,
    history: Option<Vec<bricks_types::Message>>,
    worktree: Option<(PathBuf, Option<String>)>,
}

/// What a child task takes from its parent's context.
#[derive(Clone)]
struct ParentCtx {
    working_dir: PathBuf,
    permissions: Arc<dyn PermissionPolicy>,
    mcp_manager: Option<Arc<bricks_mcp::McpManager>>,
    web: Option<bricks_tools::web_runtime::WebRuntime>,
    depth: u32,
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
}

/// The shared spawner of the agent whose tool context this is.
#[derive(Clone)]
pub struct SpawnerHandle(pub Arc<AgentSpawner>);

/// Wraps a host [`crate::ToolLender`] under a sub-agent profile's
/// [`ToolPolicy`]: filters active and deferred tools, and promotes allowed
/// deferred tools into active upfront tools when the profile uses an explicit
/// allowlist (`ToolPolicy::Allow`).
struct ProfileFilteredLender {
    inner: Arc<dyn crate::ToolLender>,
    policy: ToolPolicy,
    allow_browser_delegation: bool,
}

impl crate::ToolLender for ProfileFilteredLender {
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for t in self.inner.tools() {
            if t.name() == "browser_use" && !self.allow_browser_delegation {
                continue;
            }
            if self.policy.allows_tool(t.name()) && seen.insert(t.name().to_string()) {
                out.push(t);
            }
        }
        if matches!(self.policy, ToolPolicy::Allow(_)) {
            for t in self.inner.deferred_tools() {
                if self.policy.allows_tool(t.name()) && seen.insert(t.name().to_string()) {
                    out.push(t);
                }
            }
        }
        out
    }

    fn deferred_tools(&self) -> Vec<Arc<dyn Tool>> {
        if matches!(self.policy, ToolPolicy::Allow(_)) {
            return Vec::new();
        }
        self.inner
            .deferred_tools()
            .into_iter()
            .filter(|t| {
                !(t.name() == "browser_use" && !self.allow_browser_delegation)
                    && self.policy.allows_tool(t.name())
            })
            .collect()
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
        max_depth: s.max_depth,
        max_queued: s.max_queued,
        admission_timeout: (s.admission_timeout_secs > 0)
            .then(|| std::time::Duration::from_secs(s.admission_timeout_secs)),
        background_drain: std::time::Duration::from_secs(s.background_drain_secs),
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
        }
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

    fn set_state(
        &self,
        sink: &Option<SubAgentSink>,
        id: &str,
        state: InstanceState,
        reason: Option<String>,
    ) {
        if self.runtime.set_state(id, state, reason.clone()) {
            self.emit(
                sink,
                SubAgentEvent::State {
                    agent_id: id.to_string(),
                    state,
                    reason,
                    execution: self.runtime.execution(id).unwrap_or(1),
                },
            );
        }
    }

    /// Everything about one request that can be refused without building
    /// anything (kept for embedders: the 10.1 entry point).
    pub fn check(
        &self,
        req: &AgentSpawnRequest,
        ext: &bricks_tools::Extensions,
    ) -> Result<(Arc<AgentProfile>, Resolved), SpawnError> {
        let p = self.prepare(req, ext, None)?;
        Ok((p.profile, p.resolved))
    }

    fn prepare(
        &self,
        req: &AgentSpawnRequest,
        ext: &bricks_tools::Extensions,
        batch_background: Option<bool>,
    ) -> Result<Prepared, SpawnError> {
        if subagent::is_blank(&req.prompt) {
            return Err(SpawnError::Invalid(
                "`prompt` is empty: give the sub-agent a precise, self-contained prompt.".into(),
            ));
        }
        let req_isolation = match req.isolation.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(s) => Some(Isolation::parse(s).map_err(SpawnError::Invalid)?),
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
        if let Some(c) = &req.context {
            let n = c.chars().count();
            if n > self.settings.max_context_chars {
                return Err(SpawnError::Invalid(format!(
                    "`context` has {n} characters; the limit is {} ([agents] max_context_chars).",
                    self.settings.max_context_chars
                )));
            }
        }
        if subagent::run_token(ext).is_some_and(|t| t.is_cancelled()) {
            return Err(SpawnError::Refused("the run was cancelled.".into()));
        }
        let parent = ext.get::<ParentModel>().ok_or_else(|| {
            SpawnError::Refused("the parent's model is unknown (not started by a run).".into())
        })?;
        let resolved = resolve(
            req,
            &profile,
            &parent,
            &self.catalog.models(),
            &self.settings,
        )
        .map_err(SpawnError::Invalid)?;
        let background = batch_background.or(req.background).unwrap_or(false);
        let isolation = req_isolation.unwrap_or(profile.isolation);
        let fork = req.fork.unwrap_or(false);
        let skills = self.profile_skills(&profile, ext)?;
        Ok(Prepared {
            req: req.clone(),
            profile,
            resolved,
            background,
            isolation,
            fork,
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

    /// Shared or worktree, resolved from request or profile.
    fn decide(&self, p: &Prepared, _batch_len: usize) -> Isolation {
        p.isolation
    }

    /// Run one foreground child to its end (the 10.1 entry point).
    pub async fn spawn(
        self: &Arc<Self>,
        req: AgentSpawnRequest,
        ctx: &ToolContext,
        _tool_call_id: Option<String>,
    ) -> Result<AgentResult, SpawnError> {
        let mut req = req;
        req.background = Some(false);
        match self
            .spawn_batch(vec![req], BatchOptions::default(), ctx)
            .await?
        {
            Spawned::Results(mut r) => r
                .pop()
                .ok_or_else(|| SpawnError::Refused("no result".into())),
            Spawned::Handles(_) => Err(SpawnError::Refused("unexpected background start".into())),
        }
    }

    /// Validate the whole batch, reserve it, start every child in its own
    /// supervised task, and wait for the results (foreground) or return the
    /// handles (background).
    pub async fn spawn_batch(
        self: &Arc<Self>,
        reqs: Vec<AgentSpawnRequest>,
        opts: BatchOptions,
        ctx: &ToolContext,
    ) -> Result<Spawned, SpawnError> {
        if reqs.is_empty() {
            return Err(SpawnError::Invalid("`agents` is empty.".into()));
        }
        // A parallel launch (every launch from the tools) is a background
        // child whatever the request or the profile says: its own worktree
        // under `auto`, the session's cancellation, awaited by a headless run.
        let batch_bg = if opts.background {
            Some(true)
        } else {
            opts.batch.then_some(opts.background)
        };
        let mut prepared = Vec::with_capacity(reqs.len());
        for (i, r) in reqs.iter().enumerate() {
            match self.prepare(r, &ctx.extensions, batch_bg) {
                Ok(p) => prepared.push(p),
                Err(e) if opts.batch => {
                    return Err(match e {
                        SpawnError::Invalid(m) => SpawnError::Invalid(format!("agents[{i}]: {m}")),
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
        let depth = subagent::depth_of(&ctx.extensions);
        let n = prepared.len() as u32;
        self.runtime
            .scheduler
            .reserve(&root, depth, n)
            .map_err(|e| SpawnError::Refused(format!("{e}.")))?;

        let isolations: Vec<Isolation> = prepared
            .iter()
            .map(|p| self.decide(p, prepared.len()))
            .collect();
        // One capture of the parent's state for every isolated child.
        let snapshot = if isolations.contains(&Isolation::Worktree) {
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
        // Parallel writers need their own worktrees: outside a git
        // repository that is refused here, before anything starts, rather
        // than several agents silently writing in the same folder.
        if let Some(Err(e)) = &snapshot {
            return Err(SpawnError::Refused(format!(
                "{e}. Sub-agents run in parallel, each in its own git worktree; here, pass \
                 `isolation: \"shared\"` to let them work in this folder (one writer at a \
                 time). Nothing was started."
            )));
        }

        let pctx = parent_ctx(ctx, depth);
        let sink = pctx.sink.clone();
        let run_token = subagent::run_token(&ctx.extensions).unwrap_or_default();
        let call_id = ctx
            .extensions
            .get::<bricks_tools::CurrentToolCall>()
            .map(|c| c.0.clone());

        let mut receivers = Vec::new();
        let mut handles_info = Vec::new();
        let mut ids: Vec<String> = Vec::new();
        for (i, (p, iso)) in prepared.into_iter().zip(isolations).enumerate() {
            let agent_id = match self.runtime.allocate_id() {
                Ok(id) => id,
                Err(e) => {
                    for id in &ids {
                        self.runtime.cancel(id);
                    }
                    return Err(SpawnError::Refused(format!("{e}.")));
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
                isolation: match iso {
                    Isolation::Worktree => "worktree".into(),
                    _ => "shared".into(),
                },
                task: shorten(p.req.prompt.trim(), 4_000).0,
                description: p.req.description.clone().filter(|d| !subagent::is_blank(d)),
                created_at: now_rfc3339(),
                batch_index: opts.batch.then_some(i),
                background: p.background,
                depth: depth + 1,
                branch: None,
                skills: Vec::new(),
            };
            let forked_history = if p.fork {
                let raw = ctx
                    .extensions
                    .get::<ParentHistory>()
                    .map(|h| (h.0)())
                    .unwrap_or_default();
                Some(truncate_fork_history(raw, call_id.as_deref()))
            } else {
                None
            };
            // A background child outlives its parent's turn (not its
            // session); a foreground one is cancelled with the parent's run.
            let cancel = if p.background {
                self.runtime.session_token.child_token()
            } else {
                run_token.child_token()
            };
            self.runtime
                .register(info.clone(), p.background, cancel.clone());
            self.emit(&sink, SubAgentEvent::Spawned(Box::new(info.clone())));
            let (tx, rx) = tokio::sync::oneshot::channel();
            let this = Arc::clone(self);
            let snap = snapshot.clone();
            let pc = pctx.clone();
            let child_info = info.clone();
            let handle = tokio::spawn(async move {
                let r = this
                    .run_one(
                        p,
                        child_info,
                        iso,
                        reasoning,
                        snap,
                        pc,
                        cancel,
                        ChildStart {
                            execution: 1,
                            history: forked_history,
                            worktree: None,
                        },
                    )
                    .await;
                let _ = tx.send(r);
            });
            if info.background {
                self.runtime.attach_task(&agent_id, handle);
            } else {
                match ctx.extensions.get::<LiveChildren>() {
                    Some(live) => {
                        live.0.lock().push(handle);
                    }
                    _ => {
                        self.runtime.attach_task(&agent_id, handle);
                    }
                }
            }
            ids.push(agent_id);
            receivers.push(rx);
            handles_info.push(info);
        }

        if opts.background || handles_info.iter().all(|i| i.background) {
            // `fail_fast` in parallel: the first child that does not complete
            // cancels the others of its batch.
            if opts.fail_fast && ids.len() > 1 {
                let runtime = Arc::clone(&self.runtime);
                tokio::spawn(async move {
                    use futures::stream::{FuturesUnordered, StreamExt};
                    let mut pending: FuturesUnordered<_> = receivers
                        .into_iter()
                        .enumerate()
                        .map(|(i, rx)| async move { (i, rx.await) })
                        .collect();
                    while let Some((i, r)) = pending.next().await {
                        if r.as_ref().is_ok_and(|r| r.status == "completed") {
                            continue;
                        }
                        for (j, id) in ids.iter().enumerate() {
                            if j != i {
                                runtime.cancel(id);
                            }
                        }
                        break;
                    }
                });
            }
            return Ok(Spawned::Handles(handles_info));
        }

        // Foreground: wait without holding this agent's slot or writer lease.
        let runtime = Arc::clone(&self.runtime);
        let fail_fast = opts.fail_fast;
        let results = super::runtime::while_waiting(&ctx.extensions, async move {
            use futures::stream::{FuturesUnordered, StreamExt};
            let mut pending: FuturesUnordered<_> = receivers
                .into_iter()
                .enumerate()
                .map(|(i, rx)| async move { (i, rx.await) })
                .collect();
            let mut out: Vec<Option<AgentResult>> = vec![None; ids.len()];
            let mut cancelled_rest = false;
            while let Some((i, r)) = pending.next().await {
                let r = r.ok();
                if fail_fast
                    && !cancelled_rest
                    && r.as_ref().is_none_or(|r| r.status != "completed")
                {
                    cancelled_rest = true;
                    for (j, id) in ids.iter().enumerate() {
                        if j != i {
                            runtime.cancel(id);
                        }
                    }
                }
                out[i] = r;
            }
            out
        })
        .await;
        let mut final_results = Vec::with_capacity(results.len());
        for (i, r) in results.into_iter().enumerate() {
            final_results.push(r.unwrap_or_else(|| {
                let info = &handles_info[i];
                AgentResult::lost(info)
            }));
        }
        Ok(Spawned::Results(final_results))
    }

    /// A new execution of an ended sub-agent, under the same identity: its
    /// stored conversation continues with `prompt`, with the profile, model,
    /// reasoning, tools, skills and workspace of its launch, through the same
    /// admission as a launch. Refused, before anything starts, when any of
    /// these is no longer the same or available. Returns at once, like a
    /// launch; `Managent wait` waits for it.
    pub async fn resume(
        self: &Arc<Self>,
        id: &str,
        prompt: &str,
        ctx: &ToolContext,
        viewer: Option<&str>,
    ) -> Result<SpawnInfo, SpawnError> {
        if subagent::is_blank(prompt) {
            return Err(SpawnError::Invalid(
                "`prompt` is empty: say what the sub-agent should do now.".into(),
            ));
        }
        let rec = self
            .runtime
            .record(id)
            .filter(|_| self.runtime.visible_to(id, viewer))
            .ok_or_else(|| SpawnError::Refused(format!("no sub-agent `{id}` in your scope.")))?;
        if !rec.state.is_terminal() {
            return Err(SpawnError::Refused(format!(
                "`{id}` is still {}: send it a message instead.",
                rec.state.as_str()
            )));
        }
        let Some(launch) = rec.launch.clone() else {
            return Err(SpawnError::Refused(format!(
                "`{id}` was started before resumes were recorded: its result can be read, but \
                 it cannot be resumed faithfully."
            )));
        };
        // The same profile, not a newer one under the same name.
        let profile = if launch.profile == neutral_profile().name
            && launch.profile_revision == neutral_profile().source.revision
        {
            neutral_profile()
        } else {
            let p = self
                .profiles
                .snapshot()
                .get(&launch.profile)
                .map_err(|e| SpawnError::Refused(format!("`{id}` cannot be resumed: {e}.")))?;
            if p.source.revision != launch.profile_revision {
                return Err(SpawnError::Refused(format!(
                    "`{id}` cannot be resumed: profile `{}` changed since its launch.",
                    launch.profile
                )));
            }
            p
        };
        // The same tools: a tool gone since launch is a refusal, never a
        // silent change of what the agent can do.
        let child_tools = self.build_child_tools(&profile, rec.info.depth);
        let available: Vec<String> = child_tools.iter().map(|t| t.name().to_string()).collect();
        if let Some(missing) = launch.tools.iter().find(|t| !available.contains(t)) {
            return Err(SpawnError::Refused(format!(
                "`{id}` cannot be resumed: its tool `{missing}` is no longer available."
            )));
        }
        let skills = self.profile_skills(&profile, &ctx.extensions)?;
        for was in &launch.skills {
            let same = skills
                .iter()
                .any(|a| a.name == was.name && Some(&a.revision) == was.revision.as_ref());
            if !same {
                return Err(SpawnError::Refused(format!(
                    "`{id}` cannot be resumed: its skill `{}` changed or is no longer available.",
                    was.name
                )));
            }
        }
        let history = self
            .stored_history(id)
            .map_err(|e| SpawnError::Refused(format!("`{id}` cannot be resumed: {e}.")))?;
        // Its worktree, when it still exists; a new one only when it never
        // produced changes (nothing to lose). Changes applied or discarded
        // are never brought back.
        let iso = if launch.isolation == "worktree" {
            Isolation::Worktree
        } else {
            Isolation::Shared
        };
        let worktree = match (iso, self.runtime.workspaces.worktree(id)) {
            (Isolation::Worktree, Some(w)) if w.state != "removed" && w.cwd.is_dir() => {
                Some((w.cwd.clone(), Some(w.branch.clone())))
            }
            (Isolation::Worktree, _)
                if rec.result.as_ref().is_some_and(|r| r.changeset.is_some()) =>
            {
                return Err(SpawnError::Refused(format!(
                    "`{id}` cannot be resumed: its changes were applied or discarded and its \
                     worktree is gone."
                )));
            }
            _ => None,
        };
        let snapshot = if iso == Isolation::Worktree && worktree.is_none() {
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

        let (execution, cancel) = self.runtime.begin_resume(id, viewer).map_err(|e| {
            SpawnError::Refused(match e {
                super::runtime::ResumeRefusal::Busy => {
                    format!("`{id}` is already being resumed.")
                }
                super::runtime::ResumeRefusal::NotEnded(s) => {
                    format!("`{id}` is still {}: send it a message instead.", s.as_str())
                }
                _ => format!("no sub-agent `{id}` in your scope."),
            })
        })?;
        // The new execution belongs to the run that resumed it (its usage,
        // its cancellation with that run's session).
        let mut info = rec.info.clone();
        if let Some(parent) = ctx.extensions.get::<AgentIdentity>() {
            info.root_run_id = parent.root_run_id.clone();
        }
        info.tool_call_id = ctx
            .extensions
            .get::<bricks_tools::CurrentToolCall>()
            .map(|c| c.0.clone());
        self.runtime.update_launch(&info, None);
        let pc = parent_ctx(ctx, info.depth.saturating_sub(1));
        self.set_state(
            &pc.sink,
            id,
            InstanceState::Queued,
            Some("resumed: waiting for a free slot".into()),
        );
        let resolved = Resolved {
            model: rec.info.model.clone(),
            reasoning: rec.info.reasoning.clone(),
            warnings: Vec::new(),
        };
        let p = Prepared {
            req: AgentSpawnRequest {
                prompt: prompt.to_string(),
                ..Default::default()
            },
            profile,
            resolved,
            background: true,
            isolation: iso,
            fork: false,
            skills,
        };
        let this = Arc::clone(self);
        let reasoning = launch.reasoning.clone();
        let start = ChildStart {
            execution,
            history: Some(history),
            worktree,
        };
        let child_info = info.clone();
        let handle = tokio::spawn(async move {
            let _ = this
                .run_one(p, child_info, iso, reasoning, snapshot, pc, cancel, start)
                .await;
        });
        self.runtime.attach_task(id, handle);
        Ok(info)
    }

    /// One child, from its workspace to its terminal state.
    #[allow(clippy::too_many_arguments)]
    async fn run_one(
        self: Arc<Self>,
        p: Prepared,
        mut info: SpawnInfo,
        iso: Isolation,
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
        let fail = |this: &Self, info: &SpawnInfo, status: &str, err: String| -> AgentResult {
            let mut r = this.finish_without_run(info, &p.resolved, status, Some(err), started);
            r.execution = execution;
            let state = if status == "cancelled" {
                InstanceState::Cancelled
            } else {
                InstanceState::Failed
            };
            this.set_state(&sink, &info.agent_id, state, r.error.clone());
            // The result first, then the totals it completes.
            this.emit(&sink, SubAgentEvent::Finished(Box::new(r.clone())));
            this.runtime.finish(&info.agent_id, r.clone());
            r
        };

        // Workspace: a resumed child keeps its worktree when it still exists.
        let mut cwd = pc.working_dir.clone();
        if let Some((dir, branch)) = &start.worktree {
            cwd = dir.clone();
            info.branch = branch.clone();
            info.workspace = dir.display().to_string();
        } else if iso == Isolation::Worktree {
            self.set_state(
                &sink,
                &id,
                InstanceState::Created,
                Some("preparing its worktree".into()),
            );
            let snap = match snapshot {
                Some(Ok(s)) => s,
                Some(Err(e)) => return fail(&self, &info, "failed", e.to_string()),
                None => return fail(&self, &info, "failed", "no snapshot".into()),
            };
            match self
                .runtime
                .workspaces
                .create(&snap, &info.root_run_id, &id)
                .await
            {
                Ok(wt) => {
                    cwd = wt.cwd.clone();
                    info.branch = Some(wt.branch.clone());
                    info.workspace = wt.cwd.display().to_string();
                }
                Err(e) => return fail(&self, &info, "failed", e.to_string()),
            }
        }
        if cancel.is_cancelled() {
            return self
                .close_isolated(
                    fail(
                        &self,
                        &info,
                        "cancelled",
                        "cancelled before starting".into(),
                    ),
                    iso,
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
                    .close_isolated(fail(&self, &info, "failed", e), iso)
                    .await;
            }
        };

        // A slot (queued when none is free).
        let s2 = sink.clone();
        let id2 = id.clone();
        let this2 = Arc::clone(&self);
        let permit = match self
            .runtime
            .scheduler
            .acquire(&cancel, move || {
                this2.set_state(
                    &s2,
                    &id2,
                    InstanceState::Queued,
                    Some("waiting for a free slot ([agents] max_concurrent)".into()),
                );
            })
            .await
        {
            Ok(p) => p,
            Err(super::runtime::AdmissionError::Cancelled) => {
                return self
                    .close_isolated(
                        fail(&self, &info, "cancelled", "cancelled while queued".into()),
                        iso,
                    )
                    .await;
            }
            Err(e) => {
                return self
                    .close_isolated(fail(&self, &info, "failed", e.to_string()), iso)
                    .await;
            }
        };

        let lease = super::runtime::ActivityLease::new(
            Arc::clone(&self.runtime.scheduler),
            permit,
            cancel.clone(),
        );
        self.set_state(&sink, &id, InstanceState::Starting, None);

        let applied_reasoning = reasoning.clone();
        let (child, skills, tool_names) = match self
            .build_child(
                &info,
                &p.profile,
                &p.skills,
                &p.resolved,
                reasoning,
                provider,
                &pc,
                &cwd,
                iso,
                &cancel,
                Arc::clone(&lease),
                start.history.clone(),
            )
            .await
        {
            Ok(c) => c,
            Err(e) => {
                lease.release().await;
                return self
                    .close_isolated(fail(&self, &info, "failed", e), iso)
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
        // What `status` and a later resume read: the real workspace, branch,
        // skills, and the launch as it ran (kept from the first execution).
        let launch = (execution == 1).then(|| LaunchRecord {
            profile: p.profile.name.clone(),
            profile_source: p.profile.source.label.clone(),
            profile_revision: p.profile.source.revision.clone(),
            model: p.resolved.model.applied.clone(),
            reasoning: applied_reasoning,
            tools: tool_names,
            skills: info.skills.clone(),
            isolation: info.isolation.clone(),
            workspace: info.workspace.clone(),
            branch: info.branch.clone(),
            permissions: format!(
                "parent policy, scoped to {} ({})",
                p.profile.name,
                p.profile.permissions.as_str()
            ),
        });
        self.runtime.update_launch(&info, launch);

        let prompt = match p.req.context.as_deref().filter(|c| !subagent::is_blank(c)) {
            Some(c) => format!(
                "{}\n\n## Context given by the parent agent\n\n{}",
                p.req.prompt.trim(),
                c.trim()
            ),
            None => p.req.prompt.trim().to_string(),
        };
        let mut r = self
            .run_child(
                child,
                prompt,
                &info,
                &p.resolved,
                sink.clone(),
                cancel.clone(),
                started,
                execution,
            )
            .await;
        r.skills = info.skills.clone();
        r.execution = execution;
        lease.release().await;

        // The work of an isolated child: a ChangeSet (or nothing).
        if iso == Isolation::Worktree {
            match self
                .runtime
                .workspaces
                .finalize(&id, &p.req.prompt, r.commands.clone())
                .await
            {
                Ok(Some(cs)) => {
                    r.changeset = Some(cs.id.clone());
                    r.files_changed = cs.files.iter().map(|f| f.path.clone()).collect();
                    self.emit(&sink, SubAgentEvent::ChangesReady(Box::new(cs)));
                }
                Ok(None) => {}
                Err(e) => r
                    .warnings
                    .push(format!("changes of {id} not collected: {e}")),
            }
        }
        let state = match r.status.as_str() {
            "completed" => InstanceState::Completed,
            "incomplete" => InstanceState::Incomplete,
            "cancelled" => InstanceState::Cancelled,
            _ => InstanceState::Failed,
        };
        self.set_state(&sink, &id, state, r.error.clone());
        self.emit(&sink, SubAgentEvent::Finished(Box::new(r.clone())));
        self.runtime.finish(&id, r.clone());
        r
    }

    /// After a failure, an isolated child's untouched worktree goes away.
    async fn close_isolated(&self, r: AgentResult, iso: Isolation) -> AgentResult {
        if iso == Isolation::Worktree && self.runtime.workspaces.worktree(&r.agent_id).is_some() {
            let _ = self
                .runtime
                .workspaces
                .finalize(&r.agent_id, "", Vec::new())
                .await;
        }
        r
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_child(
        &self,
        child: Arc<Agent>,
        prompt: String,
        info: &SpawnInfo,
        resolved: &Resolved,
        sink: Option<SubAgentSink>,
        cancel: CancellationToken,
        started: Instant,
        execution: u32,
    ) -> AgentResult {
        let agent_id = info.agent_id.clone();
        self.set_state(&sink, &agent_id, InstanceState::Running, None);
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
        ));
        let cancel_watch = {
            let token = cancel.clone();
            let rt = Arc::clone(&self.runtime);
            let s = sink.clone();
            let id = agent_id.clone();
            tokio::spawn(async move {
                token.cancelled().await;
                if rt.set_state(
                    &id,
                    InstanceState::Cancelling,
                    Some("cancellation requested".into()),
                ) {
                    let ev = SubAgentEvent::State {
                        agent_id: id.clone(),
                        state: InstanceState::Cancelling,
                        reason: Some("cancellation requested".into()),
                        execution: rt.execution(&id).unwrap_or(1),
                    };
                    if rt.has_session_sink() {
                        rt.emit(AgentEvent::SubAgent(ev));
                    } else if let Some(s) = &s {
                        (s.0)(AgentEvent::SubAgent(ev));
                    }
                }
            })
        };
        let input = crate::UserInput::text(prompt);
        // Its message queue, reachable by its identity while it runs:
        // Messagent delivers there, at the next
        // model request (never between a tool call and its result).
        let run_cancel = child.begin_run();
        let controls = Arc::new(crate::events::StreamControls::new(run_cancel.clone()));
        self.runtime
            .set_controls(&agent_id, execution, Some(Arc::clone(&controls)));
        let policy = Arc::clone(&child.permission_policy);
        let result = crate::runner::run_prepared_controlled(
            &child,
            &input,
            tx,
            run_cancel,
            Some(Arc::clone(&controls)),
            policy,
        )
        .await;
        controls.finish();
        self.runtime.set_controls(&agent_id, execution, None);
        cancel_watch.abort();
        let partial = subagent::partial_text(&child);
        // What it spent, also when it failed or was cancelled.
        let spent = child.usage();
        let transcript = self.store_transcript(&agent_id, &child);
        // Its jobs end with it (the session agent's live with the session).
        if let Some(j) = child.extensions.get::<bricks_tools::jobs::JobsHandle>() {
            j.0.stop_owned_by(&agent_id).await;
        }
        // Close the child's shell and jobs, then let go of it: its event
        // stream ends with it.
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
        _iso: Isolation,
        cancel: &CancellationToken,
        lease: Arc<super::runtime::ActivityLease>,
        history: Option<Vec<bricks_types::Message>>,
    ) -> Result<(Arc<Agent>, Vec<SkillLoad>, Vec<String>), String> {
        // The parent's tools (rebuilt) and delegation tools of this runtime.
        let child_depth = info.depth;
        let tools = self.build_child_tools(profile, child_depth);
        let (memory_access, child_memory) =
            self.resolve_child_memory(profile, pc.long_term_memory.as_ref());
        let parent_memory_paths = pc
            .long_term_memory
            .as_ref()
            .map(|m| m.paths())
            .unwrap_or_default();
        let names: Vec<String> = tools.iter().map(|t| t.name().to_string()).collect();
        let ext = subagent::child_extensions(pc.depth);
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
        ext.insert(super::runtime::LeaseHandle(lease));
        if let Some(j) = &pc.jobs {
            ext.insert(j.clone());
        }
        ext.insert(super::runtime::RuntimeHandle(Arc::clone(&self.runtime)));
        if child_depth < self.settings.max_depth {
            ext.insert(SpawnerHandle(Arc::clone(self)));
        }
        // The profile's skills, as validated before the launch: whole, in
        // the system prompt (where compaction never removes them).
        // Assembled for each of its requests, from its own tools, model,
        // directory and plan.
        let mut prompt = child_prompt_options(profile, cwd);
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
                allow_browser_delegation: child_depth < self.settings.max_depth,
            }));
        }
        let agent = Arc::new(
            b.build()
                .map_err(|e| format!("cannot build the sub-agent: {e}"))?,
        );
        let weak = Arc::downgrade(&agent);
        agent.extensions.insert(ParentHistory(Arc::new(move || {
            weak.upgrade().map(|a| a.messages()).unwrap_or_default()
        })));
        if let Some(m) = &pc.mcp_manager {
            agent.adopt_mcp(Arc::clone(m)).await;
        }
        Ok((agent, skills, names))
    }

    /// The child's conversation as it continues (`<id>.json`, the active
    /// history a resume starts from) and complete (`<id>.history.json`, the
    /// raw history, never shortened). Written atomically.
    fn store_transcript(&self, id: &str, child: &Agent) -> Option<String> {
        let dir = self.artifacts_dir.as_ref()?;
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

    /// The active history a resume continues, as stored at the end of the
    /// last execution.
    fn stored_history(&self, id: &str) -> Result<Vec<bricks_types::Message>, String> {
        let dir = self
            .artifacts_dir
            .as_ref()
            .ok_or("this session keeps no sub-agent transcripts")?;
        let text = std::fs::read(dir.join(format!("{id}.json")))
            .map_err(|_| format!("the transcript of `{id}` is missing"))?;
        serde_json::from_slice(&text)
            .map_err(|e| format!("the transcript of `{id}` is unreadable: {e}"))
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
            changeset: None,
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
    crate::system_prompt::SystemPromptOptions {
        prefix: Some(crate::system_prompt::SystemPromptPrefix::SubAgent),
        is_non_interactive: true,
        working_directory: Some(wd.display().to_string()),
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
    if let Some(cs) = &r.changeset {
        out.push_str(&format!(
            "\nChangeSet {cs}: not applied. Review it (inspect_changes, check_changes), then \
             apply_changes."
        ));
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
        child_depth: u32,
    ) -> Vec<Box<dyn bricks_tools::Tool>> {
        let mut tools = subagent::child_tools((self.tools)(), &[]);
        if child_depth < self.settings.max_depth {
            if profile.allows_tool("Agent") {
                tools.push(Box::new(super::tool::NativeAgentTool::new(Arc::clone(
                    self,
                ))));
            }
            if profile.allows_tool("Managent") {
                tools.push(Box::new(super::tool::ManagentTool::new(Arc::clone(self))));
            }
            if profile.allows_tool("Messagent") && !tools.iter().any(|t| t.name() == "Messagent") {
                tools.push(Box::new(super::messagent::MessagentTool));
            }
        }
        tools.retain(|t| profile.allows_tool(t.name()));
        tools
    }
}

/// Forward a child agent's stream events as `SubAgentEvent`s immediately.
async fn forward_child_events(
    mut rx: tokio::sync::mpsc::Receiver<AgentEvent>,
    agent_id: String,
    shared: bool,
    rt: Arc<super::runtime::AgentRuntime>,
    sink: Option<SubAgentSink>,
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
            AgentEvent::TextDelta(text) => Some(SubAgentEvent::TextDelta {
                agent_id: agent_id.clone(),
                text,
            }),
            AgentEvent::ThinkingDelta(text) => Some(SubAgentEvent::ThinkingDelta {
                agent_id: agent_id.clone(),
                text,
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
                    changeset_id: None,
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

    fn prof(model: ModelPref, effort: Option<&str>) -> AgentProfile {
        let mut p = (*neutral_profile()).clone();
        p.name = "x".into();
        p.model = model;
        p.effort = effort.map(String::from);
        p
    }

    #[test]
    fn precedence_request_profile_parent() {
        let s = DelegationSettings::default();
        let p = prof(ModelPref::Explicit("p/custom".into()), Some("high"));
        let r = resolve(
            &AgentSpawnRequest::default(),
            &p,
            &parent(Some("deep")),
            &models(),
            &s,
        )
        .unwrap();
        assert_eq!(r.model.applied, "p/custom");
        assert_eq!(r.reasoning.applied, "high");
        let req = AgentSpawnRequest {
            model: Some("inherit".into()),
            ..Default::default()
        };
        let r = resolve(&req, &p, &parent(Some("deep")), &models(), &s).unwrap();
        assert_eq!(r.model.applied, "p/fast");
        // The profile's `high` is not a profile of p/fast: inherited `deep`.
        assert_eq!(r.reasoning.applied, "deep");
        assert!(r.warnings[0].contains("does not have"));
    }

    #[test]
    fn custom_reasoning_ids_and_aliases() {
        let mut s = DelegationSettings::default();
        let p = prof(ModelPref::Inherit, Some("high"));
        // No alias: the parent's compatible profile.
        let r = resolve(
            &AgentSpawnRequest::default(),
            &p,
            &parent(Some("quick")),
            &models(),
            &s,
        )
        .unwrap();
        assert_eq!(r.reasoning.applied, "quick");
        // With an explicit alias.
        s.reasoning_aliases.insert("high".into(), "deep".into());
        let r = resolve(
            &AgentSpawnRequest::default(),
            &p,
            &parent(Some("quick")),
            &models(),
            &s,
        )
        .unwrap();
        assert_eq!(r.reasoning.applied, "deep");
        assert!(r.reasoning.reason.as_deref().unwrap().contains("alias"));
        // A custom, non-English id is accepted as is.
        let req = AgentSpawnRequest {
            model: Some("p/custom".into()),
            effort: Some("réfléchi".into()),
            ..Default::default()
        };
        let r = resolve(&req, &p, &parent(None), &models(), &s).unwrap();
        assert_eq!(r.reasoning.applied, "réfléchi");
    }

    #[test]
    fn inconsistent_explicit_overrides_are_refused() {
        let s = DelegationSettings::default();
        let p = prof(ModelPref::Inherit, None);
        let bad_model = AgentSpawnRequest {
            model: Some("q/unknown".into()),
            ..Default::default()
        };
        let e = resolve(&bad_model, &p, &parent(None), &models(), &s).unwrap_err();
        assert!(e.contains("not configured") && e.contains("p/fast"), "{e}");
        let bad_reasoning = AgentSpawnRequest {
            effort: Some("high".into()),
            ..Default::default()
        };
        let e = resolve(&bad_reasoning, &p, &parent(None), &models(), &s).unwrap_err();
        assert!(e.contains("quick, deep"), "{e}");
        let invalid_effort = AgentSpawnRequest {
            effort: Some("very high".into()),
            ..Default::default()
        };
        let e = resolve(&invalid_effort, &p, &parent(None), &models(), &s).unwrap_err();
        assert!(e.contains("effort"), "{e}");
    }

    #[test]
    fn truncate_fork_history_removes_in_flight_and_unanswered_tool_uses() {
        use bricks_types::{ContentBlock, Message};

        let hist = vec![
            Message::user("start"),
            Message::assistant_blocks(vec![
                ContentBlock::Text {
                    text: "reading".into(),
                },
                ContentBlock::ToolUse {
                    id: "t1".into(),
                    name: "Read".into(),
                    input: serde_json::json!({}),
                },
            ]),
            Message::user_blocks(vec![ContentBlock::ToolResult {
                tool_use_id: "t1".into(),
                content: bricks_types::ToolResultContent::Text("ok".into()),
                is_error: Some(false),
            }]),
            Message::assistant_blocks(vec![
                ContentBlock::Text {
                    text: "delegating".into(),
                },
                ContentBlock::ToolUse {
                    id: "call_agent".into(),
                    name: "Agent".into(),
                    input: serde_json::json!({}),
                },
                ContentBlock::ToolUse {
                    id: "call_other".into(),
                    name: "Read".into(),
                    input: serde_json::json!({}),
                },
            ]),
        ];
        let trimmed = truncate_fork_history(hist.clone(), Some("call_agent"));
        assert_eq!(trimmed.len(), 3);
        assert!(crate::compact::find_unanswered_tool_uses(&trimmed).is_empty());

        let trimmed_no_id = truncate_fork_history(hist, None);
        assert_eq!(trimmed_no_id.len(), 3);
        assert!(crate::compact::find_unanswered_tool_uses(&trimmed_no_id).is_empty());
    }

    /// A sub-agent's calls go through its parent's engine, read at each
    /// decision: a change of the session's policy reaches a running child.
    /// Its Ask runs without asking anyone, interactive or not, and a Deny holds.
    #[tokio::test]
    async fn a_sub_agent_follows_the_policy_of_its_session() {
        use crate::control::{ApprovalBroker, BrokerApprover};
        use crate::permission::{PermissionEngine, PermissionProfile, PolicyCell, SessionPolicy};
        use bricks_tools::permissions::{PermissionDecision, PermissionPolicy, PermissionRequest};
        use bricks_tools::{PermissionLevel, ToolCategory};

        for interactive in [true, false] {
            let cell = PolicyCell::new(SessionPolicy::chosen(PermissionProfile::Ask), 0);
            let broker = ApprovalBroker::new(interactive);
            let (tx, _rx) = tokio::sync::mpsc::channel(64);
            broker.begin_run(tx, tokio_util::sync::CancellationToken::new());
            let parent: Arc<dyn PermissionPolicy> = Arc::new(PermissionEngine::new(
                cell.clone(),
                Arc::new(BrokerApprover::new(broker.clone())),
            ));
            let child: Arc<dyn PermissionPolicy> = Arc::new(ChildPolicy {
                inner: parent,
                agent_id: "sub_0000".into(),
                profile_name: "general".into(),
                permissions: ProfilePermissions::Inherit,
            });
            let request = || PermissionRequest {
                tool_name: "Write".into(),
                tool_input: serde_json::json!({}),
                permission_level: PermissionLevel::Write,
                category: ToolCategory::FileSystem,
                description: "write".into(),
                id: "call".into(),
                preview: None,
                agent_id: None,
                policy_revision: None,
            };

            // ASK: the child's Write runs; nobody is asked.
            let d = child.check(&request()).await;
            assert!(
                matches!(d, PermissionDecision::Allow),
                "{interactive}: {d:?}"
            );
            assert!(broker.pending().is_empty(), "{interactive}");

            // EXECUTE, reached by the running child at its next decision.
            cell.set(SessionPolicy::chosen(PermissionProfile::Execute));
            let d = child.check(&request()).await;
            assert!(matches!(d, PermissionDecision::Allow));
            assert!(broker.pending().is_empty());

            // CUSTOM with a denial: refused, nobody asked.
            let mut custom = SessionPolicy::chosen(PermissionProfile::Custom);
            custom
                .custom
                .tools
                .insert("Write".into(), crate::permission::PermissionEffect::Deny);
            cell.set(custom);
            let d = child.check(&request()).await;
            assert!(matches!(d, PermissionDecision::Deny(r) if r.contains("own rule")));
            assert!(broker.pending().is_empty());
        }
    }

    #[tokio::test]
    async fn profile_permissions_read_only_and_ask_are_enforced_in_child_policy() {
        use crate::permission::{PermissionEngine, PermissionProfile, PolicyCell, SessionPolicy};
        use bricks_tools::permissions::{
            InteractivePolicy, PermissionDecision, PermissionPolicy, PermissionRequest,
        };
        use bricks_tools::{PermissionLevel, ToolCategory};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let make_req = |tool: &str, level: PermissionLevel, cat: ToolCategory| PermissionRequest {
            tool_name: tool.into(),
            tool_input: serde_json::json!({}),
            permission_level: level,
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
        let cell = PolicyCell::new(SessionPolicy::chosen(PermissionProfile::Ask), 1);
        let engine: Arc<dyn PermissionPolicy> = Arc::new(PermissionEngine::new(cell, approver));

        // ReadOnly: allows Read, denies Write and Bash without asking.
        let ro = ChildPolicy {
            inner: Arc::clone(&engine),
            agent_id: "sub_0000".into(),
            profile_name: "ro".into(),
            permissions: ProfilePermissions::ReadOnly,
        };
        assert!(matches!(
            ro.check(&make_req(
                "Read",
                PermissionLevel::ReadOnly,
                ToolCategory::FileSystem
            ))
            .await,
            PermissionDecision::Allow
        ));
        assert!(matches!(
            ro.check(&make_req("Write", PermissionLevel::Write, ToolCategory::FileSystem)).await,
            PermissionDecision::Deny(r) if r.contains("read_only")
        ));
        assert!(matches!(
            ro.check(&make_req("Bash", PermissionLevel::Execute, ToolCategory::Shell)).await,
            PermissionDecision::Deny(r) if r.contains("read_only")
        ));
        assert_eq!(asks.load(Ordering::SeqCst), 0);

        // Ask: local Read does not ask; Write asks the approver.
        let ask = ChildPolicy {
            inner: Arc::clone(&engine),
            agent_id: "sub_0001".into(),
            profile_name: "ask_prof".into(),
            permissions: ProfilePermissions::Ask,
        };
        assert!(matches!(
            ask.check(&make_req(
                "Read",
                PermissionLevel::ReadOnly,
                ToolCategory::FileSystem
            ))
            .await,
            PermissionDecision::Allow
        ));
        assert_eq!(asks.load(Ordering::SeqCst), 0);
        assert!(matches!(
            ask.check(&make_req(
                "Write",
                PermissionLevel::Write,
                ToolCategory::FileSystem
            ))
            .await,
            PermissionDecision::AllowOnce
        ));
        assert_eq!(asks.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn resolve_child_memory_respects_profile_and_setting() {
        use super::super::profile::{
            AgentProfile, Isolation, MemoryAccess, ModelPref, ProfilePermissions, ProfileScope,
            ProfileSource, ToolPolicy,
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
            model: ModelPref::Inherit,
            effort: None,
            isolation: Isolation::Shared,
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
                max_depth: 2,
                max_queued: 10,
                admission_timeout: Some(std::time::Duration::from_secs(1)),
                background_drain: std::time::Duration::from_secs(1),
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
        fn permission_level(&self) -> bricks_tools::PermissionLevel {
            bricks_tools::PermissionLevel::ReadOnly
        }
        async fn execute(&self, _: serde_json::Value, _: &ToolContext) -> bricks_tools::ToolResult {
            bricks_tools::ToolResult::success("ok")
        }
    }

    struct StubToolLender {
        active: Vec<Arc<dyn Tool>>,
        deferred: Vec<Arc<dyn Tool>>,
        instructions: Vec<(String, String)>,
    }

    impl crate::ToolLender for StubToolLender {
        fn tools(&self) -> Vec<Arc<dyn Tool>> {
            self.active.clone()
        }

        fn deferred_tools(&self) -> Vec<Arc<dyn Tool>> {
            self.deferred.clone()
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
                stub_tool("mcp__demo__ping"),
                stub_tool("ExtraActive"),
            ],
            deferred: vec![
                stub_tool("Browser"),
                stub_tool("ExtraDeferred"),
                // Duplicate name across active + deferred should be deduplicated on promotion.
                stub_tool("mcp__demo__ping"),
            ],
            instructions: vec![("demo".into(), "Use demo carefully.".into())],
        });

        let names_of = |tools: Vec<Arc<dyn Tool>>| -> Vec<String> {
            tools.into_iter().map(|t| t.name().to_string()).collect()
        };

        // Allow: filters active, promotes allowed deferred tools, clears deferred_tools().
        let allow_lender = ProfileFilteredLender {
            inner: Arc::clone(&inner),
            policy: ToolPolicy::Allow(vec!["Browser".into(), "Read".into(), "mcp__*".into()]),
            allow_browser_delegation: true,
        };
        assert_eq!(
            names_of(allow_lender.tools()),
            vec!["mcp__demo__ping", "Browser"]
        );
        assert!(allow_lender.deferred_tools().is_empty());
        assert_eq!(
            allow_lender.mcp_instructions(),
            vec![("demo".into(), "Use demo carefully.".into())]
        );

        // Deny: filters both active and deferred tools without promoting deferred tools.
        let deny_lender = ProfileFilteredLender {
            inner: Arc::clone(&inner),
            policy: ToolPolicy::Deny(vec!["ExtraActive".into(), "ExtraDeferred".into()]),
            allow_browser_delegation: true,
        };
        assert_eq!(
            names_of(deny_lender.tools()),
            vec!["browser_use", "mcp__demo__ping"]
        );
        assert_eq!(
            names_of(deny_lender.deferred_tools()),
            vec!["Browser", "mcp__demo__ping"]
        );
        assert_eq!(
            deny_lender.mcp_instructions(),
            vec![("demo".into(), "Use demo carefully.".into())]
        );

        // Inherit: passes through active and deferred tools without promoting deferred tools.
        let inherit_lender = ProfileFilteredLender {
            inner: Arc::clone(&inner),
            policy: ToolPolicy::Inherit,
            allow_browser_delegation: true,
        };
        assert_eq!(
            names_of(inherit_lender.tools()),
            vec!["browser_use", "mcp__demo__ping", "ExtraActive"]
        );
        assert_eq!(
            names_of(inherit_lender.deferred_tools()),
            vec!["Browser", "ExtraDeferred", "mcp__demo__ping"]
        );

        // At max delegation depth, `browser_use` is withheld while `Browser` stays deferred.
        let max_depth_lender = ProfileFilteredLender {
            inner: Arc::clone(&inner),
            policy: ToolPolicy::Inherit,
            allow_browser_delegation: false,
        };
        assert_eq!(
            names_of(max_depth_lender.tools()),
            vec!["mcp__demo__ping", "ExtraActive"]
        );
        assert_eq!(
            names_of(max_depth_lender.deferred_tools()),
            vec!["Browser", "ExtraDeferred", "mcp__demo__ping"]
        );
    }

    #[tokio::test]
    async fn spawner_with_tool_lender_promotes_browser_for_browser_profile_and_keeps_browser_use_active_for_general()
     {
        let stub_tool = |name: &'static str| -> Arc<dyn Tool> { Arc::new(StubLendedTool { name }) };
        let lender: Arc<dyn crate::ToolLender> = Arc::new(StubToolLender {
            active: vec![stub_tool("browser_use")],
            deferred: vec![stub_tool("Browser")],
            instructions: Vec::new(),
        });

        let catalog: Arc<dyn ModelCatalog> = crate::control::scripted::ScriptedCatalog::new(
            &["a"],
            crate::control::scripted::Script::new(vec![]),
        );
        let profiles = Arc::new(ProfileCatalog::new(super::super::ProfileSources::default()));
        let mut bricks = BricksConfig::default();
        bricks.agents.max_depth = 2;
        let spawner = Arc::new(
            AgentSpawner::new(
                Arc::clone(&catalog),
                Arc::clone(&profiles),
                Arc::new(bricks_tools::filesystem),
                bricks,
            )
            .with_tool_lender(lender),
        );

        let build_child_for = |profile_name: &str, child_depth: u32| {
            let spawner = Arc::clone(&spawner);
            let catalog = Arc::clone(&catalog);
            let profile = profiles.get(profile_name).unwrap();
            let agent_id = format!("sub_{profile_name}");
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
                    description: None,
                    created_at: "now".into(),
                    batch_index: None,
                    background: false,
                    depth: child_depth,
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
                    web: None,
                    depth: child_depth.saturating_sub(1),
                    sink: None,
                    jobs: None,
                    shell: None,
                    skills: None,
                    long_term_memory: None,
                };
                let cancel = CancellationToken::new();
                let permit = spawner
                    .runtime
                    .scheduler
                    .acquire(&cancel, || {})
                    .await
                    .unwrap();
                let lease = super::super::runtime::ActivityLease::new(
                    Arc::clone(&spawner.runtime.scheduler),
                    permit,
                    cancel.clone(),
                );
                let provider = catalog.build("test/a", None).unwrap();
                let (agent, _, _) = spawner
                    .build_child(
                        &info,
                        &profile,
                        &[],
                        &resolved,
                        None,
                        provider,
                        &pc,
                        dir.path(),
                        Isolation::Shared,
                        &cancel,
                        Arc::clone(&lease),
                        None,
                    )
                    .await
                    .unwrap();
                lease.release().await;
                agent.refresh_lent_tools();
                agent
            }
        };

        // `browser` profile at depth 1 (< max_depth 2): Browser promoted upfront, no browser_use, no LoadTools.
        let browser_agent = build_child_for("browser", 1).await;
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
        assert!(
            !browser_tools.contains(&crate::deferred::LOAD_TOOLS.to_string()),
            "browser profile should not have deferred LoadTools: {browser_tools:?}"
        );
        assert!(browser_agent.extensions.get::<SpawnerHandle>().is_some());

        // `general` profile at depth 1 (< max_depth 2): browser_use active, Browser deferred via LoadTools, SpawnerHandle present.
        let general_depth1 = build_child_for("general", 1).await;
        let general_depth1_tools: Vec<String> = general_depth1
            .tool_list()
            .iter()
            .map(|t| t.name().to_string())
            .collect();
        assert!(
            general_depth1_tools.contains(&"browser_use".to_string()),
            "general profile below max_depth must expose browser_use upfront: {general_depth1_tools:?}"
        );
        assert!(general_depth1.extensions.get::<SpawnerHandle>().is_some());

        // `general` profile at depth 2 (== max_depth 2): browser_use withheld, Browser still deferred via LoadTools, no SpawnerHandle.
        let general_agent = build_child_for("general", 2).await;
        let general_tools: Vec<String> = general_agent
            .tool_list()
            .iter()
            .map(|t| t.name().to_string())
            .collect();
        assert!(
            !general_tools.contains(&"browser_use".to_string()),
            "general profile at max_depth must not expose undelegatable browser_use: {general_tools:?}"
        );
        assert!(
            general_tools.contains(&crate::deferred::LOAD_TOOLS.to_string()),
            "general profile must offer LoadTools for deferred Browser: {general_tools:?}"
        );
        assert!(
            !general_tools.contains(&"Browser".to_string()),
            "general profile must keep Browser deferred until loaded: {general_tools:?}"
        );
        assert!(general_agent.tool_by_name("Browser").is_some());
        assert!(general_agent.extensions.get::<SpawnerHandle>().is_none());
    }
}
