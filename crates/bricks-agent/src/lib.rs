//! bricks-agent: The high-level Agent API with builder pattern, agentic loop,
//! realtime event streaming, broadcast channels, and reporters.

pub mod agents;
pub mod bricks_config;
pub mod compact;
pub mod context;
pub mod control;
pub mod events;
pub mod instruction_files;
pub mod memory_files;
mod native_web_search;
pub mod permission;
pub mod reporters;
mod request_env;
pub(crate) mod runner;
pub mod session_history_tool;
pub mod skills;
pub mod subagent;
pub mod system_prompt;

// Re-export runner utilities
pub use bricks_config::BricksConfig;
pub use compact::CompactionOutcome;
pub use context::{ContextPolicy, ContextStatus, Provenance};
pub use runner::{apply_tool_result_budget, apply_tool_result_budget_with};

use bricks_hooks::Hook;
use bricks_mcp::McpServerConfig;
use bricks_memory::Memory;
use bricks_provider::Provider;
use bricks_tools::permissions::PermissionPolicy;
use bricks_tools::{CostTracker, Tool};
use bricks_types::*;
use events::AgentEvent;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};

// Re-exports
pub use events::{AgentStream, CompactReason, WarningState};
pub use reporters::Reporter;

// ─── User input ──────────────────────────────────────────────────────────────

/// What the user sends for one run: text, then attachments already
/// converted to content blocks (images, documents, captured file contents).
/// The provider checks that the model accepts them before sending.
#[derive(Debug, Clone, Default)]
pub struct UserInput {
    pub text: String,
    pub attachments: Vec<ContentBlock>,
    /// Skills to activate before the text, in order (a person's choice:
    /// `/skill`, `--skill`). Each is checked and placed in the context
    /// before the request; if one cannot be, the run fails before any
    /// request is sent.
    pub skills: Vec<String>,
}

impl UserInput {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }
}

// ─── Agent output ────────────────────────────────────────────────────────────

/// Why a run that returned stopped. A cancelled or failed run returns an
/// error instead; every variant here except [`Termination::Completed`] is
/// an incomplete run, whose history and partial results are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Termination {
    /// The model gave its final answer with no tool call left to run.
    Completed,
    /// The answer was cut by the output-token limit, and the `continuations`
    /// allowed after a cut ran out.
    OutputTruncated { continuations: u32 },
    /// The same tool calls kept returning the same results: stopped
    /// instead of repeating them.
    NoProgress { repeats: u32 },
    /// The provider stopped the answer (content filter or refusal).
    ContentFiltered,
    /// The model returned neither text nor a tool call.
    EmptyResponse,
    /// A stored end whose `kind` this version does not know, written by an
    /// earlier version and produced by no run any more. It is read as an
    /// interrupted, incomplete end, never as a success, and it keeps the
    /// `kind` it was stored with.
    Historical { kind: String },
}

/// The stored form of a [`Termination`]: an object whose `kind` names the
/// variant. A `kind` this version does not know is read as
/// [`Termination::Historical`].
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StoredTermination {
    Completed,
    OutputTruncated {
        continuations: u32,
    },
    NoProgress {
        repeats: u32,
    },
    ContentFiltered,
    EmptyResponse,
    /// Any other kind.
    #[serde(other)]
    Other,
}

/// The stored form of [`Termination::Historical`]: its kind only.
#[derive(serde::Serialize)]
struct StoredHistorical<'a> {
    kind: &'a str,
}

impl serde::Serialize for Termination {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        let stored = match self {
            Termination::Completed => StoredTermination::Completed,
            Termination::OutputTruncated { continuations } => StoredTermination::OutputTruncated {
                continuations: *continuations,
            },
            Termination::NoProgress { repeats } => {
                StoredTermination::NoProgress { repeats: *repeats }
            }
            Termination::ContentFiltered => StoredTermination::ContentFiltered,
            Termination::EmptyResponse => StoredTermination::EmptyResponse,
            Termination::Historical { kind } => {
                return StoredHistorical { kind }.serialize(serializer);
            }
        };
        stored.serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for Termination {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        use serde::de::Error;
        let value = serde_json::Value::deserialize(deserializer)?;
        let stored = StoredTermination::deserialize(&value).map_err(D::Error::custom)?;
        Ok(match stored {
            StoredTermination::Completed => Termination::Completed,
            StoredTermination::OutputTruncated { continuations } => {
                Termination::OutputTruncated { continuations }
            }
            StoredTermination::NoProgress { repeats } => Termination::NoProgress { repeats },
            StoredTermination::ContentFiltered => Termination::ContentFiltered,
            StoredTermination::EmptyResponse => Termination::EmptyResponse,
            StoredTermination::Other => Termination::Historical {
                kind: value
                    .get("kind")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            },
        })
    }
}

impl Termination {
    /// The task ended with a final answer.
    pub fn is_completed(&self) -> bool {
        matches!(self, Termination::Completed)
    }

    /// One line for people and logs.
    pub fn describe(&self) -> String {
        match self {
            Termination::Completed => "completed".into(),
            Termination::OutputTruncated { continuations } => format!(
                "the answer was cut by the output-token limit ({continuations} continuation(s) allowed)"
            ),
            Termination::NoProgress { repeats } => {
                format!("stopped: the same tool calls returned the same results {repeats} times")
            }
            Termination::ContentFiltered => {
                "the provider stopped the answer (content filter)".into()
            }
            Termination::EmptyResponse => "the model returned an empty response".into(),
            Termination::Historical { kind } => {
                format!("interrupted: stored by an earlier version as `{kind}`, not a final answer")
            }
        }
    }
}

/// Snapshot of the final model step executed during a run.
#[derive(Debug, Clone, Default)]
pub struct StepResult {
    pub usage: Usage,
    pub stop_reason: Option<StopReason>,
    pub provider_metadata: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct AgentOutput {
    pub message: Message,
    pub usage: Usage,
    /// The provider's reason for its last response. How the run ended is
    /// [`AgentOutput::termination`].
    pub stop_reason: StopReason,
    /// Generation turns actually run.
    pub turns: u32,
    pub tool_calls: Vec<ToolCallRecord>,
    pub termination: Termination,
    /// Details of the final model step executed during this run.
    pub final_step: StepResult,
}

impl AgentOutput {
    pub fn text(&self) -> &str {
        self.message.get_text().unwrap_or("")
    }

