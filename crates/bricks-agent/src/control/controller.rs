//! The engine's narrow entry point for frontends.
//!
//! A [`Controller`] owns one session's agent and turns [`Command`]s into
//! engine calls, and the agent's events into [`Envelope`]s on an
//! [`EventStream`]. It does not run the agentic loop itself: runs, tools,
//! compaction, memory recall and maintenance stay in the agent.
//!
//! Rules while a run is active:
//! * `cancel` is always accepted and reaches the run at once;
//! * `set_model` is accepted and applies from the run's next turn
//!   (`model_changed` says so);
//! * `submit`, `resume`, `compact` and `clear_context` are refused with a
//!   `command_rejected` event: a second prompt is never started silently.

use super::approval::{ApprovalBroker, ApprovalRequest, BrokerApprover};
use super::attach::{self, AttachLimits};
use super::protocol::*;
use super::queue::EventQueue;
use super::session::{SessionMeta, SessionScope, SessionSummary};
use crate::events::AgentEvent;
use crate::permission::{PermissionStore, PolicyCell, SessionPolicy, ToolGroup};
use crate::{Agent, BricksConfig, CompactReason};
use bricks_memory::{JsonlMemory, LongTermMemory, Memory};
use bricks_provider::Provider;
use bricks_tools::Tool;
use bricks_tools::permissions::CallFacts;
use bricks_types::{BricksError, Message, Usage};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

// ─── Models ──────────────────────────────────────────────────────────────────

/// A selectable reasoning profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProfileChoice {
    pub id: String,
    pub label: String,
}

/// A selectable model, as the configuration declares it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelChoice {
    /// `provider_id/model_id`.
    pub selection: String,
    pub name: String,
    pub provider: String,
    pub profiles: Vec<ProfileChoice>,
    pub default_profile: Option<String>,
    pub max_input_tokens: u64,
    /// Input modalities the model declares (`text`, `image`, ...).
    pub input: Vec<String>,
    /// A price is configured (otherwise costs are unknown).
    pub priced: bool,
}

/// Where models come from: the provider registry (`providers.toml`), or a
/// test double.
pub trait ModelCatalog: Send + Sync {
    fn models(&self) -> Vec<ModelChoice>;
    /// The provider of `selection`, with `reasoning` checked against the
    /// model's profiles.
    fn build(&self, selection: &str, reasoning: Option<&str>) -> Result<Box<dyn Provider>, String>;
    /// `selection` is configured, offered in the lists or not (a disabled
    /// model still serves the sessions that use it).
    fn knows(&self, selection: &str) -> bool {
        self.models().iter().any(|c| c.selection == selection)
    }
    /// Changes whenever the models or their parameters change. A session
    /// rebuilds its provider at its next run when this differs from the
    /// revision its provider was built with. Constant catalogs keep the
    /// default.
    fn revision(&self) -> u64 {
        0
    }
}

impl ModelCatalog for bricks_provider::ProviderRegistry {
    fn knows(&self, selection: &str) -> bool {
        self.resolve(selection).is_ok()
    }

    fn models(&self) -> Vec<ModelChoice> {
        self.models()
            .iter()
            .filter_map(|m| {
                let r = self.resolve(&m.selection()).ok()?;
                Some(ModelChoice {
                    selection: r.selection(),
                    name: r.model_name.clone(),
                    provider: r.provider_name.clone(),
                    profiles: r
                        .reasoning
                        .profiles
                        .iter()
                        .map(|p| ProfileChoice {
                            id: p.id.clone(),
                            label: p.label().to_string(),
                        })
                        .collect(),
                    default_profile: r.reasoning.initial().map(|p| p.id.clone()),
                    max_input_tokens: r.limits.max_input_tokens,
                    input: r.declared.input.iter().map(|m| m.to_string()).collect(),
                    priced: r.pricing.is_some(),
                })
            })
            .collect()
    }

    fn build(&self, selection: &str, reasoning: Option<&str>) -> Result<Box<dyn Provider>, String> {
        let r = self.resolve(selection).map_err(|e| e.to_string())?;
        if let Some(p) = reasoning
            && !r.reasoning.profiles.iter().any(|x| x.id == p)
        {
            let known: Vec<&str> = r.reasoning.profiles.iter().map(|x| x.id.as_str()).collect();
            return Err(format!(
                "model `{selection}` has no reasoning profile `{p}`; its profiles: {}",
                if known.is_empty() {
                    "(none)".to_string()
                } else {
                    known.join(", ")
                }
            ));
        }
        Ok(Box::new(r.build_provider().map_err(|e| e.to_string())?))
    }
}

// ─── Configuration ───────────────────────────────────────────────────────────

/// Builds the tools of each agent.
pub type ToolFactory = Arc<dyn Fn() -> Vec<Box<dyn Tool>> + Send + Sync>;

/// What a controller needs, assembled by the frontend from the existing
/// loaders (`ProviderRegistry::load`, `BricksConfig::load`).
#[derive(Clone)]
pub struct EngineConfig {
    /// Working directory of new sessions (resumed sessions keep theirs).
    pub working_dir: PathBuf,
    /// Project identifier recorded on new sessions (`None` means no project).
    pub project_id: Option<String>,
    /// Additional folders belonging to the same project (re-resolved on open).
    pub extra_folders: Vec<PathBuf>,
    pub catalog: Arc<dyn ModelCatalog>,
    pub bricks: BricksConfig,
    /// Session store directory (`JsonlMemory`).
    pub sessions_dir: PathBuf,
    /// Whether a person can answer approval requests.
    pub interactive: bool,
    pub tools: ToolFactory,
    pub system_prompt: Option<String>,
    pub long_term_memory: Option<Arc<dyn LongTermMemory>>,
    /// Space of that memory, recorded with the session.
    pub memory_space: Option<String>,
    pub mcp_servers: Vec<bricks_mcp::McpServerConfig>,
    /// Server names whose `readOnlyHint` annotation is trusted (`None`: trust all).
    pub trusted_mcp_servers: Option<std::collections::HashSet<String>>,
    /// Optional OAuth token store passed to `McpManager::connect_with_options`.
    pub mcp_auth_store: Option<Arc<bricks_mcp::auth::McpAuthStore>>,
    /// Optional serialized byte threshold above which MCP tool schemas are
    /// deferred behind `DeferredTools`.
    pub mcp_defer_threshold_bytes: Option<usize>,
    pub queue_capacity: usize,
    pub attach_limits: AttachLimits,
    /// Where sub-agent profiles are read (default: the session's
    /// `.bricks/agents` and `~/.bricks/agents`).
    pub agent_profile_sources: Option<crate::agents::ProfileSources>,
    /// Reads the project of the session being opened (its own
    /// `bricks.toml`, system prompt, memory...). Without one, the values
    /// above apply to every session, whatever its folder.
    pub project_loader: Option<Arc<dyn ProjectLoader>>,
    /// Skills (`None`: no skills, no `Skill` tool). Each session reads its
    /// own project's sources; its trust decision is its own.
    pub skills: Option<SkillsSetup>,
    /// The default permission policy for new sessions, chosen once by a
    /// person (`None`: new sessions start with no policy chosen — reads
    /// run, everything else is asked). Each session then keeps its own.
    pub permissions: Option<PermissionStore>,
    /// Whether the model names a new session from its first prompt (default
    /// false: the shortened prompt stays the title).
    pub generated_titles: bool,
    /// Resolves the long-term memory of each run at its start (the
    /// frontend's setting and stores). When set, it replaces the project's
    /// memory: a run started with the memory off has none.
    pub memory_resolver: Option<Arc<dyn MemoryResolver>>,
    /// Tools the host lends every session agent, taken again at each run
    /// (the desktop's built-in MCP servers).
    pub tool_lender: Option<Arc<dyn crate::ToolLender>>,
    /// Fallback tool-output compression level when neither the builder nor
    /// `.bricks/config.json` sets one (`None`: `CompressionLevel::default()`).
    pub default_compression_level: Option<bricks_compression::CompressionLevel>,
    /// Directories prepended to `PATH` for spawned shell processes (ahead of
    /// inherited `PATH` and `[bash] extra_path`), e.g. a bundled `rg` directory.
    pub shell_prepend_path: Vec<PathBuf>,
}

/// The long-term memory of one run, resolved at its start.
#[derive(Default)]
pub struct RunMemory {
    /// `None`: the memory is off for this run.
    pub memory: Option<Arc<dyn LongTermMemory>>,
    /// Held until the run and its maintenance end (the stores' leases).
    pub guard: Option<Box<dyn std::any::Any + Send + Sync>>,
    /// Problems to report with the run, never fatal.
    pub warnings: Vec<String>,
}

/// Resolves the memory of each run: the setting, the project and the stores
/// as they are when the run starts. Nothing reads them again during the run.
pub trait MemoryResolver: Send + Sync {
    fn resolve(&self, session_id: &str) -> RunMemory;
}

/// Where a session's skills come from, besides its project.
#[derive(Clone, Default)]
pub struct SkillsSetup {
    /// Bricks' skill store (`<bricks_home>/skills`): the skills a person
    /// installed (`None`: only the built-in one). Injected, never guessed
    /// here. No other folder is read by default.
    pub store: Option<PathBuf>,
    /// Personal skills of explicit sources usable without asking (the
    /// local policy; default true).
    pub personal: bool,
    /// Sources given by an embedder, after the default ones.
    pub extra_roots: Vec<bricks_skills::SkillRoot>,
    /// The caller's explicit approval of project skills (`--trust-project-skills`
    /// or `trust_project = true`): when enabled, applies to sessions opened or
    /// resumed with this setup; otherwise each session starts undecided.
    pub trust_project: bool,
}

impl SkillsSetup {
    pub fn with_store(store: Option<PathBuf>) -> Self {
        Self {
            store,
            personal: true,
            extra_roots: Vec::new(),
            trust_project: false,
        }
    }
}

/// The permission policy of session `id`: the one stored with it, else the
/// default for new sessions (stored with it at once, so a later change of
/// the default leaves it alone). An unreadable stored policy counts as none
/// chosen: the session opens and asks, until a person chooses again.
fn session_permissions(cfg: &EngineConfig, id: &str) -> Result<PolicyCell, String> {
    let dir = files_dir(cfg, id);
    match crate::permission::load_session_policy(&dir) {
        Ok(Some(stored)) => return Ok(PolicyCell::new(stored.policy, stored.revision)),
        Ok(None) => {}
        Err(e) => {
            tracing::warn!("{e}; the session opens with no permission mode chosen");
            return Ok(PolicyCell::new(SessionPolicy::unchosen(), 0));
        }
    }
    let policy = cfg
        .permissions
        .as_ref()
        .map(PermissionStore::initial_policy)
        .unwrap_or_else(|| SessionPolicy::chosen(crate::permission::PermissionMode::Run));
    crate::permission::save_session_policy(&dir, &policy, 0)?;
    Ok(PolicyCell::new(policy, 0))
}

/// The skills of a session in `working_dir`: a fresh trust (pending).
fn skill_access(cfg: &EngineConfig, working_dir: &Path) -> Option<bricks_skills::SkillAccess> {
    let setup = cfg.skills.as_ref()?;
    let project = std::fs::canonicalize(working_dir).unwrap_or_else(|_| working_dir.to_path_buf());
    let service = bricks_skills::SkillsService::with_roots(
        bricks_skills::bricks_roots(setup.store.as_deref()),
        setup.extra_roots.clone(),
        Some(project),
    );
    let access = bricks_skills::SkillAccess::new(Arc::new(service));
    access.set_personal(setup.personal);
    Some(access)
}

/// What belongs to a session's project (its workspace): read for the
/// folder of the session actually opened — a new one, or a resumed one with
/// its recorded folder — never inherited from the folder Bricks started in.
#[derive(Clone)]
pub struct ProjectContext {
    /// Canonical folder of the project.
    pub working_dir: PathBuf,
    pub bricks: BricksConfig,
    /// A fixed system prompt (used when `prompt_options` is absent).
    pub system_prompt: Option<String>,
    /// The Bricks prompt, assembled for each request from the tools it
    /// really announces and its context (see
    /// `AgentBuilder::system_prompt_options`); wins over `system_prompt`.
    pub prompt_options: Option<crate::system_prompt::SystemPromptOptions>,
    pub long_term_memory: Option<Arc<dyn LongTermMemory>>,
    pub memory_space: Option<String>,
    pub mcp_servers: Vec<bricks_mcp::McpServerConfig>,
    pub agent_profile_sources: Option<crate::agents::ProfileSources>,
}

/// Loads a project's context from its folder, with the frontend's loaders.
/// Errors are complete messages; a failed load opens nothing.
pub trait ProjectLoader: Send + Sync {
    fn load(&self, working_dir: &Path) -> Result<ProjectContext, String>;
}

/// The project of `working_dir`: from the loader, or the configuration's
/// own values (an embedder that injects them).
fn load_project(cfg: &EngineConfig, working_dir: &Path) -> Result<ProjectContext, String> {
    if let Some(l) = &cfg.project_loader {
        return l.load(working_dir);
    }
    Ok(ProjectContext {
        working_dir: working_dir.to_path_buf(),
        bricks: cfg.bricks.clone(),
        system_prompt: cfg.system_prompt.clone(),
        prompt_options: None,
        long_term_memory: cfg.long_term_memory.clone(),
        memory_space: cfg.memory_space.clone(),
        mcp_servers: cfg.mcp_servers.clone(),
        agent_profile_sources: cfg.agent_profile_sources.clone(),
    })
}

impl EngineConfig {
    pub fn new(
        working_dir: impl Into<PathBuf>,
        catalog: Arc<dyn ModelCatalog>,
        bricks: BricksConfig,
        sessions_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            working_dir: working_dir.into(),
            project_id: None,
            extra_folders: Vec::new(),
            catalog,
            bricks,
            sessions_dir: sessions_dir.into(),
            interactive: true,
            tools: Arc::new(bricks_tools::coding),
            system_prompt: None,
            long_term_memory: None,
            memory_space: None,
            mcp_servers: Vec::new(),
            trusted_mcp_servers: None,
            mcp_auth_store: None,
            mcp_defer_threshold_bytes: None,
            queue_capacity: 256,
            attach_limits: AttachLimits::default(),
            agent_profile_sources: None,
            project_loader: None,
            skills: None,
            permissions: None,
            generated_titles: false,
            memory_resolver: None,
            tool_lender: None,
            default_compression_level: None,
            shell_prepend_path: Vec::new(),
        }
    }
}

/// Which session to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionChoice {
    New,
    Resume(String),
}

#[derive(Debug, Clone)]
pub struct OpenOptions {
    pub session: SessionChoice,
    /// Overrides the session's (or the configuration's) model.
    pub model: Option<String>,
    pub reasoning: Option<String>,
}

