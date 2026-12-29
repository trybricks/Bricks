//! Agent events: the full event enum, AgentStream, and control messages.

use bricks_tools::permissions::{PermissionDecision, PermissionRequest};
use bricks_types::*;
use std::time::Duration;
use tokio::sync::mpsc;

use crate::AgentOutput;

// ─── Agent events ────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum AgentEvent {
    // Streaming content
    TextDelta(String),
    ThinkingDelta(String),
    /// A streaming response was interrupted mid-stream before any tool ran and
    /// is being retried from the start.
    StreamRetry {
        attempt: u32,
        max: u32,
        reason: String,
        delay_ms: u64,
    },

    // Tool lifecycle
    ToolInputStart {
        id: String,
        name: String,
    },
    ToolInputDelta {
        id: String,
        name: String,
        delta: String,
        bytes: usize,
    },
    ToolStart {
        name: String,
        id: String,
        input: serde_json::Value,
    },
    ToolEnd {
        name: String,
        id: String,
        result: String,
        is_error: bool,
        duration: Duration,
        /// RTK compression metrics for this tool output, when compression ran
        /// (None for error results, which are not compressed).
        compression: Option<bricks_compression::CompressionStats>,
        /// The tool ran. `false` for a call refused, denied or blocked before
        /// it ran (its result says why).
        executed: bool,
        /// How the call ended, as its report says.
        status: bricks_tools::tool_report::ToolStatus,
    },
    /// Progress of a long tool call (a shell command still running, a
    /// timeout being enforced).
    ToolProgress {
        name: String,
        message: String,
    },
    // Permission interaction
    PermissionRequired(PermissionRequest),

    // Turn lifecycle
    TurnStart {
        turn: u32,
    },
    /// A user steering message queued during the run was delivered into the
    /// conversation history at a turn boundary.
    MessageInjected {
        id: String,
        text: String,
    },
    /// The results of finished background jobs (or their check-ins) were
    /// delivered to the model, as the text it reads.
    BackgroundJobUpdate {
        text: String,
    },
    /// A sub-agent report or Messagent message was delivered to the model as a
    /// system note.
    AgentMessage {
        sender: String,
        recipients: Vec<String>,
        text: String,
        report: bool,
    },
    TurnComplete {
        turn: u32,
        stop_reason: StopReason,
        usage: Usage,
    },
    ModelRequestStart {
        turn: u32,
        message_count: usize,
        token_estimate: u64,
    },
    ModelResponseStart {
        turn: u32,
        model: String,
    },

    // Context management
    TokenWarning {
        pct_used: f64,
        state: WarningState,
    },
    CompactStart {
        reason: CompactReason,
        messages_before: usize,
    },
    CompactEnd {
        messages_after: usize,
        tokens_freed: u64,
    },
    /// Every compaction attempt ends with its outcome, applied or not.
    CompactionResult {
        reason: CompactReason,
        outcome: crate::compact::CompactionOutcome,
    },
    /// Occupation, window and totals after a response or a rewrite.
    ContextUpdate(crate::context::ContextStatus),

    // Session lifecycle
    SessionLoaded {
        session_id: String,
        message_count: usize,
    },
    SessionSaved {
        session_id: String,
    },
    /// TodoWrite's plan was written and adopted (`root_run_id`: the run of
    /// the tool call, when known).
    PlanUpdated {
        plan: bricks_tools::todo_write::PlanState,
        root_run_id: Option<String>,
    },
    /// UpdateFocus changed the live status summary (`root_run_id`: the run of
    /// the tool call, when known).
    FocusUpdated {
        focus: String,
        root_run_id: Option<String>,
    },

    // Cost tracking (realtime)
    CostUpdate {
        turn_cost: f64,
        cumulative_cost: f64,
        input_tokens: u64,
        output_tokens: u64,
    },

    // Agent coordination (multi-agent)
    SubAgentSpawned {
        agent_id: String,
        prompt: String,
    },
    SubAgentComplete {
        agent_id: String,
        result: AgentOutput,
    },

    // Hook activity
    HookFired {
        event: bricks_hooks::HookEvent,
        hook_name: String,
    },
    HookBlocked {
        event: bricks_hooks::HookEvent,
        hook_name: String,
        reason: String,
    },

    // Long-term memory
    /// What was recalled into this run's system prompt (zero items when
    /// nothing was relevant).
    MemoryRecalled {
        items: usize,
        tokens: u64,
        omitted: usize,
        /// Token budget the recall had.
        budget: usize,
    },
    /// The maintenance after the answer (extraction, embeddings) started.
    MemoryMaintenanceStarted,
    /// It ended: its report (possibly cancelled), or why it failed. The
    /// answer was delivered before and is not affected.
    MemoryMaintenanceFinished(std::result::Result<bricks_memory::MaintenanceReport, String>),

    // Approvals and changes
    /// A tool call waits for a decision (see `control::ApprovalBroker` / `control::BrokerApprover`).
    ApprovalRequested(crate::control::ApprovalRequest),
    /// The decision taken for it, and by whom.
    ApprovalResolved {
        approval_id: String,
        tool_call_id: String,
        decision: crate::control::Decision,
        by: crate::control::DecidedBy,
    },
    /// The model asks the person a question (`Ask`).
    QuestionAsked(crate::control::QuestionRequest),
    /// How it ended: an answer, or a skip and why.
    QuestionResolved {
        question_id: String,
        tool_call_id: String,
        outcome: crate::control::QuestionOutcome,
    },
    /// A tool call whose change was previewed succeeded: these files were
    /// written.
    EditApplied {
        tool_call_id: String,
        tool: String,
        files: Vec<bricks_tools::preview::FileChange>,
    },

    // Skills
    /// A skill's instructions are now in this agent's context (`origin`:
    /// `model`, `user`, `profile`, or `restored` with a session).
    /// `agent_id` is set when a sub-agent's event is forwarded.
    SkillActivated {
        agent_id: Option<String>,
        name: String,
        source: String,
        revision: String,
        origin: String,
    },
    /// A skill was not activated (refused, too large, failed), or an
    /// activation was suspended when a session was restored.
    SkillNotActivated {
        agent_id: Option<String>,
        name: String,
        reason: String,
    },

    // Terminal
    /// Lifecycle of a sub-agent started by this run (its own text is never
    /// part of this run's answer).
    SubAgent(crate::agents::SubAgentEvent),
    /// A background job of the session (started, output so far, finished).
    Job(bricks_tools::jobs::JobEvent),
    Status(String),
    Error(String),
    Complete(AgentOutput),
}