    /// The run ended with a final answer (not at a limit).
    pub fn is_complete(&self) -> bool {
        self.termination.is_completed()
    }
}

#[derive(Debug, Clone)]
pub struct ToolCallRecord {
    pub name: String,
    pub id: String,
    pub input: serde_json::Value,
    pub result: String,
    pub is_error: bool,
    pub duration: Duration,
}

/// The active history as it was just before a compaction replaced it.
#[derive(Debug, Clone)]
pub struct CompactionSnapshot {
    /// 1-based number of the compaction in this session.
    pub number: usize,
    pub messages: Vec<Message>,
    /// Memory key the snapshot was stored under, when a memory is configured.
    pub memory_key: Option<String>,
}

/// Callback receiving every event.
type EventHandler = Arc<dyn Fn(&AgentEvent) + Send + Sync>;
/// Predicate deciding which events are emitted.
type EventFilter = Arc<dyn Fn(&AgentEvent) -> bool + Send + Sync>;

/// Context passed to a [`ToolCallRepairFn`] callback when deterministic
/// repair could not recover a malformed or invalid tool call.
#[derive(Debug, Clone)]
pub struct ToolCallRepairRequest {
    pub tool_name: String,
    pub tool_description: String,
    pub input_schema: serde_json::Value,
    pub input: serde_json::Value,
    pub error: String,
}

/// Optional async callback invoked once to repair a malformed or invalid
/// tool-call input without mutating conversation history.
pub type ToolCallRepairFn = Arc<
    dyn Fn(
            ToolCallRepairRequest,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<serde_json::Value>> + Send>>
        + Send
        + Sync,
>;

// ─── Agent ───────────────────────────────────────────────────────────────────

/// Output limit of a request when neither the agent nor the provider gives
/// one (a provider that does not come from configuration).
pub const DEFAULT_MAX_TOKENS: u32 = 16_384;

/// The policy cell and the approver an agent's engine was built from.
type PermissionParts = (permission::PolicyCell, Arc<dyn PermissionPolicy>);

/// Cached `DeferredTools` facade keyed by whether `mcp` has initialized.
type DeferredFacadeCache = Option<(bool, Option<Arc<dyn Tool>>)>;

pub struct Agent {
    /// Provider, model label and reasoning profile, changed together by
    /// [`Agent::set_model`] / [`Agent::set_reasoning`]. A run takes one
    /// snapshot per request: a request never combines an old provider with
    /// a new profile.
    pub(crate) selection: Arc<parking_lot::RwLock<Selection>>,
    tools: Vec<Arc<dyn Tool>>,
    system_prompt: Option<String>,
    /// The Bricks prompt, assembled for each request from its announced
    /// tools and its context (wins over `system_prompt`).
    prompt_options: Option<system_prompt::SystemPromptOptions>,
    /// Environment facts of the requests (cached, git read when stale).
    request_env: request_env::RequestEnv,
    /// Per-session cache of unchanged files already read via `Read`.
    read_file_state: Arc<bricks_tools::ReadFileState>,
    /// Differential `AGENTS.md` instruction tracker for this session.
    instruction_files: parking_lot::Mutex<crate::instruction_files::InstructionFilesState>,
    /// Differential `MEMORY.md` tracker for this session.
    pub(crate) memory_files: parking_lot::Mutex<crate::memory_files::MemoryFilesState>,
    /// The system of the last request built (what was measured and sent).
    last_system: parking_lot::Mutex<Option<String>>,
    append_system_prompt: Option<String>,
    /// The output limit asked for ([`AgentBuilder::max_tokens`]); `None`:
    /// the model's own (see [`Agent::output_limit`]).
    max_tokens: Option<u32>,
    temperature: Option<f32>,
    working_dir: PathBuf,
    /// Decides every tool call (the session's policy, then the approver).
    permission_policy: Arc<dyn PermissionPolicy>,
    /// The policy and the approver it was built from (absent when a whole
    /// engine was given, as for a sub-agent).
    permission_parts: Option<PermissionParts>,
    memory: Option<Arc<dyn Memory>>,
    /// Long-term memory recalled into the prompt and fed with each exchange.
    /// Read once at the start of each run: [`Agent::set_long_term_memory`]
    /// applies from the next run.
    pub(crate) long_term_memory:
        parking_lot::RwLock<Option<Arc<dyn bricks_memory::LongTermMemory>>>,
    /// Token budget of the recalled block (also capped at a tenth of the
    /// prompt budget).
    pub(crate) memory_recall_tokens: usize,
    /// Whether this agent records finished/progressed turns into long-term
    /// memory (`false` for sub-agents).
    pub(crate) capture_memory: bool,
    /// Memory read/write access for this agent (`ReadWrite` for root agents,
    /// resolved `MemoryAccess` for sub-agents).
    pub(crate) memory_access: agents::MemoryAccess,
    /// Additional memory paths protected when `memory_access` forbids writes
    /// (e.g. parent memory paths passed to `memory: off` sub-agents).
    pub(crate) protected_memory_paths: bricks_memory::MemoryPaths,
    /// Set during a run when turns or memory writes were recorded and need
    /// post-run maintenance even if the run ended incomplete or cancelled.
    pub(crate) needs_memory_maintenance: std::sync::atomic::AtomicBool,
    /// The block recalled for the current run, appended to the system prompt.
    pub(crate) recalled: parking_lot::Mutex<Option<String>>,
    session_id: Option<String>,
    hooks: Vec<Arc<dyn Hook>>,
    /// MCP servers to connect at the first run.
    mcp_servers: Vec<McpServerConfig>,
    /// Server names whose `readOnlyHint` annotation is trusted (`None`: trust all).
    trusted_mcp_servers: Option<std::collections::HashSet<String>>,
    /// Optional OAuth token store passed to `McpManager::connect_with_options`.
    mcp_auth_store: Option<Arc<bricks_mcp::auth::McpAuthStore>>,
    /// Byte threshold above which MCP tool schemas are deferred behind `DeferredTools`.
    mcp_defer_threshold_bytes: usize,
    /// Their connections and tools, once connected.
    mcp: tokio::sync::OnceCell<McpState>,
    /// Cached `DeferredTools` facade keyed by whether `mcp` has initialized,
    /// so the advertised description stays frozen for prompt caching.
    deferred_facade: parking_lot::Mutex<DeferredFacadeCache>,
    /// The host's lent tools ([`ToolLender`]) and those of the current run.
    lender: Option<Arc<dyn ToolLender>>,
    lent: parking_lot::RwLock<Arc<Vec<Arc<dyn Tool>>>>,
    lent_instructions: parking_lot::RwLock<Vec<(String, String)>>,
    event_handler: Option<EventHandler>,
    broadcast_tx: Option<broadcast::Sender<AgentEvent>>,
    reporters: Vec<Arc<dyn Reporter>>,
    event_filter: Option<EventFilter>,
    /// Id of this agent's shell session (isolated commands and background
    /// tasks): the session id when one is set, else one per agent.
    pub(crate) shell_session_id: String,
    /// The longest `Retry-After` waited for before a retry (`[agent]
    /// retry_after_max_wait_ms`): a longer one ends the retries.
    pub(crate) retry_after_max_wait: std::time::Duration,
    /// Maximum idle gap between stream events before aborting (`[agent]
    /// stream_idle_timeout_secs`).
    pub(crate) stream_idle_timeout: std::time::Duration,
    /// Maximum wait for initial HTTP response headers (`[agent]
    /// response_timeout_secs`).
    pub(crate) response_timeout: std::time::Duration,
    cost_tracker: Arc<CostTracker>,
    auto_compact: bool,
    /// Set by the builder; `None`: scaled to the model.
    tool_result_budget: Option<usize>,
    /// Occupation, measurements and session totals of the context.
    pub(crate) context: Arc<parking_lot::Mutex<context::ContextManager>>,
    /// Reduces tool outputs and saves their originals.
    pub(crate) compressor: Arc<bricks_compression::Compressor>,
    /// Every message as it happened, tool results unreduced; never compacted.
    pub(crate) raw_history: Arc<parking_lot::Mutex<Vec<Message>>>,
    /// The active history before each compaction.
    pub(crate) snapshots: Arc<parking_lot::Mutex<Vec<CompactionSnapshot>>>,
    /// Saved originals of tool results, by tool-call id.
    pub(crate) raw_refs:
        Arc<parking_lot::Mutex<std::collections::HashMap<String, bricks_compression::RawRef>>>,
    pub(crate) compaction_state: Arc<parking_lot::Mutex<runner::CompactionState>>,
    /// Set on cold resume or compaction so the next turn re-injects `<plan>` as a
    /// mid-conversation system message instead of mutating the top-level prompt.
    pub(crate) plan_needs_reinject: std::sync::atomic::AtomicBool,
    /// Configuration diagnostics, reported once at the first run.
    pub(crate) config_notes: parking_lot::Mutex<Vec<String>>,
    /// Messages of the stored history loaded when the session opened
    /// ([`Agent::restore_history`]), announced by the first run.
    pub(crate) restored_unannounced: parking_lot::Mutex<Option<usize>>,
    /// Cadence (in turns) at which `HookEvent::TurnsElapsed` fires. Default
    /// 10. Setting to 0 disables the event entirely. Used by the
    /// `SkillNudgeHook` for agent-curated skill review.
    pub(crate) turns_elapsed_cadence: u32,
    pub(crate) compression_level: Arc<parking_lot::Mutex<bricks_compression::CompressionLevel>>,
    pub benchmark_mode: bool,
    messages: Arc<parking_lot::Mutex<Vec<Message>>>,
    cumulative_usage: Arc<parking_lot::Mutex<Usage>>,
    /// Cancels every run of this agent (given to the builder, or its own).
    cancel_token: tokio_util::sync::CancellationToken,
    /// Cancels the current run only: a child of `cancel_token`, replaced at
    /// the start of each run, so a cancelled run does not cancel the next.
    run_cancel: parking_lot::Mutex<tokio_util::sync::CancellationToken>,
    /// Orders this agent's session saves (see `Memory::store_histories`),
    /// under an owner id of its own.
    pub(crate) save_revision: std::sync::atomic::AtomicU64,
    pub(crate) save_owner: u64,
    /// The token of the manual compaction in progress (or the last one):
    /// a child of `cancel_token`, new for each [`Agent::compact`].
    compact_cancel: parking_lot::Mutex<tokio_util::sync::CancellationToken>,
    /// Type-map injected into every `ToolContext` this agent builds. Used by
    /// orchestration layers (e.g. bricks-agentrl) to hand tools a dynamic tool
    /// registry, a sandbox handle, a Mailbox/KvStore, etc. at runtime.
    pub(crate) extensions: bricks_tools::Extensions,
    /// The skills service and this agent's activations (`None`: no skills).
    pub(crate) skills: Option<bricks_tools::skill_tool::SkillSession>,
    /// The withdrawn activations and snapshots the summaries of the active
    /// history were last checked against (a fingerprint).
    pub(crate) skills_checked: parking_lot::Mutex<Option<String>>,
    /// Bounded ring buffer of provider wire request/response traces.
    pub(crate) wire_traces: Arc<bricks_provider::trace::WireTraceBuffer>,
    /// Optional async callback for repairing malformed/invalid tool-call inputs.
    pub(crate) repair_tool_call: Option<ToolCallRepairFn>,
    /// Whether to fall back to `run_structured` for tool-call repair when no
    /// explicit `repair_tool_call` callback is configured.
    pub(crate) auto_repair_tool_calls: bool,
}

impl Agent {
    pub fn builder() -> AgentBuilder {
        AgentBuilder::default()
    }

    /// Run a prompt through the agentic loop. With a long-term memory, the
    /// memory's maintenance (extraction, embeddings) runs after the answer,
    /// before this returns; [`AgentEvent::MemoryMaintenance`] reports it.
    pub async fn run(&self, prompt: &str) -> bricks_types::Result<AgentOutput> {
        runner::run_agent(self, &UserInput::text(prompt)).await
    }

    /// [`Agent::run`] with attachments (images, documents, captured file
    /// contents) after the text.
    pub async fn run_input(&self, input: &UserInput) -> bricks_types::Result<AgentOutput> {
        runner::run_agent(self, input).await
    }

    /// Run with streaming — returns a stream of AgentEvents.
    /// Takes `Arc<Self>` so the agent can safely outlive the caller in the spawned task.
    pub fn run_stream(self: &Arc<Self>, prompt: &str) -> AgentStream {
        self.run_stream_input(UserInput::text(prompt))
    }

    /// [`Agent::run_stream`] with attachments. The stream ends with
    /// `Complete` or `Error`, then the memory maintenance events, if any.
    pub fn run_stream_input(self: &Arc<Self>, input: UserInput) -> AgentStream {
        let (event_tx, event_rx) = mpsc::channel(512);
        let agent = Arc::clone(self);
        // Make cancellation available before the worker is first polled.
        let cancel = self.begin_run();
        let controls = Arc::new(events::StreamControls::new(cancel.clone()));
        let permissions: Arc<dyn PermissionPolicy> = if self.permission_policy.requires_stream() {
            let stream: Arc<dyn PermissionPolicy> = Arc::new(events::StreamPermissions::new(
                Arc::clone(&controls),
                event_tx.clone(),
                Arc::new(self.emit_handle()),
            ));
            // The stream answers what the policy asks; the policy still
            // decides.
            match &self.permission_parts {
                Some((cell, _)) => {
                    Arc::new(permission::PermissionEngine::new(cell.clone(), stream))
                }
                None => stream,
            }
        } else {
            Arc::clone(&self.permission_policy)
        };
        let run_controls = Arc::clone(&controls);

        tokio::spawn(async move {
            let result = runner::run_prepared_controlled(
                &agent,
                Some(&input),
                event_tx.clone(),
                cancel.clone(),
                Some(run_controls.clone()),
                permissions,
            )
            .await;
            run_controls.finish();
            let ok = result.is_ok();
            match result {
                Ok(output) => {
                    agent.emit(AgentEvent::Complete(output.clone()));
                    let _ = event_tx.send(AgentEvent::Complete(output)).await;
                }
                Err(e) => {
                    agent.emit(AgentEvent::Error(e.to_string()));
                    let _ = event_tx.send(AgentEvent::Error(e.to_string())).await;
                }
            }
            let had_capture = agent.take_needs_memory_maintenance();
            if ok || had_capture {
                let maint_cancel = runner::maintenance_cancel_token(&cancel);
                runner::maintain_memory(&agent, &maint_cancel, Some(&event_tx)).await;
            }
        });

        AgentStream::new(event_rx, controls)
    }

    /// Multi-turn: send a follow-up message in the same conversation.
    pub async fn reply(&self, message: &str) -> bricks_types::Result<AgentOutput> {
        runner::run_agent(self, &UserInput::text(message)).await
    }

    /// Snapshot of the most recent provider wire exchanges captured for this agent.
    pub fn wire_traces(&self) -> Vec<bricks_provider::trace::WireTraceRecord> {
        self.wire_traces.snapshot()
    }

    /// Clear all buffered wire trace records for this agent.
    pub fn clear_wire_traces(&self) {
        self.wire_traces.clear();
    }

    /// Run a single-shot isolated structured-output prompt against the active
    /// provider without mutating conversation history.
    pub async fn run_structured<T: serde::de::DeserializeOwned>(
        &self,
        prompt: impl Into<String>,
        schema_name: impl Into<String>,
        schema: serde_json::Value,
    ) -> bricks_types::Result<T> {
        let selection = self.selection();
        let provider = Arc::clone(&selection.provider);
        let model = selection.model_label();

        let mut options = bricks_provider::ProviderOptions::default();
        if let Some(profile) = selection.reasoning.clone() {
            options.set(bricks_provider::REASONING_PROFILE_OPTION, &profile);
        }
        if let Some(conversation) = runner::conversation_id(self) {
            options.set(bricks_provider::SESSION_ID_OPTION, &conversation);
        }
        options.set(bricks_provider::SKIP_CACHE_WRITE_OPTION, true);

        let request = bricks_provider::CompletionRequest {
            model,
            messages: vec![Message::user(prompt.into())],
            instructions: None,
            allow_system_in_messages: true,
            tools: Vec::new(),
            max_tokens: self.output_limit_for(&*provider),
            temperature: self.temperature,
            stop_sequences: Vec::new(),
            tool_choice: Some(ToolChoice::None),
            output_schema: Some(OutputSchema {
                name: schema_name.into(),
                schema,
                strict: true,
            }),
            trace: Some(bricks_provider::trace::WireTraceCapture {
                turn: 0,
                buffer: Arc::clone(&self.wire_traces),
            }),
            options,
            output_modalities: Vec::new(),
        };

        let cancel = &self.cancel_token;
        let stream = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(BricksError::Cancelled),
            result = provider.complete(request) => result?,
            _ = tokio::time::sleep(self.response_timeout) => {
                return Err(BricksError::Provider(format!(
                    "structured output provider did not respond within {} secs",
                    self.response_timeout.as_secs()
                )));
            }
        };

        let streaming = stream.is_streaming();
        let mut rx = stream.into_receiver();
        let mut accumulator = bricks_provider::StreamAccumulator::new();
        let idle_sleep = tokio::time::sleep(self.stream_idle_timeout);
        tokio::pin!(idle_sleep);

        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(BricksError::Cancelled),
                _ = &mut idle_sleep, if streaming => {
                    return Err(BricksError::Provider(format!(
                        "structured output stream idle for {} secs with no events",
                        self.stream_idle_timeout.as_secs()
                    )));
                }
                part = rx.recv() => match part {
                    Some(StreamPart::Error { message, .. }) => {
                        return Err(BricksError::Provider(format!(
                            "structured output stream failed: {message}"
                        )));
                    }
                    Some(part) => {
                        if streaming {
                            idle_sleep
                                .as_mut()
                                .reset(tokio::time::Instant::now() + self.stream_idle_timeout);
                        }
                        accumulator.process_part(part);
                    }
                    None => break,
                }
            }
        }
        drop(rx);