// ─── Views ───────────────────────────────────────────────────────────────────

/// What the controller is doing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Activity {
    Idle,
    Running {
        run_id: String,
    },
    /// A command that rewrites the session (compaction, resume) is in
    /// progress.
    Busy {
        what: String,
    },
}

/// A read-only picture of the session for inspectors and status bars.
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub session_id: String,
    pub title: String,
    pub working_dir: PathBuf,
    pub model: String,
    /// Requested profile (`None`: the model's default).
    pub reasoning: Option<String>,
    /// The profile that applies (requested, else the model's default).
    pub effective_reasoning: Option<String>,
    pub activity: Activity,
    pub maintenance_running: bool,
    pub interactive: bool,
    pub context: crate::context::ContextStatus,
    pub usage: Usage,
    pub pending_approvals: Vec<ApprovalRequest>,
    /// Questions of `Ask` waiting for the person.
    #[serde(default)]
    pub pending_questions: Vec<super::ask::QuestionRequest>,
    pub memory_space: Option<String>,
    /// The session's permission policy and its revision.
    pub permission_policy: SessionPolicy,
    pub permission_revision: u64,
    /// The session's plan (TodoWrite); `revision` 0: none yet.
    pub plan: bricks_tools::todo_write::PlanState,
}

/// A tool as inspectors show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
    /// The group whose rule it follows in the Choose mode.
    pub group: ToolGroup,
    /// What the session's policy decides for a call without input (an action
    /// of the tool may read or act, and be decided otherwise).
    pub verdict: crate::permission::PermissionVerdict,
}

// ─── Controller ──────────────────────────────────────────────────────────────

struct Inner {
    cfg: EngineConfig,
    /// The open session's project (config, prompt, memory, profiles).
    project: parking_lot::RwLock<Arc<ProjectContext>>,
    agent: parking_lot::RwLock<Arc<Agent>>,
    meta: parking_lot::Mutex<SessionMeta>,
    queue: Arc<EventQueue>,
    broker: Arc<ApprovalBroker>,
    /// The session's questions (`Ask`) and the timer captured per message.
    ask: Arc<super::ask::AskBroker>,
    /// The open session's permission policy (shared with its sub-agents).
    permissions: parking_lot::RwLock<PolicyCell>,
    activity: parking_lot::Mutex<Activity>,
    maintenance: parking_lot::Mutex<Option<CancellationToken>>,
    idle: tokio::sync::Notify,
    /// Sub-agent profiles of the session's workspace.
    profiles: parking_lot::RwLock<Arc<crate::agents::ProfileCatalog>>,
    /// The session's sub-agent runtime (when `[agents] enabled`).
    spawner: parking_lot::RwLock<Option<Arc<crate::agents::AgentSpawner>>>,
    /// The session's skills (service and trust), when configured.
    skills: parking_lot::RwLock<Option<bricks_skills::SkillAccess>>,
    /// Active run controls (`run_id`, `StreamControls`), present only while a
    /// run is executing so `Command::Inject` can enqueue steering messages.
    active_controls: parking_lot::Mutex<Option<(String, Arc<crate::events::StreamControls>)>>,
    /// The catalog revision the current provider was built with.
    provider_revision: AtomicU64,
    /// The session's last run in this controller ended with its answer
    /// (`succeeded`): its plan is done with at the next message.
    last_run_succeeded: AtomicBool,
    /// Set at the start of `Controller::close()`. Prevents late background
    /// job notices during or after shutdown.
    closed: AtomicBool,
}

/// One session, driven by commands. Cheap to clone.
#[derive(Clone)]
pub struct Controller {
    inner: Arc<Inner>,
}

/// The events of a controller, for one consumer.
pub struct EventStream {
    queue: Arc<EventQueue>,
}

impl EventStream {
    pub async fn next(&mut self) -> Option<Envelope> {
        self.queue.recv().await
    }

    pub fn try_next(&mut self) -> Option<Envelope> {
        self.queue.try_recv()
    }
}

impl Drop for EventStream {
    /// The consumer is gone: producers stop waiting for it.
    fn drop(&mut self) {
        self.queue.close();
    }
}

fn session_store(cfg: &EngineConfig) -> JsonlMemory {
    JsonlMemory::new(&cfg.sessions_dir)
}

fn files_dir(cfg: &EngineConfig, session_id: &str) -> PathBuf {
    session_store(cfg)
        .session_files_dir(session_id)
        .unwrap_or_else(|| cfg.sessions_dir.join(format!("{session_id}.files")))
}

fn model_list(cfg: &EngineConfig) -> String {
    let models: Vec<String> = cfg
        .catalog
        .models()
        .into_iter()
        .map(|m| m.selection)
        .collect();
    if models.is_empty() {
        "no model is configured (~/.bricks/config.json)".to_string()
    } else {
        format!("configured models: {}", models.join(", "))
    }
}

/// Stored sessions of `scope`, most recently updated first. Reading only:
/// nothing is created, moved or attributed.
pub async fn list_sessions_in(
    sessions_dir: &Path,
    scope: &SessionScope,
) -> Result<Vec<SessionSummary>, String> {
    let mut all = list_sessions(sessions_dir).await?;
    all.retain(|s| scope.includes(s));
    Ok(all)
}

/// Every stored session, most recently updated first.
pub async fn list_sessions(sessions_dir: &Path) -> Result<Vec<SessionSummary>, String> {
    let store = JsonlMemory::new(sessions_dir);
    let mut out = Vec::new();
    for s in store.sessions().await.map_err(|e| e.to_string())? {
        let meta = store
            .session_files_dir(&s.id)
            .and_then(|d| SessionMeta::load(&d).ok().flatten());
        out.push(SessionSummary {
            title: meta.as_ref().map(|m| m.title.clone()).unwrap_or_default(),
            created_at: meta
                .as_ref()
                .map(|m| m.created_at)
                .unwrap_or_else(|| s.created_at.timestamp_millis()),
            updated_at: meta
                .as_ref()
                .map(|m| m.updated_at)
                .unwrap_or_else(|| s.created_at.timestamp_millis()),
            message_count: s.message_count,
            working_dir: meta.as_ref().map(|m| m.working_dir.clone()),
            project_id: meta.as_ref().and_then(|m| m.project_id.clone()),
            model: meta.as_ref().map(|m| m.model.clone()),
            reasoning: meta.as_ref().and_then(|m| m.reasoning.clone()),
            parent: meta.as_ref().and_then(|m| m.parent.clone()),
            side_question: meta.as_ref().is_some_and(|m| m.side_question),
            id: s.id,
        });
    }
    out.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(out)
}

fn new_session_id() -> String {
    let now = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let rand = uuid::Uuid::new_v4().simple().to_string();
    format!("{now}-{}", &rand[..6])
}

fn profile_catalog(
    project: &ProjectContext,
    meta: &SessionMeta,
) -> Arc<crate::agents::ProfileCatalog> {
    let sources = project
        .agent_profile_sources
        .clone()
        .unwrap_or_else(|| crate::agents::ProfileSources::standard(&meta.working_dir));
    Arc::new(crate::agents::ProfileCatalog::new(sources))
}

/// The session agent's tools: the configured ones, plus the native `Agent`,
/// `Managent` and `Messagent` tools when `[agents] enabled` (never a second
/// `Agent` next to one already configured).
fn session_tools(
    cfg: &EngineConfig,
    project: &ProjectContext,
    meta: &SessionMeta,
    profiles: &Arc<crate::agents::ProfileCatalog>,
) -> (Vec<Box<dyn Tool>>, Option<Arc<crate::agents::AgentSpawner>>) {
    let mut tools = (cfg.tools)();
    // The session's plan, with its own tool.
    if !tools.iter().any(|t| t.name() == "TodoWrite") {
        tools.push(Box::new(bricks_tools::todo_write::TodoWriteTool));
    }
    // Live focus summary shown while tools run.
    if !tools.iter().any(|t| t.name() == "UpdateFocus") {
        tools.push(Box::new(bricks_tools::update_focus::UpdateFocusTool));
    }
    let mut spawner_out = None;
    if project.bricks.agents.enabled && !tools.iter().any(|t| t.name() == "Agent") {
        let factory = Arc::clone(&cfg.tools);
        let spawner = Arc::new(
            crate::agents::AgentSpawner::new(
                Arc::clone(&cfg.catalog),
                Arc::clone(profiles),
                Arc::new(move || factory()),
                project.bricks.clone(),
            )
            .with_artifacts_dir(files_dir(cfg, &meta.id).join("agents"))
            .with_session_id(meta.id.clone())
            .with_tool_lender_opt(cfg.tool_lender.clone()),
        );
        tools.push(Box::new(crate::agents::NativeAgentTool::new(Arc::clone(
            &spawner,
        ))));
        tools.push(Box::new(crate::agents::ManagentTool::new(Arc::clone(
            &spawner,
        ))));
        if !tools.iter().any(|t| t.name() == "Messagent") {
            tools.push(Box::new(crate::agents::MessagentTool));
        }
        spawner_out = Some(spawner);
    }
    (tools, spawner_out)
}