#[derive(Debug, Clone, Copy)]
pub enum WarningState {
    Normal,
    Warning,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactReason {
    /// The occupation crossed `compact_threshold` after a turn.
    ThresholdExceeded,
    ManualTrigger,
    /// The server refused a request for exceeding the context.
    ContextOverflow,
    /// The next request would manifestly not fit: compacted before sending.
    BudgetExceeded,
}

// ─── Agent stream ────────────────────────────────────────────────────────────

/// Returned by `agent.run_stream()`. Provides async iteration over events
/// and bidirectional control (permissions, cancellation, message injection).
pub struct AgentStream {
    rx: mpsc::Receiver<AgentEvent>,
    controls: std::sync::Arc<StreamControls>,
}

impl AgentStream {
    pub(crate) fn new(
        rx: mpsc::Receiver<AgentEvent>,
        controls: std::sync::Arc<StreamControls>,
    ) -> Self {
        Self { rx, controls }
    }

    /// Respond to a PermissionRequired event.
    pub fn respond_permission(&self, request_id: String, decision: PermissionDecision) {
        if let Some(reply) = self.controls.inner.lock().pending.remove(&request_id) {
            let _ = reply.send(decision);
        }
    }

    /// Send a cancellation signal.
    pub fn cancel(&self) {
        self.controls.cancel.cancel();
    }

    /// Queue a user message for the next model request, after pending tool results.
    /// Messages submitted after the run has finished are ignored.
    pub fn inject_message(&self, message: String) {
        let mut inner = self.controls.inner.lock();
        if !inner.finished && !message.trim().is_empty() {
            inner.messages.push(QueuedMessage {
                id: None,
                text: message,
                agent_message: None,
            });
        }
    }

    /// Receive the next event.
    pub async fn next(&mut self) -> Option<AgentEvent> {
        self.rx.recv().await
    }