        let response = accumulator
            .into_response()
            .map_err(|e| BricksError::Provider(format!("structured output stream failed: {e}")))?;
        let raw_text = response.message.get_all_text();
        let cleaned = strip_json_markdown_fences(&raw_text);
        serde_json::from_str::<T>(cleaned).map_err(|err| {
            let preview: String = cleaned.chars().take(240).collect();
            BricksError::Provider(format!(
                "failed to parse structured output as JSON: {err} (response: {preview})"
            ))
        })
    }

    /// Best-effort isolated structured-output repair for a malformed tool call.
    pub(crate) async fn repair_tool_call_via_model(
        &self,
        req: &ToolCallRepairRequest,
    ) -> Option<serde_json::Value> {
        let sanitized: String = req
            .tool_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .take(56)
            .collect();
        let schema_name = if sanitized.is_empty() {
            "repair_tool_call".to_string()
        } else {
            format!("repair_{sanitized}")
        };
        let prompt = format!(
            "The tool call '{}' failed argument validation.\n\n\
             Tool description:\n{}\n\n\
             Validation error:\n{}\n\n\
             Original arguments:\n{}\n\n\
             Produce ONLY a corrected JSON object matching the schema.",
            req.tool_name, req.tool_description, req.error, req.input
        );
        match self
            .run_structured::<serde_json::Value>(prompt, schema_name, req.input_schema.clone())
            .await
        {
            Ok(val) if val.is_object() => Some(val),
            Ok(_) => None,
            Err(err) => {
                tracing::debug!(
                    tool = %req.tool_name,
                    error = %err,
                    "model-assisted tool call repair failed"
                );
                None
            }
        }
    }

    /// Access the conversation history.
    pub fn messages(&self) -> Vec<Message> {
        self.messages.lock().clone()
    }

    /// Get cumulative usage/cost.
    pub fn usage(&self) -> Usage {
        self.cumulative_usage.lock().clone()
    }

    /// Occupation of the active context (with its provenance), the model's
    /// window and the session totals, for the next request as it would be
    /// built now.
    pub fn context_status(&self) -> ContextStatus {
        runner::context_status(self)
    }

    /// Every message of the session as it happened, tool results unreduced.
    /// Compaction never shortens it.
    pub fn raw_history(&self) -> Vec<Message> {
        self.raw_history.lock().clone()
    }

    /// The active history before each compaction, oldest first.
    pub fn compaction_snapshots(&self) -> Vec<CompactionSnapshot> {
        self.snapshots.lock().clone()
    }

    /// Compact the history now (outside of the automatic triggers). It has
    /// its own operation token, new for each call: [`Agent::cancel`] stops
    /// it, and a compaction after a cancelled one starts normally.
    pub async fn compact(&self) -> CompactionOutcome {
        let token = self.cancel_token.child_token();
        *self.compact_cancel.lock() = token.clone();
        runner::compact_now(self, &token).await
    }

    /// Cancel the current run (and the memory maintenance that follows
    /// it), and a manual compaction in progress. The next run or
    /// compaction starts normally.
    pub fn cancel(&self) {
        self.run_cancel.lock().cancel();
        self.compact_cancel.lock().cancel();
    }

    /// A fresh cancellation token for a new run.
    pub(crate) fn begin_run(&self) -> tokio_util::sync::CancellationToken {
        let token = self.cancel_token.child_token();
        *self.run_cancel.lock() = token.clone();
        token
    }

    /// The token of the current (or last) run.
    pub fn run_cancellation(&self) -> tokio_util::sync::CancellationToken {
        self.run_cancel.lock().clone()
    }

    /// The model the requests go to (its `provider_id/model_id` when the
    /// provider knows it).
    pub fn model_label(&self) -> String {
        runner::model_label(self)
    }

    /// The reasoning profile requested for this agent (`None`: the model's
    /// default, as the provider configuration declares it).
    pub fn reasoning_profile(&self) -> Option<String> {
        self.selection.read().reasoning.clone()
    }

    /// Switch model and reasoning profile, together. A run in progress uses
    /// them from its next request; the request being streamed (and its
    /// retries) keeps the selection it was sent with. Measurements made with
    /// the previous selection no longer count as measured.
    pub fn set_model(
        &self,
        provider: Box<dyn Provider>,
        label: Option<String>,
        reasoning_profile: Option<String>,
    ) {
        {
            let mut sel = self.selection.write();
            *sel = Selection {
                provider: Arc::from(provider),
                label,
                reasoning: reasoning_profile,
                generation: sel.generation + 1,
            };
        }
        self.context
            .lock()
            .invalidate("the model or reasoning profile changed");
    }

    /// Change only the reasoning profile (`None`: back to the model's
    /// default). Same rules as [`Agent::set_model`].
    pub fn set_reasoning(&self, reasoning_profile: Option<String>) {
        {
            let mut sel = self.selection.write();
            sel.reasoning = reasoning_profile;
            sel.generation += 1;
        }
        self.context
            .lock()
            .invalidate("the reasoning profile changed");
    }

    /// The output limit of a request to `provider`: the one asked for, else
    /// the `max_output_tokens` its model declares, else
    /// [`DEFAULT_MAX_TOKENS`] for a provider that declares none. Output
    /// covers thinking, text and tool calls; the protocol still caps it at
    /// the model's declared maximum.
    pub(crate) fn output_limit_for(&self, provider: &dyn Provider) -> u32 {
        self.max_tokens.unwrap_or_else(|| {
            provider
                .model_info()
                .map(|i| u32::try_from(i.limits.max_output_tokens).unwrap_or(u32::MAX))
                .filter(|n| *n > 0)
                .unwrap_or(DEFAULT_MAX_TOKENS)
        })
    }

    /// [`Agent::output_limit_for`] the current provider.
    pub fn output_limit(&self) -> u32 {
        self.output_limit_for(&*self.provider())
    }

    /// The current provider.
    pub(crate) fn provider(&self) -> Arc<dyn Provider> {
        self.selection.read().provider.clone()
    }

    /// One consistent snapshot of the selection (for one request).
    pub(crate) fn selection(&self) -> Selection {
        self.selection.read().clone()
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn working_dir(&self) -> &std::path::Path {
        &self.working_dir
    }

    /// Store the session now (active history and raw history), when a
    /// session memory and id are configured. Runs store it when they end;
    /// this is for interrupted runs and explicit saves.
    pub async fn save_session(&self) -> bricks_types::Result<bool> {
        runner::save_session(self).await
    }

    /// Empty the active context. The raw history keeps every message, and
    /// the cleared history is kept as a snapshot like a compaction's.
    pub async fn clear_context(&self) -> bricks_types::Result<usize> {
        runner::clear_context(self).await
    }

    /// The position, in the active history, of the user message a
    /// `revise` replaces: the `user_index`-th user-role message, whose text
    /// is `original` (compared trimmed). An error says why it cannot be
    /// revised; nothing changes.
    pub fn revision_point(
        &self,
        user_index: usize,
        original: &str,
    ) -> std::result::Result<usize, String> {
        let messages = self.messages.lock();
        let Some((position, message)) = messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.role == Role::User)
            .nth(user_index)
        else {
            return Err(
                "this message is no longer in the active context (it was compacted or cleared)"
                    .into(),
            );
        };
        let is_tool_result = matches!(&message.content, MessageContent::Blocks(blocks)
            if blocks.iter().any(|b| matches!(b, ContentBlock::ToolResult { .. })));
        let original = original.trim();
        let matches = message.get_all_text().trim() == original
            || message.get_text().is_some_and(|t| t.trim() == original);
        if is_tool_result || !matches {
            return Err("this message changed since it was shown: reload the conversation".into());
        }
        Ok(position)
    }

    /// Cut the active history before `position` (see `revision_point`),
    /// keeping it as a snapshot. Returns the messages removed.
    pub async fn revise_context(&self, position: usize) -> bricks_types::Result<usize> {
        runner::revise_context(self, position).await
    }

    /// Load the session's stored history now, before any run, so the
    /// context measured until then is the whole history's (an estimate until
    /// the next server measurement). The first run announces it and checks
    /// the session's skills, as when it loads the history itself. Returns
    /// the number of messages loaded.
    pub async fn restore_history(&self) -> bricks_types::Result<Option<usize>> {
        let loaded = runner::load_session_history(self).await?;
        if loaded.is_some() {
            *self.restored_unannounced.lock() = loaded;
        }
        Ok(loaded)
    }

    /// Whether a long-term memory is attached.
    pub fn has_long_term_memory(&self) -> bool {
        self.long_term_memory.read().is_some()
    }

    /// The long-term memory the next run starts with.
    pub fn long_term_memory(&self) -> Option<Arc<dyn bricks_memory::LongTermMemory>> {
        self.long_term_memory.read().clone()
    }

    /// Replace the long-term memory (`None`: off), without rebuilding the
    /// agent. A run reads it once, at its start: the run in progress keeps
    /// its own recall, capture and maintenance.
    pub fn set_long_term_memory(&self, memory: Option<Arc<dyn bricks_memory::LongTermMemory>>) {
        let prev_paths = self.long_term_memory.read().as_ref().map(|m| m.paths());
        let next_paths = memory.as_ref().map(|m| m.paths());
        *self.long_term_memory.write() = memory;
        if prev_paths != next_paths {
            self.memory_files.lock().mark_compacted();
            *self.last_system.lock() = None;
            self.context
                .lock()
                .invalidate("long-term memory configuration changed");
        }
    }

    pub(crate) fn effective_memory_paths(&self) -> bricks_memory::MemoryPaths {
        let own = self
            .long_term_memory()
            .map(|m| m.paths())
            .unwrap_or_default();
        crate::memory_files::merge_memory_paths(own, &self.protected_memory_paths)
    }

    pub(crate) fn memory_write_guard(&self) -> crate::memory_files::MemoryWriteGuard {
        crate::memory_files::MemoryWriteGuard {
            access: self.memory_access,
            paths: self.effective_memory_paths(),
        }
    }

    pub(crate) fn memory_prompt_config(
        &self,
        tools: &[String],
    ) -> Option<system_prompt::MemoryPromptConfig> {
        if self.memory_access == agents::MemoryAccess::Off {
            return None;
        }
        let ltm = self.long_term_memory()?;
        let paths = ltm.paths();
        let has = |name: &str| tools.iter().any(|t| t == name);
        let can_write_tool = |name: &str| {
            has(name)
                && self.policy_cell().is_none_or(|cell| {
                    let write = bricks_tools::permissions::CallFacts::of_tool(
                        name,
                        bricks_tools::ToolCategory::FileSystem,
                        false,
                    );
                    cell.verdict(&write).effect != permission::RuleEffect::Cannot
                })
        };
        let writable = self.memory_access == agents::MemoryAccess::ReadWrite
            && (can_write_tool("Edit") || can_write_tool("Write"));
        Some(system_prompt::MemoryPromptConfig {
            global_path: paths.global.map(|p| p.display().to_string()),
            writable,
        })
    }

    pub(crate) fn mark_needs_memory_maintenance(&self) {
        self.needs_memory_maintenance
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn take_needs_memory_maintenance(&self) -> bool {
        self.needs_memory_maintenance
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    /// What this agent's tools run in, with `permissions` as their policy.
    pub(crate) fn tool_context_with(
        &self,
        permissions: Arc<dyn PermissionPolicy>,
    ) -> bricks_tools::ToolContext {
        bricks_tools::ToolContext {
            working_dir: self.working_dir.clone(),
            // One shell session per agent (not per run): state persists across
            // turns and `reply` calls; sub-agents have their own.
            session_id: self.shell_session_id.clone(),
            permissions,
            cost_tracker: Arc::clone(&self.cost_tracker),
            mcp_manager: self.mcp_manager(),
            extensions: self.extensions.with_local(InheritedMcpPolicy {
                trusted: self.trusted_mcp_servers.clone(),
                defer_threshold_bytes: self.mcp_defer_threshold_bytes,
            }),
        }
    }

    /// The session's permission policy, when this agent was built with one
    /// (not a sub-agent given a whole engine).
    pub(crate) fn policy_cell(&self) -> Option<&permission::PolicyCell> {
        self.permission_parts.as_ref().map(|(cell, _)| cell)
    }

    /// Run the long-term memory's maintenance now (what earlier runs
    /// recorded and did not process). `None` without a long-term memory.
    pub async fn maintain_memory(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<bricks_types::Result<bricks_memory::MaintenanceReport>> {
        let ltm = self.long_term_memory()?;
        Some(ltm.maintain(cancel).await)
    }

    /// Get the current tool-output compression level.
    pub fn compression_level(&self) -> bricks_compression::CompressionLevel {
        *self.compression_level.lock()
    }

    /// Folder where full tool outputs are kept before compression or removal
    /// from the context, when there is one.
    pub fn raw_output_dir(&self) -> Option<std::path::PathBuf> {
        self.compressor
            .raw_store()
            .map(|store| store.dir().to_path_buf())
    }

    /// Change the tool-output compression level at runtime. Takes effect on
    /// the next tool call.
    pub fn set_compression_level(&self, level: bricks_compression::CompressionLevel) {
        *self.compression_level.lock() = level;
    }

    /// Subscribe to the broadcast channel (requires enable_broadcast on builder).
    pub fn subscribe(&self) -> Option<broadcast::Receiver<AgentEvent>> {
        self.broadcast_tx.as_ref().map(|tx| tx.subscribe())
    }

    /// Emit an event to all listeners.
    pub(crate) fn emit(&self, event: AgentEvent) {
        (self.emit_handle())(event)
    }

    /// An owned emitter, for callbacks that outlive a borrow of the agent
    /// (tool progress).
    pub(crate) fn emit_handle(&self) -> impl Fn(AgentEvent) + Send + Sync + 'static + use<> {
        let filter = self.event_filter.clone();
        let handler = self.event_handler.clone();
        let broadcast = self.broadcast_tx.clone();
        let reporters = self.reporters.clone();
        move |event: AgentEvent| {
            if let Some(filter) = &filter
                && !filter(&event)
            {
                return;
            }
            if let Some(handler) = &handler {
                handler(&event);
            }
            if let Some(tx) = &broadcast {
                let _ = tx.send(event.clone());
            }
            for reporter in &reporters {
                let reporter = Arc::clone(reporter);
                let event = event.clone();
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        reporter.on_event(&event).await;
                    });
                }
            }
        }
    }

    /// Stop this agent's shells and background tasks: graceful, bounded,
    /// awaited. Dropping the agent does the same synchronously (forced).
    pub async fn close(&self) {
        bricks_tools::shell::close_session(&self.shell_session_id).await;
        if let Some(m) = self
            .mcp
            .get()
            .filter(|s| !s.shared)
            .and_then(|s| s.manager.clone())
        {
            m.close().await;
        }
    }

    /// Use another agent's MCP connections (a sub-agent shares its
    /// parent's): their tools are offered, they are not closed with this
    /// agent. No effect once connections exist.
    pub async fn adopt_mcp(&self, manager: Arc<bricks_mcp::McpManager>) {
        let _ = self
            .mcp
            .get_or_init(|| async {
                let tools = mcp_tools(&manager, &self.trusted_mcp_servers).await;
                let instructions = manager.instructions().await;
                let seen = manager.tools_generation().await;
                init_mcp_state(
                    Some(manager),
                    tools,
                    instructions,
                    seen,
                    true,
                    self.mcp_defer_threshold_bytes,
                )
            })
            .await;
    }

    /// The MCP connections, once connected (after the first run starts).
    pub fn mcp_manager(&self) -> Option<Arc<bricks_mcp::McpManager>> {
        self.mcp.get().and_then(|s| s.manager.clone())
    }

    /// Whether this session's MCP tools are deferred behind `DeferredTools`.
    pub(crate) fn is_mcp_deferred(&self) -> bool {
        self.mcp.get().is_some_and(|s| s.deferred)
    }

    /// Looks up a real connected MCP tool by its `mcp__<server>__<tool>` name.
    pub(crate) fn mcp_tool_by_name(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.mcp
            .get()?
            .tools
            .read()
            .iter()
            .find(|t| t.name() == name)
            .cloned()
    }

    /// Looks up a deferred target tool (`defer_loading()` built-in or a
    /// connected MCP tool when MCP schemas are deferred).
    pub(crate) fn deferred_target_by_name(&self, name: &str) -> Option<Arc<dyn Tool>> {
        if let Some(t) = self
            .tools
            .iter()
            .find(|t| t.name() == name && t.defer_loading())
        {
            return Some(Arc::clone(t));
        }
        if self.is_mcp_deferred() {
            return self.mcp_tool_by_name(name);
        }
        None
    }

    /// Returns the unified `DeferredTools` facade when any built-in has
    /// `defer_loading() == true` or when MCP schemas are deferred.
    pub(crate) fn deferred_tool(&self) -> Option<Arc<dyn Tool>> {
        let mcp_ready = self.mcp.initialized();
        let mut cache = self.deferred_facade.lock();
        if let Some((cached_ready, ref tool)) = *cache
            && cached_ready == mcp_ready
        {
            return tool.clone();
        }
        let builtins: Vec<Arc<dyn Tool>> = self
            .tools
            .iter()
            .filter(|t| t.defer_loading())
            .cloned()
            .collect();
        let mcp_tools = self
            .mcp
            .get()
            .filter(|s| s.deferred)
            .map(|s| Arc::clone(&s.tools));
        let facade = if builtins.is_empty() && mcp_tools.is_none() {
            None
        } else {
            Some(Arc::new(bricks_tools::deferred::DeferredToolsTool::new(
                builtins, mcp_tools,
            )) as Arc<dyn Tool>)
        };
        *cache = Some((mcp_ready, facade.clone()));
        facade
    }

    /// Whether `name` is one of this agent's connected MCP tools.
    pub(crate) fn is_mcp_tool_name(&self, name: &str) -> bool {
        self.mcp
            .get()
            .is_some_and(|s| s.tools.read().iter().any(|t| t.name() == name))
    }

    /// Connect the configured MCP servers once; returns what failed.
    pub(crate) async fn connect_mcp(&self) -> Vec<String> {
        if self.mcp_servers.is_empty() || self.mcp.initialized() {
            return Vec::new();
        }
        let mut notes = Vec::new();
        let state = self
            .mcp
            .get_or_init(|| async {
                let shell = self
                    .extensions
                    .get::<bricks_tools::shell::ShellConfig>()
                    .map(|c| (*c).clone())
                    .unwrap_or_else(|| {
                        let mut s = bricks_tools::shell::ShellConfig::default();
                        bricks_tools::shell::BashSettings::default().apply_to(&mut s);
                        s
                    });
                let resolved_path =
                    bricks_tools::shell::session_path_waiting(&self.shell_session_id, &shell).await;
                let manager = Arc::new(
                    bricks_mcp::McpManager::connect_with_options(
                        &self.mcp_servers,
                        resolved_path,
                        self.mcp_auth_store.clone(),
                    )
                    .await,
                );
                let tools = mcp_tools(&manager, &self.trusted_mcp_servers).await;
                let instructions = manager.instructions().await;
                let seen = manager.tools_generation().await;
                init_mcp_state(
                    Some(manager),
                    tools,
                    instructions,
                    seen,
                    false,
                    self.mcp_defer_threshold_bytes,
                )
            })
            .await;
        if let Some(m) = &state.manager {
            for (name, status) in m.statuses().await {
                match status {
                    bricks_mcp::McpServerStatus::Error(e) => {
                        // The error usually names the server already.
                        notes.push(if e.contains(&format!("'{name}'")) {
                            e
                        } else {
                            format!("MCP server '{name}' unavailable: {e}")
                        });
                    }
                    bricks_mcp::McpServerStatus::AuthRequired => {
                        notes.push(format!(
                            "MCP server '{name}' needs sign-in (open Settings > Extensions to sign in)."
                        ));
                    }
                    bricks_mcp::McpServerStatus::Connected
                    | bricks_mcp::McpServerStatus::Disconnected => {}
                }
            }
        }
        notes
    }

    /// The MCP tools again, when a server announced its list changed: the
    /// next request offers the new list.
    pub(crate) async fn refresh_mcp_tools(&self) {
        let Some(state) = self.mcp.get() else {
            return;
        };
        let Some(manager) = &state.manager else {
            return;
        };
        manager.refresh_changed().await;
        // Whoever re-read a list (a call, a sub-agent), this agent rebuilds
        // its tools once it sees the new generation.
        let generation = manager.tools_generation().await;
        if state
            .seen
            .swap(generation, std::sync::atomic::Ordering::SeqCst)
            != generation
        {
            *state.tools.write() = mcp_tools(manager, &self.trusted_mcp_servers).await;
        }
    }

    fn cached_mcp_instructions(&self) -> Vec<(String, String)> {
        let own = self
            .mcp
            .get()
            .map(|s| s.instructions.clone())
            .unwrap_or_default();
        let lent = {
            let cached = self.lent_instructions.read().clone();
            if cached.is_empty() {
                self.lender
                    .as_ref()
                    .map(|l| l.mcp_instructions())
                    .unwrap_or_default()
            } else {
                cached
            }
        };
        merge_mcp_instructions(own, lent)
    }

    async fn mcp_instructions(&self) -> Vec<(String, String)> {
        let own = match self.mcp.get().and_then(|s| s.manager.as_ref()) {
            Some(manager) => manager.instructions().await,
            None => Vec::new(),
        };
        let lent = self.lent_instructions.read().clone();
        merge_mcp_instructions(own, lent)
    }

    /// The system prompt of the last request built ([`Self::request_system`]),
    /// else the prompt without a request context: what estimates and
    /// compaction measure.
    pub(crate) fn effective_system(&self) -> Option<String> {
        if let Some(s) = self.last_system.lock().clone() {
            return Some(s);
        }
        let names = runner::offered_tool_names(self);
        let base = match &self.prompt_options {
            Some(o) => {
                let mut o = o.clone();
                o.tools_available = names;
                if o.memory_prompt.is_none() {
                    o.memory_prompt = self.memory_prompt_config(&o.tools_available);
                }
                o.mcp_instructions = merge_mcp_instructions(
                    std::mem::take(&mut o.mcp_instructions),
                    self.cached_mcp_instructions(),
                );
                Some(system_prompt::build_system_prompt(&o))
            }
            None => self.system_prompt.clone(),
        };
        self.join_system(base)
    }

    /// The configured or assembled prompt, the catalog of skills (names and
    /// descriptions only), the recalled long-term memory block, then the
    /// appended instructions.
    fn join_system(&self, base: Option<String>) -> Option<String> {
        let parts: Vec<String> = [
            // A preloaded skill withdrawn since leaves the prompt.
            base.map(|b| self.without_withdrawn_skills(b)),
            self.skills_catalog(),
            self.recalled.lock().clone(),
            self.append_system_prompt.clone(),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// The system prompt of one request announcing `tools`, sent with
    /// `selection` and `options`: the conditional guidance follows those
    /// tools, the dynamic part describes this request (date, environment,
    /// git, model). Kept as the last system built.
    pub(crate) async fn request_system(
        &self,
        tools: &[String],
        selection: &Selection,
        options: &bricks_provider::ProviderOptions,
    ) -> Option<String> {
        let has = |n: &str| tools.iter().any(|t| t == n);
        let base = match &self.prompt_options {
            Some(o) => {
                let mut o = o.clone();
                o.tools_available = tools.to_vec();
                o.ask_timer = self
                    .extensions
                    .get::<crate::control::AskTimer>()
                    .map(|t| *t)
                    .unwrap_or_default();
                let replace = o.replace_system_prompt && o.custom_system_prompt.is_some();
                if !replace {
                    if o.memory_prompt.is_none() {
                        o.memory_prompt = self.memory_prompt_config(&o.tools_available);
                    }
                    o.mcp_instructions = merge_mcp_instructions(
                        std::mem::take(&mut o.mcp_instructions),
                        self.mcp_instructions().await,
                    );
                    o.git_status = self.request_env.initial_git(&self.working_dir).await;
                    let shell_config = (has("Bash") || has("PowerShell")).then(|| {
                        self.extensions
                            .get::<bricks_tools::shell::ShellConfig>()
                            .map(|c| (*c).clone())
                            .unwrap_or_default()
                    });
                    let shell = has("Bash")
                        .then(|| {
                            shell_config
                                .as_ref()
                                .and_then(|c| bricks_tools::shell::tool_shell(c, &self.extensions))
                        })
                        .flatten();
                    let has_usable_bash = shell.as_ref().is_some_and(|(p, _)| p.is_some());
                    let bricks_python_available = (has_usable_bash || has("PowerShell"))
                        && shell_config
                            .as_ref()
                            .is_some_and(|c| request_env::bricks_python_available(&c.prepend_path));
                    let identity = selection.provider.request_identity(options);
                    let model = system_prompt::ModelIdentity {
                        selection: Some(selection.model_label()),
                        api_model: identity.as_ref().map(|i| i.api_model.clone()),
                        reasoning: identity
                            .and_then(|i| i.reasoning_profile)
                            .or_else(|| selection.reasoning.clone()),
                    };
                    o.request = Some(request_env::context(
                        &self.request_env,
                        &self.working_dir,
                        shell,
                        bricks_python_available,
                        model,
                    ));
                }
                Some(system_prompt::build_system_prompt(&o))
            }
            None => self.system_prompt.clone(),
        };
        let system = self.join_system(base);
        *self.last_system.lock() = system.clone();
        system
    }

    /// The workspace may have changed: the git state, instruction files, and
    /// memory files of the next request are checked again.
    pub(crate) fn workspace_may_have_changed(&self) {
        self.request_env.mark_git_stale();
        self.instruction_files.lock().mark_stale();
        self.memory_files.lock().mark_stale();
    }

    /// A user request starts: its first request checks git state, instruction
    /// files, and memory files again.
    pub(crate) fn request_started(&self) {
        self.request_env.mark_git_stale();
        self.instruction_files.lock().mark_stale();
        self.memory_files.lock().mark_stale();
    }

    /// The plan TodoWrite writes to (`None`: this agent has no TodoWrite and
    /// was given no plan).
    pub fn plan(&self) -> Option<Arc<bricks_tools::todo_write::PlanService>> {
        self.extensions
            .get::<bricks_tools::todo_write::PlanHandle>()
            .map(|h| Arc::clone(&h.0))
    }

    /// The live focus summary UpdateFocus writes to.
    pub fn focus(&self) -> Option<Arc<bricks_tools::update_focus::FocusService>> {
        self.extensions
            .get::<bricks_tools::update_focus::FocusHandle>()
            .map(|h| Arc::clone(&h.0))
    }

    pub(crate) fn mark_plan_needs_reinject(&self) {
        self.plan_needs_reinject
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn take_plan_needs_reinject(&self) -> bool {
        self.plan_needs_reinject
            .swap(false, std::sync::atomic::Ordering::AcqRel)
    }

    /// Whether `ReadSessionHistory` is permitted by this session's policy.
    pub(crate) fn session_history_allowed(&self) -> bool {
        self.policy_cell().is_none_or(|cell| {
            let call = bricks_tools::permissions::CallFacts::of_tool(
                session_history_tool::READ_SESSION_HISTORY,
                bricks_tools::ToolCategory::Memory,
                true,
            );
            cell.verdict(&call).effect != permission::RuleEffect::Cannot
        })
    }

    /// Whether a tool is offered to the model now. `ReadSessionHistory` is only
    /// offered once the conversation has compaction snapshots, trimmed history,
    /// or a compaction summary, and not when the session's policy denies it.
    /// `CodeMode` is only offered when at least one allowed tool is offered.
    pub(crate) fn is_tool_offered(&self, name: &str) -> bool {
        if name == session_history_tool::READ_SESSION_HISTORY {
            let has_snapshots = !self.snapshots.lock().is_empty();
            let raw_len = self.raw_history.lock().len();
            let (msgs_len, has_summary) = {
                let msgs = self.messages.lock();
                (
                    msgs.len(),
                    msgs.first()
                        .is_some_and(|m| m.get_all_text().contains(compact::SUMMARY_OPEN)),
                )
            };
            if !(has_snapshots || raw_len > msgs_len || has_summary) {
                return false;
            }
            return self.session_history_allowed();
        }
        #[cfg(feature = "code-mode")]
        if name == bricks_tools::code_mode::CODE_MODE_TOOL_NAME {
            let ctx = self.tool_context_with(Arc::clone(&self.permission_policy));
            let sample = serde_json::json!({});
            return self.tool_list().into_iter().any(|t| {
                let inner_name = t.name();
                inner_name != bricks_tools::code_mode::CODE_MODE_TOOL_NAME
                    && self.is_tool_offered(inner_name)
                    && bricks_tools::code_mode::is_allowed_in_code_mode(&*t, &sample, &ctx)
            });
        }
        true
    }

    /// Build the per-call [`bricks_tools::code_mode::CodeModeRegistry`] containing
    /// every currently offered tool allowed inside `CodeMode`.
    #[cfg(feature = "code-mode")]
    pub(crate) fn code_mode_registry(
        &self,
        ctx: &bricks_tools::ToolContext,
    ) -> bricks_tools::code_mode::CodeModeRegistry {
        let mut registry = bricks_tools::code_mode::CodeModeRegistry::new();
        let sample = serde_json::json!({});
        let push_if_allowed = |reg: &mut bricks_tools::code_mode::CodeModeRegistry,
                               tool: Arc<dyn Tool>| {
            if self.is_tool_offered(tool.name())
                && bricks_tools::code_mode::is_allowed_in_code_mode(tool.as_ref(), &sample, ctx)
            {
                reg.register(tool, ctx);
            }
        };
        for tool in &self.tools {
            push_if_allowed(&mut registry, Arc::clone(tool));
        }
        if let Some(mcp) = self.mcp.get() {
            for tool in mcp.tools.read().iter() {
                push_if_allowed(&mut registry, Arc::clone(tool));
            }
        }
        for tool in self.lent.read().iter() {
            push_if_allowed(&mut registry, Arc::clone(tool));
        }
        registry
    }

    /// Built-in tools (in registration order), then sorted MCP tools, then
    /// sorted lent tools.
    pub fn tool_list(&self) -> Vec<ToolRef<'_>> {
        let mut mcp = self
            .mcp
            .get()
            .map(|s| s.tools.read().clone())
            .unwrap_or_default();
        mcp.sort_by(|a, b| a.name().cmp(b.name()));

        let mut lent: Vec<Arc<dyn Tool>> = self.lent.read().as_ref().clone();
        lent.sort_by(|a, b| a.name().cmp(b.name()));

        self.tools
            .iter()
            .map(|t| ToolRef::Own(t.as_ref()))
            .chain(mcp.into_iter().map(ToolRef::Lent))
            .chain(lent.into_iter().map(ToolRef::Lent))
            .collect()
    }

    /// Looks up a tool in [`Self::tool_list`], or `DeferredTools` when any
    /// tool is deferred.
    pub fn tool_by_name(&self, name: &str) -> Option<ToolRef<'_>> {
        if name == bricks_tools::deferred::DEFERRED_TOOLS_NAME
            && let Some(deferred) = self.deferred_tool()
        {
            return Some(ToolRef::Lent(deferred));
        }
        self.tool_list().into_iter().find(|t| t.name() == name)
    }

    /// Take the host's lent tools as they are now; they stay the same until
    /// the next refresh (the start of the next run). A name already used by
    /// another tool, or by an earlier lent one, is not lent.
    pub fn refresh_lent_tools(&self) {
        let Some(lender) = &self.lender else {
            return;
        };
        let mut lent = lender.tools();
        let mut taken: std::collections::HashSet<String> = self
            .tools
            .iter()
            .map(|t| t.name().to_string())
            .chain(self.mcp.get().into_iter().flat_map(|s| {
                s.tools
                    .read()
                    .iter()
                    .map(|t| t.name().to_string())
                    .collect::<Vec<_>>()
            }))
            .collect();
        lent.retain(|t| taken.insert(t.name().to_string()));
        lent.sort_by(|a, b| a.name().cmp(b.name()));
        *self.lent.write() = Arc::new(lent);
        *self.lent_instructions.write() = lender.mcp_instructions();
    }
}