#[allow(clippy::too_many_arguments)]
fn build_agent(
    cfg: &EngineConfig,
    project: &ProjectContext,
    meta: &SessionMeta,
    provider: Box<dyn Provider>,
    broker: &Arc<ApprovalBroker>,
    ask: &Arc<super::ask::AskBroker>,
    permissions: &PolicyCell,
    profiles: &Arc<crate::agents::ProfileCatalog>,
    skills: Option<bricks_skills::SkillAccess>,
) -> Result<(Arc<Agent>, Option<Arc<crate::agents::AgentSpawner>>), String> {
    let settings = &project.bricks.agent;
    let (mut tools, spawner) = session_tools(cfg, project, meta, profiles);
    // Questions for the person, when someone can answer them.
    if cfg.interactive && !tools.iter().any(|t| t.name() == "Ask") {
        tools.push(Box::new(super::ask::AskTool::new(Arc::clone(ask))));
    }
    let ext = bricks_tools::Extensions::default();
    // The session's background jobs (their logs kept with the session).
    let jobs = bricks_tools::jobs::JobRegistry::new(
        project.bricks.background.clone(),
        Some(files_dir(cfg, &meta.id).join("jobs")),
    );
    ext.insert(bricks_tools::jobs::JobsHandle(jobs));
    // The session's plan, kept with its files (`plan.json`): the same file
    // whatever agent is built for the session, never a sub-agent's.
    ext.insert(bricks_tools::todo_write::PlanHandle(
        bricks_tools::todo_write::PlanService::in_dir(&files_dir(cfg, &meta.id)),
    ));
    // Live ephemeral focus summary for this session's active run.
    ext.insert(bricks_tools::update_focus::FocusHandle(
        bricks_tools::update_focus::FocusService::in_memory(),
    ));
    // Content-addressed file checkpoints for undo that restores files.
    let checkpoints = bricks_tools::checkpoint::CheckpointsHandle(Arc::new(
        bricks_tools::checkpoint::FileCheckpoints::in_dir(&files_dir(cfg, &meta.id)),
    ));
    ext.insert(checkpoints.clone());
    if !cfg.extra_folders.is_empty() {
        ext.insert(crate::agents::spawn::ExtraFolders(
            cfg.extra_folders.clone(),
        ));
    }
    // The `[bash]` settings of the project (`extra_path`) shape the shell of
    // the Bash tool, while `shell_prepend_path` keeps priority at the front.
    let mut shell = bricks_tools::shell::ShellConfig {
        prepend_path: cfg.shell_prepend_path.clone(),
        ..Default::default()
    };
    project.bricks.bash.apply_to(&mut shell);
    ext.insert(shell);
    if let Some(sp) = &spawner {
        // The session agent records its usage in its root runs' ledger and
        // sees the session's sub-agents.
        ext.insert(crate::agents::RuntimeHandle(Arc::clone(sp.runtime())));
        ext.insert(crate::agents::SpawnerHandle(Arc::clone(sp)));
    }
    let mut b = Agent::builder()
        .provider_boxed(provider)
        .tools(tools)
        .extensions(ext)
        .working_dir(&meta.working_dir)
        .model(meta.model.clone())
        .permission_cell(permissions.clone())
        .permission_policy(BrokerApprover::new(broker.clone()))
        .memory(session_store(cfg))
        .session_id(meta.id.clone())
        .bricks_config(project.bricks.clone())
        .default_compression_level(cfg.default_compression_level);
    if let Some(r) = &meta.reasoning {
        b = b.reasoning_profile(r.clone());
    }
    if let Some(t) = settings.max_tokens {
        b = b.max_tokens(t);
    }
    if let Some(o) = &project.prompt_options {
        let mut opts = o.clone();
        if !cfg.extra_folders.is_empty() {
            opts.additional_directories = cfg
                .extra_folders
                .iter()
                .map(|p| p.display().to_string())
                .collect();
        }
        b = b.system_prompt_options(opts);
    } else if let Some(s) = &project.system_prompt {
        b = b.system_prompt(s.clone());
    }
    if let (Some(m), None) = (&project.long_term_memory, &cfg.memory_resolver) {
        b = b.long_term_memory(m.clone());
    }
    for s in &project.mcp_servers {
        b = b.mcp_server(s.clone());
    }
    if let Some(trusted) = &cfg.trusted_mcp_servers {
        b = b.trusted_mcp_servers(trusted.clone());
    }
    if let Some(auth) = &cfg.mcp_auth_store {
        b = b.mcp_auth_store(Arc::clone(auth));
    }
    if let Some(threshold) = cfg.mcp_defer_threshold_bytes {
        b = b.mcp_defer_threshold_bytes(threshold);
    }
    if let Some(lender) = &cfg.tool_lender {
        b = b.tool_lender(Arc::clone(lender));
    }
    if let Some(access) = skills {
        b = b.skills(access);
    }
    let agent = Arc::new(b.build().map_err(|e| e.to_string())?);
    agent.extensions.insert(crate::agents::ControllerManaged);
    agent.extensions.insert(crate::agents::AgentIdentity {
        agent_id: format!("main_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
        parent_id: None,
        root_run_id: String::new(),
    });
    if let Some(sp) = &spawner {
        sp.ensure_waker();
        sp.set_session_context(
            agent.working_dir().to_path_buf(),
            Arc::clone(&agent.permission_policy),
            agent.mcp_manager(),
            agent
                .extensions
                .get::<bricks_tools::web_runtime::WebRuntime>()
                .map(|w| (*w).clone()),
            agent
                .extensions
                .get::<crate::agents::SubAgentSink>()
                .map(|s| (*s).clone()),
            agent
                .extensions
                .get::<bricks_tools::jobs::JobsHandle>()
                .map(|j| (*j).clone()),
            agent
                .extensions
                .get::<bricks_tools::shell::ShellConfig>()
                .map(|c| (*c).clone()),
            agent.skill_session().map(|s| s.access.clone()),
            agent.long_term_memory(),
            Some(checkpoints),
            cfg.extra_folders.clone(),
        );
    }
    Ok((agent, spawner))
}

/// A session ready to open.
struct Prepared {
    meta: SessionMeta,
    provider: Box<dyn Provider>,
    project: ProjectContext,
    resumed: bool,
    warnings: Vec<String>,
}

/// Resolve the session to open: first the session itself (its metadata,
/// its recorded folder), then the project of that folder, then the
/// provider. Nothing is opened, saved or published here: an error leaves
/// everything as it was. `base_dir`: the folder of a new session, and of
/// an older session that recorded none.
fn prepare(
    cfg: &EngineConfig,
    base_dir: &Path,
    session: &SessionChoice,
    model: Option<&str>,
    reasoning: Option<&str>,
) -> Result<Prepared, String> {
    let mut warnings = Vec::new();
    match session {
        SessionChoice::New => {
            let project = load_project(cfg, base_dir)?;
            let settings = &project.bricks.agent;
            let model = model
                .map(str::to_string)
                .or_else(|| settings.model.clone())
                .ok_or_else(|| {
                    format!(
                        "no model selected: pass --model or set agent.model in .bricks/config.json ({})",
                        model_list(cfg)
                    )
                })?;
            let reasoning = reasoning.map(str::to_string).or_else(|| {
                (settings.model.as_deref() == Some(model.as_str()))
                    .then(|| settings.reasoning.clone())
                    .flatten()
            });
            let provider = cfg
                .catalog
                .build(&model, reasoning.as_deref())
                .map_err(|e| format!("{e} ({})", model_list(cfg)))?;
            let mut meta = SessionMeta::new(&new_session_id(), base_dir, &model, reasoning);
            meta.memory_space = project.memory_space.clone();
            meta.project_id = cfg.project_id.clone();
            Ok(Prepared {
                meta,
                provider,
                project,
                resumed: false,
                warnings,
            })
        }
        SessionChoice::Resume(id) => {
            let store_file = cfg.sessions_dir.join(format!("{id}.jsonl"));
            if !store_file.exists() {
                return Err(format!(
                    "no stored session `{id}` in {}",
                    cfg.sessions_dir.display()
                ));
            }
            let recorded = SessionMeta::load(&files_dir(cfg, id))?;
            // The session's own folder decides its project; an older
            // session without one resumes in `base_dir`, said explicitly.
            let dir = match &recorded {
                Some(m) => {
                    if !m.working_dir.is_dir() {
                        return Err(format!(
                            "the session's working directory {} no longer exists; nothing was \
                             resumed",
                            m.working_dir.display()
                        ));
                    }
                    std::fs::canonicalize(&m.working_dir).unwrap_or_else(|_| m.working_dir.clone())
                }
                None => base_dir.to_path_buf(),
            };
            let project = load_project(cfg, &dir)?;
            let settings = &project.bricks.agent;
            let mut meta = match recorded {
                Some(m) => m,
                None => {
                    let model = model
                        .map(str::to_string)
                        .or_else(|| settings.model.clone())
                        .ok_or_else(|| {
                            format!("pass --model to resume this session ({})", model_list(cfg))
                        })?;
                    warnings.push(format!(
                        "this session has no stored settings (older session): it resumes in {} \
                         with the model `{model}`",
                        dir.display()
                    ));
                    SessionMeta::new(id, &dir, &model, None)
                }
            };
            if meta.working_dir != base_dir {
                warnings.push(format!(
                    "the session works in {}, not in the current directory; that project's \
                     settings apply",
                    meta.working_dir.display()
                ));
            }
            if let Some(m) = model {
                if m != meta.model {
                    warnings.push(format!("model changed from `{}` to `{m}`", meta.model));
                    meta.model = m.to_string();
                    meta.reasoning = None;
                }
            } else if !cfg.catalog.knows(&meta.model) {
                return Err(format!(
                    "the session's model `{}` is no longer configured; choose one with --model \
                     ({}); none is substituted",
                    meta.model,
                    model_list(cfg)
                ));
            }
            if let Some(r) = reasoning {
                meta.reasoning = Some(r.to_string());
            }
            if meta.memory_space.is_some() && meta.memory_space != project.memory_space {
                warnings.push(format!(
                    "the session used the long-term memory space `{}`; the current one is now {}",
                    meta.memory_space.clone().unwrap_or_default(),
                    project
                        .memory_space
                        .as_deref()
                        .map(|s| format!("`{s}`"))
                        .unwrap_or_else(|| "none".into())
                ));
            }
            let provider = cfg.catalog.build(&meta.model, meta.reasoning.as_deref())?;
            Ok(Prepared {
                meta,
                provider,
                project,
                resumed: true,
                warnings,
            })
        }
    }
}

impl Controller {
    /// Open a session and its event stream. Errors are complete messages
    /// (missing model, missing directory, unknown session).
    pub async fn open(
        cfg: EngineConfig,
        opts: OpenOptions,
    ) -> Result<(Controller, EventStream), String> {
        // Read before the provider is built: a change in between causes one
        // more rebuild at the next run, never a missed one.
        let revision = cfg.catalog.revision();
        let Prepared {
            meta,
            provider,
            project,
            resumed,
            warnings,
        } = prepare(
            &cfg,
            &cfg.working_dir,
            &opts.session,
            opts.model.as_deref(),
            opts.reasoning.as_deref(),
        )?;
        let broker = ApprovalBroker::new(cfg.interactive);
        let ask = super::ask::AskBroker::new(cfg.interactive);
        let profiles = profile_catalog(&project, &meta);
        let skills = skill_access(&cfg, &meta.working_dir);
        let permissions = session_permissions(&cfg, &meta.id)?;
        let (agent, spawner) = build_agent(
            &cfg,
            &project,
            &meta,
            provider,
            &broker,
            &ask,
            &permissions,
            &profiles,
            skills.clone(),
        )?;
        meta.save(&files_dir(&cfg, &meta.id))?;
        let queue = Arc::new(EventQueue::new(&meta.id, cfg.queue_capacity));
        // A resumed session's history is in the agent from the start: the
        // first context status counts it, not only the prompt and the tools.
        // An unreadable history still opens (as before): the first run
        // reports the error when it tries again.
        let mut history_warning = None;
        let message_count = if resumed {
            match agent.restore_history().await {
                Ok(n) => n.unwrap_or(0),
                Err(e) => {
                    history_warning = Some(format!("history not loaded: {e}"));
                    0
                }
            }
        } else {
            0
        };
        let mut all_warnings = project.bricks.diagnostics.clone();
        all_warnings.extend(history_warning);
        all_warnings.extend(warnings);
        all_warnings.extend(
            profiles
                .snapshot()
                .diagnostics
                .iter()
                .map(|d| format!("{}: {}", d.source, d.message)),
        );
        let opened = Event::SessionOpened {
            working_dir: meta.working_dir.display().to_string(),
            model: meta.model.clone(),
            reasoning: meta.reasoning.clone(),
            effective_reasoning: effective_reasoning(
                &cfg.catalog,
                &meta.model,
                meta.reasoning.as_deref(),
            ),
            resumed,
            message_count,
            warnings: all_warnings,
        };
        let inner = Arc::new(Inner {
            cfg,
            project: parking_lot::RwLock::new(Arc::new(project)),
            agent: parking_lot::RwLock::new(agent),
            meta: parking_lot::Mutex::new(meta),
            queue: queue.clone(),
            broker,
            ask,
            permissions: parking_lot::RwLock::new(permissions),
            activity: parking_lot::Mutex::new(Activity::Idle),
            maintenance: parking_lot::Mutex::new(None),
            idle: tokio::sync::Notify::new(),
            profiles: parking_lot::RwLock::new(profiles),
            spawner: parking_lot::RwLock::new(spawner.clone()),
            skills: parking_lot::RwLock::new(skills),
            active_controls: parking_lot::Mutex::new(None),
            provider_revision: AtomicU64::new(revision),
            last_run_succeeded: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        });
        if let Some(sp) = &spawner {
            install_session_sink(&queue, sp.runtime(), Arc::downgrade(&inner));
        }
        install_job_sink(&queue, &inner.agent.read(), Arc::downgrade(&inner));
        install_plan_sink(&queue, &inner.agent.read());
        install_focus_sink(&queue, &inner.agent.read());
        queue.push(None, opened, None).await;
        let controller = Controller { inner };
        if controller
            .inner
            .cfg
            .skills
            .as_ref()
            .is_some_and(|s| s.trust_project)
        {
            controller.decide_project_skills(true, "caller")?;
        }
        controller.announce_project_skills().await;
        Ok((controller, EventStream { queue }))
    }

    /// The open session's project.
    pub fn project(&self) -> Arc<ProjectContext> {
        self.inner.project.read().clone()
    }

    pub fn session_id(&self) -> String {
        self.inner.meta.lock().id.clone()
    }

    /// The current agent (read-only uses: history, context, tools).
    pub fn agent(&self) -> Arc<Agent> {
        self.inner.agent.read().clone()
    }

    /// Snapshot of the most recent provider wire exchanges captured for the session agent.
    pub fn wire_traces(&self) -> Vec<bricks_provider::trace::WireTraceRecord> {
        self.agent().wire_traces()
    }

    /// Clear all buffered wire trace records for the session agent.
    pub fn clear_wire_traces(&self) {
        self.agent().clear_wire_traces();
    }

    /// Active run id and stream controls of the currently executing run, if any.
    pub(crate) fn active_stream_controls(
        &self,
    ) -> Option<(String, Arc<crate::events::StreamControls>)> {
        self.inner.active_controls.lock().clone()
    }

    pub fn models(&self) -> Vec<ModelChoice> {
        self.inner.cfg.catalog.models()
    }

    /// File checkpoint store of this session, if enabled.
    pub fn checkpoints(&self) -> Option<Arc<bricks_tools::checkpoint::FileCheckpoints>> {
        self.agent()
            .extensions
            .get::<bricks_tools::checkpoint::CheckpointsHandle>()
            .map(|h| Arc::clone(&h.0))
    }

    pub fn tools(&self) -> Vec<ToolInfo> {
        let cell = self.inner.permissions.read().clone();
        let agent = self.agent();
        let ctx = agent.tool_context_with(agent.permission_policy.clone());
        agent
            .tool_list()
            .iter()
            .map(|t| {
                let reads = t.is_read_only(&serde_json::json!({}), &ctx);
                ToolInfo {
                    name: t.name().to_string(),
                    description: t.description().to_string(),
                    group: ToolGroup::of(t.category(), reads),
                    verdict: cell.verdict(&CallFacts::of_tool(t.name(), t.category(), reads)),
                }
            })
            .collect()
    }

    /// MCP servers and their state (after the first run connected them).
    pub async fn mcp_statuses(&self) -> Vec<(String, String)> {
        let Some(m) = self.agent().mcp_manager() else {
            return self
                .project()
                .mcp_servers
                .iter()
                .map(|s| {
                    (
                        s.name.clone(),
                        "not connected yet (connects at the first run)".into(),
                    )
                })
                .collect();
        };
        m.statuses()
            .await
            .into_iter()
            .map(|(n, s)| (n, format!("{s:?}")))
            .collect()
    }

    /// The conversation as stored (the authority), or as held in memory
    /// once a run has loaded it.
    pub async fn history(&self) -> Vec<Message> {
        let agent = self.agent();
        let held = agent.messages();
        if !held.is_empty() {
            return held;
        }
        let id = self.session_id();
        session_store(&self.inner.cfg)
            .load(&id)
            .await
            .unwrap_or_default()
    }

    /// Every stored session.
    pub async fn sessions(&self) -> Result<Vec<SessionSummary>, String> {
        list_sessions(&self.inner.cfg.sessions_dir).await
    }

    /// The stored sessions of `scope`.
    pub async fn sessions_in(&self, scope: &SessionScope) -> Result<Vec<SessionSummary>, String> {
        list_sessions_in(&self.inner.cfg.sessions_dir, scope).await
    }

    pub fn snapshot(&self) -> Snapshot {
        let agent = self.agent();
        let meta = self.inner.meta.lock().clone();
        Snapshot {
            session_id: meta.id.clone(),
            title: meta.title.clone(),
            working_dir: meta.working_dir.clone(),
            model: meta.model.clone(),
            effective_reasoning: effective_reasoning(
                &self.inner.cfg.catalog,
                &meta.model,
                meta.reasoning.as_deref(),
            ),
            reasoning: meta.reasoning.clone(),
            activity: self.inner.activity.lock().clone(),
            maintenance_running: self.inner.maintenance.lock().is_some(),
            interactive: self.inner.broker.is_interactive(),
            context: agent.context_status(),
            usage: agent.usage(),
            pending_approvals: self.inner.broker.pending(),
            pending_questions: self.inner.ask.pending(),
            memory_space: meta.memory_space.clone(),
            permission_policy: self.inner.permissions.read().get().0,
            permission_revision: self.inner.permissions.read().revision(),
            plan: agent.plan().map(|p| p.current()).unwrap_or_default(),
        }
    }

    pub fn activity(&self) -> Activity {
        self.inner.activity.lock().clone()
    }

    /// Set the open session's permission policy: stored with the session
    /// first, then in force for its agents and sub-agents from their next
    /// call. A request already waiting for a person is not answered by it.
    pub fn set_permission_policy(&self, policy: SessionPolicy) -> Result<(), String> {
        let policy = SessionPolicy {
            chosen: true,
            ..policy
        };
        let id = self.inner.meta.lock().id.clone();
        let cell = self.inner.permissions.read().clone();
        let dir = files_dir(&self.inner.cfg, &id);
        let launch = CallFacts::of_tool(
            crate::permission::DELEGATION_TOOL,
            bricks_tools::ToolCategory::Orchestration,
            false,
        );
        let before = cell.verdict(&launch).effect;
        let revision = cell.set_saved(policy.clone(), |policy, revision| {
            crate::permission::save_session_policy(&dir, policy, revision)
        })?;
        // Launching sub-agents became stricter: pause the running ones
        // (they transition to `idle (interrupted)`, keeping their context
        // and background jobs).
        if policy.effect(&launch).0 > before
            && let Some(sp) = self.inner.spawner.read().clone()
        {
            sp.runtime()
                .stop_all_running(Some("permission policy became stricter".into()));
        }
        self.inner
            .queue
            .push_now(None, Event::PermissionPolicyChanged { policy, revision });
        Ok(())
    }

    /// Rename the open session, saved at once. Later saves of the session
    /// (a run's end, a model change) write the metadata they hold, so the
    /// title is kept in that same metadata rather than written beside it.
    pub fn set_title(&self, title: &str) -> Result<(), String> {
        let mut m = self.inner.meta.lock();
        m.title = title.trim().to_string();
        m.save(&files_dir(&self.inner.cfg, &m.id))
    }

    /// Asks the model for the title of a session just named `provisional`
    /// (its shortened first prompt), off the run. The answer replaces the
    /// title only if it is still `provisional`: a rename meanwhile wins.
    fn spawn_title(&self, agent: &Arc<Agent>, prompt: String, provisional: String) {
        let provider = agent.provider();
        let (selection, session_id) = {
            let meta = self.inner.meta.lock();
            (meta.model.clone(), meta.id.clone())
        };
        let profile = self
            .inner
            .cfg
            .catalog
            .models()
            .into_iter()
            .find(|m| m.selection == selection)
            .and_then(|m| {
                super::title::light_profile(m.profiles.iter().map(|p| p.id.as_str()))
                    .map(str::to_string)
            });
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            let Some(title) = super::title::generate(
                provider.as_ref(),
                &prompt,
                profile.as_deref(),
                Some(&session_id),
            )
            .await
            else {
                return;
            };
            {
                let mut m = inner.meta.lock();
                if m.title != provisional || title == provisional {
                    return;
                }
                m.title = title.clone();
                if m.save(&files_dir(&inner.cfg, &m.id)).is_err() {
                    return;
                }
            }
            inner
                .queue
                .push(None, Event::TitleChanged { title }, None)
                .await;
        });
    }

    /// Wait until no run or session command is in progress (maintenance
    /// may continue).
    pub async fn wait_idle(&self) {
        loop {
            let notified = self.inner.idle.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if *self.inner.activity.lock() == Activity::Idle {
                return;
            }
            notified.await;
        }
    }

    /// Wait until the memory maintenance (if any) is over.
    pub async fn wait_maintenance(&self) {
        loop {
            let notified = self.inner.idle.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.inner.maintenance.lock().is_none()
                && *self.inner.activity.lock() == Activity::Idle
            {
                return;
            }
            notified.await;
        }
    }

    /// Rebuilds the session's provider when the catalog changed since it was
    /// built, so the next run uses the models and parameters configured now.
    /// A model that is no longer configured is refused with the reason and
    /// nothing is substituted: the provider stays as it was, and the next
    /// attempt tries again.
    fn refresh_provider(&self) -> Result<(), String> {
        let catalog = &self.inner.cfg.catalog;
        let revision = catalog.revision();
        if revision == self.inner.provider_revision.load(Ordering::SeqCst) {
            return Ok(());
        }
        let (model, reasoning) = {
            let m = self.inner.meta.lock();
            (m.model.clone(), m.reasoning.clone())
        };
        let provider = catalog.build(&model, reasoning.as_deref()).map_err(|e| {
            format!(
                "{e}; choose a configured model before sending ({})",
                model_list(&self.inner.cfg)
            )
        })?;
        self.agent().set_model(provider, Some(model), reasoning);
        self.inner
            .provider_revision
            .store(revision, Ordering::SeqCst);
        Ok(())
    }

    fn reject(&self, cmd: &Command, reason: String) -> Result<(), String> {
        let q = self.inner.queue.clone();
        let event = Event::CommandRejected {
            command: cmd.name().to_string(),
            reason: reason.clone(),
        };
        tokio::spawn(async move { q.push(None, event, None).await });
        Err(reason)
    }

    /// Handle a `send_to_agent` command: deliver a direct message from the
    /// person with `TurnOrigin::User` (no report, never resumes `main`).
    async fn send_to_agent(
        &self,
        sp: &Arc<crate::agents::AgentSpawner>,
        name: String,
        text: String,
    ) -> (bool, String) {
        let msg = crate::agents::AgentMessage {
            sender: "user".into(),
            recipients: vec![name.clone()],
            text: text.clone(),
            report: false,
        };
        match sp
            .wake_with_message(&name, msg, crate::agents::TurnOrigin::User)
            .await
        {
            Ok(()) => {
                self.inner
                    .queue
                    .push(
                        None,
                        Event::AgentMessage {
                            sender: "user".into(),
                            recipients: vec![name.clone()],
                            text,
                            report: false,
                        },
                        None,
                    )
                    .await;
                (true, format!("sent to {name}"))
            }
            Err(e) => (false, e),
        }
    }

    async fn stop_agent(
        &self,
        sp: &Arc<crate::agents::AgentSpawner>,
        name: &str,
    ) -> (bool, String) {
        match sp.runtime().stop(name, Some("stopped".into())) {
            crate::agents::runtime::StopResult::Stopping => {
                (true, format!("stop requested for {name}"))
            }
            crate::agents::runtime::StopResult::AlreadyIdle => {
                (true, format!("{name} is already idle"))
            }
            crate::agents::runtime::StopResult::Killed => (false, format!("{name} is killed")),
            crate::agents::runtime::StopResult::NotFound => (false, "unknown sub-agent".into()),
        }
    }

    async fn kill_agent(
        &self,
        sp: &Arc<crate::agents::AgentSpawner>,
        name: &str,
    ) -> (bool, String) {
        if name == "all" {
            let killed = sp.runtime().kill_all().await;
            return (
                true,
                if killed.is_empty() {
                    "no active sub-agent to kill".into()
                } else {
                    format!("killed: {}", killed.join(", "))
                },
            );
        }
        match sp.runtime().kill(name).await {
            crate::agents::runtime::KillResult::Killed { .. } => (true, format!("{name} killed")),
            crate::agents::runtime::KillResult::AlreadyKilled => {
                (true, format!("{name} is already killed"))
            }
            crate::agents::runtime::KillResult::NotFound => (false, "unknown sub-agent".into()),
        }
    }

    async fn diff_agent(
        &self,
        sp: &Arc<crate::agents::AgentSpawner>,
        name: &str,
    ) -> (bool, String) {
        match sp.runtime().workspaces.diff(name, 200_000).await {
            Ok(d) => (
                true,
                if d.truncated {
                    format!("{}\n[shortened]", d.patch)
                } else {
                    d.patch
                },
            ),
            Err(e) => (false, e.to_string()),
        }
    }

    async fn apply_agent(
        &self,
        sp: &Arc<crate::agents::AgentSpawner>,
        name: &str,
        verify_cmd: Option<String>,
        dry_run: bool,
    ) -> (bool, String) {
        let rt = sp.runtime();
        let wd = self.agent().working_dir().to_path_buf();
        let checkpoints = self.checkpoints();
        let verify_path = if verify_cmd.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            let shell = self
                .agent()
                .extensions
                .get::<bricks_tools::shell::ShellConfig>()
                .map(|c| (*c).clone())
                .unwrap_or_else(|| {
                    let mut s = bricks_tools::shell::ShellConfig::default();
                    bricks_tools::shell::BashSettings::default().apply_to(&mut s);
                    s
                });
            bricks_tools::shell::session_path_waiting(&self.agent().shell_session_id, &shell).await
        } else {
            None
        };
        match rt
            .workspaces
            .apply_with_checkpoints(
                name,
                &wd,
                verify_cmd.as_deref(),
                dry_run,
                checkpoints.as_deref(),
                verify_path.as_deref(),
            )
            .await
        {
            Ok(done) => {
                let files: Vec<String> = done.files.iter().map(|f| f.path.clone()).collect();
                if dry_run {
                    (true, format!("dry run ok: {}", files.join(", ")))
                } else {
                    rt.workspace_applied(&done);
                    rt.emit_state(name);
                    (true, format!("applied: {}", files.join(", ")))
                }
            }
            Err(e) => (false, e.to_string()),
        }
    }

    async fn discard_agent(
        &self,
        sp: &Arc<crate::agents::AgentSpawner>,
        name: &str,
    ) -> (bool, String) {
        let rt = sp.runtime();
        match rt.workspaces.discard(name).await {
            Ok(_) => {
                rt.emit_state(name);
                (true, "discarded".into())
            }
            Err(e) => (false, e.to_string()),
        }
    }

    /// A person's view of the session's jobs (all of them) and stop.
    async fn job_control(&self, action: &str, job_id: Option<String>) -> (bool, String) {
        let Some(jobs) = self
            .agent()
            .extensions
            .get::<bricks_tools::jobs::JobsHandle>()
        else {
            return (false, "no job registry".into());
        };
        match action {
            "jobs" => {
                let list = jobs.0.list(None);
                if list.is_empty() {
                    return (true, "No background job in this session.".into());
                }
                (
                    true,
                    list.iter()
                        .map(|(id, owner, st)| {
                            format!(
                                "{id} [{}] pid {} · {} · {} · {}",
                                st.state.label(),
                                st.pid,
                                owner.agent_id,
                                bricks_types::duration::display_ms(st.elapsed),
                                st.command
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            }
            _ => match job_id {
                Some(id) => match jobs.0.stop(&id, None).await {
                    Some(st) => (true, format!("{id}: {}", st.label())),
                    None => (false, format!("no job `{id}`")),
                },
                None => (false, "`stop_job` needs `job_id`".into()),
            },
        }
    }

    /// The session's sub-agent runtime.
    pub fn agent_runtime(&self) -> Option<Arc<crate::agents::AgentRuntime>> {
        self.inner
            .spawner
            .read()
            .as_ref()
            .map(|s| Arc::clone(s.runtime()))
    }

    fn emit_profiles(&self, reg: &crate::agents::ProfileRegistry, query: &str, page: usize) {
        let (profiles, total) = reg.search(query, page, 20);
        let ev = Event::AgentProfiles {
            profiles,
            total,
            page,
            diagnostics: reg.diagnostics.clone(),
        };
        let q = self.inner.queue.clone();
        tokio::spawn(async move { q.push(None, ev, None).await });
    }

    /// Text search on `tool_primitives::search`, answered by `search_results`.
    /// Runs beside an active run without blocking it.
    fn search(&self, text: String, regex: bool) {
        use bricks_tools::tool_primitives::search::{GrepMode, GrepOptions, grep_search};
        let wd = self.agent().working_dir().to_path_buf();
        let q = self.inner.queue.clone();
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            const SEARCH_LIMIT: usize = 200;
            let opts = GrepOptions {
                max_results: Some(SEARCH_LIMIT),
                literal: !regex,
                mode: GrepMode::Lines,
                ..Default::default()
            };
            let (status, hits, omitted, notes) = match grep_search(&text, &wd, opts).await {
                Ok(found) => {
                    let hits: Vec<SearchHit> = found
                        .matches
                        .into_iter()
                        .map(|m| {
                            let column = if !regex {
                                m.line_content
                                    .find(&text)
                                    .and_then(|pos| {
                                        u32::try_from(m.line_content[..pos].chars().count() + 1)
                                            .ok()
                                    })
                                    .unwrap_or(1)
                            } else {
                                1
                            };
                            SearchHit {
                                path: m
                                    .file
                                    .strip_prefix(&wd)
                                    .unwrap_or(&m.file)
                                    .display()
                                    .to_string(),
                                line: u32::try_from(m.line_number).unwrap_or(u32::MAX),
                                column,
                                text: m.line_content,
                            }
                        })
                        .collect();
                    let status = if found.more { "partial" } else { "complete" }.to_string();
                    let notes = if found.more {
                        vec![format!(
                            "Showing first {} matches; refine query to see more.",
                            hits.len()
                        )]
                    } else {
                        Vec::new()
                    };
                    (status, hits, usize::from(found.more), notes)
                }
                Err(e) => ("error".to_string(), Vec::new(), 0, vec![e.to_string()]),
            };
            let ev = Event::SearchResults {
                query: text,
                status,
                hits,
                omitted,
                notes,
                elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            };
            q.push(None, ev, None).await;
        });
    }

    fn set_activity(&self, a: Activity) {
        *self.inner.activity.lock() = a;
        self.inner.idle.notify_waiters();
    }

    /// Send a command. Refused commands return the reason (also emitted as
    /// `command_rejected`); accepted ones report through events.
    /// The session's skills (service and trust), when configured.
    pub fn skills(&self) -> Option<bricks_skills::SkillAccess> {
        self.inner.skills.read().clone()
    }

    /// The embedder's (or the command line's) explicit decision on this
    /// project's skills, for this session — `--trust-project-skills`. The
    /// same effect as a person's `trust_project_skills` command.
    pub fn trust_project_skills(&self, allow: bool) -> Result<(), String> {
        self.decide_project_skills(allow, "caller")
    }

    fn decide_project_skills(&self, allow: bool, by: &str) -> Result<(), String> {
        let Some(access) = self.inner.skills.read().clone() else {
            return Err("skills are not configured for this session".into());
        };
        access.decide_project(if allow {
            bricks_skills::ProjectDecision::Granted
        } else {
            bricks_skills::ProjectDecision::Denied
        });
        let agent = self.agent();
        let events = agent.recheck_skills();
        let project = access
            .service
            .project()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let q = self.inner.queue.clone();
        let by = by.to_string();
        tokio::spawn(async move {
            q.push(
                None,
                Event::SkillsTrustResolved {
                    project,
                    allowed: allow,
                    by,
                },
                None,
            )
            .await;
            for e in events {
                if let Some(ev) = skill_event(e) {
                    q.push(None, ev, None).await;
                }
            }
        });
        Ok(())
    }

    /// Project skills found and not decided yet: a person is asked once
    /// (interactive), otherwise the session says they are not used.
    async fn announce_project_skills(&self) {
        let Some(access) = self.inner.skills.read().clone() else {
            return;
        };
        if access.trust().project != bricks_skills::ProjectDecision::Pending {
            return;
        }
        let reg = access.service.registry();
        let mut sources: Vec<super::protocol::SkillSourceInfo> = Vec::new();
        for c in reg.project_candidates() {
            let root = reg.root(c);
            let path = root
                .path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            match sources.iter_mut().find(|s| s.source == c.source) {
                Some(s) => s.skills += 1,
                None => sources.push(super::protocol::SkillSourceInfo {
                    source: c.source.clone(),
                    path,
                    skills: 1,
                }),
            }
        }
        if sources.is_empty() {
            return;
        }
        let project = access
            .service
            .project()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let ev = if self.inner.cfg.interactive {
            Event::SkillsTrustRequested { project, sources }
        } else {
            let n: usize = sources.iter().map(|s| s.skills).sum();
            Event::Notice {
                message: format!(
                    "{n} project skill(s) found in {project} are not used: nobody approved them \
                     for this session (--trust-project-skills does, for this project and \
                     session only)"
                ),
            }
        };
        self.inner.queue.push(None, ev, None).await;
    }

    fn emit_skills(&self, access: &bricks_skills::SkillAccess, query: &str, page: usize) {
        let listing = skills_listing(access, &self.agent(), query, page);
        let q = self.inner.queue.clone();
        tokio::spawn(async move {
            q.push(
                None,
                Event::Skills {
                    listing: Box::new(listing),
                },
                None,
            )
            .await
        });
    }

    pub fn send(&self, cmd: Command) -> Result<(), String> {
        match cmd {
            Command::Cancel => {
                let activity = self.inner.activity.lock().clone();
                if matches!(activity, Activity::Running { .. }) {
                    self.agent().cancel();
                    return Ok(());
                }
                // A manual compaction has its own operation token.
                if matches!(&activity, Activity::Busy { what } if what == "a compaction") {
                    self.agent().cancel();
                    return Ok(());
                }
                if let Some(t) = self.inner.maintenance.lock().as_ref() {
                    t.cancel();
                    return Ok(());
                }
                self.reject(&cmd, "nothing to cancel".into())
            }
            Command::ListAgentProfiles { ref query, page } => {
                let reg = self.inner.profiles.read().snapshot();
                self.emit_profiles(&reg, query, page);
                Ok(())
            }
            Command::AgentControl {
                ref action,
                ref job_id,
            } => {
                if action != "jobs" && action != "stop_job" {
                    return self.reject(
                        &cmd,
                        format!(
                            "unknown job action `{action}` (expected `jobs` or `stop_job`; use dedicated agent commands for sub-agents)"
                        ),
                    );
                }
                let this = self.clone();
                let (action, job_id) = (action.clone(), job_id.clone());
                tokio::spawn(async move {
                    let (ok, text) = this.job_control(&action, job_id).await;
                    let ev = Event::AgentControlResult { action, ok, text };
                    this.inner.queue.push(None, ev, None).await;
                });
                Ok(())
            }
            Command::SendToAgent { ref name, ref text } => {
                if text.trim().is_empty() {
                    return self.reject(&cmd, "the message is empty".into());
                }
                if text.len() > crate::agents::messagent::MAX_TEXT_BYTES {
                    return self.reject(
                        &cmd,
                        format!(
                            "the message is over {} bytes",
                            crate::agents::messagent::MAX_TEXT_BYTES
                        ),
                    );
                }
                let Some(sp) = self.inner.spawner.read().clone() else {
                    return self.reject(
                        &cmd,
                        "sub-agents are disabled ([agents] enabled = false)".into(),
                    );
                };
                let this = self.clone();
                let (name, text) = (name.clone(), text.clone());
                tokio::spawn(async move {
                    let (ok, text) = this.send_to_agent(&sp, name, text).await;
                    let ev = Event::AgentControlResult {
                        action: "send_to_agent".into(),
                        ok,
                        text,
                    };
                    this.inner.queue.push(None, ev, None).await;
                });
                Ok(())
            }
            Command::StopAgent { ref name } => {
                let Some(sp) = self.inner.spawner.read().clone() else {
                    return self.reject(
                        &cmd,
                        "sub-agents are disabled ([agents] enabled = false)".into(),
                    );
                };
                let this = self.clone();
                let name = name.clone();
                tokio::spawn(async move {
                    let (ok, text) = this.stop_agent(&sp, &name).await;
                    let ev = Event::AgentControlResult {
                        action: "stop_agent".into(),
                        ok,
                        text,
                    };
                    this.inner.queue.push(None, ev, None).await;
                });
                Ok(())
            }
            Command::KillAgent { ref name } => {
                let Some(sp) = self.inner.spawner.read().clone() else {
                    return self.reject(
                        &cmd,
                        "sub-agents are disabled ([agents] enabled = false)".into(),
                    );
                };
                let this = self.clone();
                let name = name.clone();
                tokio::spawn(async move {
                    let (ok, text) = this.kill_agent(&sp, &name).await;
                    let ev = Event::AgentControlResult {
                        action: "kill_agent".into(),
                        ok,
                        text,
                    };
                    this.inner.queue.push(None, ev, None).await;
                });
                Ok(())
            }
            Command::DiffAgent { ref name } => {
                let Some(sp) = self.inner.spawner.read().clone() else {
                    return self.reject(
                        &cmd,
                        "sub-agents are disabled ([agents] enabled = false)".into(),
                    );
                };
                let this = self.clone();
                let name = name.clone();
                tokio::spawn(async move {
                    let (ok, text) = this.diff_agent(&sp, &name).await;
                    let ev = Event::AgentControlResult {
                        action: "diff_agent".into(),
                        ok,
                        text,
                    };
                    this.inner.queue.push(None, ev, None).await;
                });
                Ok(())
            }
            Command::ApplyAgent {
                ref name,
                ref verify_cmd,
                dry_run,
            } => {
                let Some(sp) = self.inner.spawner.read().clone() else {
                    return self.reject(
                        &cmd,
                        "sub-agents are disabled ([agents] enabled = false)".into(),
                    );
                };
                let this = self.clone();
                let (name, verify_cmd) = (name.clone(), verify_cmd.clone());
                tokio::spawn(async move {
                    let (ok, text) = this.apply_agent(&sp, &name, verify_cmd, dry_run).await;
                    let ev = Event::AgentControlResult {
                        action: "apply_agent".into(),
                        ok,
                        text,
                    };
                    this.inner.queue.push(None, ev, None).await;
                });
                Ok(())
            }
            Command::DiscardAgent { ref name } => {
                let Some(sp) = self.inner.spawner.read().clone() else {
                    return self.reject(
                        &cmd,
                        "sub-agents are disabled ([agents] enabled = false)".into(),
                    );
                };
                let this = self.clone();
                let name = name.clone();
                tokio::spawn(async move {
                    let (ok, text) = this.discard_agent(&sp, &name).await;
                    let ev = Event::AgentControlResult {
                        action: "discard_agent".into(),
                        ok,
                        text,
                    };
                    this.inner.queue.push(None, ev, None).await;
                });
                Ok(())
            }
            Command::ListSkills { ref query, page } => {
                let Some(access) = self.inner.skills.read().clone() else {
                    return self.reject(&cmd, "skills are not configured for this session".into());
                };
                self.emit_skills(&access, query, page);
                Ok(())
            }
            Command::ReloadSkills => {
                let Some(access) = self.inner.skills.read().clone() else {
                    return self.reject(&cmd, "skills are not configured for this session".into());
                };
                access.service.reload();
                self.emit_skills(&access, "", 0);
                Ok(())
            }
            Command::TrustProjectSkills { allow } => {
                match self.decide_project_skills(allow, "user") {
                    Ok(()) => Ok(()),
                    Err(e) => self.reject(&cmd, e),
                }
            }
            Command::ReloadAgentProfiles => {
                let reg = self.inner.profiles.read().reload();
                self.emit_profiles(&reg, "", 0);
                Ok(())
            }
            Command::Search { ref text, regex } => {
                if text.trim().is_empty() {
                    return self.reject(&cmd, "nothing to search for".into());
                }
                self.search(text.clone(), regex);
                Ok(())
            }
            Command::SetPermissionPolicy { ref policy } => {
                match self.set_permission_policy(policy.clone()) {
                    Ok(()) => Ok(()),
                    Err(e) => self.reject(&cmd, e),
                }
            }
            Command::AnswerQuestion {
                ref question_id,
                ref answer,
            } => match self.inner.ask.respond(question_id, answer.clone()) {
                Ok(()) => Ok(()),
                Err(e) => self.reject(&cmd, e),
            },
            Command::Approve {
                ref approval_id,
                decision,
                ref reason,
            } => match self
                .inner
                .broker
                .respond(approval_id, decision, reason.clone())
            {
                Ok(()) => Ok(()),
                Err(e) => self.reject(&cmd, e),
            },
            Command::SetModel {
                ref model,
                ref reasoning,
            } => {
                let (cur_model, cur_reasoning) = {
                    let m = self.inner.meta.lock();
                    (m.model.clone(), m.reasoning.clone())
                };
                let new_model = model.clone().unwrap_or(cur_model.clone());
                // A new model starts from its own default profile unless one
                // is named.
                let new_reasoning = match (model, reasoning) {
                    (_, Some(r)) => Some(r.clone()),
                    (Some(m), None) if *m != cur_model => None,
                    _ => cur_reasoning,
                };
                let revision = self.inner.cfg.catalog.revision();
                let provider = match self
                    .inner
                    .cfg
                    .catalog
                    .build(&new_model, new_reasoning.as_deref())
                {
                    Ok(p) => p,
                    Err(e) => return self.reject(&cmd, e),
                };
                self.inner
                    .provider_revision
                    .store(revision, Ordering::SeqCst);
                let running = matches!(*self.inner.activity.lock(), Activity::Running { .. });
                self.agent()
                    .set_model(provider, Some(new_model.clone()), new_reasoning.clone());
                {
                    let mut m = self.inner.meta.lock();
                    m.model = new_model.clone();
                    m.reasoning = new_reasoning.clone();
                    m.touch();
                    let _ = m.save(&files_dir(&self.inner.cfg, &m.id));
                }
                let q = self.inner.queue.clone();
                let ev = Event::ModelChanged {
                    effective_reasoning: effective_reasoning(
                        &self.inner.cfg.catalog,
                        &new_model,
                        new_reasoning.as_deref(),
                    ),
                    model: new_model,
                    reasoning: new_reasoning,
                    applies: if running { "next_turn" } else { "next_run" }.into(),
                };
                tokio::spawn(async move { q.push(None, ev, None).await });
                Ok(())
            }
            Command::SetReasoning { ref profile } => {
                let (model, previous_req) = {
                    let m = self.inner.meta.lock();
                    (m.model.clone(), m.reasoning.clone())
                };
                let Some(choice) = self
                    .inner
                    .cfg
                    .catalog
                    .models()
                    .into_iter()
                    .find(|c| c.selection == model)
                else {
                    return self.reject(&cmd, format!("model `{model}` is no longer configured"));
                };
                if let Some(p) = profile {
                    if choice.profiles.is_empty() {
                        return self.reject(
                            &cmd,
                            "No reasoning profiles configured for this model.".into(),
                        );
                    }
                    if !choice.profiles.iter().any(|x| &x.id == p) {
                        let ids: Vec<&str> =
                            choice.profiles.iter().map(|x| x.id.as_str()).collect();
                        return self.reject(
                            &cmd,
                            format!(
                                "unknown reasoning level `{p}` for {model}; choose one of: {}",
                                ids.join(", ")
                            ),
                        );
                    }
                }
                let label = |id: &Option<String>| {
                    id.as_ref().and_then(|i| {
                        choice
                            .profiles
                            .iter()
                            .find(|x| &x.id == i)
                            .map(|x| x.label.clone())
                    })
                };
                let previous = previous_req.clone().or(choice.default_profile.clone());
                let effective = profile.clone().or(choice.default_profile.clone());
                let running = matches!(*self.inner.activity.lock(), Activity::Running { .. });
                self.agent().set_reasoning(profile.clone());
                {
                    let mut m = self.inner.meta.lock();
                    m.reasoning = profile.clone();
                    m.touch();
                    let _ = m.save(&files_dir(&self.inner.cfg, &m.id));
                }
                let ev = Event::ReasoningChanged {
                    model,
                    requested: profile.clone(),
                    previous_label: label(&previous),
                    previous,
                    effective_label: label(&effective),
                    effective,
                    applies: if running { "next_turn" } else { "next_run" }.into(),
                };
                let q = self.inner.queue.clone();
                tokio::spawn(async move { q.push(None, ev, None).await });
                Ok(())
            }
            Command::Submit { ref prompt } | Command::Revise { ref prompt, .. } => {
                let run_id = format!("run_{}", uuid::Uuid::new_v4().simple());
                {
                    let mut a = self.inner.activity.lock();
                    match &*a {
                        Activity::Idle => {}
                        Activity::Running { .. } => {
                            drop(a);
                            return self.reject(
                                &cmd,
                                "a run is in progress: wait for it or cancel it first".into(),
                            );
                        }
                        Activity::Busy { what } => {
                            let what = what.clone();
                            drop(a);
                            return self.reject(&cmd, format!("{what} is in progress"));
                        }
                    }
                    *a = Activity::Running {
                        run_id: run_id.clone(),
                    };
                }
                let token = self.agent().begin_run();
                // A revision replaces a message that must still be there, as shown.
                let revision = match &cmd {
                    Command::Revise {
                        user_index,
                        original,
                        restore_files_from,
                        ..
                    } => {
                        let position = match self.agent().revision_point(*user_index, original) {
                            Ok(position) => position,
                            Err(e) => {
                                self.set_activity(Activity::Idle);
                                return self.reject(&cmd, e);
                            }
                        };
                        if let Some(from_run_id) = restore_files_from {
                            if self
                                .agent()
                                .extensions
                                .get::<crate::agents::RuntimeHandle>()
                                .is_some_and(|rt| rt.0.has_running_subagents())
                            {
                                self.set_activity(Activity::Idle);
                                return self.reject(
                                    &cmd,
                                    "cannot restore files while a sub-agent is still running"
                                        .into(),
                                );
                            }
                            if self
                                .agent()
                                .extensions
                                .get::<bricks_tools::jobs::JobsHandle>()
                                .is_some_and(|j| j.0.has_running_ephemeral())
                            {
                                self.set_activity(Activity::Idle);
                                return self.reject(
                                    &cmd,
                                    "cannot restore files while a background command is still running".into(),
                                );
                            }
                            let Some(cp) = self.checkpoints() else {
                                self.set_activity(Activity::Idle);
                                return self.reject(
                                    &cmd,
                                    "file checkpoints are not available for this session".into(),
                                );
                            };
                            if !cp.has_run(from_run_id) {
                                self.set_activity(Activity::Idle);
                                return self.reject(
                                    &cmd,
                                    format!("run {from_run_id} is not recorded in checkpoints"),
                                );
                            }
                        }
                        Some((*user_index, position, restore_files_from.clone()))
                    }
                    _ => None,
                };
                // The question timer of this message, kept for its whole run:
                // a change of setting applies from the next message.
                let timer = match prompt.ask_timer.unwrap_or_default().check() {
                    Ok(t) => t,
                    Err(e) => {
                        self.set_activity(Activity::Idle);
                        return self.reject(&cmd, e);
                    }
                };
                self.inner.ask.set_timer(timer);
                self.agent().extensions.insert(timer);
                // The models and their parameters as configured now: a changed
                // catalog is applied here, or the run is refused, before
                // anything is sent.
                if let Err(e) = self.refresh_provider() {
                    self.set_activity(Activity::Idle);
                    return self.reject(&cmd, e);
                }
                // Skills chosen with the prompt: all usable now, or nothing
                // is sent.
                if let Err(e) = self.agent().check_skills(&prompt.skills) {
                    self.set_activity(Activity::Idle);
                    return self.reject(&cmd, e);
                }
                let wd = self.agent().working_dir().to_path_buf();
                let converted = match attach::convert(prompt, &wd, self.inner.cfg.attach_limits) {
                    Ok(c) => c,
                    Err(e) => {
                        self.set_activity(Activity::Idle);
                        return self.reject(&cmd, e);
                    }
                };
                // A finished plan is cleared when the next message is
                // accepted: the previous run ended with its answer, or every
                // step is done. After an interruption, a failure or a reopened
                // conversation, unfinished steps stay for the work to go on.
                // Clearing goes through the normal update (revision, file,
                // event); if it cannot be saved, the message is still sent
                // and the plan stays as it was.
                if let Some(plan) = self.agent().plan() {
                    let current = plan.current();
                    let done = !current.todos.is_empty()
                        && current.todos.iter().all(|t| t.status.is_terminal());
                    let succeeded = self.inner.last_run_succeeded.load(Ordering::SeqCst);
                    if !current.todos.is_empty()
                        && (succeeded || done)
                        && let Err(e) = plan.update_by(Vec::new(), Some(&run_id))
                    {
                        self.inner.queue.push_now(
                            Some(&run_id),
                            Event::Notice {
                                message: format!("The previous plan was kept: {e}"),
                            },
                        );
                    }
                }
                let this = self.clone();
                let cp_for_run = self.checkpoints();
                tokio::spawn(async move {
                    if let Some((user_index, position, restore_files_from)) = revision
                        && !this
                            .revise(&cmd, user_index, position, restore_files_from)
                            .await
                    {
                        return;
                    }
                    if let Some(cp) = cp_for_run
                        && let Err(e) = cp.record_message(&run_id)
                    {
                        tracing::warn!("checkpoint message record failed for {run_id}: {e}");
                    }
                    this.run_with_kind(run_id, Some(converted), token).await
                });
                Ok(())
            }
            Command::Inject { ref text } => {
                let Some((run_id, controls)) = self.active_stream_controls() else {
                    return self.reject(&cmd, "no run is in progress".into());
                };
                match controls.try_inject_user(text.clone()) {
                    Ok(id) => {
                        self.inner.queue.push_now(
                            Some(&run_id),
                            Event::MessageQueued {
                                id,
                                text: text.clone(),
                            },
                        );
                        Ok(())
                    }
                    Err(refusal) => self.reject(&cmd, refusal.to_string()),
                }
            }
            Command::Dequeue { ref id } => {
                let Some((run_id, controls)) = self.active_stream_controls() else {
                    return self.reject(&cmd, "no run is in progress".into());
                };
                if controls.remove_queued(id).is_some() {
                    self.inner
                        .queue
                        .push_now(Some(&run_id), Event::MessageDequeued { id: id.clone() });
                    Ok(())
                } else {
                    self.reject(&cmd, "queued message not found or already delivered".into())
                }
            }
            Command::Compact | Command::ClearContext | Command::Resume { .. } => {
                let what = match &cmd {
                    Command::Compact => "a compaction",
                    Command::ClearContext => "clearing the context",
                    _ => "a resume",
                };
                {
                    let mut a = self.inner.activity.lock();
                    if *a != Activity::Idle {
                        let reason = match &*a {
                            Activity::Running { .. } => format!(
                                "{what} cannot happen during a run: wait for it or cancel it first"
                            ),
                            Activity::Busy { what: other } => format!("{other} is in progress"),
                            Activity::Idle => unreachable!(),
                        };
                        drop(a);
                        return self.reject(&cmd, reason);
                    }
                    *a = Activity::Busy {
                        what: what.to_string(),
                    };
                }
                let this = self.clone();
                tokio::spawn(async move {
                    this.session_command(cmd).await;
                    this.set_activity(Activity::Idle);
                });
                Ok(())
            }
        }
    }

    /// Cuts the active context before the revised message, then announces
    /// it. On failure the context is unchanged, the command is rejected and
    /// the session is idle again: `false`.
    async fn revise(
        &self,
        cmd: &Command,
        user_index: usize,
        position: usize,
        restore_files_from: Option<String>,
    ) -> bool {
        let q = self.inner.queue.clone();
        match self.agent().revise_context(position).await {
            Ok(messages_removed) => {
                let (files_restored, files_kept) = match restore_files_from {
                    Some(from_run_id) => match self.checkpoints() {
                        Some(cp) => match cp.restore_from(&from_run_id).await {
                            Ok(outcome) => (outcome.restored, outcome.kept),
                            Err(e) => {
                                tracing::warn!("checkpoint restore failed for {from_run_id}: {e}");
                                (Vec::new(), Vec::new())
                            }
                        },
                        None => (Vec::new(), Vec::new()),
                    },
                    None => (Vec::new(), Vec::new()),
                };
                q.push(
                    None,
                    Event::HistoryRevised {
                        user_index,
                        messages_removed,
                        files_restored,
                        files_kept,
                    },
                    None,
                )
                .await;
                true
            }
            Err(e) => {
                self.set_activity(Activity::Idle);
                q.push(
                    None,
                    Event::CommandRejected {
                        command: cmd.name().to_string(),
                        reason: e.to_string(),
                    },
                    None,
                )
                .await;
                false
            }
        }
    }

    async fn session_command(&self, cmd: Command) {
        let q = self.inner.queue.clone();
        match cmd {
            Command::Compact => {
                let outcome = self.agent().compact().await;
                q.push(
                    None,
                    Event::Compaction {
                        reason: format!("{:?}", CompactReason::ManualTrigger),
                        compacted: outcome.is_compacted(),
                        outcome: outcome.to_string(),
                    },
                    None,
                )
                .await;
                q.push(
                    None,
                    Event::Context {
                        status: Box::new(self.agent().context_status()),
                    },
                    None,
                )
                .await;
            }
            Command::ClearContext => match self.agent().clear_context().await {
                Ok(n) => {
                    let agent = self.agent();
                    if let (Some(jobs), Some(identity)) = (
                        agent.extensions.get::<bricks_tools::jobs::JobsHandle>(),
                        agent.extensions.get::<crate::agents::AgentIdentity>(),
                    ) {
                        let _ = jobs.0.drain_finished_notifications(&identity.agent_id);
                    }
                    q.push(
                        None,
                        Event::ContextCleared {
                            messages_removed: n,
                        },
                        None,
                    )
                    .await
                }
                Err(e) => {
                    q.push(
                        None,
                        Event::CommandRejected {
                            command: "clear_context".into(),
                            reason: e.to_string(),
                        },
                        None,
                    )
                    .await
                }
            },
            Command::Resume { session_id } => {
                if let Err(e) = self.resume(&session_id).await {
                    q.push(
                        None,
                        Event::CommandRejected {
                            command: "resume".into(),
                            reason: e,
                        },
                        None,
                    )
                    .await;
                }
            }
            _ => {}
        }
    }

    /// Open another stored session in place of this one. Everything the
    /// target needs (its project, provider, agent) is prepared first; on
    /// error the current session stays as it was.
    async fn resume(&self, session_id: &str) -> Result<(), String> {
        let cfg = &self.inner.cfg;
        let base = self.project().working_dir.clone();
        let revision = cfg.catalog.revision();
        let Prepared {
            meta,
            provider,
            project,
            warnings,
            ..
        } = prepare(
            cfg,
            &base,
            &SessionChoice::Resume(session_id.to_string()),
            None,
            None,
        )?;
        let profiles = profile_catalog(&project, &meta);
        // The target's project has its own skills and decision: nothing of the
        // previous project's catalog, activations, or prior user trust carries over.
        let skills = skill_access(cfg, &meta.working_dir);
        // The target's own policy: nothing of the previous session's carries
        // over.
        let permissions = session_permissions(cfg, &meta.id)?;
        let (agent, spawner) = build_agent(
            cfg,
            &project,
            &meta,
            provider,
            &self.inner.broker,
            &self.inner.ask,
            &permissions,
            &profiles,
            skills.clone(),
        )?;
        meta.save(&files_dir(cfg, &meta.id))?;
        // From here the target replaces the current session.
        *self.inner.permissions.write() = permissions;
        *self.inner.profiles.write() = profiles;
        let old_spawner = std::mem::replace(&mut *self.inner.spawner.write(), spawner.clone());
        if let Some(old) = old_spawner {
            old.runtime()
                .shutdown(std::time::Duration::from_secs(10))
                .await;
        }
        if let Some(sp) = &spawner {
            install_session_sink(&self.inner.queue, sp.runtime(), Arc::downgrade(&self.inner));
        }
        install_job_sink(&self.inner.queue, &agent, Arc::downgrade(&self.inner));
        install_plan_sink(&self.inner.queue, &agent);
        install_focus_sink(&self.inner.queue, &agent);
        let count = session_store(cfg)
            .load(&meta.id)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        let old = std::mem::replace(&mut *self.inner.agent.write(), agent);
        // The previous session's plan no longer reports here.
        if let Some(p) = old.plan() {
            p.set_observer(None);
        }
        if let Some(f) = old.focus() {
            f.set_observer(None);
        }
        // The new session's last run is not known here.
        self.inner.last_run_succeeded.store(false, Ordering::SeqCst);
        // The previous session's background jobs end with it: none is left
        // running without an owner, and none reports as the new session.
        if let Some(j) = old.extensions.get::<bricks_tools::jobs::JobsHandle>() {
            j.0.set_sink(Arc::new(|_| {}));
            j.0.stop_all().await;
        }
        old.close().await;
        let mut all_warnings = project.bricks.diagnostics.clone();
        all_warnings.extend(warnings);
        all_warnings.extend(
            self.inner
                .profiles
                .read()
                .snapshot()
                .diagnostics
                .iter()
                .map(|d| format!("{}: {}", d.source, d.message)),
        );
        *self.inner.project.write() = Arc::new(project);
        self.inner.queue.set_session(&meta.id);
        let ev = Event::SessionOpened {
            working_dir: meta.working_dir.display().to_string(),
            model: meta.model.clone(),
            reasoning: meta.reasoning.clone(),
            effective_reasoning: effective_reasoning(
                &cfg.catalog,
                &meta.model,
                meta.reasoning.as_deref(),
            ),
            resumed: true,
            message_count: count,
            warnings: all_warnings,
        };
        *self.inner.meta.lock() = meta;
        self.inner
            .provider_revision
            .store(revision, Ordering::SeqCst);
        *self.inner.skills.write() = skills;
        self.inner.queue.push(None, ev, None).await;
        if self
            .inner
            .cfg
            .skills
            .as_ref()
            .is_some_and(|s| s.trust_project)
        {
            self.decide_project_skills(true, "caller")?;
        }
        self.announce_project_skills().await;
        Ok(())
    }

    async fn run_with_kind(
        &self,
        run_id: String,
        converted: Option<attach::Converted>,
        token: CancellationToken,
    ) {
        let agent = self.agent();
        let q = self.inner.queue.clone();
        let rid = Some(run_id.as_str());
        let woken = converted.is_none();
        let (input, attachments) = match converted {
            Some(c) => (Some(c.input), c.attachments),
            None => (None, Vec::new()),
        };
        let prompt_text = input.as_ref().map(|i| i.text.clone()).unwrap_or_default();
        let provisional = {
            let mut m = self.inner.meta.lock();
            let untitled = m.title.is_empty();
            m.title_from(&prompt_text);
            m.touch();
            let _ = m.save(&files_dir(&self.inner.cfg, &m.id));
            (untitled && !m.title.is_empty()).then(|| m.title.clone())
        };
        if let Some(provisional) = provisional
            && self.inner.cfg.generated_titles
        {
            self.spawn_title(&agent, prompt_text.clone(), provisional);
        }
        q.push(
            rid,
            Event::RunStarted {
                prompt: prompt_text,
                attachments,
                model: agent.model_label(),
                reasoning: agent.reasoning_profile(),
                woken,
            },
            None,
        )
        .await;

        // The memory of this run, resolved now and kept to its end: recall,
        // tools, capture and maintenance use it; a change applies from the
        // next run.
        let run_memory = match &self.inner.cfg.memory_resolver {
            Some(resolver) => {
                let r = resolver.resolve(&self.session_id());
                agent.set_long_term_memory(r.memory.clone());
                agent.config_notes.lock().extend(r.warnings.iter().cloned());
                r
            }
            None => RunMemory {
                memory: agent.long_term_memory(),
                ..RunMemory::default()
            },
        };
        // Small: the run feels the consumer's pace through the bounded
        // queue instead of filling a large buffer first.
        let (tx, rx) = mpsc::channel::<AgentEvent>(16);
        self.inner.broker.begin_run(tx.clone(), token.clone());
        self.inner.ask.begin_run(tx.clone(), token.clone());
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let spawner_rt = self
            .inner
            .spawner
            .read()
            .as_ref()
            .map(|s| Arc::clone(s.runtime()));
        let translator = tokio::spawn(translate(
            rx,
            done_rx,
            q.clone(),
            run_id.clone(),
            agent.clone(),
            spawner_rt,
            token.clone(),
        ));
        agent
            .extensions
            .insert(crate::runner::RootRunHint(run_id.clone()));
        // The orchestrator's queue: its sub-agents' reports and Messagent
        // messages are read between two turns of this run.
        let controls = Arc::new(crate::events::StreamControls::new(token.clone()));
        *self.inner.active_controls.lock() = Some((run_id.clone(), Arc::clone(&controls)));
        struct ClearControls<'a>(&'a Inner);
        impl Drop for ClearControls<'_> {
            fn drop(&mut self) {
                *self.0.active_controls.lock() = None;
            }
        }
        let _clear_controls = ClearControls(&self.inner);
        let spawner = self.inner.spawner.read().clone();
        if let Some(sp) = &spawner {
            sp.runtime().set_main_controls(Some(Arc::clone(&controls)));
        }
        let result = crate::runner::run_prepared_controlled(
            &agent,
            input.as_ref(),
            tx,
            token.clone(),
            Some(Arc::clone(&controls)),
            Arc::clone(&agent.permission_policy),
        )
        .await;
        drop(_clear_controls);
        if let Some(sp) = &spawner {
            sp.runtime().set_main_controls(None);
        }
        self.inner.broker.end_run();
        // A question left open by a cancelled run is closed as cancelled.
        for question in self.inner.ask.end_run() {
            q.push(
                Some(run_id.as_str()),
                Event::QuestionResolved {
                    question_id: question.question_id,
                    tool_call_id: question.tool_call_id,
                    outcome: super::ask::QuestionOutcome::Skipped {
                        reason: super::ask::SkipReason::Cancelled,
                    },
                },
                None,
            )
            .await;
        }
        // Every event of the run is in the channel now (the agent keeps a
        // sender for tool progress, so the channel itself never closes).
        let _ = done_tx.send(());
        if let Some(focus) = self.agent().focus() {
            focus.clear();
        }
        let (streamed, turns_done) = translator.await.unwrap_or_default();
        let unsatisfied = self.inner.broker.unsatisfied();

        let finished = match &result {
            Ok(out) => Event::RunFinished {
                outcome: if out.is_complete() {
                    RunOutcome::Succeeded
                } else {
                    RunOutcome::Incomplete
                },
                failure: None,
                error: (!out.is_complete()).then(|| out.termination.describe()),
                termination: Some(out.termination.clone()),
                text: out.text().to_string(),
                turns: out.turns,
                approvals_unsatisfied: Vec::new(),
            },
            Err(BricksError::Cancelled) if !unsatisfied.is_empty() => Event::RunFinished {
                outcome: RunOutcome::Failed,
                failure: Some(FailureKind::ApprovalRequired),
                error: Some(format!(
                    "stopped: {} call(s) needed an approval and the run is non-interactive",
                    unsatisfied.len()
                )),
                termination: None,
                text: streamed,
                turns: turns_done,
                approvals_unsatisfied: unsatisfied,
            },
            Err(BricksError::Cancelled) => Event::RunFinished {
                outcome: RunOutcome::Cancelled,
                failure: None,
                error: None,
                termination: None,
                text: streamed,
                turns: turns_done,
                approvals_unsatisfied: Vec::new(),
            },
            Err(e) => Event::RunFinished {
                outcome: RunOutcome::Failed,
                failure: Some(FailureKind::Error),
                error: Some(e.to_string()),
                termination: None,
                text: streamed,
                turns: turns_done,
                approvals_unsatisfied: Vec::new(),
            },
        };
        // The run's usage with its descendants, just before `run_finished`
        // (a consumer that stops there still gets it): partial while
        // background sub-agents still run, final again when the last ends.
        let sp = self.inner.spawner.read().clone();
        if let (Some(sp), Some(id)) = (sp, agent.extensions.get::<crate::agents::AgentIdentity>())
            && let AgentEvent::SubAgent(ev) = sp.runtime().root_finished(&id.root_run_id)
            && let Some((ev_rid, ev)) = sub_agent_event(ev, Some(sp.runtime())).await
        {
            q.push(ev_rid.as_deref().or(rid), ev, Some(&token)).await;
        }
        let succeeded = matches!(
            &finished,
            Event::RunFinished {
                outcome: RunOutcome::Succeeded,
                ..
            }
        );
        self.inner
            .last_run_succeeded
            .store(succeeded, Ordering::SeqCst);
        q.push(rid, finished, Some(&token)).await;
        {
            let mut m = self.inner.meta.lock();
            m.touch();
            let _ = m.save(&files_dir(&self.inner.cfg, &m.id));
        }

        let had_capture = agent.take_needs_memory_maintenance();
        let maintain = (result.is_ok() || had_capture) && run_memory.memory.is_some();
        let maintenance = CancellationToken::new();
        if maintain {
            *self.inner.maintenance.lock() = Some(maintenance.clone());
        }
        // The answer is delivered: the next prompt may be submitted while
        // the memory is maintained.
        self.set_activity(Activity::Idle);
        if maintain {
            q.push(rid, Event::MemoryMaintenanceStarted, None).await;
            let maintained = match &run_memory.memory {
                Some(m) => Some(m.maintain(&maintenance).await),
                None => None,
            };
            let ev = match maintained {
                Some(Ok(report)) => Event::MemoryMaintenanceFinished {
                    outcome: if report.cancelled {
                        MaintenanceOutcome::Cancelled
                    } else if report.failed > 0 || report.embedding_errors > 0 {
                        MaintenanceOutcome::Failed
                    } else {
                        MaintenanceOutcome::Completed
                    },
                    report: Some(report),
                    error: None,
                },
                Some(Err(e)) => Event::MemoryMaintenanceFinished {
                    outcome: MaintenanceOutcome::Failed,
                    report: None,
                    error: Some(e.to_string()),
                },
                None => Event::MemoryMaintenanceFinished {
                    outcome: MaintenanceOutcome::Completed,
                    report: None,
                    error: None,
                },
            };
            q.push(rid, ev, None).await;
            *self.inner.maintenance.lock() = None;
            self.inner.idle.notify_waiters();
        }
    }

    /// Kill all sub-agents of this session and remove every managed worktree
    /// and private git ref (used before deleting a conversation).
    pub async fn kill_all_subagents(&self) {
        let sp = self.inner.spawner.read().clone();
        if let Some(sp) = sp {
            let rt = sp.runtime();
            let _ = rt.kill_all().await;
            let _ = rt.workspaces.cleanup_all_worktrees().await;
        }
    }

    /// End the session: cancel what runs, close the agent's shells and MCP
    /// connections. The session itself stays stored.
    pub async fn close(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        self.agent().cancel();
        if let Some(j) = self
            .agent()
            .extensions
            .get::<bricks_tools::jobs::JobsHandle>()
        {
            j.0.stop_all().await;
        }
        let sp = self.inner.spawner.read().clone();
        if let Some(sp) = sp {
            sp.runtime()
                .shutdown(std::time::Duration::from_secs(10))
                .await;
        }
        if let Some(t) = self.inner.maintenance.lock().as_ref() {
            t.cancel();
        }
        // Closed sessions write no plan: a late update cannot recreate the
        // folder of a conversation being deleted.
        if let Some(p) = self.agent().plan() {
            p.close();
        }
        self.agent().close().await;
    }
}