    /// Collect all events and return the final output.
    pub async fn collect(mut self) -> bricks_types::Result<AgentOutput> {
        while let Some(event) = self.rx.recv().await {
            match event {
                AgentEvent::Complete(output) => return Ok(output),
                AgentEvent::Error(e) => return Err(BricksError::Other(anyhow::anyhow!(e))),
                _ => continue,
            }
        }
        Err(BricksError::Cancelled)
    }

    /// Collect only text deltas into a single string.
    pub async fn collect_text(mut self) -> bricks_types::Result<String> {
        let mut text = String::new();
        while let Some(event) = self.rx.recv().await {
            match event {
                AgentEvent::TextDelta(t) => text.push_str(&t),
                AgentEvent::Complete(_) => return Ok(text),
                AgentEvent::Error(e) => return Err(BricksError::Other(anyhow::anyhow!(e))),
                _ => continue,
            }
        }
        Ok(text)
    }
}

// Dropping the consumer must not leave tools awaiting permission forever.
impl Drop for AgentStream {
    fn drop(&mut self) {
        // A consumed final answer must not cancel subsequent memory maintenance.
        let mut inner = self.controls.inner.lock();
        if !inner.finished {
            self.controls.cancel.cancel();
        }
        inner.finished = true;
        inner.pending.clear();
    }
}

/// Why a message was not queued for a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InjectRefusal {
    /// Nothing but whitespace.
    Empty,
    /// Over [`MAX_INJECTED_BYTES`].
    TooLarge,
    /// [`MAX_PENDING_MESSAGES`] are already waiting.
    QueueFull,
    /// The run has ended: nothing would read it.
    Finished,
}

impl std::fmt::Display for InjectRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InjectRefusal::Empty => f.write_str("the message is empty"),
            InjectRefusal::TooLarge => {
                write!(
                    f,
                    "the message exceeds the maximum length ({MAX_INJECTED_BYTES} bytes)"
                )
            }
            InjectRefusal::QueueFull => {
                write!(
                    f,
                    "too many queued messages ({MAX_PENDING_MESSAGES} waiting already)"
                )
            }
            InjectRefusal::Finished => f.write_str("the run has already ended"),
        }
    }
}

/// Messages waiting for the next model request, at most.
pub const MAX_PENDING_MESSAGES: usize = 32;
/// One injected message, at most (UTF-8 bytes): leaves room for headers around
/// a full 16 KiB Messagent message.
pub const MAX_INJECTED_BYTES: usize = 16 * 1024 + 1024;

#[derive(Debug, Clone)]
pub(crate) struct QueuedMessage {
    pub(crate) id: Option<String>,
    pub(crate) text: String,
    /// Present for a sub-agent report or Messagent message (delivered as a
    /// `Role::System` note), paired with whether the UI already received it
    /// while `main` stayed stopped.
    pub(crate) agent_message: Option<(crate::agents::AgentMessage, bool)>,
}

#[derive(Default)]
struct ControlState {
    messages: Vec<QueuedMessage>,
    next_message_id: u64,
    pending: std::collections::HashMap<String, tokio::sync::oneshot::Sender<PermissionDecision>>,
    finished: bool,
}

pub(crate) struct StreamControls {
    inner: parking_lot::Mutex<ControlState>,
    cancel: tokio_util::sync::CancellationToken,
    notify: tokio::sync::Notify,
}

impl StreamControls {
    pub(crate) fn new(cancel: tokio_util::sync::CancellationToken) -> Self {
        Self {
            inner: Default::default(),
            cancel,
            notify: tokio::sync::Notify::new(),
        }
    }

    /// Queue a sub-agent report or Messagent message for the next model
    /// request, or say why not.
    pub(crate) fn try_inject_agent_message(
        &self,
        msg: crate::agents::AgentMessage,
        announced: bool,
    ) -> std::result::Result<(), InjectRefusal> {
        self.try_inject_inner(msg.text.clone(), false, Some((msg, announced)))
            .map(|_| ())
    }

    /// Queue a user steering message with a stable queue id so the UI can
    /// track, edit, or cancel it until the next turn boundary consumes it.
    pub(crate) fn try_inject_user(
        &self,
        message: String,
    ) -> std::result::Result<String, InjectRefusal> {
        self.try_inject_inner(message, true, None)
            .map(|id| id.expect("user steering message always gets an id"))
    }