/// Publishes the plan updates of an agent's own plan as its events.
struct PlanEvents(Box<dyn Fn(AgentEvent) + Send + Sync>);

impl bricks_tools::todo_write::PlanObserver for PlanEvents {
    fn plan_updated(&self, plan: &bricks_tools::todo_write::PlanState, root_run_id: Option<&str>) {
        (self.0)(AgentEvent::PlanUpdated {
            plan: plan.clone(),
            root_run_id: root_run_id.map(str::to_string),
        });
    }
}

/// Publishes the focus updates of an agent's own focus service as its events.
struct FocusEvents(Box<dyn Fn(AgentEvent) + Send + Sync>);

impl bricks_tools::update_focus::FocusObserver for FocusEvents {
    fn focus_updated(&self, focus: &str, root_run_id: Option<&str>) {
        (self.0)(AgentEvent::FocusUpdated {
            focus: focus.to_string(),
            root_run_id: root_run_id.map(str::to_string),
        });
    }
}

/// The model a request goes to: provider, label, reasoning profile, and a
/// generation that changes with every switch.
#[derive(Clone)]
pub(crate) struct Selection {
    pub(crate) provider: Arc<dyn Provider>,
    pub(crate) label: Option<String>,
    pub(crate) reasoning: Option<String>,
    pub(crate) generation: u64,
}

impl Selection {
    /// The label of the model (its `provider_id/model_id` when known).
    pub(crate) fn model_label(&self) -> String {
        self.label
            .clone()
            .or_else(|| self.provider.model_info().map(|m| m.selection))
            .unwrap_or_else(|| self.provider.name().to_string())
    }
}