/// Engine events → protocol events, in order. Returns the streamed answer
/// text (for a run that ends without a final message).
async fn translate(
    mut rx: mpsc::Receiver<AgentEvent>,
    mut done: tokio::sync::oneshot::Receiver<()>,
    q: Arc<EventQueue>,
    run_id: String,
    agent: Arc<Agent>,
    agent_rt: Option<Arc<crate::agents::AgentRuntime>>,
    token: CancellationToken,
) -> (String, u32) {
    let rid = Some(run_id.as_str());
    let mut text = String::new();
    // Turns that got a response (reported when the run does not return).
    let mut turns = 0u32;
    let mut finished = false;
    loop {
        let e = if finished {
            match rx.try_recv() {
                Ok(e) => e,
                Err(_) => break,
            }
        } else {
            tokio::select! {
                biased;
                e = rx.recv() => match e {
                    Some(e) => e,
                    None => break,
                },
                _ = &mut done => {
                    finished = true;
                    continue;
                }
            }
        };
        let ev = match e {
            AgentEvent::TextDelta(t) => {
                text.push_str(&t);
                Event::TextDelta { text: t }
            }
            AgentEvent::ThinkingDelta(t) => Event::ThinkingDelta { text: t },
            AgentEvent::StreamRetry {
                attempt,
                max,
                reason,
                delay_ms,
            } => {
                text.clear();
                Event::StreamRetry {
                    attempt,
                    max,
                    reason,
                    delay_ms,
                }
            }
            AgentEvent::ToolInputStart { id, name } => Event::ToolInputStart {
                tool_call_id: id,
                name,
            },
            AgentEvent::ToolInputDelta {
                id,
                name,
                delta,
                bytes,
            } => Event::ToolInputDelta {
                tool_call_id: id,
                name,
                delta,
                bytes,
            },
            AgentEvent::ToolStart { name, id, input } => {
                // A new answer follows the tools: the partial text is the
                // text after the last tool call.
                text.clear();
                Event::ToolStarted {
                    tool_call_id: id,
                    name,
                    input,
                }
            }
            AgentEvent::ToolProgress { name, message } => Event::ToolProgress {
                tool_call_id: None,
                name,
                message,
            },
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
                let (output, output_truncated) = cap_text(&result, MAX_TOOL_OUTPUT_BYTES);
                Event::ToolFinished {
                    tool_call_id: id,
                    name,
                    is_error,
                    duration_ms: duration.as_millis() as u64,
                    output,
                    output_truncated,
                    executed: Some(executed),
                    status: Some(tool_status_name(status).into()),
                }
            }
            AgentEvent::MessageInjected { id, text } => Event::MessageInjected { id, text },
            AgentEvent::BackgroundJobUpdate { text } => Event::BackgroundJobUpdate { text },
            AgentEvent::AgentMessage {
                sender,
                recipients,
                text,
                report,
            } => Event::AgentMessage {
                sender,
                recipients,
                text,
                report,
            },
            AgentEvent::TurnComplete { usage, .. } => {
                turns += 1;
                Event::Usage {
                    turn: Box::new(usage),
                    total: Box::new(agent.usage()),
                }
            }
            AgentEvent::TokenWarning { pct_used, .. } => Event::Notice {
                message: format!("context {:.0}% full", pct_used * 100.0),
            },
            AgentEvent::CompactionResult { reason, outcome } => Event::Compaction {
                reason: format!("{reason:?}"),
                compacted: outcome.is_compacted(),
                outcome: outcome.to_string(),
            },
            AgentEvent::ContextUpdate(status) => Event::Context {
                status: Box::new(status),
            },
            AgentEvent::SessionSaved { .. } => Event::SessionSaved,
            // The session's plan reports through its own observer
            // (`install_plan_sink`), never twice.
            AgentEvent::PlanUpdated { .. } => continue,
            // The live focus reports through its own observer
            // (`install_focus_sink`), never twice.
            AgentEvent::FocusUpdated { .. } => continue,
            AgentEvent::SubAgentSpawned { agent_id, .. } => Event::Notice {
                message: format!("sub-agent {agent_id} started"),
            },
            AgentEvent::SubAgentComplete { agent_id, .. } => Event::Notice {
                message: format!("sub-agent {agent_id} finished"),
            },
            AgentEvent::HookBlocked {
                hook_name, reason, ..
            } => Event::Notice {
                message: format!("hook {hook_name} blocked: {reason}"),
            },
            AgentEvent::Status(s) => Event::Notice { message: s },
            e @ (AgentEvent::SkillActivated { .. } | AgentEvent::SkillNotActivated { .. }) => {
                match skill_event(e) {
                    Some(ev) => ev,
                    None => continue,
                }
            }
            AgentEvent::SubAgent(e) => {
                let Some((ev_rid, ev)) = sub_agent_event(e, agent_rt.as_deref()).await else {
                    continue;
                };
                q.push(ev_rid.as_deref().or(rid), ev, Some(&token)).await;
                continue;
            }
            AgentEvent::Job(e) => job_event(e),
            AgentEvent::MemoryRecalled {
                items,
                tokens,
                omitted,
                budget,
            } => Event::MemoryRecalled {
                items,
                tokens,
                omitted,
                budget,
            },
            AgentEvent::ApprovalRequested(r) => Event::ApprovalRequested { approval: r },
            AgentEvent::QuestionAsked(question) => Event::QuestionAsked { question },
            AgentEvent::QuestionResolved {
                question_id,
                tool_call_id,
                outcome,
            } => Event::QuestionResolved {
                question_id,
                tool_call_id,
                outcome,
            },
            AgentEvent::ApprovalResolved {
                approval_id,
                tool_call_id,
                decision,
                by,
            } => Event::ApprovalResolved {
                approval_id,
                tool_call_id,
                decision,
                by,
            },
            AgentEvent::EditApplied {
                tool_call_id,
                tool,
                files,
            } => Event::EditApplied {
                tool_call_id,
                tool,
                files: files.iter().map(WrittenFile::from_change).collect(),
                agent_id: None,
            },
            // Internal or reported otherwise (`run_finished`, `usage`).
            AgentEvent::PermissionRequired(_)
            | AgentEvent::TurnStart { .. }
            | AgentEvent::ModelRequestStart { .. }
            | AgentEvent::ModelResponseStart { .. }
            | AgentEvent::CompactStart { .. }
            | AgentEvent::CompactEnd { .. }
            | AgentEvent::SessionLoaded { .. }
            | AgentEvent::CostUpdate { .. }
            | AgentEvent::HookFired { .. }
            | AgentEvent::MemoryMaintenanceStarted
            | AgentEvent::MemoryMaintenanceFinished(_)
            | AgentEvent::Error(_)
            | AgentEvent::Complete(_) => continue,
        };
        q.push(rid, ev, Some(&token)).await;
    }
    (text, turns)
}