    fn try_inject_inner(
        &self,
        message: String,
        assign_id: bool,
        agent_message: Option<(crate::agents::AgentMessage, bool)>,
    ) -> std::result::Result<Option<String>, InjectRefusal> {
        if message.trim().is_empty() {
            return Err(InjectRefusal::Empty);
        }
        if message.len() > MAX_INJECTED_BYTES {
            return Err(InjectRefusal::TooLarge);
        }
        let mut inner = self.inner.lock();
        if inner.finished || self.cancel.is_cancelled() {
            return Err(InjectRefusal::Finished);
        }
        if inner.messages.len() >= MAX_PENDING_MESSAGES {
            return Err(InjectRefusal::QueueFull);
        }
        let id = if assign_id {
            inner.next_message_id += 1;
            Some(format!("q-{}", inner.next_message_id))
        } else {
            None
        };
        inner.messages.push(QueuedMessage {
            id: id.clone(),
            text: message,
            agent_message,
        });
        self.notify.notify_waiters();
        Ok(id)
    }

    /// Remove a pending user steering message by id before it is drained.
    pub(crate) fn remove_queued(&self, id: &str) -> Option<String> {
        let mut inner = self.inner.lock();
        let pos = inner
            .messages
            .iter()
            .position(|m| m.id.as_deref() == Some(id))?;
        Some(inner.messages.remove(pos).text)
    }

    /// Messages accepted and not read yet.
    #[cfg(test)]
    pub(crate) fn pending_messages(&self) -> usize {
        self.inner.lock().messages.len()
    }

    pub(crate) fn drain_messages(&self) -> Vec<QueuedMessage> {
        std::mem::take(&mut self.inner.lock().messages)
    }

    pub(crate) fn has_pending_messages(&self) -> bool {
        !self.inner.lock().messages.is_empty()
    }

    pub(crate) fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.notify.notified()
    }

    pub(crate) fn finish_if_empty(&self) -> bool {
        let mut inner = self.inner.lock();
        if !inner.messages.is_empty() {
            return false;
        }
        inner.finished = true;
        true
    }

    pub(crate) fn finish(&self) {
        let mut inner = self.inner.lock();
        inner.finished = true;
        inner.pending.clear();
    }
}

/// A run-local binding, also inherited by sub-agents through ToolContext.
pub(crate) struct StreamPermissions {
    controls: std::sync::Arc<StreamControls>,
    tx: mpsc::Sender<AgentEvent>,
    emit: std::sync::Arc<dyn Fn(AgentEvent) + Send + Sync>,
}

impl StreamPermissions {
    pub(crate) fn new(
        controls: std::sync::Arc<StreamControls>,
        tx: mpsc::Sender<AgentEvent>,
        emit: std::sync::Arc<dyn Fn(AgentEvent) + Send + Sync>,
    ) -> Self {
        Self { controls, tx, emit }
    }
}

// Remove abandoned requests on cancellation or when a tool future is dropped.
struct PendingPermission<'a>(&'a StreamControls, String);
impl Drop for PendingPermission<'_> {
    fn drop(&mut self) {
        self.0.inner.lock().pending.remove(&self.1);
    }
}

#[async_trait::async_trait]
impl bricks_tools::permissions::PermissionPolicy for StreamPermissions {
    async fn check(&self, request: &PermissionRequest) -> PermissionDecision {
        let denied = || PermissionDecision::Deny("Permission stream closed or cancelled".into());
        let mut request = request.clone();
        // Tool call ids may be reused by children or during a stale-preview retry.
        request.id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut inner = self.controls.inner.lock();
            if inner.finished || self.controls.cancel.is_cancelled() {
                return denied();
            }
            inner.pending.insert(request.id.clone(), tx);
        }
        let _pending = PendingPermission(&self.controls, request.id.clone());
        let event = AgentEvent::PermissionRequired(request);
        tokio::select! {
            biased;
            _ = self.controls.cancel.cancelled() => return denied(),
            result = self.tx.send(event.clone()) => {
                if result.is_err() { return denied(); }
            }
        }
        (self.emit)(event);
        tokio::select! {
            biased;
            _ = self.controls.cancel.cancelled() => denied(),
            result = rx => result.unwrap_or_else(|_| denied()),
        }
    }

    fn requires_stream(&self) -> bool {
        true
    }
}