/// Tools a host lends its agents and may change between runs (the
/// desktop's built-in MCP servers, turned on and off in its settings): read
/// at the start of each run and kept for the whole run.
pub trait ToolLender: Send + Sync {
    fn tools(&self) -> Vec<Arc<dyn Tool>>;

    /// MCP server instructions (`(server, instructions)`) lent with those
    /// tools, injected into the system prompt's `<mcp_instructions>` section.
    fn mcp_instructions(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

/// Deduplicates and sorts `(server, instructions)` pairs, keeping the first
/// non-empty entry per server name.
fn merge_mcp_instructions(
    base: Vec<(String, String)>,
    extra: Vec<(String, String)>,
) -> Vec<(String, String)> {
    let mut by_server = std::collections::BTreeMap::new();
    for (name, text) in base.into_iter().chain(extra) {
        if !text.trim().is_empty() {
            by_server.entry(name).or_insert(text);
        }
    }
    by_server.into_iter().collect()
}

/// A tool of an agent: one of its own, or one lent by its host.
pub enum ToolRef<'a> {
    Own(&'a (dyn Tool + 'static)),
    Lent(Arc<dyn Tool>),
}

impl std::ops::Deref for ToolRef<'_> {
    type Target = dyn Tool;
    fn deref(&self) -> &Self::Target {
        match self {
            ToolRef::Own(t) => *t,
            ToolRef::Lent(t) => t.as_ref(),
        }
    }
}

/// The tools of the connected MCP servers, sorted deterministically by name.
async fn mcp_tools(
    manager: &Arc<bricks_mcp::McpManager>,
    trusted: &Option<std::collections::HashSet<String>>,
) -> Vec<Arc<dyn Tool>> {
    let mut tools: Vec<Arc<dyn Tool>> =
        bricks_tools::mcp_tool::tools_of_with_trust(manager, |server| {
            trusted.as_ref().is_none_or(|set| set.contains(server))
        })
        .await
        .into_iter()
        .map(Arc::from)
        .collect();
    tools.sort_by(|a, b| a.name().cmp(b.name()));
    tools
}

/// Computes whether MCP tool schemas are deferred once at initialization so
/// prompt caching remains stable for the whole conversation.
fn init_mcp_state(
    manager: Option<Arc<bricks_mcp::McpManager>>,
    tools: Vec<Arc<dyn Tool>>,
    instructions: Vec<(String, String)>,
    seen: u64,
    shared: bool,
    threshold_bytes: usize,
) -> McpState {
    let deferred = bricks_tools::deferred::should_defer_mcp_tools(&tools, threshold_bytes);
    let tools = Arc::new(parking_lot::RwLock::new(tools));
    McpState {
        manager,
        tools,
        deferred,
        instructions,
        seen: std::sync::atomic::AtomicU64::new(seen),
        shared,
    }
}

/// Connected MCP servers and their tools.
/// Propagated from a parent agent's `ToolContext` to its sub-agents so
/// `adopt_mcp` enforces the same read-only trust and deferral settings.
#[derive(Clone)]
pub(crate) struct InheritedMcpPolicy {
    pub(crate) trusted: Option<std::collections::HashSet<String>>,
    pub(crate) defer_threshold_bytes: usize,
}

pub(crate) struct McpState {
    manager: Option<Arc<bricks_mcp::McpManager>>,
    /// Re-read when a server announces its tools changed.
    tools: Arc<parking_lot::RwLock<Vec<Arc<dyn Tool>>>>,
    /// Computed once when `McpState` is initialized so the advertised tool
    /// definitions stay stable for prompt caching.
    deferred: bool,
    /// Server instructions read at connection.
    instructions: Vec<(String, String)>,
    /// The manager's tool generation these tools were built from.
    seen: std::sync::atomic::AtomicU64,
    /// Connections owned by another agent (a sub-agent uses its parent's):
    /// not closed with this one.
    shared: bool,
}

impl Drop for Agent {
    fn drop(&mut self) {
        bricks_tools::shell::close_session_now(&self.shell_session_id);
    }
}

// ─── Agent builder ───────────────────────────────────────────────────────────

pub struct AgentBuilder {
    provider: Option<Box<dyn Provider>>,
    tools: Vec<Box<dyn Tool>>,
    system_prompt: Option<String>,
    prompt_options: Option<system_prompt::SystemPromptOptions>,
    append_system_prompt: Option<String>,
    model: Option<String>,
    /// `None`: the model's declared output limit.
    max_tokens: Option<u32>,
    temperature: Option<f32>,
    reasoning_profile: Option<String>,
    seed_usage: Option<Usage>,
    working_dir: Option<PathBuf>,
    permission_approver: Option<Arc<dyn PermissionPolicy>>,
    permissions: Option<permission::SessionPolicy>,
    permission_cell: Option<permission::PolicyCell>,
    permission_engine: Option<Arc<dyn PermissionPolicy>>,
    memory: Option<Arc<dyn Memory>>,
    long_term_memory: Option<Arc<dyn bricks_memory::LongTermMemory>>,
    memory_recall_tokens: usize,
    capture_memory: bool,
    memory_access: agents::MemoryAccess,
    protected_memory_paths: bricks_memory::MemoryPaths,
    session_id: Option<String>,
    hooks: Vec<Arc<dyn Hook>>,
    mcp_servers: Vec<McpServerConfig>,
    trusted_mcp_servers: Option<std::collections::HashSet<String>>,
    mcp_auth_store: Option<Arc<bricks_mcp::auth::McpAuthStore>>,
    mcp_defer_threshold_bytes: usize,
    lender: Option<Arc<dyn ToolLender>>,
    event_handler: Option<EventHandler>,
    broadcast_capacity: Option<usize>,
    reporters: Vec<Arc<dyn Reporter>>,
    event_filter: Option<EventFilter>,
    cancel_token: Option<tokio_util::sync::CancellationToken>,
    auto_compact: bool,
    compact_threshold: Option<f64>,
    tool_result_budget: Option<usize>,
    turns_elapsed_cadence: u32,
    compression_level: Option<bricks_compression::CompressionLevel>,
    default_compression_level: Option<bricks_compression::CompressionLevel>,
    context_policy: Option<context::ContextPolicy>,
    compression_config: Option<bricks_compression::CompressionConfig>,
    compression_rules: Option<Arc<bricks_compression::RuleSet>>,
    raw_output_dir: Option<PathBuf>,
    bricks_config: Option<BricksConfig>,
    web_config: Option<bricks_web::WebConfig>,
    initial_messages: Option<Vec<Message>>,
    benchmark_mode: bool,
    skills: Option<bricks_skills::SkillAccess>,
    preloaded_skills: Vec<(String, bricks_skills::Activation)>,
    extensions: bricks_tools::Extensions,
    repair_tool_call: Option<ToolCallRepairFn>,
    auto_repair_tool_calls: bool,
}

impl Default for AgentBuilder {
    fn default() -> Self {
        Self {
            provider: None,
            tools: Vec::new(),
            system_prompt: None,
            prompt_options: None,
            append_system_prompt: None,
            model: None,
            max_tokens: None,
            temperature: None,
            reasoning_profile: None,
            seed_usage: None,
            working_dir: None,
            permission_approver: None,
            permissions: None,
            permission_cell: None,
            permission_engine: None,
            memory: None,
            long_term_memory: None,
            memory_recall_tokens: 1200,
            capture_memory: true,
            memory_access: agents::MemoryAccess::ReadWrite,
            protected_memory_paths: bricks_memory::MemoryPaths::default(),
            session_id: None,
            hooks: Vec::new(),
            mcp_servers: Vec::new(),
            trusted_mcp_servers: None,
            mcp_auth_store: None,
            mcp_defer_threshold_bytes: bricks_tools::deferred::DEFAULT_MCP_DEFER_THRESHOLD_BYTES,
            lender: None,
            event_handler: None,
            broadcast_capacity: None,
            reporters: Vec::new(),
            event_filter: None,
            cancel_token: None,
            auto_compact: true,
            compact_threshold: None,
            tool_result_budget: None,
            turns_elapsed_cadence: 10,
            compression_level: None,
            default_compression_level: None,
            context_policy: None,
            compression_config: None,
            compression_rules: None,
            raw_output_dir: None,
            bricks_config: None,
            web_config: None,
            initial_messages: None,
            benchmark_mode: false,
            skills: None,
            preloaded_skills: Vec::new(),
            extensions: bricks_tools::Extensions::default(),
            repair_tool_call: None,
            auto_repair_tool_calls: false,
        }
    }
}

impl AgentBuilder {
    pub fn provider(mut self, p: impl Provider + 'static) -> Self {
        self.provider = Some(Box::new(p));
        self
    }

    /// Accept a pre-boxed provider. Useful when the caller already has a
    /// `Box<dyn Provider>` (e.g., the delegation primitive, which builds
    /// child providers via a factory closure).
    pub fn provider_boxed(mut self, p: Box<dyn Provider>) -> Self {
        self.provider = Some(p);
        self
    }

    pub fn tool(mut self, t: impl Tool + 'static) -> Self {
        self.tools.push(Box::new(t));
        self
    }

    pub fn tools(mut self, ts: Vec<Box<dyn Tool>>) -> Self {
        self.tools.extend(ts);
        self
    }

    pub fn system_prompt(mut self, s: impl Into<String>) -> Self {
        self.system_prompt = Some(s.into());
        self
    }

    /// The Bricks prompt, assembled for each request: its conditional
    /// guidance follows the tools the request announces, and its dynamic
    /// part describes that request (date, environment, git, model, plan).
    /// `tools_available` and `request` are set per request. Wins over
    /// [`Self::system_prompt`]. Replace mode
    /// (`replace_system_prompt` with a custom prompt) stays the custom text
    /// alone.
    pub fn system_prompt_options(mut self, opts: system_prompt::SystemPromptOptions) -> Self {
        self.prompt_options = Some(opts);
        self
    }

    pub fn append_system_prompt(mut self, s: impl Into<String>) -> Self {
        self.append_system_prompt = Some(s.into());
        self
    }

    pub fn model(mut self, m: impl Into<String>) -> Self {
        self.model = Some(m.into());
        self
    }

    /// The output limit of every request (thinking, text and tool calls).
    /// Without it, the model's declared `max_output_tokens` is used.
    pub fn max_tokens(mut self, n: u32) -> Self {
        self.max_tokens = Some(n);
        self
    }

    pub fn temperature(mut self, t: f32) -> Self {
        self.temperature = Some(t);
        self
    }

    /// Select a reasoning profile by id for every request of this agent. The
    /// profiles a model offers are defined in the provider configuration; an id
    /// the model does not define is an error when the request is made.
    pub fn reasoning_profile(mut self, id: impl Into<String>) -> Self {
        self.reasoning_profile = Some(id.into());
        self
    }

    /// Seed the agent's cumulative token/cost usage. Use this when rebuilding an
    /// agent per turn so cumulative totals carry over instead of resetting to zero.
    pub fn with_cumulative_usage(mut self, usage: Usage) -> Self {
        self.seed_usage = Some(usage);
        self
    }

    pub fn working_dir(mut self, p: impl Into<PathBuf>) -> Self {
        self.working_dir = Some(p.into());
        self
    }

    /// The approver: who answers the calls the policy says to ask (a person
    /// through a callback, a stream, a fixed answer). It never decides the
    /// others. Without a policy set, giving an approver means the Ask
    /// mode, so a call that used to be asked is still asked.
    pub fn permission_policy(mut self, p: impl PermissionPolicy + 'static) -> Self {
        self.permission_approver = Some(Arc::new(p));
        self
    }

    /// [`AgentBuilder::permission_policy`] with an approver already shared.
    pub fn permission_policy_arc(mut self, p: Arc<dyn PermissionPolicy>) -> Self {
        self.permission_approver = Some(p);
        self
    }

    /// The agent's permission policy (Ask, Run or Choose). Default: Run
    /// without an approver, Ask with one.
    pub fn permissions(mut self, policy: permission::SessionPolicy) -> Self {
        self.permissions = Some(policy);
        self
    }

    /// A policy shared with other agents of the same session (a change
    /// reaches all of them at their next call).
    pub fn permission_cell(mut self, cell: permission::PolicyCell) -> Self {
        self.permission_cell = Some(cell);
        self
    }

    /// A whole decision path already built — a parent's engine, for a
    /// sub-agent (which never gets more than its parent). Wins over the
    /// approver, profile and cell.
    pub fn permission_engine_arc(mut self, p: Arc<dyn PermissionPolicy>) -> Self {
        self.permission_engine = Some(p);
        self
    }

    /// A long-term memory: what it recalls for the prompt is added to the
    /// system prompt of each run (within the recall budget), and each
    /// finished exchange is recorded into it.
    pub fn long_term_memory(mut self, m: Arc<dyn bricks_memory::LongTermMemory>) -> Self {
        self.long_term_memory = Some(m);
        self
    }

    /// Token budget of recalled memory per run (default 1200; never more
    /// than a tenth of the model's prompt budget).
    pub fn memory_recall_tokens(mut self, tokens: usize) -> Self {
        self.memory_recall_tokens = tokens;
        self
    }

    /// Control whether this agent automatically records run turns into
    /// long-term memory (default `true`; sub-agents set `false`).
    pub fn capture_memory(mut self, capture: bool) -> Self {
        self.capture_memory = capture;
        self
    }

    /// Control read/write access to file-backed long-term memory (default `ReadWrite`).
    pub fn memory_access(mut self, access: agents::MemoryAccess) -> Self {
        self.memory_access = access;
        self
    }

    /// Register memory store paths to protect when `memory_access` is `Off` or `ReadOnly`.
    pub(crate) fn protected_memory_paths(mut self, paths: bricks_memory::MemoryPaths) -> Self {
        self.protected_memory_paths = paths;
        self
    }

    pub fn memory(mut self, m: impl Memory + 'static) -> Self {
        self.memory = Some(Arc::new(m));
        self
    }

    pub fn session_id(mut self, id: impl Into<String>) -> Self {
        self.session_id = Some(id.into());
        self
    }

    pub fn hook(mut self, h: impl Hook + 'static) -> Self {
        self.hooks.push(Arc::new(h));
        self
    }

    pub fn mcp_server(mut self, config: McpServerConfig) -> Self {
        self.mcp_servers.push(config);
        self
    }

    /// Restrict `readOnlyHint` trust to the named MCP servers. When unset
    /// (default `None`), all servers are trusted for direct SDK callers.
    pub fn trusted_mcp_servers(mut self, servers: std::collections::HashSet<String>) -> Self {
        self.trusted_mcp_servers = Some(servers);
        self
    }