/// The profile that applies to `model`: `requested`, else the model's
/// declared default. `None` when neither exists (no profile parameters are
/// sent; not "reasoning off").
fn effective_reasoning(
    catalog: &Arc<dyn ModelCatalog>,
    model: &str,
    requested: Option<&str>,
) -> Option<String> {
    requested.map(str::to_string).or_else(|| {
        catalog
            .models()
            .into_iter()
            .find(|c| c.selection == model)
            .and_then(|c| c.default_profile)
    })
}

/// A skill event of the session agent, as a protocol event.
fn skill_event(e: AgentEvent) -> Option<Event> {
    match e {
        AgentEvent::SkillActivated {
            agent_id,
            name,
            source,
            revision,
            origin,
        } => Some(Event::SkillActivated {
            agent_id,
            name,
            source,
            revision,
            origin,
        }),
        AgentEvent::SkillNotActivated {
            agent_id,
            name,
            reason,
        } => Some(Event::SkillActivationFailed {
            agent_id,
            name,
            reason,
        }),
        _ => None,
    }
}

/// Every candidate of the session's sources, with its state for this
/// session (20 per page, filtered by `query`).
pub(crate) fn skills_listing(
    access: &bricks_skills::SkillAccess,
    agent: &Agent,
    query: &str,
    page: usize,
) -> super::protocol::SkillsListing {
    use bricks_skills::{CandidateState, ProjectDecision, Scope};
    const PER_PAGE: usize = 20;
    let reg = access.service.registry();
    let trust = access.trust();
    let active = agent.active_skills();
    let q = query.trim().to_lowercase();
    let mut entries = Vec::new();
    let mut winner: Option<(String, String)> = None; // (key, source)
    for c in &reg.candidates {
        let root = reg.root(c);
        let allowed = trust.allows(root);
        let mut details = Vec::new();
        let state = if !allowed {
            match (c.scope, trust.project) {
                (Scope::Project, ProjectDecision::Denied) => "refused",
                (Scope::Project, _) => "pending_approval",
                _ => "disabled",
            }
        } else if winner.as_ref().is_some_and(|(k, _)| *k == c.key) {
            if let Some((_, by)) = &winner {
                details.push(format!("hidden by the same name in {by}"));
            }
            "shadowed"
        } else {
            winner = Some((c.key.clone(), c.source.clone()));
            match &c.state {
                CandidateState::Valid => {
                    if active
                        .iter()
                        .any(|(n, s, _, _)| *n == c.key && *s == c.source)
                    {
                        "active"
                    } else {
                        "available"
                    }
                }
                CandidateState::Invalid { error } => {
                    details.push(error.clone());
                    "invalid"
                }
                CandidateState::Incompatible { reasons } => {
                    details.push(format!("uses {}", reasons.join(", ")));
                    "incompatible"
                }
            }
        };
        details.extend(c.notes.iter().cloned());
        if !q.is_empty()
            && !c.key.to_lowercase().contains(&q)
            && !c
                .description
                .as_deref()
                .is_some_and(|d| d.to_lowercase().contains(&q))
        {
            continue;
        }
        entries.push(super::protocol::SkillListing {
            name: c.key.clone(),
            source: c.source.clone(),
            state: state.into(),
            description: c.description.clone(),
            path: c.dir.as_ref().map(|d| d.display().to_string()),
            revision: c.revision.clone(),
            details,
        });
    }
    let total = entries.len();
    let entries = entries
        .into_iter()
        .skip(page * PER_PAGE)
        .take(PER_PAGE)
        .collect();
    super::protocol::SkillsListing {
        generation: reg.generation,
        project_decision: match trust.project {
            ProjectDecision::Pending => "pending",
            ProjectDecision::Granted => "granted",
            ProjectDecision::Denied => "denied",
        }
        .into(),
        entries,
        total,
        page,
        diagnostics: reg
            .diagnostics
            .iter()
            .map(|d| {
                format!(
                    "{}: {}{}",
                    d.source,
                    d.path
                        .as_ref()
                        .map(|p| format!("{}: ", p.display()))
                        .unwrap_or_default(),
                    d.message
                )
            })
            .chain(
                reg.truncated
                    .then(|| "the scan stopped at a limit".to_string()),
            )
            .collect(),
        catalog_omitted: access.catalog().omitted,
    }
}