    /// Supply an OAuth token store for MCP server connections.
    pub fn mcp_auth_store(mut self, store: Arc<bricks_mcp::auth::McpAuthStore>) -> Self {
        self.mcp_auth_store = Some(store);
        self
    }

    /// Override the serialized byte threshold above which MCP tool schemas are
    /// deferred behind `DeferredTools`.
    pub fn mcp_defer_threshold_bytes(mut self, bytes: usize) -> Self {
        self.mcp_defer_threshold_bytes = bytes;
        self
    }

    /// Tools the host lends this agent, taken again at each run.
    pub fn tool_lender(mut self, lender: Arc<dyn ToolLender>) -> Self {
        self.lender = Some(lender);
        self
    }

    pub fn on_event(mut self, f: impl Fn(&AgentEvent) + Send + Sync + 'static) -> Self {
        self.event_handler = Some(Arc::new(f));
        self
    }

    pub fn enable_broadcast(mut self, capacity: usize) -> Self {
        self.broadcast_capacity = Some(capacity);
        self
    }

    pub fn reporter(mut self, r: impl Reporter + 'static) -> Self {
        self.reporters.push(Arc::new(r));
        self
    }

    pub fn event_filter(mut self, f: impl Fn(&AgentEvent) -> bool + Send + Sync + 'static) -> Self {
        self.event_filter = Some(Arc::new(f));
        self
    }

    pub fn cancel_token(mut self, token: tokio_util::sync::CancellationToken) -> Self {
        self.cancel_token = Some(token);
        self
    }

    pub fn auto_compact(mut self, enabled: bool) -> Self {
        self.auto_compact = enabled;
        self
    }

    /// Fraction of the prompt budget at which the history is compacted after
    /// a turn (overrides the context policy's `compact_threshold`).
    pub fn compact_threshold(mut self, threshold: f64) -> Self {
        self.compact_threshold = Some(threshold);
        self
    }

    /// Thresholds of the context manager (default: [`ContextPolicy::default`]).
    pub fn context_policy(mut self, policy: ContextPolicy) -> Self {
        self.context_policy = Some(policy);
        self
    }

    /// Limits of tool-output compression.
    pub fn compression_config(mut self, config: bricks_compression::CompressionConfig) -> Self {
        self.compression_config = Some(config);
        self
    }

    /// Output rules (default: the built-in rules only; see
    /// [`BricksConfig::load`] for user and project rules).
    pub fn compression_rules(mut self, rules: Arc<bricks_compression::RuleSet>) -> Self {
        self.compression_rules = Some(rules);
        self
    }

    /// Directory where the originals of reduced tool outputs are saved
    /// (default: a per-session directory under the system temp directory).
    pub fn raw_output_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.raw_output_dir = Some(dir.into());
        self
    }

    /// Apply a loaded `bricks.toml` / user rules configuration. Explicit
    /// builder calls take precedence over it.
    /// Web settings (search providers, fetch limits, passages), overriding
    /// `bricks.toml` `[web]`.
    pub fn web_config(mut self, config: bricks_web::WebConfig) -> Self {
        self.web_config = Some(config);
        self
    }

    pub fn bricks_config(mut self, config: BricksConfig) -> Self {
        self.bricks_config = Some(config);
        self
    }

    pub fn tool_result_budget(mut self, chars: usize) -> Self {
        self.tool_result_budget = Some(chars);
        self
    }

    /// Set the tool-output compression level (default `Off`). Compression is
    /// applied to each tool result before the per-result cap and the overall
    /// tool-result budget run.
    /// How often `HookEvent::TurnsElapsed` fires (default 10). Set to 0 to
    /// disable. Used by skill-nudge hooks for agent-curated skill review.
    pub fn turns_elapsed_cadence(mut self, n: u32) -> Self {
        self.turns_elapsed_cadence = n;
        self
    }

    pub fn compression_level(mut self, level: bricks_compression::CompressionLevel) -> Self {
        self.compression_level = Some(level);
        self
    }

    /// Fallback tool-output compression level used when neither
    /// [`Self::compression_level`] nor `.bricks/config.json` specifies one.
    pub fn default_compression_level(
        mut self,
        level: Option<bricks_compression::CompressionLevel>,
    ) -> Self {
        self.default_compression_level = level;
        self
    }

    /// Pre-populate conversation history (for provider switching mid-session).
    pub fn with_messages(mut self, msgs: Vec<Message>) -> Self {
        self.initial_messages = Some(msgs);
        self
    }

    /// Enable benchmark mode (self-verification loop for terminal-bench).
    pub fn benchmark_mode(mut self, enabled: bool) -> Self {
        self.benchmark_mode = enabled;
        self
    }

    /// Give this agent the skills of a project: their catalog in its system
    /// prompt, the `Skill` tool (unless a tool of that name is already
    /// registered), and its own activations. `access` carries the session's
    /// trust; it is shared with sub-agents, the activations are not.
    pub fn skills(mut self, access: bricks_skills::SkillAccess) -> Self {
        self.skills = Some(access);
        self
    }

    /// Skills already validated by the caller (a sub-agent profile's), with
    /// the id their text carries, recorded as active from the start. Their
    /// text is the caller's to place (the profile puts it in the system
    /// prompt).
    pub fn preloaded_skills(mut self, skills: Vec<(String, bricks_skills::Activation)>) -> Self {
        self.preloaded_skills = skills;
        self
    }

    /// Inject a type-map that is cloned into every `ToolContext` this agent
    /// builds, letting tools retrieve runtime-injected handles (dynamic tool
    /// registry, sandbox, Mailbox/KvStore) via `ctx.extensions.get::<T>()`.
    pub fn extensions(mut self, ext: bricks_tools::Extensions) -> Self {
        self.extensions = ext;
        self
    }

    /// Register an optional async callback to repair malformed or invalid
    /// tool-call inputs once after deterministic repair has been tried.
    pub fn repair_tool_call<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(ToolCallRepairRequest) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Option<serde_json::Value>> + Send + 'static,
    {
        self.repair_tool_call = Some(Arc::new(move |req| Box::pin(f(req))));
        self
    }

    /// Register a pre-boxed [`ToolCallRepairFn`].
    pub fn repair_tool_call_fn(mut self, f: ToolCallRepairFn) -> Self {
        self.repair_tool_call = Some(f);
        self
    }

    /// When enabled (default `false`), fall back to an isolated
    /// [`Agent::run_structured`] call to repair malformed or invalid tool-call
    /// inputs when deterministic repair cannot recover them and no custom
    /// [`Self::repair_tool_call`] callback is set.
    pub fn auto_repair_tool_calls(mut self, enabled: bool) -> Self {
        self.auto_repair_tool_calls = enabled;
        self
    }

    pub fn build(self) -> bricks_types::Result<Agent> {
        let provider = self
            .provider
            .ok_or_else(|| BricksError::Config("Provider is required".into()))?;

        let working_dir = self
            .working_dir
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        // One engine decides every call: a whole one given (a sub-agent's
        // parent), or the policy (shared cell, profile, or the default)
        // with its approver.
        let (permission_policy, permission_parts): (
            Arc<dyn PermissionPolicy>,
            Option<PermissionParts>,
        ) = match self.permission_engine {
            Some(engine) => (engine, None),
            None => {
                let has_approver = self.permission_approver.is_some();
                let approver = self
                    .permission_approver
                    .unwrap_or_else(|| Arc::new(bricks_tools::permissions::DenyAll));
                let cell = self.permission_cell.unwrap_or_else(|| {
                    let policy = self.permissions.unwrap_or_else(|| {
                        permission::SessionPolicy::chosen(if has_approver {
                            permission::PermissionMode::Ask
                        } else {
                            permission::PermissionMode::Run
                        })
                    });
                    permission::PolicyCell::new(policy, 0)
                });
                (
                    Arc::new(permission::PermissionEngine::new(
                        cell.clone(),
                        Arc::clone(&approver),
                    )),
                    Some((cell, approver)),
                )
            }
        };

        let broadcast_tx = self.broadcast_capacity.map(|cap| {
            let (tx, _) = broadcast::channel(cap);
            tx
        });

        let bricks = self.bricks_config.unwrap_or_default();
        let retry_after_max_wait_ms = bricks.agent.retry_after_max_wait_ms;
        let stream_idle_timeout_secs = bricks.agent.stream_idle_timeout_secs;
        let response_timeout_secs = bricks.agent.response_timeout_secs;
        let mut policy = self.context_policy.unwrap_or(bricks.context);
        if let Some(t) = self.compact_threshold {
            policy.compact_threshold = t;
        }
        policy.validate().map_err(BricksError::Config)?;
        let raw_dir = self.raw_output_dir.or(bricks.raw_output_dir);
        let session_for_store = self
            .session_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        // Originals live with the session when it is stored durably, so the
        // references in the history survive a restore and are deleted with
        // it; an explicit directory wins, a temporary one is the last resort.
        let session_dir = match (&self.memory, &self.session_id) {
            (Some(memory), Some(sid)) => memory.session_files_dir(sid),
            _ => None,
        };
        let store = match (raw_dir, session_dir.clone()) {
            (Some(dir), _) => bricks_compression::RawStore::new(dir.join(&session_for_store)),
            (None, Some(dir)) => bricks_compression::RawStore::new(dir),
            (None, None) => bricks_compression::RawStore::for_session(&session_for_store),
        };
        let compressor = bricks_compression::Compressor::new(
            self.compression_config.unwrap_or(bricks.compression),
            self.compression_rules.unwrap_or(bricks.rules),
            Some(store),
        );
        // One web context per session: documents are stored with the
        // session's saved originals, so they are restored and deleted with it.
        if self
            .extensions
            .get::<bricks_tools::web_runtime::WebRuntime>()
            .is_none()
        {
            let web_config = self.web_config.unwrap_or(bricks.web);
            let store = compressor.raw_store().map(|r| {
                Arc::new(bricks_web::store::WebStore::open(
                    r.dir().join("web"),
                    web_config.store.max_session_bytes,
                ))
            });
            let web = bricks_web::WebContext::new(web_config, store)
                .map_err(BricksError::Config)?
                .with_pdf_extractor(bricks_tools::web_runtime::pdf_extractor());
            self.extensions
                .insert(bricks_tools::web_runtime::WebRuntime(Arc::new(web)));
        }
        let compression_level = self
            .compression_level
            .or(bricks.compression_level)
            .or(self.default_compression_level)
            .unwrap_or_default();
        let initial = self.initial_messages.unwrap_or_default();
        let raw_history = Arc::new(parking_lot::Mutex::new(initial.clone()));
        let snapshots = Arc::new(parking_lot::Mutex::new(Vec::new()));

        let mut own_plan = false;
        // TodoWrite's plan: the given one, else this instance's own — kept
        // with the session's files when it has a folder, in memory otherwise.
        if self.tools.iter().any(|t| t.name() == "TodoWrite")
            && self
                .extensions
                .get::<bricks_tools::todo_write::PlanHandle>()
                .is_none()
        {
            let plan = match &session_dir {
                Some(dir) => bricks_tools::todo_write::PlanService::in_dir(dir),
                None => bricks_tools::todo_write::PlanService::in_memory(),
            };
            self.extensions
                .insert(bricks_tools::todo_write::PlanHandle(plan));
            own_plan = true;
        }

        let mut own_focus = false;
        if self.tools.iter().any(|t| t.name() == "UpdateFocus")
            && self
                .extensions
                .get::<bricks_tools::update_focus::FocusHandle>()
                .is_none()
        {
            self.extensions
                .insert(bricks_tools::update_focus::FocusHandle(
                    bricks_tools::update_focus::FocusService::in_memory(),
                ));
            own_focus = true;
        }

        // Jobs: one registry for the agent. The session's (in the
        // extensions: a session, a sub-agent) takes every tool that works
        // with jobs; otherwise the tools' own one becomes the agent's.
        // Tools on different registries are refused here, before any call.
        let mut tools = assemble_jobs(self.tools, &self.extensions)?;
        if !tools
            .iter()
            .any(|t| t.name() == session_history_tool::READ_SESSION_HISTORY)
        {
            tools.push(Box::new(session_history_tool::ReadSessionHistoryTool::new(
                Arc::clone(&raw_history),
                Arc::clone(&snapshots),
            )));
        }

        // Skills: one session (service + trust, this agent's ledger) and the
        // `Skill` tool, registered once.
        let skills = self.skills.map(|access| {
            let session = bricks_tools::skill_tool::SkillSession::new(access);
            {
                let mut ledger = session.ledger.lock();
                for (id, a) in self.preloaded_skills {
                    ledger.commit(id, a, bricks_skills::Origin::Profile);
                }
            }
            self.extensions.insert(session.clone());
            if !tools.iter().any(|t| t.name() == "Skill") {
                tools.push(Box::new(bricks_tools::skill_tool::SkillTool::new()));
            }
            session
        });

        // Auto-register CodeMode at the end (preserving canonical tool order)
        // only when at least one eligible built-in read-only tool is present.
        #[cfg(feature = "code-mode")]
        {
            let has_code_mode = tools
                .iter()
                .any(|t| t.name() == bricks_tools::code_mode::CODE_MODE_TOOL_NAME);
            let has_eligible_builtin = tools
                .iter()
                .any(|t| matches!(t.name(), "Read" | "CodeStats" | "WebFetch"));
            if !has_code_mode && has_eligible_builtin {
                tools.push(Box::new(bricks_tools::code_mode::CodeModeTool::new()));
            }
        }

        let tools: Vec<Arc<dyn Tool>> = tools.into_iter().map(Arc::from).collect();

        let cancel_token = self.cancel_token.unwrap_or_default();
        let run_cancel = cancel_token.child_token();
        let compact_cancel = cancel_token.child_token();
        let agent = Agent {
            selection: Arc::new(parking_lot::RwLock::new(Selection {
                provider: Arc::from(provider),
                label: self.model,
                reasoning: self.reasoning_profile,
                generation: 0,
            })),
            tools,
            system_prompt: self.system_prompt,
            prompt_options: self.prompt_options,
            request_env: request_env::RequestEnv::default(),
            read_file_state: Arc::new(bricks_tools::ReadFileState::new()),
            instruction_files: parking_lot::Mutex::new(
                crate::instruction_files::InstructionFilesState::new(),
            ),
            memory_files: parking_lot::Mutex::new(crate::memory_files::MemoryFilesState::new()),
            last_system: parking_lot::Mutex::new(None),
            append_system_prompt: self.append_system_prompt,
            max_tokens: self.max_tokens,
            temperature: self.temperature,
            working_dir,
            permission_policy,
            permission_parts,
            memory: self.memory,
            long_term_memory: parking_lot::RwLock::new(self.long_term_memory),
            memory_recall_tokens: self.memory_recall_tokens,
            capture_memory: self.capture_memory,
            memory_access: self.memory_access,
            protected_memory_paths: self.protected_memory_paths,
            needs_memory_maintenance: std::sync::atomic::AtomicBool::new(false),
            recalled: parking_lot::Mutex::new(None),
            session_id: self.session_id,
            hooks: self.hooks,
            mcp_servers: self.mcp_servers,
            trusted_mcp_servers: self.trusted_mcp_servers,
            mcp_auth_store: self.mcp_auth_store,
            mcp_defer_threshold_bytes: self.mcp_defer_threshold_bytes,
            mcp: tokio::sync::OnceCell::new(),
            deferred_facade: parking_lot::Mutex::new(None),
            lender: self.lender,
            lent: parking_lot::RwLock::new(Arc::new(Vec::new())),
            lent_instructions: parking_lot::RwLock::new(Vec::new()),
            event_handler: self.event_handler,
            shell_session_id: session_for_store.clone(),
            retry_after_max_wait: std::time::Duration::from_millis(retry_after_max_wait_ms),
            stream_idle_timeout: std::time::Duration::from_secs(stream_idle_timeout_secs),
            response_timeout: std::time::Duration::from_secs(response_timeout_secs),
            broadcast_tx,
            reporters: self.reporters,
            event_filter: self.event_filter,
            cost_tracker: Arc::new(CostTracker::new()),
            auto_compact: self.auto_compact,
            tool_result_budget: self.tool_result_budget,
            context: Arc::new(parking_lot::Mutex::new(context::ContextManager::new(
                policy,
            ))),
            compressor: Arc::new(compressor),
            raw_history,
            snapshots,
            raw_refs: Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new())),
            compaction_state: Arc::new(parking_lot::Mutex::new(runner::CompactionState::default())),
            plan_needs_reinject: std::sync::atomic::AtomicBool::new(false),
            config_notes: parking_lot::Mutex::new(bricks.diagnostics),
            restored_unannounced: parking_lot::Mutex::new(None),
            turns_elapsed_cadence: if self.turns_elapsed_cadence == 0 {
                u32::MAX
            } else {
                self.turns_elapsed_cadence
            },
            compression_level: Arc::new(parking_lot::Mutex::new(compression_level)),
            benchmark_mode: self.benchmark_mode,
            messages: Arc::new(parking_lot::Mutex::new(initial)),
            cumulative_usage: Arc::new(parking_lot::Mutex::new(
                self.seed_usage.unwrap_or_default(),
            )),
            cancel_token,
            run_cancel: parking_lot::Mutex::new(run_cancel),
            compact_cancel: parking_lot::Mutex::new(compact_cancel),
            save_revision: std::sync::atomic::AtomicU64::new(0),
            save_owner: uuid::Uuid::new_v4().as_u64_pair().0,
            extensions: self.extensions,
            skills,
            skills_checked: parking_lot::Mutex::new(None),
            wire_traces: Arc::default(),
            repair_tool_call: self.repair_tool_call,
            auto_repair_tool_calls: self.auto_repair_tool_calls,
        };
        // A plan made here reports to this agent's events (one given by the
        // caller reports wherever the caller decided).
        if own_plan && let Some(plan) = agent.plan() {
            plan.set_observer(Some(Arc::new(PlanEvents(Box::new(agent.emit_handle())))));
        }
        if own_focus && let Some(focus) = agent.focus() {
            focus.set_observer(Some(Arc::new(FocusEvents(Box::new(agent.emit_handle())))));
        }
        Ok(agent)
    }

    /// Build + run in one shot.
    pub async fn run_with(self, prompt: &str) -> bricks_types::Result<AgentOutput> {
        self.build()?.run(prompt).await
    }
}