/// A sub-agent runtime event, as a protocol event (optional envelope `run_id`, event).
pub(crate) async fn sub_agent_event(
    e: crate::agents::SubAgentEvent,
    rt: Option<&crate::agents::AgentRuntime>,
) -> Option<(Option<String>, Event)> {
    use super::protocol::AgentDeltaStep;
    use crate::agents::SubAgentEvent as S;
    match e {
        S::SkillActivated {
            agent_id,
            name,
            source,
            revision,
            origin,
        } => Some((
            None,
            Event::SkillActivated {
                agent_id: Some(agent_id),
                name,
                source,
                revision,
                origin,
            },
        )),
        S::SkillNotActivated {
            agent_id,
            name,
            reason,
        } => Some((
            None,
            Event::SkillActivationFailed {
                agent_id: Some(agent_id),
                name,
                reason,
            },
        )),
        S::Spawned(info) => {
            let effort = (!info.reasoning.applied.is_empty() && info.reasoning.applied != "(none)")
                .then(|| info.reasoning.applied.clone());
            let rid = Some(info.root_run_id);
            Some((
                rid,
                Event::AgentSpawned {
                    name: info.agent_id,
                    profile: info.profile,
                    model: info.model.applied,
                    effort,
                    workspace: info.workspace,
                    task: info.task,
                },
            ))
        }
        S::Message {
            agent_id,
            sender,
            text,
        } => Some((
            None,
            Event::AgentDelta {
                name: agent_id,
                delta: AgentDeltaStep::Message { sender, text },
            },
        )),
        S::TextDelta { agent_id, text } => Some((
            None,
            Event::AgentDelta {
                name: agent_id,
                delta: AgentDeltaStep::Text { text },
            },
        )),
        S::ThinkingDelta { agent_id, text } => Some((
            None,
            Event::AgentDelta {
                name: agent_id,
                delta: AgentDeltaStep::Thinking { text },
            },
        )),
        S::FocusUpdated { agent_id, focus } => Some((
            None,
            Event::AgentDelta {
                name: agent_id,
                delta: AgentDeltaStep::Focus { focus },
            },
        )),
        S::StreamRetry {
            agent_id,
            attempt,
            max,
            reason,
            delay_ms,
        } => Some((
            None,
            Event::AgentDelta {
                name: agent_id,
                delta: AgentDeltaStep::StreamRetry {
                    attempt,
                    max,
                    reason,
                    delay_ms,
                },
            },
        )),
        S::State {
            agent_id,
            state,
            last_outcome,
            reason,
            ..
        } => {
            let has_unapplied_changes = match rt {
                Some(rt) => rt.workspaces.has_unapplied_changes(&agent_id).await,
                None => false,
            };
            Some((
                None,
                Event::AgentState {
                    name: agent_id,
                    state,
                    last_outcome,
                    reason,
                    has_unapplied_changes,
                },
            ))
        }
        S::ToolStarted {
            agent_id,
            tool_call_id,
            name,
            input,
        } => Some((
            None,
            Event::AgentDelta {
                name: agent_id,
                delta: AgentDeltaStep::ToolStarted {
                    tool_call_id,
                    name,
                    input,
                },
            },
        )),
        S::ToolFinished {
            agent_id,
            tool_call_id,
            name,
            is_error,
            duration_ms,
            executed,
            status,
            output,
            output_truncated,
        } => Some((
            None,
            Event::AgentDelta {
                name: agent_id,
                delta: AgentDeltaStep::ToolFinished {
                    tool_call_id,
                    name,
                    is_error,
                    duration_ms,
                    executed,
                    status,
                    output,
                    output_truncated,
                },
            },
        )),
        S::Finished(_) => None,
        S::EditApplied {
            agent_id,
            tool_call_id,
            tool,
            files,
        } => Some((
            None,
            Event::EditApplied {
                tool_call_id,
                tool,
                files,
                agent_id: Some(agent_id),
            },
        )),
        S::RunUsage {
            root_run_id,
            own,
            descendants,
            total,
            pending_agents,
            final_total,
        } => Some((
            None,
            Event::RunUsage {
                root_run_id,
                own,
                descendants,
                total,
                pending_agents,
                final_total,
            },
        )),
    }
}