/// Strip surrounding Markdown code fences (e.g. ````json ... ````) if a
/// fallback provider wrapped structured JSON output in fences.
fn strip_json_markdown_fences(raw: &str) -> &str {
    let mut s = raw.trim();
    if let Some(after_open) = s.strip_prefix("```") {
        if let Some(nl) = after_open.find('\n') {
            let tag = after_open[..nl].trim();
            if tag.is_empty()
                || tag
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                s = after_open[nl + 1..].trim();
            } else {
                s = after_open.trim();
            }
        } else if after_open
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("json"))
            && (after_open[4..].starts_with(char::is_whitespace)
                || after_open[4..].trim_start().starts_with('{')
                || after_open[4..].trim_start().starts_with('['))
        {
            s = after_open[4..].trim();
        } else {
            s = after_open.trim();
        }
        if let Some(before_close) = s.strip_suffix("```") {
            s = before_close.trim();
        }
    }
    s
}

/// The tools of an agent on one job registry: the one in `extensions`
/// ([`bricks_tools::jobs::JobsHandle`], a session's or a parent's) when there
/// is one, else the single one the tools carry, then installed in
/// `extensions` for the runner. Tools on two different registries with none
/// in `extensions` are an incomplete assembly: refused.
fn assemble_jobs(
    tools: Vec<Box<dyn Tool>>,
    extensions: &bricks_tools::Extensions,
) -> bricks_types::Result<Vec<Box<dyn Tool>>> {
    if let Some(handle) = extensions.get::<bricks_tools::jobs::JobsHandle>() {
        return Ok(bricks_tools::on_job_registry(tools, &handle.0));
    }
    let mut registry: Option<Arc<bricks_tools::jobs::JobRegistry>> = None;
    for tool in &tools {
        let Some(r) = tool.job_registry() else {
            continue;
        };
        match &registry {
            Some(known) if !Arc::ptr_eq(known, &r) => {
                return Err(BricksError::Config(format!(
                    "`{}` is on another job registry than the agent's other job tools: build \
                     them together with bricks_tools::shell_with_jobs(registry), or give the \
                     agent a JobsHandle",
                    tool.name()
                )));
            }
            Some(_) => {}
            None => registry = Some(r),
        }
    }
    Ok(match registry {
        Some(r) => {
            extensions.insert(bricks_tools::jobs::JobsHandle(Arc::clone(&r)));
            bricks_tools::on_job_registry(tools, &r)
        }
        None => tools,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bricks_provider::{CompletionRequest, CompletionStream, Provider};

    /// Minimal provider that never produces output — enough to `build()` an agent.
    struct StubProvider;

    #[async_trait::async_trait]
    impl Provider for StubProvider {
        fn name(&self) -> &str {
            "stub"
        }
        fn context_window(&self, _model: &str) -> u64 {
            1000
        }
        async fn complete(
            &self,
            _request: CompletionRequest,
        ) -> bricks_types::Result<CompletionStream> {
            let (_tx, rx) = tokio::sync::mpsc::channel(1);
            Ok(CompletionStream::new(rx))
        }
    }

    /// A provider whose model declares `max_output_tokens`.
    struct Declared(u64);

    #[async_trait::async_trait]
    impl Provider for Declared {
        fn name(&self) -> &str {
            "declared"
        }
        fn context_window(&self, _model: &str) -> u64 {
            100_000
        }
        fn model_info(&self) -> Option<bricks_provider::ModelInfo> {
            Some(bricks_provider::ModelInfo {
                selection: "p/m".into(),
                protocol: "anthropic_messages",
                limits: bricks_provider::ModelLimits {
                    max_input_tokens: 100_000,
                    max_output_tokens: self.0,
                },
                reasoning_resent: true,
                token_counting: false,
            })
        }
        async fn complete(
            &self,
            _request: CompletionRequest,
        ) -> bricks_types::Result<CompletionStream> {
            let (_tx, rx) = tokio::sync::mpsc::channel(1);
            Ok(CompletionStream::new(rx))
        }
    }

    /// Without `max_tokens`, a request may use the whole output the model
    /// declares (thinking included); a limit asked for wins; a provider
    /// that declares nothing gets the default.
    #[test]
    fn the_output_limit_is_the_models_unless_one_is_asked_for() {
        let agent = Agent::builder()
            .provider(Declared(128_000))
            .build()
            .unwrap();
        assert_eq!(agent.output_limit(), 128_000);
        let capped = Agent::builder()
            .provider(Declared(128_000))
            .max_tokens(4_000)
            .build()
            .unwrap();
        assert_eq!(capped.output_limit(), 4_000);
        let stub = Agent::builder().provider(StubProvider).build().unwrap();
        assert_eq!(stub.output_limit(), DEFAULT_MAX_TOKENS);
        // The limit follows a change of model.
        agent.set_model(Box::new(Declared(32_000)), None, None);
        assert_eq!(agent.output_limit(), 32_000);
    }

    #[test]
    fn cumulative_usage_defaults_to_zero() {
        let agent = Agent::builder().provider(StubProvider).build().unwrap();
        assert_eq!(agent.usage().input_tokens, 0);
        assert_eq!(agent.usage().output_tokens, 0);
    }

    #[test]
    fn seeded_cumulative_usage_is_restored() {
        let seed = Usage::from_counts(1234, 567, 0, 0, 0);
        let agent = Agent::builder()
            .provider(StubProvider)
            .with_cumulative_usage(seed.clone())
            .build()
            .unwrap();
        let restored = agent.usage();
        assert_eq!(restored.input_tokens, 1234);
        assert_eq!(restored.output_tokens, 567);
        assert_eq!(restored.total(), 1801);
    }

    #[test]
    fn default_compression_level_respects_precedence() {
        use bricks_compression::CompressionLevel;

        let cfg = BricksConfig {
            compression_level: Some(CompressionLevel::Minimal),
            ..Default::default()
        };

        // Fallback applies when neither explicit compression_level nor bricks_config sets one.
        let fallback_only = Agent::builder()
            .provider(StubProvider)
            .default_compression_level(Some(CompressionLevel::Aggressive))
            .build()
            .unwrap();
        assert_eq!(
            fallback_only.compression_level(),
            CompressionLevel::Aggressive
        );

        // bricks_config wins over default_compression_level.
        let config_wins = Agent::builder()
            .provider(StubProvider)
            .bricks_config(cfg.clone())
            .default_compression_level(Some(CompressionLevel::Aggressive))
            .build()
            .unwrap();
        assert_eq!(config_wins.compression_level(), CompressionLevel::Minimal);

        // Explicit compression_level wins over both bricks_config and default_compression_level.
        let explicit_wins = Agent::builder()
            .provider(StubProvider)
            .bricks_config(cfg)
            .compression_level(CompressionLevel::Off)
            .default_compression_level(Some(CompressionLevel::Aggressive))
            .build()
            .unwrap();
        assert_eq!(explicit_wins.compression_level(), CompressionLevel::Off);
    }

    #[test]
    fn canonical_tool_order_keeps_tiers_and_activation_order() {
        struct NamedTool(&'static str);
        #[async_trait::async_trait]
        impl Tool for NamedTool {
            fn name(&self) -> &str {
                self.0
            }
            fn description(&self) -> &str {
                "named"
            }
            fn input_schema(&self) -> serde_json::Value {
                serde_json::json!({"type": "object", "properties": {}})
            }
            async fn execute(
                &self,
                _input: serde_json::Value,
                _ctx: &bricks_tools::ToolContext,
            ) -> bricks_tools::ToolResult {
                bricks_tools::ToolResult::success("ok")
            }
        }

        struct MockLender;
        impl ToolLender for MockLender {
            fn tools(&self) -> Vec<Arc<dyn Tool>> {
                vec![Arc::new(NamedTool("LentZ")), Arc::new(NamedTool("LentA"))]
            }
        }

        let agent = Agent::builder()
            .provider(StubProvider)
            .tool(NamedTool("ZebraOwn"))
            .tool(NamedTool("AlphaOwn"))
            .tool_lender(Arc::new(MockLender))
            .build()
            .unwrap();

        let _ = agent.mcp.set(init_mcp_state(
            None,
            vec![
                Arc::new(NamedTool("mcp__srv__z")),
                Arc::new(NamedTool("mcp__srv__a")),
            ],
            Vec::new(),
            0,
            true,
            bricks_tools::deferred::DEFAULT_MCP_DEFER_THRESHOLD_BYTES,
        ));
        agent.refresh_lent_tools();

        let names = |a: &Agent| -> Vec<String> {
            a.tool_list()
                .into_iter()
                .map(|t| t.name().to_string())
                .collect()
        };
        assert_eq!(
            names(&agent),
            vec![
                "ZebraOwn",
                "AlphaOwn",
                "ReadSessionHistory",
                "mcp__srv__a",
                "mcp__srv__z",
                "LentA",
                "LentZ",
            ]
        );
        // Simulate compaction snapshot so ReadSessionHistory is offered too, and verify tool_definitions preserves exact order.
        agent.snapshots.lock().push(CompactionSnapshot {
            number: 1,
            messages: Vec::new(),
            memory_key: None,
        });
        let defs: Vec<String> = runner::tool_definitions(&agent)
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(defs, names(&agent));
    }

    #[test]
    fn mcp_tools_below_and_above_defer_threshold() {
        struct SchemaMcpTool {
            name: &'static str,
            desc: &'static str,
            marker: &'static str,
        }
        #[async_trait::async_trait]
        impl Tool for SchemaMcpTool {
            fn name(&self) -> &str {
                self.name
            }
            fn description(&self) -> &str {
                self.desc
            }
            fn category(&self) -> bricks_tools::ToolCategory {
                bricks_tools::ToolCategory::Mcp
            }
            fn input_schema(&self) -> serde_json::Value {
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "payload": { "type": "string", "description": self.marker }
                    }
                })
            }
            async fn execute(
                &self,
                _input: serde_json::Value,
                _ctx: &bricks_tools::ToolContext,
            ) -> bricks_tools::ToolResult {
                bricks_tools::ToolResult::success("ok")
            }
        }

        let make_tools = || -> Vec<Arc<dyn Tool>> {
            vec![
                Arc::new(SchemaMcpTool {
                    name: "mcp__linear__create_issue",
                    desc: "Create issue",
                    marker: "DEFER_MARKER_ONE",
                }),
                Arc::new(SchemaMcpTool {
                    name: "mcp__github__list_prs",
                    desc: "List PRs",
                    marker: "DEFER_MARKER_TWO",
                }),
            ]
        };

        let tools = make_tools();
        let total_bytes = bricks_tools::deferred::mcp_tools_schema_bytes(&tools);

        // Below (or equal to) threshold: raw mcp__* defs sent, no DeferredTools.
        let agent_raw = Agent::builder()
            .provider(StubProvider)
            .mcp_defer_threshold_bytes(total_bytes)
            .build()
            .unwrap();
        let _ = agent_raw.mcp.set(init_mcp_state(
            None,
            make_tools(),
            Vec::new(),
            0,
            true,
            agent_raw.mcp_defer_threshold_bytes,
        ));
        assert!(!agent_raw.is_mcp_deferred());
        let raw_names = runner::offered_tool_names(&agent_raw);
        assert!(raw_names.contains(&"mcp__linear__create_issue".to_string()));
        assert!(raw_names.contains(&"mcp__github__list_prs".to_string()));
        assert!(!raw_names.contains(&bricks_tools::deferred::DEFERRED_TOOLS_NAME.to_string()));

        // Above threshold: only DeferredTools sent (with names, no schemas), frozen.
        let agent_def = Agent::builder()
            .provider(StubProvider)
            .mcp_defer_threshold_bytes(total_bytes.saturating_sub(1))
            .build()
            .unwrap();
        let _ = agent_def.mcp.set(init_mcp_state(
            None,
            make_tools(),
            Vec::new(),
            0,
            true,
            agent_def.mcp_defer_threshold_bytes,
        ));
        assert!(agent_def.is_mcp_deferred());
        let defs = runner::tool_definitions(&agent_def);
        let def_names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert!(!def_names.contains(&"mcp__linear__create_issue"));
        assert!(!def_names.contains(&"mcp__github__list_prs"));
        assert!(def_names.contains(&bricks_tools::deferred::DEFERRED_TOOLS_NAME));

        let offered = runner::offered_tool_names(&agent_def);
        assert!(!offered.contains(&"mcp__linear__create_issue".to_string()));
        assert!(offered.contains(&bricks_tools::deferred::DEFERRED_TOOLS_NAME.to_string()));

        let facade = defs
            .iter()
            .find(|d| d.name == bricks_tools::deferred::DEFERRED_TOOLS_NAME)
            .unwrap();
        assert!(facade.description.contains("mcp__github__list_prs"));
        assert!(facade.description.contains("mcp__linear__create_issue"));
        assert!(!facade.description.contains("DEFER_MARKER_ONE"));
        assert!(!facade.description.contains("DEFER_MARKER_TWO"));

        // Clearing McpState.tools later does not flip deferred or alter DeferredTools description.
        let desc_before = facade.description.clone();
        agent_def.mcp.get().unwrap().tools.write().clear();
        assert!(agent_def.is_mcp_deferred());
        let facade_after = runner::tool_definitions(&agent_def)
            .into_iter()
            .find(|d| d.name == bricks_tools::deferred::DEFERRED_TOOLS_NAME)
            .unwrap();
        assert_eq!(facade_after.description, desc_before);
    }

    #[cfg(feature = "code-mode")]
    #[tokio::test]
    async fn code_mode_auto_registers_and_reads_in_parallel_without_polluting_read_state() {
        struct SequenceProvider {
            responses: parking_lot::Mutex<std::collections::VecDeque<Vec<StreamPart>>>,
        }

        impl SequenceProvider {
            fn new(turns: Vec<Vec<StreamPart>>) -> Self {
                Self {
                    responses: parking_lot::Mutex::new(turns.into()),
                }
            }
        }

        #[async_trait::async_trait]
        impl Provider for SequenceProvider {
            fn name(&self) -> &str {
                "sequence"
            }
            fn context_window(&self, _model: &str) -> u64 {
                100_000
            }
            async fn complete(
                &self,
                _request: CompletionRequest,
            ) -> bricks_types::Result<CompletionStream> {
                let parts = self
                    .responses
                    .lock()
                    .pop_front()
                    .expect("unexpected extra model turn");
                let (tx, rx) = tokio::sync::mpsc::channel(32);
                tokio::spawn(async move {
                    for part in parts {
                        let _ = tx.send(part).await;
                    }
                });
                Ok(CompletionStream::new(rx))
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let file_a = tmp.path().join("a.json");
        let file_b = tmp.path().join("b.json");
        std::fs::write(&file_a, r#"{"count":12}"#).unwrap();
        std::fs::write(&file_b, r#"{"count":30}"#).unwrap();

        let code = format!(
            r#"
            const [a, b] = await Promise.all([
                tools.Read({{ file_path: {:?} }}),
                tools.Read({{ file_path: {:?} }}),
            ]);
            const parse = (raw) => {{
                const stripped = raw
                    .split("\n")
                    .map((line) => line.replace(/^\s*\d+\s*\|\s*/, ""))
                    .join("\n");
                return JSON.parse(stripped);
            }};
            return {{ sum: parse(a).count + parse(b).count }};
            "#,
            file_a.to_string_lossy(),
            file_b.to_string_lossy(),
        );

        let provider = SequenceProvider::new(vec![
            vec![
                StreamPart::ToolCall {
                    id: "call_cm_1".into(),
                    tool_name: bricks_tools::code_mode::CODE_MODE_TOOL_NAME.into(),
                    input: serde_json::json!({ "code": code }),
                },
                StreamPart::StepFinish {
                    stop_reason: Some(StopReason::ToolUse),
                    usage: Some(Usage::default()),
                },
                StreamPart::Finish,
            ],
            vec![
                StreamPart::TextDelta {
                    id: "t1".into(),
                    delta: "done".into(),
                },
                StreamPart::StepFinish {
                    stop_reason: Some(StopReason::EndTurn),
                    usage: Some(Usage::default()),
                },
                StreamPart::Finish,
            ],
        ]);

        let agent = Agent::builder()
            .provider(provider)
            .working_dir(tmp.path())
            .tool(bricks_tools::file_read::FileReadTool)
            .build()
            .unwrap();

        let tool_names: Vec<String> = agent
            .tool_list()
            .into_iter()
            .map(|t| t.name().to_string())
            .collect();
        assert_eq!(
            tool_names,
            vec!["Read", "ReadSessionHistory", "CodeMode"],
            "CodeMode must be appended at the end after ReadSessionHistory"
        );
        assert!(
            runner::offered_tool_names(&agent).contains(&"CodeMode".to_string()),
            "CodeMode must be offered when Read is present"
        );

        let output = agent.run("Sum the counts").await.unwrap();
        assert_eq!(output.tool_calls.len(), 1);
        let record = &output.tool_calls[0];
        assert_eq!(record.name, "CodeMode");
        assert!(!record.is_error, "CodeMode failed: {}", record.result);
        assert!(
            record.result.lines().last() == Some(r#"{"sum":42}"#),
            "unexpected CodeMode output: {}",
            record.result
        );
        assert!(
            agent.read_file_state.recent_valid(10).is_empty(),
            "CodeMode Read calls must not populate agent.read_file_state"
        );
    }

    #[cfg(feature = "code-mode")]
    #[test]
    fn stub_agent_without_eligible_builtins_does_not_register_code_mode() {
        struct PlainTool;
        #[async_trait::async_trait]
        impl Tool for PlainTool {
            fn name(&self) -> &str {
                "Plain"
            }
            fn description(&self) -> &str {
                "plain"
            }
            fn input_schema(&self) -> serde_json::Value {
                serde_json::json!({ "type": "object" })
            }
            async fn execute(
                &self,
                _input: serde_json::Value,
                _ctx: &bricks_tools::ToolContext,
            ) -> bricks_tools::ToolResult {
                bricks_tools::ToolResult::success("ok")
            }
        }

        let agent = Agent::builder()
            .provider(StubProvider)
            .tool(PlainTool)
            .build()
            .unwrap();
        assert!(
            agent.tool_by_name("CodeMode").is_none(),
            "CodeMode must not be auto-registered without Read, CodeStats, or WebFetch"
        );

        // An agent explicitly given CodeMode with no eligible offered tools does not offer it.
        let explicit = Agent::builder()
            .provider(StubProvider)
            .tool(bricks_tools::code_mode::CodeModeTool::new())
            .build()
            .unwrap();
        assert!(
            !runner::offered_tool_names(&explicit).contains(&"CodeMode".to_string()),
            "CodeMode must not be offered when no allowed tool is offered"
        );
    }

    #[cfg(feature = "code-mode")]
    #[tokio::test]
    async fn code_mode_rejects_bash_and_web_search_inside_agent_loop() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct SequenceProvider {
            responses: parking_lot::Mutex<std::collections::VecDeque<Vec<StreamPart>>>,
        }

        impl SequenceProvider {
            fn new(turns: Vec<Vec<StreamPart>>) -> Self {
                Self {
                    responses: parking_lot::Mutex::new(turns.into()),
                }
            }
        }

        #[async_trait::async_trait]
        impl Provider for SequenceProvider {
            fn name(&self) -> &str {
                "sequence"
            }
            fn context_window(&self, _model: &str) -> u64 {
                100_000
            }
            async fn complete(
                &self,
                _request: CompletionRequest,
            ) -> bricks_types::Result<CompletionStream> {
                let parts = self
                    .responses
                    .lock()
                    .pop_front()
                    .expect("unexpected extra model turn");
                let (tx, rx) = tokio::sync::mpsc::channel(32);
                tokio::spawn(async move {
                    for part in parts {
                        let _ = tx.send(part).await;
                    }
                });
                Ok(CompletionStream::new(rx))
            }
        }

        struct CountingTool {
            name: &'static str,
            category: bricks_tools::ToolCategory,
            read_only: bool,
            calls: Arc<AtomicUsize>,
        }

        #[async_trait::async_trait]
        impl Tool for CountingTool {
            fn name(&self) -> &str {
                self.name
            }
            fn description(&self) -> &str {
                "counting tool"
            }
            fn input_schema(&self) -> serde_json::Value {
                serde_json::json!({ "type": "object" })
            }
            fn category(&self) -> bricks_tools::ToolCategory {
                self.category
            }
            fn is_read_only(
                &self,
                _input: &serde_json::Value,
                _ctx: &bricks_tools::ToolContext,
            ) -> bool {
                self.read_only
            }
            async fn execute(
                &self,
                _input: serde_json::Value,
                _ctx: &bricks_tools::ToolContext,
            ) -> bricks_tools::ToolResult {
                self.calls.fetch_add(1, Ordering::SeqCst);
                bricks_tools::ToolResult::success("ran")
            }
        }

        let bash_calls = Arc::new(AtomicUsize::new(0));
        let search_calls = Arc::new(AtomicUsize::new(0));

        let provider = SequenceProvider::new(vec![
            vec![
                StreamPart::ToolCall {
                    id: "call_bash".into(),
                    tool_name: "CodeMode".into(),
                    input: serde_json::json!({
                        "code": "return await tools.call('Bash', {});"
                    }),
                },
                StreamPart::ToolCall {
                    id: "call_search".into(),
                    tool_name: "CodeMode".into(),
                    input: serde_json::json!({
                        "code": "return await tools.call('WebSearch', {});"
                    }),
                },
                StreamPart::StepFinish {
                    stop_reason: Some(StopReason::ToolUse),
                    usage: Some(Usage::default()),
                },
                StreamPart::Finish,
            ],
            vec![
                StreamPart::TextDelta {
                    id: "t1".into(),
                    delta: "done".into(),
                },
                StreamPart::StepFinish {
                    stop_reason: Some(StopReason::EndTurn),
                    usage: Some(Usage::default()),
                },
                StreamPart::Finish,
            ],
        ]);

        let tmp = tempfile::tempdir().unwrap();
        let agent = Agent::builder()
            .provider(provider)
            .working_dir(tmp.path())
            .tool(bricks_tools::file_read::FileReadTool)
            .tool(CountingTool {
                name: "Bash",
                category: bricks_tools::ToolCategory::Shell,
                read_only: false,
                calls: Arc::clone(&bash_calls),
            })
            .tool(CountingTool {
                name: "WebSearch",
                category: bricks_tools::ToolCategory::Web,
                read_only: true,
                calls: Arc::clone(&search_calls),
            })
            .build()
            .unwrap();

        let output = agent.run("Try forbidden tools").await.unwrap();
        assert_eq!(output.tool_calls.len(), 2);
        let bash_res = output
            .tool_calls
            .iter()
            .find(|r| r.id == "call_bash")
            .unwrap();
        assert!(bash_res.is_error, "Bash must fail inside CodeMode");
        assert!(
            bash_res.result.contains("Bash"),
            "unexpected Bash error: {}",
            bash_res.result
        );

        let search_res = output
            .tool_calls
            .iter()
            .find(|r| r.id == "call_search")
            .unwrap();
        assert!(search_res.is_error, "WebSearch must fail inside CodeMode");
        assert!(
            search_res.result.contains("WebSearch"),
            "unexpected WebSearch error: {}",
            search_res.result
        );

        assert_eq!(bash_calls.load(Ordering::SeqCst), 0);
        assert_eq!(search_calls.load(Ordering::SeqCst), 0);
    }
}

#[cfg(test)]
mod termination_history_tests {
    use super::Termination;

    /// Results stored by an earlier version still load. A kind this version
    /// does not know is read as a historical, interrupted end, never as a
    /// success; the kinds it knows keep their fields.
    #[test]
    fn a_stored_termination_of_an_unknown_kind_is_still_read() {
        // Historical data: a stop written before 0.4.8.
        let t: Termination = serde_json::from_str(r#"{"kind":"max_turns","limit":50}"#).unwrap();
        assert_eq!(
            t,
            Termination::Historical {
                kind: "max_turns".into()
            }
        );
        assert!(!t.is_completed());
        assert!(t.describe().starts_with("interrupted"));
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            r#"{"kind":"max_turns"}"#
        );

        let done: Termination = serde_json::from_str(r#"{"kind":"completed"}"#).unwrap();
        assert!(done.is_completed());
        let cut: Termination =
            serde_json::from_str(r#"{"kind":"no_progress","repeats":5}"#).unwrap();
        assert_eq!(cut, Termination::NoProgress { repeats: 5 });
        assert_eq!(
            serde_json::to_string(&cut).unwrap(),
            r#"{"kind":"no_progress","repeats":5}"#
        );
        assert!(serde_json::from_str::<Termination>(r#"{"kind":"no_progress"}"#).is_err());
        assert!(serde_json::from_str::<Termination>(r#"{"limit":3}"#).is_err());
    }

    #[test]
    fn stream_permissions_reports_requires_stream() {
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        let controls = std::sync::Arc::new(crate::events::StreamControls::new(
            tokio_util::sync::CancellationToken::new(),
        ));
        let perms =
            crate::events::StreamPermissions::new(controls, tx, std::sync::Arc::new(|_| {}));
        assert!(bricks_tools::permissions::PermissionPolicy::requires_stream(&perms));
    }
}