/// Events of the runtime outside runs (background sub-agents, final
/// totals) reach the queue in order, through one forwarder. Messages that
/// land in `main`'s idle backlog wake it (or show as a line after Stop).
fn install_session_sink(
    q: &Arc<EventQueue>,
    rt: &Arc<crate::agents::AgentRuntime>,
    controller: std::sync::Weak<Inner>,
) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AgentEvent>();
    let q = q.clone();
    let rt_sink = Arc::clone(rt);
    tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if let AgentEvent::SubAgent(e) = ev
                && let Some((ev_rid, ev)) = sub_agent_event(e, Some(&rt_sink)).await
            {
                q.push(ev_rid.as_deref(), ev, None).await;
            }
        }
    });
    rt.set_session_sink(Arc::new(move |ev| {
        let _ = tx.send(ev);
    }));
    rt.set_main_backlog_hook(Some(Arc::new(move || {
        if let Some(inner) = controller.upgrade() {
            Controller { inner }.on_main_message();
        }
    })));
}

/// Plan updates reach the queue in their revision order, once each, with
/// the run that made them, before the update returns (so before the tool
/// call that made it is reported finished).
fn install_plan_sink(q: &Arc<EventQueue>, agent: &Agent) {
    let Some(plan) = agent.plan() else {
        return;
    };
    struct Forward(Arc<EventQueue>);
    impl bricks_tools::todo_write::PlanObserver for Forward {
        fn plan_updated(
            &self,
            plan: &bricks_tools::todo_write::PlanState,
            root_run_id: Option<&str>,
        ) {
            self.0
                .push_now(root_run_id, Event::PlanUpdated { plan: plan.clone() });
        }
    }
    plan.set_observer(Some(Arc::new(Forward(q.clone()))));
}

fn install_focus_sink(q: &Arc<EventQueue>, agent: &Agent) {
    let Some(focus) = agent.focus() else {
        return;
    };
    struct Forward(Arc<EventQueue>);
    impl bricks_tools::update_focus::FocusObserver for Forward {
        fn focus_updated(&self, focus: &str, root_run_id: Option<&str>) {
            self.0.push_now(
                root_run_id,
                Event::FocusUpdated {
                    focus: focus.to_string(),
                },
            );
        }
    }
    focus.set_observer(Some(Arc::new(Forward(q.clone()))));
}

impl Controller {
    /// A job ended. The run in progress delivers its result; once the session
    /// is idle, the model is resumed with it.
    fn on_job_finished(&self, job_id: String, agent_id: String, failed: bool) {
        let this = self.clone();
        tokio::spawn(async move {
            this.wait_idle().await;
            if this.inner.closed.load(Ordering::SeqCst) {
                return;
            }
            // After a run that was cancelled or failed, nothing starts on its
            // own: the result waits for the next message, and a crash is shown.
            if this.inner.last_run_succeeded.load(Ordering::SeqCst) {
                this.wake_for_finished_jobs();
            } else if failed
                && let Some(jobs) = this
                    .agent()
                    .extensions
                    .get::<bricks_tools::jobs::JobsHandle>()
                && jobs.0.awaits_delivery(&job_id)
                && let Some(view) = jobs.0.view(&job_id, Some(&agent_id))
            {
                let output =
                    bricks_tools::shell::runner::task_result_report(&view.task).render_output();
                let crash = Event::BackgroundJobFailed {
                    job_id,
                    label: view.task.label(),
                    output,
                };
                this.inner.queue.push(None, crash, None).await;
            }
        });
    }

    /// A background job belonging to a sub-agent ended. Wake it if it is `idle`
    /// after a completed turn (same policy as `main`).
    fn on_subagent_job_finished(&self, agent_id: String) {
        let this = self.clone();
        tokio::spawn(async move {
            if this.inner.closed.load(Ordering::SeqCst) {
                return;
            }
            let waker = this
                .inner
                .spawner
                .read()
                .as_ref()
                .and_then(|sp| sp.runtime().waker());
            if let Some(waker) = waker {
                waker.wake_for_jobs(&agent_id).await;
            }
        });
    }

    /// A sub-agent report or Messagent message landed in `main`'s backlog.
    /// When `last_run_succeeded`, resume `main`; after Stop or failure, show
    /// the line and leave the message for the next user turn.
    fn on_main_message(&self) {
        let this = self.clone();
        tokio::spawn(async move {
            this.wait_idle().await;
            if this.inner.closed.load(Ordering::SeqCst) {
                return;
            }
            let pending = {
                let activity = this.inner.activity.lock();
                if *activity != Activity::Idle {
                    return;
                }
                if this.inner.last_run_succeeded.load(Ordering::SeqCst) {
                    drop(activity);
                    this.wake_for_finished_jobs();
                    return;
                }
                this.inner
                    .spawner
                    .read()
                    .as_ref()
                    .map(|sp| sp.runtime().take_unannounced_backlog())
                    .unwrap_or_default()
            };
            for msg in pending {
                this.inner.queue.push_now(
                    None,
                    Event::AgentMessage {
                        sender: msg.sender,
                        recipients: msg.recipients,
                        text: msg.text,
                        report: msg.report,
                    },
                );
            }
        });
    }

    /// Start a run without a message when the session is idle and finished
    /// background jobs or agent messages wait for `main`.
    fn wake_for_finished_jobs(&self) {
        let agent = self.agent();
        let run_id = format!("run_{}", uuid::Uuid::new_v4().simple());
        {
            let mut activity = self.inner.activity.lock();
            if *activity != Activity::Idle {
                return;
            }
            let has_jobs = agent
                .extensions
                .get::<bricks_tools::jobs::JobsHandle>()
                .zip(agent.extensions.get::<crate::agents::AgentIdentity>())
                .is_some_and(|(jobs, identity)| jobs.0.has_unnotified_finished(&identity.agent_id));
            let has_mail = self
                .inner
                .spawner
                .read()
                .as_ref()
                .is_some_and(|sp| sp.runtime().has_backlog(crate::agents::messagent::MAIN));
            if !has_jobs && !has_mail {
                return;
            }
            *activity = Activity::Running {
                run_id: run_id.clone(),
            };
        }
        let token = agent.begin_run();
        if let Err(message) = self.refresh_provider() {
            self.set_activity(Activity::Idle);
            self.inner.queue.push_now(None, Event::Notice { message });
            return;
        }
        let this = self.clone();
        tokio::spawn(async move { this.run_with_kind(run_id, None, token).await });
    }
}

/// Job events reach the queue in order, outside runs, and the end of a job of
/// the session's agent resumes it when it is idle.
fn install_job_sink(q: &Arc<EventQueue>, agent: &Arc<Agent>, controller: std::sync::Weak<Inner>) {
    let Some(jobs) = agent.extensions.get::<bricks_tools::jobs::JobsHandle>() else {
        return;
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<bricks_tools::jobs::JobEvent>();
    let q = q.clone();
    let owner = agent
        .extensions
        .get::<crate::agents::AgentIdentity>()
        .map(|i| i.agent_id.clone());
    tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            let finished = match &ev {
                bricks_tools::jobs::JobEvent::Finished {
                    job_id,
                    agent_id,
                    state,
                    ..
                } if state != "stopped" => Some((
                    job_id.clone(),
                    agent_id.clone(),
                    state == "failed",
                    owner.as_ref() == Some(agent_id),
                )),
                _ => None,
            };
            q.push(None, job_event(ev), None).await;
            if let Some((job_id, agent_id, failed, is_main)) = finished
                && let Some(inner) = controller.upgrade()
            {
                let ctl = Controller { inner };
                if is_main {
                    ctl.on_job_finished(job_id, agent_id, failed);
                } else {
                    ctl.on_subagent_job_finished(agent_id);
                }
            }
        }
    });
    jobs.0.set_sink(Arc::new(move |ev| {
        let _ = tx.send(ev);
    }));
}

pub(crate) fn job_event(e: bricks_tools::jobs::JobEvent) -> Event {
    use bricks_tools::jobs::JobEvent as J;
    match e {
        J::Started {
            job_id,
            agent_id,
            root_run_id,
            label,
            command,
            cwd,
            pid,
            ..
        } => Event::JobStarted {
            job_id,
            agent_id,
            root_run_id,
            label,
            command,
            cwd,
            pid,
        },
        J::Output {
            job_id,
            stdout_bytes,
            stderr_bytes,
        } => Event::JobOutput {
            job_id,
            stdout_bytes,
            stderr_bytes,
        },
        J::Finished {
            job_id,
            state,
            code,
            signal,
            duration_ms,
            logs,
            logs_error,
            ..
        } => Event::JobFinished {
            job_id,
            state,
            code,
            signal,
            duration_ms,
            logs,
            logs_error,
        },
    }
}
