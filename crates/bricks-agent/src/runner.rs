//! Agent runner: the core agentic loop.

use crate::compact;
use crate::context::{ContextBreakdown, ContextChars, ModelView, RequestView};
use crate::events::{AgentEvent, CompactReason};
use crate::{Agent, AgentOutput, ToolCallRecord, UserInput};
use bricks_hooks::{HookAction, HookContext, HookEvent};
use bricks_provider::{CompletionRequest, ProviderOptions};
use bricks_tools::{ToolContext, ToolResult};
use bricks_types::*;
use std::sync::Arc;
use tokio::sync::mpsc;

mod attempt;
mod context;
mod dispatch;
mod history;
mod skills;
mod stream;
mod tools;

/// Marker extension telling `runner` that non-daemon background jobs owned
/// by this agent should also complete inside the same single run before exiting.
#[derive(Clone, Copy, Debug)]
pub struct AwaitNonDaemonJobs;

/// Maximum number of concurrent-safe tool calls run in flight together.
pub(super) const MAX_CONCURRENT_TOOL_CALLS: usize = 8;

#[cfg(test)]
use context::{MIN_TOOL_RESULT_BUDGET, tool_result_budget};
use context::{
    MediaWeights, apply_tool_result_budget_protected, ensure_budget, microcompact_messages,
    model_view, raw_tool_result, run_compaction,
};
pub use context::{apply_tool_result_budget, apply_tool_result_budget_with};
pub(crate) use context::{compact_now, context_status, offered_tool_names, tool_definitions};
pub(crate) use history::{clear_context, load_session_history, revise_context, save_session};
use history::{inject_pending, inject_pending_controls, push_message, repair_interrupted};
use skills::{activate_user_skills, commit_skill_activation, is_skill_proposal};
#[cfg(test)]
use tools::MAX_TOOL_ERRORS_PER_TOOL;
use tools::{
    CallSlot, FinishedCall, UNPLACED, call_future, error_budget_note, interrupted_text,
    publish_call, tool_result_block, tool_result_with_media,
};

// ─── Retry jitter ────────────────────────────────────────────────────────────

/// Build a replacement placeholder for an evicted tool result, preserving any
/// `RawStore` reference when available.
fn eviction_placeholder(
    agent: &Agent,
    refs: &std::collections::HashMap<String, bricks_compression::RawRef>,
    raw: &[Message],
    id: &str,
    len: usize,
) -> String {
    let saved = refs.get(id).cloned().or_else(|| {
        raw_tool_result(raw, id).and_then(|text| {
            agent
                .compressor
                .raw_store()?
                .put(&format!("removed-{id}"), &text)
                .ok()
        })
    });
    match saved {
        Some(r) => format!(
            "[tool result removed from the active context to save space ({len} chars); full output: {}]",
            r.hint()
        ),
        None => format!(
            "[tool result removed from the active context to save space ({len} chars); it could not be saved — run the tool again if you need it]"
        ),
    }
}

/// Collect the `file_path` targets of `Read` tool uses whose IDs are in `tool_use_ids`.
fn read_paths_for_tool_use_ids(
    messages: &[Message],
    tool_use_ids: &[String],
    working_dir: &std::path::Path,
) -> Vec<std::path::PathBuf> {
    let ids: std::collections::HashSet<&str> = tool_use_ids.iter().map(String::as_str).collect();
    let mut paths = Vec::new();
    for msg in messages {
        if let MessageContent::Blocks(blocks) = &msg.content {
            for block in blocks {
                if let ContentBlock::ToolUse { id, name, input } = block
                    && name == "Read"
                    && ids.contains(id.as_str())
                    && let Some(file_path) = input.get("file_path").and_then(|v| v.as_str())
                {
                    paths.push(working_dir.join(file_path));
                }
            }
        }
    }
    paths
}

/// Append a per-turn context note (`<project_instructions>`, `<git_status_delta>`)
/// onto the latest user message so the system prompt prefix keeps its KV cache
/// and `Message::get_text()` keeps returning the user's primary text block.
fn append_user_context_note(agent: &Agent, note: String, reason: &'static str) {
    {
        let mut msgs = agent.messages.lock();
        if let Some(last) = msgs.last_mut().filter(|m| m.role == Role::User) {
            match &mut last.content {
                MessageContent::Text(existing) => {
                    let first = std::mem::take(existing);
                    last.content = MessageContent::Blocks(vec![
                        ContentBlock::Text { text: first },
                        ContentBlock::Text { text: note },
                    ]);
                }
                MessageContent::Blocks(blocks) => {
                    blocks.push(ContentBlock::Text { text: note });
                }
            }
        } else {
            msgs.push(Message::user(note));
        }
    }
    agent.context.lock().invalidate(reason);
}

/// Simple pseudo-random jitter for retry delays (no external crate needed).
pub(super) fn rand_jitter() -> u64 {
    use std::time::SystemTime;
    let seed = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos() as u64;
    seed ^ (seed >> 16) ^ (seed << 7)
}

// ─── Retry delay and notice ──────────────────────────────────────────────────

/// The local backoff of retry `retry` (1-based): 250 × 2^(retry−1) ms,
/// capped at 4000 ms, plus `jitter % max(base / 4, 1)` ms.
fn local_backoff(retry: u32, jitter: u64) -> std::time::Duration {
    let factor = 1u64
        .checked_shl(retry.saturating_sub(1))
        .unwrap_or(u64::MAX);
    let base = 250u64.saturating_mul(factor).min(4_000);
    std::time::Duration::from_millis(base + jitter % (base / 4).max(1))
}

/// The delay before retry `retry`: the server's `Retry-After` when present
/// (matching the server whether shorter or longer than local backoff), or the
/// aggressive local backoff otherwise. Computed once per retry; the wait, the
/// notice and the log all use it.
pub(crate) fn retry_delay(
    retry: u32,
    jitter: u64,
    server: Option<std::time::Duration>,
) -> std::time::Duration {
    server.unwrap_or_else(|| local_backoff(retry, jitter))
}

/// What kind of transient failure this is, for people: "Rate limited" only
/// for HTTP 429; the status when there is one, none for a transport error.
/// Built from the status and the error class only — never from the error's
/// text, headers or body.
pub(crate) fn retry_label(e: &BricksError) -> String {
    match e.http_status() {
        Some(429) => "Rate limited (HTTP 429)".into(),
        Some(503) => "Service unavailable (HTTP 503)".into(),
        Some(529) => "Provider overloaded (HTTP 529)".into(),
        Some(504) => "Gateway timeout (HTTP 504)".into(),
        Some(s) => format!("Temporary provider error (HTTP {s})"),
        None if e.is_timeout() => "Temporary connection error (timeout)".into(),
        None => "Temporary connection error".into(),
    }
}

/// The error of a retry the server's `Retry-After` rules out: the wait it
/// asks for is longer than the budget, so no retry is sent.
pub(crate) fn retry_budget_refusal(
    e: &BricksError,
    asked: std::time::Duration,
    budget: std::time::Duration,
) -> BricksError {
    BricksError::Provider(format!(
        "{} and the server asks to wait {} ms before retrying, more than [agent] \
         retry_after_max_wait_ms = {}: no retry was sent. Try again later.",
        retry_label(e),
        asked.as_millis(),
        budget.as_millis()
    ))
}

/// The one notice of a retry, sent on every existing channel.
pub(crate) fn retry_notice(
    e: &BricksError,
    retry: u32,
    max: u32,
    delay: std::time::Duration,
) -> String {
    format!(
        "{}. Retrying in {} ms... (retry {retry}/{max})",
        retry_label(e),
        delay.as_millis()
    )
}

/// The id the next run of the session agent takes as its root run id (set by
/// the controller before each run).
pub(crate) struct RootRunHint(pub String);

/// Run the agent without streaming (blocking until complete), then the
/// long-term memory's maintenance.
pub async fn run_agent(agent: &Agent, input: &UserInput) -> Result<AgentOutput> {
    // Nobody reads this stream (listeners use `on_event`, broadcast or
    // reporters): with its receiver gone, sends return at once instead of
    // blocking the run once a buffer fills.
    let (event_tx, event_rx) = mpsc::channel(1);
    drop(event_rx);

    let result = run_agent_streaming(agent, input, event_tx).await;
    let had_capture = agent.take_needs_memory_maintenance();

    match result {
        Ok(output) => {
            agent.emit(AgentEvent::Complete(output.clone()));
            let run_cancel = agent.run_cancellation();
            let maint_cancel = maintenance_cancel_token(&run_cancel);
            maintain_memory(agent, &maint_cancel, None).await;
            Ok(output)
        }
        Err(e) => {
            agent.emit(AgentEvent::Error(e.to_string()));
            if had_capture {
                let run_cancel = agent.run_cancellation();
                let maint_cancel = maintenance_cancel_token(&run_cancel);
                maintain_memory(agent, &maint_cancel, None).await;
            }
            Err(e)
        }
    }
}

/// One run: the agentic loop. A run that fails or is cancelled leaves a
/// history that can be continued — tool calls without results get one
/// saying they were interrupted — and the session is stored.
pub async fn run_agent_streaming(
    agent: &Agent,
    input: &UserInput,
    event_tx: mpsc::Sender<AgentEvent>,
) -> Result<AgentOutput> {
    let cancel = agent.begin_run();
    run_prepared(agent, input, event_tx, cancel).await
}

/// [`run_agent_streaming`] with a run token the caller already made current
/// (`Agent::begin_run`), so it can cancel the run from the first instant.
pub async fn run_prepared(
    agent: &Agent,
    input: &UserInput,
    event_tx: mpsc::Sender<AgentEvent>,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<AgentOutput> {
    run_prepared_controlled(
        agent,
        input,
        event_tx,
        cancel,
        None,
        Arc::clone(&agent.permission_policy),
    )
    .await
}

#[derive(Default)]
struct RunCaptureState {
    start_idx: usize,
    tool_calls: Vec<ToolCallRecord>,
    recorded: bool,
}

pub(crate) async fn run_prepared_controlled(
    agent: &Agent,
    input: &UserInput,
    event_tx: mpsc::Sender<AgentEvent>,
    cancel: tokio_util::sync::CancellationToken,
    controls: Option<Arc<crate::events::StreamControls>>,
    permissions: Arc<dyn bricks_tools::permissions::PermissionPolicy>,
) -> Result<AgentOutput> {
    let mut capture = RunCaptureState::default();
    let result = run_loop(
        agent,
        input,
        &event_tx,
        &cancel,
        controls.as_deref(),
        permissions,
        &mut capture,
    )
    .await;
    if let Some(s) = agent.skill_session() {
        s.ledger.lock().clear_pending();
    }
    if let Err(e) = &result {
        let why = if matches!(e, BricksError::Cancelled) {
            "cancelled by the user"
        } else {
            "interrupted by an error"
        };
        if let Some(controls) = controls.as_deref() {
            controls.finish();
        }
        repair_interrupted(agent, why);
        inject_pending_controls(agent, controls.as_deref(), Some(&event_tx)).await;
        if !capture.recorded
            && has_valid_run_progress(agent, capture.start_idx, &capture.tool_calls)
        {
            let partial_assistant = agent
                .messages
                .lock()
                .iter()
                .skip(capture.start_idx)
                .rev()
                .find(|m| m.role == Role::Assistant)
                .and_then(|m| m.get_text().map(str::to_string));
            capture_run_turns(
                agent,
                &input.text,
                partial_assistant.as_deref(),
                &capture.tool_calls,
                Some(&event_tx),
            )
            .await;
        }
        match save_session(agent).await {
            Ok(true) => {
                if let Some(session_id) = &agent.session_id {
                    send(
                        agent,
                        Some(&event_tx),
                        AgentEvent::SessionSaved {
                            session_id: session_id.clone(),
                        },
                    )
                    .await;
                }
            }
            Ok(false) => {}
            Err(err) => {
                send(
                    agent,
                    Some(&event_tx),
                    AgentEvent::Status(format!("The session could not be saved: {err}")),
                )
                .await;
            }
        }
    }
    result
}

/// Returns a cancellation token for post-run memory maintenance: links to
/// `run_cancel` when the run completed normally, or creates a fresh
/// timeout-bounded token if the run was already cancelled after valid progress.
pub(crate) fn maintenance_cancel_token(
    run_cancel: &tokio_util::sync::CancellationToken,
) -> tokio_util::sync::CancellationToken {
    if !run_cancel.is_cancelled() {
        return run_cancel.child_token();
    }
    let token = tokio_util::sync::CancellationToken::new();
    let timer_token = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(15)).await;
        timer_token.cancel();
    });
    token
}

fn compact_snippet(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    let mut count = 0usize;
    for ch in text.trim().chars() {
        let ch = if ch.is_whitespace() { ' ' } else { ch };
        if ch == ' ' && prev_space {
            continue;
        }
        prev_space = ch == ' ';
        if count >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

fn memory_recall_budget(agent: &Agent) -> usize {
    (agent.memory_recall_tokens as u64)
        .min(context_status(agent).input_limit / 10)
        .max(1) as usize
}

async fn emit_recalled_snapshot(
    agent: &Agent,
    recalled: Option<bricks_memory::RecalledContext>,
    budget: usize,
    event_tx: Option<&mpsc::Sender<AgentEvent>>,
    notes: &mut Vec<String>,
    set_initial_recalled: bool,
) {
    match recalled {
        Some(r) if r.items == 0 => {
            notes.extend(r.warnings);
            send(
                agent,
                event_tx,
                AgentEvent::MemoryRecalled {
                    items: 0,
                    tokens: 0,
                    omitted: 0,
                    budget,
                },
            )
            .await;
        }
        Some(r) => {
            notes.extend(r.warnings);
            send(
                agent,
                event_tx,
                AgentEvent::MemoryRecalled {
                    items: r.items,
                    tokens: r.tokens,
                    omitted: r.omitted,
                    budget,
                },
            )
            .await;
            if set_initial_recalled {
                *agent.recalled.lock() = Some(r.text);
            }
        }
        None => {
            send(
                agent,
                event_tx,
                AgentEvent::MemoryRecalled {
                    items: 0,
                    tokens: 0,
                    omitted: 0,
                    budget,
                },
            )
            .await;
        }
    }
}

pub(crate) async fn recall_memory_for_run(
    agent: &Agent,
    event_tx: Option<&mpsc::Sender<AgentEvent>>,
    notes: &mut Vec<String>,
) {
    if agent.memory_access == crate::agents::MemoryAccess::Off {
        *agent.recalled.lock() = None;
        agent.memory_files.lock().mark_compacted();
        return;
    }
    let Some(ltm) = agent.long_term_memory() else {
        *agent.recalled.lock() = None;
        agent.memory_files.lock().mark_compacted();
        return;
    };
    if !agent.memory_files.lock().needs_full() {
        agent.memory_files.lock().mark_stale();
        return;
    }
    *agent.recalled.lock() = None;
    let budget = memory_recall_budget(agent);
    match ltm.snapshot(budget).await {
        Ok(snap) => {
            agent.memory_files.lock().record_snapshot(&snap);
            emit_recalled_snapshot(agent, snap.recalled, budget, event_tx, notes, true).await;
        }
        Err(e) => notes.push(format!("long-term memory unavailable for this run: {e}")),
    }
}

pub(crate) async fn refresh_memory_after_compaction(
    agent: &Agent,
    event_tx: Option<&mpsc::Sender<AgentEvent>>,
) {
    if agent.memory_access == crate::agents::MemoryAccess::Off || agent.long_term_memory().is_none()
    {
        return;
    }
    agent.memory_files.lock().mark_compacted();
    let mut notes = Vec::new();
    recall_memory_for_run(agent, event_tx, &mut notes).await;
    for note in notes {
        send(
            agent,
            event_tx,
            AgentEvent::Status(format!("Configuration: {note}")),
        )
        .await;
    }
}

pub(crate) fn sync_plan_reinject(agent: &Agent) {
    if !agent.take_plan_needs_reinject() {
        return;
    }
    let Some(plan_svc) = agent.plan() else {
        return;
    };
    let has_todowrite = agent.tool_list().iter().any(|t| t.name() == "TodoWrite");
    if !has_todowrite {
        return;
    }
    let plan = plan_svc.current();
    if plan.revision == 0 || plan.todos.is_empty() {
        return;
    }
    let text = crate::system_prompt::render_plan_block(&plan)
        .trim_start()
        .to_string();
    {
        let mut msgs = agent.messages.lock();
        if msgs
            .iter()
            .rev()
            .find(|m| crate::compact::is_plan_block_message(m))
            .is_some_and(|m| m.get_text() == Some(text.as_str()))
        {
            return;
        }
        msgs.push(Message::system(text));
    }
    agent
        .context
        .lock()
        .invalidate("plan state restored after resume or compaction");
}

async fn sync_memory_updates(agent: &Agent, event_tx: &mpsc::Sender<AgentEvent>) {
    if agent.memory_access == crate::agents::MemoryAccess::Off {
        return;
    }
    if !agent.memory_files.lock().is_dirty() {
        return;
    }
    let Some(ltm) = agent.long_term_memory() else {
        return;
    };
    let budget = memory_recall_budget(agent);
    match ltm.snapshot(budget).await {
        Ok(snap) => {
            let delta = agent.memory_files.lock().collect_delta(&snap);
            if let Some(update_text) = delta {
                agent.messages.lock().push(Message::system(update_text));
                agent.context.lock().invalidate("long-term memory updated");
                let mut notes = Vec::new();
                emit_recalled_snapshot(
                    agent,
                    snap.recalled,
                    budget,
                    Some(event_tx),
                    &mut notes,
                    false,
                )
                .await;
                for note in notes {
                    send(
                        agent,
                        Some(event_tx),
                        AgentEvent::Status(format!("Configuration: {note}")),
                    )
                    .await;
                }
            }
        }
        Err(e) => {
            agent.memory_files.lock().clear_stale();
            tracing::warn!("failed to refresh long-term memory snapshot: {e}");
        }
    }
}

fn summarize_tool_input(input: &serde_json::Value) -> String {
    if let Some(obj) = input.as_object() {
        for key in ["file_path", "path", "command", "query", "pattern", "url"] {
            if let Some(val) = obj.get(key).and_then(|v| v.as_str()) {
                return format!("{key}={}", compact_snippet(val, 72));
            }
        }
    }
    compact_snippet(&input.to_string(), 72)
}

/// Compact summary of qualifying tool calls so structured memory captures
/// `Origin::ToolOutput` facts/decisions without inflating store size.
pub(crate) fn summarize_tool_outputs(tool_calls: &[ToolCallRecord]) -> Option<String> {
    if tool_calls.is_empty() {
        return None;
    }
    let total = tool_calls.len();
    let start = total.saturating_sub(8);
    let mut lines = Vec::new();
    lines.push(format!("Tool execution summary ({total} calls):"));
    let mut len = lines[0].len();
    for tc in &tool_calls[start..] {
        let arg = summarize_tool_input(&tc.input);
        let status = if tc.is_error { "error" } else { "ok" };
        let out = compact_snippet(&tc.result, 140);
        let line = if arg.is_empty() {
            format!("- {} [{status}]: {out}", tc.name)
        } else {
            format!("- {}({arg}) [{status}]: {out}", tc.name)
        };
        if len + line.len() + 1 > 1500 && lines.len() > 1 {
            break;
        }
        len += line.len() + 1;
        lines.push(line);
    }
    Some(lines.join("\n"))
}

fn has_valid_run_progress(agent: &Agent, start_idx: usize, tool_calls: &[ToolCallRecord]) -> bool {
    if !tool_calls.is_empty() {
        return true;
    }
    agent
        .messages
        .lock()
        .iter()
        .skip(start_idx)
        .any(|m| m.role == Role::Assistant && m.get_text().is_some_and(|t| !t.trim().is_empty()))
}

async fn capture_run_turns(
    agent: &Agent,
    prompt: &str,
    assistant_text: Option<&str>,
    tool_calls: &[ToolCallRecord],
    event_tx: Option<&mpsc::Sender<AgentEvent>>,
) {
    if !agent.capture_memory {
        return;
    }
    let Some(ltm) = agent.long_term_memory() else {
        return;
    };
    let now = chrono::Utc::now().timestamp_millis();
    let mut turns = Vec::new();
    if !prompt.trim().is_empty() {
        turns.push(bricks_memory::MemoryTurn {
            role: "user".into(),
            content: prompt.to_string(),
            at: Some(now),
        });
    }
    if let Some(tool_summary) = summarize_tool_outputs(tool_calls) {
        turns.push(bricks_memory::MemoryTurn {
            role: "tool".into(),
            content: tool_summary,
            at: Some(now),
        });
    }
    if let Some(text) = assistant_text.filter(|t| !t.trim().is_empty()) {
        turns.push(bricks_memory::MemoryTurn {
            role: "assistant".into(),
            content: text.to_string(),
            at: Some(now),
        });
    }
    if turns.is_empty() {
        return;
    }
    match ltm.record_turns(agent.session_id.as_deref(), &turns).await {
        Ok(()) => agent.mark_needs_memory_maintenance(),
        Err(e) => {
            send(
                agent,
                event_tx,
                AgentEvent::Status(format!("Long-term memory not updated: {e}")),
            )
            .await;
        }
    }
}

/// The long-term memory's maintenance after a run, reported as its own
/// phase: started, then finished (completed, cancelled or failed). The
/// answer was already delivered; a failure here never changes it.
pub(crate) async fn maintain_memory(
    agent: &Agent,
    cancel: &tokio_util::sync::CancellationToken,
    tx: Option<&mpsc::Sender<AgentEvent>>,
) {
    let Some(ltm) = agent.long_term_memory() else {
        return;
    };
    send(agent, tx, AgentEvent::MemoryMaintenanceStarted).await;
    let result = ltm.maintain(cancel).await.map_err(|e| e.to_string());
    send(agent, tx, AgentEvent::MemoryMaintenanceFinished(result)).await;
}

/// The agentic loop of one run.
async fn run_loop(
    agent: &Agent,
    input: &UserInput,
    event_tx: &mpsc::Sender<AgentEvent>,
    cancel: &tokio_util::sync::CancellationToken,
    controls: Option<&crate::events::StreamControls>,
    permissions: Arc<dyn bricks_tools::permissions::PermissionPolicy>,
    capture: &mut RunCaptureState,
) -> Result<AgentOutput> {
    let prompt = input.text.as_str();
    // Nothing to do: refused before the session is loaded or a request sent.
    if crate::subagent::is_blank(prompt) && input.attachments.is_empty() {
        return Err(BricksError::InvalidInput(
            "the prompt is empty and has no attachment".into(),
        ));
    }
    let event_tx = event_tx.clone();
    // The long-term memory of this run, read once: recall, sub-agent access,
    // write guards, and capture below use it, whatever changes meanwhile.
    let long_term = agent.long_term_memory();
    agent
        .extensions
        .insert(crate::memory_files::RunLongTermMemory(long_term.clone()));
    agent.extensions.insert(agent.memory_write_guard());
    // Load session history (skip if messages were pre-populated via
    // with_messages), or announce the one restored when the session opened.
    let loaded = if agent.messages.lock().is_empty() {
        load_session_history(agent).await?
    } else {
        agent.restored_unannounced.lock().take()
    };
    if let (Some(count), Some(session_id)) = (loaded, &agent.session_id) {
        let _ = event_tx
            .send(AgentEvent::SessionLoaded {
                session_id: session_id.clone(),
                message_count: count,
            })
            .await;
        agent.emit(AgentEvent::SessionLoaded {
            session_id: session_id.clone(),
            message_count: count,
        });
        // The session's skills: checked against their sources before
        // anything of them is used again.
        for ev in agent.restore_skills() {
            send(agent, Some(&event_tx), ev).await;
        }
        agent.readd_missing_skills();
    }

    let mut notes = std::mem::take(&mut *agent.config_notes.lock());
    notes.extend(agent.connect_mcp().await);
    agent.refresh_lent_tools();
    // Long-term memory: snapshot the scoped markdown memory into `agent.recalled`
    // once (kept frozen in the top-level system prompt across turns).
    recall_memory_for_run(agent, Some(&event_tx), &mut notes).await;
    for note in notes {
        send(
            agent,
            Some(&event_tx),
            AgentEvent::Status(format!("Configuration: {note}")),
        )
        .await;
    }

    // Skills chosen by the person, before their request: all checked and
    // placed, or none and the request is not sent.
    activate_user_skills(agent, &input.skills, &event_tx, cancel).await?;

    if input.attachments.is_empty() {
        push_message(agent, Message::user(prompt));
    } else {
        // An attachment-only prompt carries no empty text block.
        let mut blocks = Vec::new();
        if !crate::subagent::is_blank(prompt) {
            blocks.push(ContentBlock::Text {
                text: prompt.to_string(),
            });
        }
        blocks.extend(input.attachments.iter().cloned());
        push_message(agent, Message::user_blocks(blocks));
    }
    let mut overflow_recoveries: u32 = 0;
    let mut stream_recoveries: u32 = 0;

    capture.start_idx = agent.messages.lock().len();
    let mut turn: u32 = 0;
    let mut last_stop_reason: StopReason;
    let mut _last_usage = Usage::default();
    // Continuations after an answer cut by the output-token limit (each one
    // is a turn of its own).
    let mut max_tokens_retries: u32 = 0;
    const MAX_TOKENS_RETRY_LIMIT: u32 = 3;
    // Why the loop stopped: every `break` sets it.
    let termination: crate::Termination;
    // Benchmark mode only (explicit, bounded): verification nudges.
    let mut benchmark_retries: u32 = 0;
    let mut completion_verified = false;
    let mut progress = ProgressTracker::default();

    // Runtime guards
    let mut tool_error_counts: std::collections::HashMap<String, u32> =
        std::collections::HashMap::new();

    // Build tool context
    // Progress of long tool calls (shell commands) reaches the event stream.
    // Weak: the agent's extensions outlive the run, the stream must not.
    {
        let sink = make_progress_sink(&event_tx, agent.emit_handle());
        agent.extensions.insert(sink);
    }
    // Sub-agents started by this run are cancelled with it.
    agent
        .extensions
        .insert(crate::subagent::RunCancellation(cancel.clone()));
    // Who this agent is, its model as of this run (a sub-agent inherits
    // it), and where its sub-agents report.
    {
        let current = agent.extensions.get::<crate::agents::AgentIdentity>();
        // The run's id as its starter knows it (the controller's run id), so
        // usage totals, sub-agents and records name the same run; a fresh one
        // otherwise.
        let run_id = agent
            .extensions
            .get::<RootRunHint>()
            .map(|h| h.0.clone())
            .unwrap_or_else(|| format!("run_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]));
        let identity = match current {
            Some(i) if i.parent_id.is_some() => (*i).clone(),
            Some(i) => crate::agents::AgentIdentity {
                agent_id: i.agent_id.clone(),
                parent_id: None,
                root_run_id: run_id,
            },
            None => crate::agents::AgentIdentity {
                agent_id: format!("main_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                parent_id: None,
                root_run_id: run_id,
            },
        };
        agent.extensions.insert(bricks_tools::jobs::JobOwner {
            agent_id: identity.agent_id.clone(),
            root_run_id: identity.root_run_id.clone(),
            workspace: agent.working_dir.clone(),
        });
        agent.extensions.insert(identity);
        agent.extensions.insert(crate::agents::ParentModel {
            selection: agent.model_label(),
            reasoning: agent.reasoning_profile(),
        });
        // In order, through one forwarder; listeners see them too. The
        // forwarder only holds a weak reference to this run's stream: it
        // never keeps the stream open after the run.
        let (sub_tx, mut sub_rx) = tokio::sync::mpsc::unbounded_channel::<AgentEvent>();
        let tx = event_tx.downgrade();
        let reporters_emit = agent.emit_handle();
        tokio::spawn(async move {
            while let Some(ev) = sub_rx.recv().await {
                reporters_emit(ev.clone());
                let Some(tx) = tx.upgrade() else { break };
                if tx.send(ev).await.is_err() {
                    break;
                }
            }
        });
        agent
            .extensions
            .insert(crate::agents::SubAgentSink(Arc::new(
                move |ev: AgentEvent| {
                    let _ = sub_tx.send(ev);
                },
            )));
    }
    agent
        .extensions
        .insert(crate::agents::spawn::LiveChildren::default());
    // So are code-understanding queries.
    agent
        .extensions
        .insert(bricks_tools::RunCancel(cancel.clone()));
    agent.extensions.insert(bricks_tools::VideoSupport(
        agent.provider().video_transport() != bricks_provider::VideoTransport::None,
    ));
    agent
        .extensions
        .insert(bricks_tools::web_runtime::NativeWebSearchHandle(Arc::new(
            crate::native_web_search::AgentNativeWebSearch::new(Arc::clone(&agent.selection)),
        )));
    agent.extensions.insert(Arc::clone(&agent.read_file_state));
    let tool_ctx = ToolContext {
        working_dir: agent.working_dir.clone(),
        // One shell session per agent (not per run): state persists across
        // turns and `reply` calls; sub-agents have their own.
        session_id: agent.shell_session_id.clone(),
        permissions: Arc::clone(&permissions),
        cost_tracker: Arc::clone(&agent.cost_tracker),
        mcp_manager: agent.mcp_manager(),
        extensions: agent.extensions.clone(),
    };

    // Agentic loop
    loop {
        // No limit on the number of turns: the run goes on while the model
        // asks to (tool results to read, a continuation) and stops by the
        // engine's other rules — a final answer, a cancellation, a definitive
        // error, no progress, a refusal, an empty or truncated answer. The
        // counter is statistics only: it saturates, it never stops a run.
        turn = turn.saturating_add(1);

        // Check cancellation
        if cancel.is_cancelled() {
            return Err(BricksError::Cancelled);
        }
        // A server that changed its tools is re-read: this turn offers them.
        agent.refresh_mcp_tools().await;

        let _ = event_tx.send(AgentEvent::TurnStart { turn }).await;
        agent.emit(AgentEvent::TurnStart { turn });

        // Skills removed, installed again or changed since they were
        // activated: withdrawn before anything is sent (a tool call in
        // progress already ended: this is between two requests).
        for ev in agent.reconcile_skills() {
            send(agent, Some(&event_tx), ev).await;
        }

        // Apply tool-result pruning before sending: an explicit
        // `tool_result_budget(Some(..))` keeps its strict char cap, while
        // default runs use KV-cache-friendly late microcompaction.
        let policy = agent.context.lock().policy().clone();
        let media_weights = MediaWeights::from_policy(&policy);
        let (removed, evicted_paths) = if let Some(explicit_budget) = agent.tool_result_budget {
            let mut msgs = agent.messages.lock();
            let refs = agent.raw_refs.lock();
            let raw = agent.raw_history.lock();
            let protected = agent.active_skill_markers();
            let mut evicted_ids: Vec<String> = Vec::new();
            let removed = apply_tool_result_budget_protected(
                &mut msgs,
                explicit_budget,
                media_weights,
                &protected,
                |id, len| {
                    evicted_ids.push(id.to_string());
                    eviction_placeholder(agent, &refs, &raw, id, len)
                },
            );
            let evicted_paths = if removed && !evicted_ids.is_empty() {
                read_paths_for_tool_use_ids(&msgs, &evicted_ids, &agent.working_dir)
            } else {
                Vec::new()
            };
            (removed, evicted_paths)
        } else {
            let model = model_view(agent);
            let status = context_status(agent);
            let (est, idle_prune_due) = {
                let ctx = agent.context.lock();
                (ctx.estimator(&model), ctx.is_idle_prune_due())
            };
            let mut msgs = agent.messages.lock();
            let refs = agent.raw_refs.lock();
            let raw = agent.raw_history.lock();
            let protected = agent.active_skill_markers();
            let outcome = microcompact_messages(
                &mut msgs,
                &status,
                &policy,
                &est,
                media_weights,
                &protected,
                idle_prune_due,
                |id, len| eviction_placeholder(agent, &refs, &raw, id, len),
            );
            let evicted_paths = if outcome.changed && !outcome.evicted_ids.is_empty() {
                read_paths_for_tool_use_ids(&msgs, &outcome.evicted_ids, &agent.working_dir)
            } else {
                Vec::new()
            };
            (outcome.changed, evicted_paths)
        };
        if removed {
            agent.read_file_state.invalidate_paths(&evicted_paths);
            agent
                .context
                .lock()
                .invalidate("old tool results were removed from the active context");
        }

        // Inject only between complete rounds, never between tool uses and results.
        inject_pending(agent, controls, Some(&event_tx)).await;

        if turn == 1 {
            agent.request_started();
        }
        let has_prompt_options = agent.prompt_options.is_some();
        let custom_replace = agent
            .prompt_options
            .as_ref()
            .is_some_and(|o| o.replace_system_prompt && o.custom_system_prompt.is_some());
        if !custom_replace {
            if agent.instruction_files.lock().is_dirty() {
                match agent.instruction_files.lock().collect(&agent.working_dir) {
                    crate::instruction_files::InstructionUpdate::Full(text)
                    | crate::instruction_files::InstructionUpdate::Delta(text) => {
                        append_user_context_note(agent, text, "project instruction files updated");
                    }
                    crate::instruction_files::InstructionUpdate::Unchanged => {}
                }
            }
            if has_prompt_options
                && let Some(git_delta) = agent.request_env.git_delta(&agent.working_dir).await
            {
                append_user_context_note(agent, git_delta, "git status changed");
            }
        }
        sync_memory_updates(agent, &event_tx).await;
        sync_plan_reinject(agent);

        // Fire PreModelTurn hooks before assembling the request
        let pre_hook_ctx = HookContext {
            event: HookEvent::PreModelTurn,
            tool_name: None,
            tool_input: None,
            tool_result: None,
            tool_is_error: None,
            turn,
            cumulative_cost_usd: agent.cumulative_usage.lock().cost_usd.unwrap_or(0.0),
            message_count: agent.messages.lock().len(),
        };
        let (pre_injected_msgs, turn_adjustment) =
            bricks_hooks::run_pre_model_turn_hooks(&agent.hooks, &pre_hook_ctx).await;
        if !pre_injected_msgs.is_empty() {
            for msg in pre_injected_msgs {
                push_message(agent, msg);
            }
            agent
                .context
                .lock()
                .invalidate("pre-model-turn hook injected message(s)");
        }

        // Build completion request
        let messages = agent.messages.lock().clone();
        let mut tool_defs = tool_definitions(agent);
        if let Some(active) = &turn_adjustment.active_tools {
            tool_defs.retain(|d| active.iter().any(|name| name == &d.name));
        }

        // The provider is bound to one configured model and ignores this
        // string; it is only a label for events and metadata.
        // Read once per turn: a model change applies from the next turn.
        // One snapshot for this request: provider, label and profile go
        // together; a change made meanwhile applies to the next request.
        let selection = agent.selection();
        let provider = selection.provider.clone();
        let model = selection.model_label();

        let mut options = ProviderOptions::default();
        if let Some(profile) = selection.reasoning.clone() {
            options.set(bricks_provider::REASONING_PROFILE_OPTION, &profile);
        }
        if let Some(conversation) = conversation_id(agent) {
            options.set(bricks_provider::SESSION_ID_OPTION, &conversation);
        }

        // The system of this request: guidance for the tools it announces,
        // its own date, environment, git state, and model, built before
        // the budget measures it.
        let announced: Vec<String> = tool_defs.iter().map(|d| d.name.clone()).collect();
        let mut system_with_nudge = agent.request_system(&announced, &selection, &options).await;
        if let Some(extra) = turn_adjustment
            .extra_instructions
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let sanitized = extra.replace(SYSTEM_PROMPT_DYNAMIC_BOUNDARY, "");
            system_with_nudge = Some(match system_with_nudge {
                Some(existing) if !existing.is_empty() => format!("{existing}\n\n{sanitized}"),
                _ => sanitized,
            });
        }

        // F-04: last line of defence. Compaction is the known way to sever a
        // tool_use/tool_result pair, but anything that rewrites history can do
        // it, and the provider's answer is always a 400 that the retry loop
        // cannot rescue. Report it here, naming the ids, so the cause is in the
        // log next to the request that carried it rather than inferred later
        // from an opaque provider error.
        let orphaned = compact::find_orphaned_tool_results(&messages);
        if !orphaned.is_empty() {
            tracing::error!(
                orphaned_tool_use_ids = ?orphaned,
                message_count = messages.len(),
                "request carries tool_result blocks with no matching tool_use; \
                 the provider will reject this with a 400"
            );
        }
        // §10.5 #3, the mirror rule: an assistant tool_use with no tool_result
        // anywhere in the request is the same unretryable 400 from the other
        // direction. Every request this loop builds ends with a user message,
        // so nothing is legitimately unanswered here.
        let unanswered = compact::find_unanswered_tool_uses(&messages);
        if !unanswered.is_empty() {
            tracing::error!(
                unanswered_tool_use_ids = ?unanswered,
                message_count = messages.len(),
                "request carries tool_use blocks with no matching tool_result; \
                 the provider will reject this with a 400"
            );
        }

        let mut request = CompletionRequest {
            model: model.clone(),
            messages: messages.clone(),
            system: system_with_nudge,
            tools: tool_defs,
            max_tokens: agent.output_limit_for(&*provider),
            temperature: agent.temperature,
            stop_sequences: Vec::new(),
            tool_choice: turn_adjustment.tool_choice.clone(),
            output_schema: None,
            trace: Some(bricks_provider::trace::WireTraceCapture {
                turn,
                buffer: Arc::clone(&agent.wire_traces),
            }),
            options,
            output_modalities: Vec::new(),
        };

        let status = ensure_budget(agent, &mut request, &event_tx, cancel).await?;
        let tool_choice_none = request.effective_tool_choice() == Some(ToolChoice::None);
        record_breakdown(agent, &request, turn);
        // The context this request describes: its usage measures it only if
        // nothing (a switch, a rewrite) changed it before the response.
        let mut sent_version = agent.context.lock().version();
        let _ = event_tx
            .send(AgentEvent::ModelRequestStart {
                turn,
                message_count: request.messages.len(),
                token_estimate: status.context_used.tokens,
            })
            .await;

        let (response, (mut early, mut early_done, early_ids)) = match attempt::run_turn_attempt(
            agent,
            &provider,
            &model,
            &mut request,
            turn,
            &mut sent_version,
            &mut overflow_recoveries,
            &mut stream_recoveries,
            &event_tx,
            &tool_ctx,
            &permissions,
            cancel,
        )
        .await?
        {
            attempt::AttemptOutcome::Response { response, early } => (*response, early),
            attempt::AttemptOutcome::CompactRedo => {
                turn = turn.saturating_sub(1);
                continue;
            }
        };
        last_stop_reason = response.stop_reason.clone();
        _last_usage = response.usage.clone();

        // Update cumulative usage
        agent.cumulative_usage.lock().merge(&response.usage);
        agent.cost_tracker.add(&response.usage);
        record_run_usage(agent, &response.usage);

        // Emit cost update
        let cumulative = agent.cumulative_usage.lock().clone();
        let _ = event_tx
            .send(AgentEvent::CostUpdate {
                turn_cost: response.usage.cost_usd.unwrap_or(0.0),
                cumulative_cost: cumulative.cost_usd.unwrap_or(0.0),
                input_tokens: cumulative.input_tokens,
                output_tokens: cumulative.output_tokens,
            })
            .await;
        agent.emit(AgentEvent::CostUpdate {
            turn_cost: response.usage.cost_usd.unwrap_or(0.0),
            cumulative_cost: cumulative.cost_usd.unwrap_or(0.0),
            input_tokens: cumulative.input_tokens,
            output_tokens: cumulative.output_tokens,
        });

        // Add assistant message to history, and record what the usage
        // measured: the request just executed, with this model.
        let assistant_index = request.messages.len();
        push_message(agent, response.message.clone());
        // Recorded against the selection the request was sent with.
        let sent_model = ModelView::of(provider.as_ref(), &model);
        let status = {
            let mut ctx = agent.context.lock();
            let view = RequestView::of(&request);
            ctx.record_response_sent(
                &sent_model,
                &view,
                &response.usage,
                Some((assistant_index, &response.message)),
                sent_version,
            );
            let msgs = agent.messages.lock().clone();
            let next = RequestView {
                messages: &msgs,
                ..RequestView::of(&request)
            };
            ctx.status(&model_view(agent), &next)
        };
        send(agent, Some(&event_tx), AgentEvent::ContextUpdate(status)).await;

        // Fire PostModelTurn hooks
        let hook_ctx = HookContext {
            event: HookEvent::PostModelTurn,
            tool_name: None,
            tool_input: None,
            tool_result: None,
            tool_is_error: None,
            turn,
            cumulative_cost_usd: cumulative.cost_usd.unwrap_or(0.0),
            message_count: agent.messages.lock().len(),
        };
        let hook_action = bricks_hooks::run_hooks(&agent.hooks, &hook_ctx).await;
        if let HookAction::Block(reason) = hook_action {
            return Err(BricksError::Provider(format!(
                "Blocked by hook: {}",
                reason
            )));
        }

        // Fire TurnsElapsed every `turns_elapsed_cadence` turns (default 10).
        // Callers can register a SkillNudgeHook here for agent-curated skill
        // creation without blocking the agent loop.
        if turn > 0 && turn.is_multiple_of(agent.turns_elapsed_cadence) {
            let cadence_ctx = HookContext {
                event: HookEvent::TurnsElapsed,
                tool_name: None,
                tool_input: None,
                tool_result: None,
                tool_is_error: None,
                turn,
                cumulative_cost_usd: cumulative.cost_usd.unwrap_or(0.0),
                message_count: agent.messages.lock().len(),
            };
            // Don't block on TurnsElapsed hooks — best-effort, fire and forget.
            let _ = bricks_hooks::run_hooks(&agent.hooks, &cadence_ctx).await;
        }

        let _ = event_tx
            .send(AgentEvent::TurnComplete {
                turn,
                stop_reason: response.stop_reason.clone(),
                usage: response.usage.clone(),
            })
            .await;
        agent.emit(AgentEvent::TurnComplete {
            turn,
            stop_reason: response.stop_reason.clone(),
            usage: response.usage.clone(),
        });

        // What the response asks for is decided by what it contains: its
        // tool calls are run whatever stop reason the provider gave, and a
        // "tool use" stop without any call is an answer, never an empty
        // round. Only an answer cut by the output-token limit is not run:
        // its calls may be cut mid-arguments.
        let tool_use_blocks: Vec<(String, String, serde_json::Value)> = response
            .message
            .content_blocks()
            .into_iter()
            .filter_map(|b| {
                if let ContentBlock::ToolUse { id, name, input } = b {
                    Some((id, name, input))
                } else {
                    None
                }
            })
            .collect();

        if response.stop_reason == StopReason::MaxTokens {
            max_tokens_retries += 1;
            // Calls in a cut answer are answered, never run, so the history
            // stays valid whatever happens next. Those already started while
            // it streamed were complete: they end and keep their results.
            let mut started: Vec<FinishedCall> = std::mem::take(&mut early_done);
            loop {
                let next = tokio::select! {
                    n = futures::StreamExt::next(&mut early) => n,
                    _ = cancel.cancelled() => {
                        drop(early);
                        let blocks: Vec<ContentBlock> = tool_use_blocks
                            .iter()
                            .map(|(id, _, _)| {
                                tool_result_block(id, interrupted_text("cancelled by the user"), true)
                            })
                            .collect();
                        push_message(agent, Message::user_blocks(blocks));
                        return Err(BricksError::Cancelled);
                    }
                };
                let Some(call) = next else { break };
                started.push(call);
            }
            let mut blocks: Vec<ContentBlock> = Vec::new();
            let mut post_hook_messages: Vec<Message> = Vec::new();
            for (id, name, _) in &tool_use_blocks {
                let block = match started.iter().position(|c| &c.id == id) {
                    Some(at) => {
                        let call = started.swap_remove(at);
                        let mut p = publish_call(agent, &event_tx, &tool_ctx, call, false).await;
                        post_hook_messages.extend(std::mem::take(&mut p.post_hook_messages));
                        let (capped, _) = p.render();
                        tool_result_block(&p.id, capped, p.result.is_error)
                    }
                    None => ContentBlock::ToolResult {
                        tool_use_id: id.clone(),
                        content: ToolResultContent::Text(if tool_choice_none {
                            tools::TOOL_CHOICE_NONE_REFUSAL.to_string()
                        } else {
                            format!(
                                "{name} was not run: your answer was cut by the output-token limit, \
                                 possibly inside this call. Send it again if you still need it."
                            )
                        }),
                        is_error: Some(true),
                    },
                };
                blocks.push(block);
            }
            if max_tokens_retries > MAX_TOKENS_RETRY_LIMIT {
                if !blocks.is_empty() {
                    push_message(agent, Message::user_blocks(blocks));
                }
                if !post_hook_messages.is_empty() {
                    for msg in post_hook_messages {
                        push_message(agent, msg);
                    }
                    agent
                        .context
                        .lock()
                        .invalidate("post-tool-use hook injected message(s)");
                }
                termination = crate::Termination::OutputTruncated {
                    continuations: MAX_TOKENS_RETRY_LIMIT,
                };
                break;
            }
            blocks.push(ContentBlock::Text {
                text: "[system] Your answer was cut by the output-token limit. Continue \
                       from exactly where you stopped."
                    .into(),
            });
            push_message(agent, Message::user_blocks(blocks));
            if !post_hook_messages.is_empty() {
                for msg in post_hook_messages {
                    push_message(agent, msg);
                }
                agent
                    .context
                    .lock()
                    .invalidate("post-tool-use hook injected message(s)");
            }
            send(
                agent,
                Some(&event_tx),
                AgentEvent::Status(format!(
                    "The answer was cut by the output-token limit; continuing \
                     ({max_tokens_retries}/{MAX_TOKENS_RETRY_LIMIT})"
                )),
            )
            .await;
        } else if tool_use_blocks.is_empty() {
            if response.stop_reason == StopReason::ContentFilter {
                termination = crate::Termination::ContentFiltered;
                break;
            }
            if !has_visible_text(&response.message) {
                termination = crate::Termination::EmptyResponse;
                break;
            }
            // A final answer ends the run. Only the explicit benchmark mode
            // may ask for a verification first, a bounded number of times.
            if agent.benchmark_mode
                && let Some((message, status)) = benchmark_nudge(
                    prompt,
                    &capture.tool_calls,
                    turn,
                    &mut completion_verified,
                    &mut benchmark_retries,
                )
            {
                push_message(agent, Message::user(message));
                send(agent, Some(&event_tx), AgentEvent::Status(status)).await;
                continue;
            }
            // A message received during generation still deserves a response.
            // Closing admission and checking the queue are atomic.
            if controls.is_some_and(|c| c.has_pending_messages()) {
                continue;
            }
            if let (Some(jobs), Some(identity)) = (
                agent.extensions.get::<bricks_tools::jobs::JobsHandle>(),
                agent.extensions.get::<crate::agents::AgentIdentity>(),
            ) {
                let include_explicit = agent.extensions.get::<AwaitNonDaemonJobs>().is_some();
                if jobs.0.has_unnotified_finished(&identity.agent_id) {
                    continue;
                }
                if jobs
                    .0
                    .has_pending_run_jobs(&identity.agent_id, include_explicit)
                {
                    send(
                        agent,
                        Some(&event_tx),
                        AgentEvent::Status("Waiting for background job(s) to finish...".into()),
                    )
                    .await;
                    let control_fut = async {
                        match controls {
                            Some(c) => loop {
                                let n = c.notified();
                                if c.has_pending_messages() {
                                    return;
                                }
                                n.await;
                            },
                            None => std::future::pending::<()>().await,
                        }
                    };
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            return Err(crate::BricksError::Cancelled);
                        }
                        _ = control_fut => {
                            continue;
                        }
                        _ = jobs.0.wait_any_run_job_finished(&identity.agent_id, include_explicit) => {
                            continue;
                        }
                    }
                }
            }
            if controls.is_some_and(|c| !c.finish_if_empty()) {
                continue;
            }
            termination = crate::Termination::Completed;
            break;
        } else {
            max_tokens_retries = 0;
            // Phase 1: Emit ToolStart events for the tools not started yet
            for (tool_id, tool_name, tool_input) in &tool_use_blocks {
                if early_ids.contains(tool_id) {
                    continue;
                }
                let _ = event_tx
                    .send(AgentEvent::ToolStart {
                        name: tool_name.clone(),
                        id: tool_id.clone(),
                        input: tool_input.clone(),
                    })
                    .await;
                agent.emit(AgentEvent::ToolStart {
                    name: tool_name.clone(),
                    id: tool_id.clone(),
                    input: tool_input.clone(),
                });
            }

            // Phase 2: Partition remaining tool calls dynamically into
            // concurrent-safe parallel waves and serialized single-call waves
            // (e.g. mutative Bash/PowerShell calls). Re-checking
            // `is_concurrent_safe_ctx` between waves ensures a `Serial` shell
            // call that defines an alias/function serializes later calls that
            // invoke it.
            let msg_count = agent.messages.lock().len();
            // Built once, outside the per-call closure: only tools currently
            // offered to the model are listed as available (F-A15).
            let registered_tool_names = context::offered_tool_names(agent);

            // One slot per call, in the order of the calls.
            let mut slots: Vec<Option<CallSlot>> =
                (0..tool_use_blocks.len()).map(|_| None).collect();
            let mut cancelled = false;
            let cumulative_cost = cumulative.cost_usd.unwrap_or(0.0);

            // Publish calls already finished during streaming first so a
            // cancellation never loses their results.
            for mut call in std::mem::take(&mut early_done) {
                if call.index == UNPLACED {
                    let Some(at) = tool_use_blocks.iter().position(|(id, _, _)| *id == call.id)
                    else {
                        continue;
                    };
                    call.index = at;
                }
                let index = call.index;
                slots[index] = Some(if is_skill_proposal(agent, &call) {
                    CallSlot::Deferred(call)
                } else {
                    CallSlot::Published(
                        publish_call(agent, &event_tx, &tool_ctx, call, false).await,
                    )
                });
            }

            let is_safe = |idx: usize| -> bool {
                if tool_choice_none {
                    return true;
                }
                let (_, ref tool_name, ref tool_input) = tool_use_blocks[idx];
                agent
                    .tool_by_name(tool_name)
                    .is_none_or(|t| t.is_concurrent_safe_ctx(tool_input, &tool_ctx))
            };

            let mut remaining_early = Some(std::mem::take(&mut early));
            let mut cursor = 0usize;
            while cursor < tool_use_blocks.len() {
                if is_safe(cursor) {
                    let start = cursor;
                    while cursor < tool_use_blocks.len() && is_safe(cursor) {
                        cursor += 1;
                    }
                    let mut pending = remaining_early.take().unwrap_or_default();
                    let mut queued: std::collections::VecDeque<usize> = (start..cursor)
                        .filter(|&i| !early_ids.contains(&tool_use_blocks[i].0))
                        .collect();
                    loop {
                        while pending.len() < MAX_CONCURRENT_TOOL_CALLS {
                            let Some(index) = queued.pop_front() else {
                                break;
                            };
                            let (ref tool_id, ref tool_name, ref tool_input) =
                                tool_use_blocks[index];
                            pending.push(call_future(
                                agent,
                                &tool_ctx,
                                &permissions,
                                &registered_tool_names,
                                index,
                                (tool_id.clone(), tool_name.clone(), tool_input.clone()),
                                turn,
                                cumulative_cost,
                                msg_count,
                                tool_choice_none,
                            ));
                        }
                        if pending.is_empty() {
                            break;
                        }
                        let next = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => {
                                cancelled = true;
                                break;
                            }
                            n = futures::StreamExt::next(&mut pending) => n,
                        };
                        let Some(mut call) = next else { break };
                        if call.index == UNPLACED {
                            let Some(at) =
                                tool_use_blocks.iter().position(|(id, _, _)| *id == call.id)
                            else {
                                continue;
                            };
                            call.index = at;
                        }
                        let index = call.index;
                        slots[index] = Some(if is_skill_proposal(agent, &call) {
                            CallSlot::Deferred(call)
                        } else {
                            CallSlot::Published(
                                publish_call(agent, &event_tx, &tool_ctx, call, false).await,
                            )
                        });
                    }
                    drop(pending);
                    if cancelled {
                        break;
                    }
                } else {
                    let index = cursor;
                    cursor += 1;
                    if let Some(mut leftover) = remaining_early.take() {
                        while !leftover.is_empty() {
                            let next = tokio::select! {
                                biased;
                                _ = cancel.cancelled() => {
                                    cancelled = true;
                                    break;
                                }
                                n = futures::StreamExt::next(&mut leftover) => n,
                            };
                            let Some(mut call) = next else { break };
                            if call.index == UNPLACED {
                                let Some(at) =
                                    tool_use_blocks.iter().position(|(id, _, _)| *id == call.id)
                                else {
                                    continue;
                                };
                                call.index = at;
                            }
                            let idx = call.index;
                            slots[idx] = Some(if is_skill_proposal(agent, &call) {
                                CallSlot::Deferred(call)
                            } else {
                                CallSlot::Published(
                                    publish_call(agent, &event_tx, &tool_ctx, call, false).await,
                                )
                            });
                        }
                        drop(leftover);
                        if cancelled {
                            break;
                        }
                    }

                    if early_ids.contains(&tool_use_blocks[index].0) {
                        continue;
                    }
                    let (ref tool_id, ref tool_name, ref tool_input) = tool_use_blocks[index];
                    let fut = call_future(
                        agent,
                        &tool_ctx,
                        &permissions,
                        &registered_tool_names,
                        index,
                        (tool_id.clone(), tool_name.clone(), tool_input.clone()),
                        turn,
                        cumulative_cost,
                        msg_count,
                        tool_choice_none,
                    );
                    tokio::pin!(fut);
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            cancelled = true;
                        }
                        call = &mut fut => {
                            slots[index] = Some(if is_skill_proposal(agent, &call) {
                                CallSlot::Deferred(call)
                            } else {
                                CallSlot::Published(
                                    publish_call(agent, &event_tx, &tool_ctx, call, false).await,
                                )
                            });
                        }
                    }
                    if cancelled {
                        break;
                    }
                }
            }
            drop(remaining_early);

            if cancelled {
                // Results already finished are kept, with the effects they
                // reported; the calls stopped get the interruption result
                // `repair_interrupted` would give them. Nothing is invented
                // for an effect that did not happen.
                let mut active = Vec::new();
                let mut raw = Vec::new();
                for (index, slot) in slots.into_iter().enumerate() {
                    let id = tool_use_blocks[index].0.clone();
                    match slot {
                        Some(CallSlot::Published(p)) => {
                            let (capped, full) = p.render();
                            active.push(tool_result_block(&p.id, capped, p.result.is_error));
                            raw.push(tool_result_block(&p.id, full, p.result.is_error));
                        }
                        Some(CallSlot::Deferred(call)) => {
                            // Finished, never admitted to the context.
                            let text = format!(
                                "Skill `{}` was not activated: the run was cancelled by the user.",
                                call.input
                                    .get("name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                            );
                            let mut failed = call;
                            failed.result = ToolResult::error(text);
                            let p = publish_call(agent, &event_tx, &tool_ctx, failed, false).await;
                            let (capped, full) = p.render();
                            active.push(tool_result_block(&p.id, capped, true));
                            raw.push(tool_result_block(&p.id, full, true));
                        }
                        None => {
                            let text = interrupted_text("cancelled by the user");
                            active.push(tool_result_block(&id, text.clone(), true));
                            raw.push(tool_result_block(&id, text, true));
                        }
                    }
                }
                agent.raw_history.lock().push(Message::user_blocks(raw));
                agent.messages.lock().push(Message::user_blocks(active));
                // Sub-agents stop with the run's token; wait for their
                // cleanup (shells, terminal state) rather than drop them.
                crate::agents::spawn::settle_children(
                    &agent.extensions,
                    std::time::Duration::from_secs(10),
                )
                .await;
                return Err(BricksError::Cancelled);
            }

            // Phase 3: assemble the round in the order of the calls (the
            // history, the progress check and the failure streaks never
            // depend on which call finished first).
            let mut result_blocks: Vec<ContentBlock> = Vec::new();
            // (name, input, is_error, output) of each call, for the
            // progress check.
            let mut round: Vec<(String, String, bool, String)> = Vec::new();
            let mut raw_blocks: Vec<ContentBlock> = Vec::new();
            // Images/videos the calls showed, when they travel after the results.
            let mut media_blocks: Vec<ContentBlock> = Vec::new();
            let mut raw_media_blocks: Vec<ContentBlock> = Vec::new();
            let mut post_hook_messages: Vec<Message> = Vec::new();
            let img_transport = agent.provider().image_transport();
            let vid_transport = agent.provider().video_transport();

            for slot in slots.into_iter().flatten() {
                let mut p = match slot {
                    CallSlot::Published(p) => p,
                    CallSlot::Deferred(mut call) => {
                        // Committed once it fits, refused whole otherwise.
                        // Its text is never reduced.
                        let verified =
                            commit_skill_activation(agent, &call.name, &mut call.result, &event_tx)
                                .await;
                        publish_call(agent, &event_tx, &tool_ctx, call, verified).await
                    }
                };
                post_hook_messages.extend(std::mem::take(&mut p.post_hook_messages));

                // ── Guard: Per-tool error counter with reflection (F-06) ──
                if p.result.is_error {
                    let count = tool_error_counts.entry(p.name.clone()).or_insert(0);
                    *count += 1;
                    p.report.notes.push(error_budget_note(&p.name, *count));
                } else {
                    tool_error_counts.remove(&p.name);
                }

                let (capped_content, full_text) = p.render();
                let images = std::mem::take(&mut p.result.images);
                let videos = std::mem::take(&mut p.result.videos);
                let (raw_block, raw_extra) = tool_result_with_media(
                    img_transport,
                    vid_transport,
                    &p.id,
                    full_text.clone(),
                    p.result.is_error,
                    &images,
                    &videos,
                );
                raw_blocks.push(raw_block);
                raw_media_blocks.extend(raw_extra);
                round.push((
                    p.name.clone(),
                    p.input.to_string(),
                    p.result.is_error,
                    p.own_output.clone(),
                ));
                capture.tool_calls.push(ToolCallRecord {
                    name: p.name,
                    id: p.id.clone(),
                    input: p.input,
                    result: full_text,
                    is_error: p.result.is_error,
                    duration: p.duration,
                });
                let (block, extra) = tool_result_with_media(
                    img_transport,
                    vid_transport,
                    &p.id,
                    capped_content,
                    p.result.is_error,
                    &images,
                    &videos,
                );
                result_blocks.push(block);
                media_blocks.extend(extra);
            }
            // Images/videos after every result: a protocol that puts results in their
            // own messages needs them to follow the calls' turn directly.
            result_blocks.extend(media_blocks);
            raw_blocks.extend(raw_media_blocks);

            // Add tool results as user message: reduced in the active
            // history, unreduced in the raw history.
            agent
                .raw_history
                .lock()
                .push(Message::user_blocks(raw_blocks));
            // ── Progress check ──
            // A round that repeats one of the last rounds exactly (same
            // calls, same arguments, same results) brings nothing new.
            // Different reads, or a test run again after an edit, are
            // progress. After a few such rounds the model is told once; if
            // it keeps going, the run stops, incomplete.
            let repeats = progress.record(round_signature(&round));
            if repeats == NO_PROGRESS_WARN {
                result_blocks.push(ContentBlock::Text {
                    text: format!(
                        "[system] Your last {repeats} rounds of tool calls repeated earlier \
                         ones with the same arguments and got the same results. Repeating \
                         them again will not help: change the approach, or stop and say \
                         what is blocking you."
                    ),
                });
                send(
                    agent,
                    Some(&event_tx),
                    AgentEvent::Status(format!(
                        "No progress: the same tool calls returned the same results {repeats} times"
                    )),
                )
                .await;
            }
            agent
                .messages
                .lock()
                .push(Message::user_blocks(result_blocks));
            if !post_hook_messages.is_empty() {
                for msg in post_hook_messages {
                    push_message(agent, msg);
                }
                agent
                    .context
                    .lock()
                    .invalidate("post-tool-use hook injected message(s)");
            }
            if agent.memory_access != crate::agents::MemoryAccess::Off
                && agent.long_term_memory().is_some()
            {
                agent.memory_files.lock().mark_stale();
            }
            if repeats >= NO_PROGRESS_STOP {
                termination = crate::Termination::NoProgress { repeats };
                break;
            }
        }
        // After the turn: warn near the limit, and compact proactively once
        // the occupation crosses the policy's threshold.
        if agent.auto_compact {
            let status = context_status(agent);
            let pct = status.fraction_used();
            if pct >= compact::WARNING_PCT {
                use crate::events::WarningState;
                let state = if pct >= compact::CRITICAL_PCT {
                    WarningState::Critical
                } else {
                    WarningState::Warning
                };
                send(
                    agent,
                    Some(&event_tx),
                    AgentEvent::TokenWarning {
                        pct_used: pct,
                        state,
                    },
                )
                .await;
            }
            if agent.context.lock().should_compact(&status)
                && run_compaction(
                    agent,
                    CompactReason::ThresholdExceeded,
                    false,
                    Some(&event_tx),
                    cancel,
                )
                .await
                    == crate::compact::CompactionOutcome::Cancelled
            {
                return Err(BricksError::Cancelled);
            }
        }
    }

    // Persist session: the active history, and next to it the raw history.
    if let Some(controls) = controls {
        controls.finish();
    }
    inject_pending_controls(agent, controls, Some(&event_tx)).await;
    if save_session(agent).await? {
        let session_id = agent.session_id.clone().unwrap_or_default();
        let _ = event_tx
            .send(AgentEvent::SessionSaved {
                session_id: session_id.clone(),
            })
            .await;
        agent.emit(AgentEvent::SessionSaved {
            session_id: session_id.clone(),
        });
    }

    // Build output
    let last_message = agent
        .messages
        .lock()
        .iter()
        .rev()
        .find(|m| m.role == Role::Assistant)
        .cloned()
        .unwrap_or_else(|| Message::assistant(""));

    // Remember the exchange durably (failures are reported, never fatal).
    // Processing it — extraction, embeddings — is the maintenance phase
    // that follows the answer.
    let assistant_text = last_message.get_text().map(str::to_string);
    capture_run_turns(
        agent,
        prompt,
        assistant_text.as_deref(),
        &capture.tool_calls,
        Some(&event_tx),
    )
    .await;
    capture.recorded = true;

    let output = AgentOutput {
        message: last_message,
        usage: agent.cumulative_usage.lock().clone(),
        stop_reason: last_stop_reason,
        turns: turn,
        tool_calls: std::mem::take(&mut capture.tool_calls),
        termination,
    };

    // Notify reporters
    for reporter in &agent.reporters {
        reporter.on_complete(&output).await;
    }

    Ok(output)
}

// ─── Context management ──────────────────────────────────────────────────────

/// Automatic compaction bookkeeping for one agent.
#[derive(Debug, Default)]
pub(crate) struct CompactionState {
    failures: u32,
    disabled: bool,
    /// (context version, message count) of the last attempt that did not
    /// compact: retrying on the same history cannot make progress.
    last_unsuccessful: Option<(u64, usize)>,
    /// Compactions applied so far (numbers the snapshots).
    applied: usize,
}

pub(crate) fn model_label(agent: &Agent) -> String {
    agent.selection().model_label()
}

pub(super) async fn send(agent: &Agent, tx: Option<&mpsc::Sender<AgentEvent>>, event: AgentEvent) {
    if let Some(tx) = tx {
        let _ = tx.send(event.clone()).await;
    }
    agent.emit(event);
}

struct ProgressSlot {
    pending: parking_lot::Mutex<std::collections::HashMap<String, String>>,
    flushing: std::sync::atomic::AtomicBool,
}

/// Build a [`bricks_tools::shell::ProgressSink`] that retains the latest pending
/// progress message per tool whenever `try_send` hits a full channel, flushing
/// it as soon as capacity opens.
pub fn make_progress_sink(
    event_tx: &mpsc::Sender<AgentEvent>,
    reporters_emit: impl Fn(AgentEvent) + Send + Sync + 'static,
) -> bricks_tools::shell::ProgressSink {
    use std::sync::atomic::Ordering;

    let weak_tx = event_tx.downgrade();
    let slot = Arc::new(ProgressSlot {
        pending: parking_lot::Mutex::new(std::collections::HashMap::new()),
        flushing: std::sync::atomic::AtomicBool::new(false),
    });

    bricks_tools::shell::ProgressSink(Arc::new(move |tool: &str, message: &str| {
        let event = AgentEvent::ToolProgress {
            name: tool.to_string(),
            message: message.to_string(),
        };
        if let Some(tx) = weak_tx.upgrade() {
            let mut pending = slot.pending.lock();
            if pending.contains_key(tool) {
                pending.insert(tool.to_string(), message.to_string());
            } else if let Err(mpsc::error::TrySendError::Full(_)) = tx.try_send(event.clone()) {
                pending.insert(tool.to_string(), message.to_string());
                if slot
                    .flushing
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    let weak_tx = weak_tx.clone();
                    let slot = Arc::clone(&slot);
                    tokio::spawn(async move {
                        loop {
                            let is_empty = slot.pending.lock().is_empty();
                            if is_empty {
                                slot.flushing.store(false, Ordering::Release);
                                if slot.pending.lock().is_empty() {
                                    return;
                                }
                                if slot
                                    .flushing
                                    .compare_exchange(
                                        false,
                                        true,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    )
                                    .is_err()
                                {
                                    return;
                                }
                                continue;
                            }
                            let Some(tx) = weak_tx.upgrade() else {
                                return;
                            };
                            let Ok(permit) = tx.reserve().await else {
                                return;
                            };
                            let mut map = slot.pending.lock();
                            if let Some(key) = map.keys().next().cloned() {
                                let msg = map.remove(&key).unwrap();
                                permit.send(AgentEvent::ToolProgress {
                                    name: key,
                                    message: msg,
                                });
                            }
                        }
                    });
                }
            }
        }
        reporters_emit(event);
    }))
}

// ─── Progress check ──────────────────────────────────────────────────────────

/// Consecutive rounds that repeat a recent round exactly before the model
/// is told, once.
const NO_PROGRESS_WARN: u32 = 3;
/// Consecutive repeated rounds after which the run stops, incomplete.
const NO_PROGRESS_STOP: u32 = 5;
/// Rounds remembered: repeating any of them (an A, B, A, B cycle too)
/// counts.
const PROGRESS_WINDOW: usize = 4;

/// The rounds of tool calls of one run, as signatures.
#[derive(Default)]
struct ProgressTracker {
    recent: std::collections::VecDeque<u64>,
    repeats: u32,
}

impl ProgressTracker {
    /// Record a round; returns how many consecutive rounds, this one
    /// included, repeated one of the rounds before them.
    fn record(&mut self, signature: u64) -> u32 {
        if self.recent.contains(&signature) {
            self.repeats += 1;
        } else {
            self.repeats = 0;
        }
        self.recent.push_back(signature);
        if self.recent.len() > PROGRESS_WINDOW {
            self.recent.pop_front();
        }
        self.repeats
    }
}

/// A round's calls (name, arguments, error flag, output), in a stable
/// order: the same calls with the same results give the same signature.
fn round_signature(round: &[(String, String, bool, String)]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut calls: Vec<&(String, String, bool, String)> = round.iter().collect();
    calls.sort();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    calls.hash(&mut h);
    h.finish()
}

/// The message has a text block with something visible in it.
fn has_visible_text(message: &Message) -> bool {
    match &message.content {
        MessageContent::Text(t) => !crate::subagent::is_blank(t),
        MessageContent::Blocks(blocks) => blocks
            .iter()
            .any(|b| matches!(b, ContentBlock::Text { text } if !crate::subagent::is_blank(text))),
    }
}

/// Benchmark mode only: the verification asked for before a final answer
/// is accepted, as (message, status). Bounded: one completion check, then
/// at most four nudges tied to the instruction's own
/// test command.
fn benchmark_nudge(
    prompt: &str,
    tool_calls: &[ToolCallRecord],
    turn: u32,
    completion_verified: &mut bool,
    benchmark_retries: &mut u32,
) -> Option<(String, String)> {
    const BENCHMARK_MAX_RETRIES: u32 = 4;
    if !*completion_verified && turn >= 3 {
        let recent_has_verify = tool_calls.iter().rev().take(5).any(|tc| {
            let cmd = tc
                .input
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            cmd.contains("cat ")
                || cmd.contains("python ")
                || cmd.contains("test")
                || cmd.contains("verify")
                || cmd.contains("node ")
                || cmd.contains("./")
                || cmd.contains("check")
        });
        if !recent_has_verify {
            *completion_verified = true;
            return Some((
                "[system] Before finishing, verify your solution is correct:\n\
                 1. Check that all expected output files exist and have correct content\n\
                 2. Run your solution to confirm it produces the right output\n\
                 3. Re-read the original instruction — did you satisfy EVERY requirement?"
                    .into(),
                "Benchmark: nudging the agent to verify before completion".into(),
            ));
        }
    }
    // In TB 2.0 tests are run externally by the verifier after the agent
    // finishes: only a test command named in the instruction is enforced.
    if *benchmark_retries >= BENCHMARK_MAX_RETRIES {
        return None;
    }
    let has_instruction_tests = [
        "test_outputs.py",
        "run_tests",
        "run-tests",
        "pytest",
        "verify.py",
        "check.py",
        "npm test",
        "cargo test",
        "make test",
    ]
    .iter()
    .any(|k| prompt.contains(k));
    if !has_instruction_tests {
        return None;
    }
    match benchmark_check_tests(tool_calls) {
        BenchmarkVerification::NotRun if *benchmark_retries == 0 => {
            *benchmark_retries += 1;
            Some((
                "[system] The task instruction mentions a verification command. Run it now \
                 to check your solution. Look at the instruction again for the exact command."
                    .into(),
                "Benchmark: nudge to run the instruction's test command".into(),
            ))
        }
        BenchmarkVerification::Failed(test_output) => {
            *benchmark_retries += 1;
            let truncated: String = test_output.chars().take(3000).collect();
            Some((
                format!(
                    "[system] Verification FAILED (attempt {}/{}).\n\nOutput:\n```\n{}\n```\n\n\
                     Try a COMPLETELY DIFFERENT approach. Do NOT patch — rewrite.",
                    benchmark_retries, BENCHMARK_MAX_RETRIES, truncated
                ),
                format!(
                    "Benchmark: retry {}/{}",
                    benchmark_retries, BENCHMARK_MAX_RETRIES
                ),
            ))
        }
        _ => None,
    }
}

// ─── Benchmark self-verification helpers ────────────────────────────────────

#[derive(Debug)]
enum BenchmarkVerification {
    NotRun,
    Failed(String), // carries the test output for retry feedback
    Passed,
}

/// Analyze tool call history to determine if tests were run and whether they passed.
fn benchmark_check_tests(tool_calls: &[ToolCallRecord]) -> BenchmarkVerification {
    let test_patterns = [
        "run-tests",
        "run_tests",
        "pytest",
        "python -m pytest",
        "bash run-tests.sh",
        "npm test",
        "cargo test",
        "go test",
        "make test",
        "jest",
        "mocha",
        "unittest",
    ];

    let mut found_test_run = false;
    let mut last_test_failed = false;
    let mut last_test_output = String::new();

    // Check the most recent tool calls (last 30) for test execution
    for tc in tool_calls.iter().rev().take(30) {
        if tc.name != "Bash" && tc.name != "bash" {
            continue;
        }

        let cmd = tc
            .input
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let is_test_cmd = test_patterns.iter().any(|p| cmd.contains(p));
        if !is_test_cmd {
            continue;
        }

        found_test_run = true;
        last_test_output = tc.result.clone();

        // Primary signal: exit code (most reliable)
        if tc.is_error {
            last_test_failed = true;
            break;
        }

        // Secondary: parse output for pass/fail indicators
        let result_lower = tc.result.to_lowercase();

        let has_pass = result_lower.contains("passed")
            || result_lower.contains("success")
            || result_lower.contains("all tests")
            || result_lower.contains("exit code 0")
            || tc.result.contains("PASSED")
            || tc.result.contains("PASS")
            || (result_lower.contains(" ok") && !result_lower.contains("not ok"));

        let has_failure = result_lower.contains("failed")
            || result_lower.contains("failure")
            || result_lower.contains("traceback")
            || result_lower.contains("not ok")
            || result_lower.contains("assertion")
            || (result_lower.contains("error")
                && !result_lower.contains("error handling")
                && !result_lower.contains("error_"));

        last_test_failed = has_failure && !has_pass;
        break; // Only care about the most recent test run
    }

    if !found_test_run {
        BenchmarkVerification::NotRun
    } else if last_test_failed {
        BenchmarkVerification::Failed(last_test_output)
    } else {
        BenchmarkVerification::Passed
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────────

/// The text of the request about to be sent, by source, kept with the
/// context it describes (counts only, never the content).
pub(super) fn record_breakdown(agent: &Agent, request: &CompletionRequest, turn: u32) {
    let chars = ContextChars::of(request, model_view(agent).reasoning_resent);
    agent
        .context
        .lock()
        .record_breakdown(ContextBreakdown { turn, chars });
}

/// The conversation a request belongs to: the agent's session, or for a
/// sub-agent the session of the run that started it.
pub(crate) fn conversation_id(agent: &Agent) -> Option<String> {
    agent.session_id.clone().or_else(|| {
        agent
            .extensions
            .get::<crate::agents::ConversationId>()
            .map(|c| c.0.clone())
    })
}

/// One response's usage, in its root run's ledger (once, as this agent's
/// own: the session agent's or a descendant's).
fn record_run_usage(agent: &Agent, usage: &bricks_types::Usage) {
    if let (Some(rt), Some(id)) = (
        agent.extensions.get::<crate::agents::RuntimeHandle>(),
        agent.extensions.get::<crate::agents::AgentIdentity>(),
    ) {
        rt.0.add_usage(&id.root_run_id, id.parent_id.is_none(), usage);
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;
    use serde_json::json;

    /// F-06: the advice may not promise an intervention the runtime does not
    /// perform. Nothing blocks a tool on repeated failure, so nothing may say
    /// it will.
    #[test]
    fn repeated_failure_advice_never_claims_a_limit_it_cannot_enforce() {
        for count in 1..=(MAX_TOOL_ERRORS_PER_TOOL + 4) {
            let note = error_budget_note("Bash", count);
            assert!(note.contains(&count.to_string()), "{note}");
            assert!(
                !note.contains("remaining") && !note.contains("left"),
                "counting down to a limit that never binds: {note}"
            );
            assert!(
                !note.contains("attempts remaining"),
                "the removed claim came back: {note}"
            );
        }
        // It does get blunter once the streak is long.
        assert!(error_budget_note("Bash", MAX_TOOL_ERRORS_PER_TOOL).contains("different tool"));
    }

    /// Old tool results removed for space name where their full text is.
    #[test]
    fn removed_tool_results_name_their_original() {
        let mut msgs = vec![Message::user("go")];
        for i in 0..10 {
            msgs.push(Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: format!("t{i}"),
                name: "Read".into(),
                input: json!({}),
            }]));
            msgs.push(Message::user_blocks(vec![ContentBlock::ToolResult {
                tool_use_id: format!("t{i}"),
                content: ToolResultContent::Text("x".repeat(5_000)),
                is_error: Some(false),
            }]));
        }
        let mut seen = Vec::new();
        let changed = apply_tool_result_budget_with(&mut msgs, 20_000, |id, len| {
            seen.push(id.to_string());
            format!("[tool result removed ({len} chars); full output: /raw/{id}]")
        });
        assert!(changed);
        assert_eq!(seen[0], "t0", "oldest first");
        assert!(matches!(&msgs[2].content, MessageContent::Blocks(b)
            if matches!(&b[0], ContentBlock::ToolResult { content: ToolResultContent::Text(t), .. } if t.contains("/raw/t0"))));
        // Nothing left to remove: no change, no double placeholder.
        assert!(!apply_tool_result_budget_with(
            &mut msgs,
            1_000_000,
            |_, _| unreachable!()
        ));
    }

    #[test]
    fn the_tool_result_budget_follows_the_model_unless_set() {
        let model = |input| ModelView {
            selection: "m".into(),
            limits: bricks_provider::ModelLimits {
                max_input_tokens: input,
                max_output_tokens: 0,
            },
            reasoning_resent: false,
            token_counting: false,
            limits_reported: true,
        };
        assert_eq!(tool_result_budget(None, &model(1_000_000)), 1_000_000);
        assert_eq!(
            tool_result_budget(None, &model(8_000)),
            MIN_TOOL_RESULT_BUDGET
        );
        assert_eq!(tool_result_budget(None, &model(0)), MIN_TOOL_RESULT_BUDGET);
        assert_eq!(tool_result_budget(Some(20_000), &model(1_000_000)), 20_000);
    }

    #[test]
    fn load_tools_results_are_protected_from_budget_eviction() {
        let mut msgs = vec![
            Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: "load1".into(),
                name: crate::deferred::LOAD_TOOLS.into(),
                input: json!({"names": ["WebFetch"]}),
            }]),
            Message::user_blocks(vec![ContentBlock::ToolResult {
                tool_use_id: "load1".into(),
                content: ToolResultContent::Text("schema ".repeat(2_000)),
                is_error: Some(false),
            }]),
        ];
        // Even with a tiny budget, `LoadTools` alone is neither counted nor evicted
        // once followed by 6 recent messages.
        for i in 0..8 {
            msgs.push(Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: format!("r{i}"),
                name: "Read".into(),
                input: json!({}),
            }]));
            msgs.push(Message::user_blocks(vec![ContentBlock::ToolResult {
                tool_use_id: format!("r{i}"),
                content: ToolResultContent::Text("y".repeat(600)),
                is_error: Some(false),
            }]));
        }
        let changed = apply_tool_result_budget_protected(
            &mut msgs,
            2_500,
            MediaWeights::default(),
            &[],
            |id, len| format!("[removed {id} ({len})]"),
        );
        assert!(changed);
        assert!(
            matches!(
                &msgs[1].content,
                MessageContent::Blocks(b)
                    if matches!(
                        &b[0],
                        ContentBlock::ToolResult { content: ToolResultContent::Text(t), .. }
                            if t.starts_with("schema ") && !t.contains("[removed")
                    )
            ),
            "LoadTools output must never be evicted"
        );
    }

    #[test]
    fn media_blocks_are_weighted_and_evicted_with_readable_stub() {
        let weights = MediaWeights {
            image_chars: 4_000,
            video_chars: 12_000,
            document_chars: 8_000,
        };
        let mut msgs = vec![
            Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: "m1".into(),
                name: "Read".into(),
                input: json!({"file_path": "img.png"}),
            }]),
            Message::user_blocks(vec![ContentBlock::ToolResult {
                tool_use_id: "m1".into(),
                content: ToolResultContent::Blocks(vec![
                    ContentBlock::Text {
                        text: "Image img.png: png".into(),
                    },
                    ContentBlock::image_base64("image/png", "AAAA"),
                ]),
                is_error: Some(false),
            }]),
            Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: "m2".into(),
                name: "Read".into(),
                input: json!({"file_path": "clip.mp4"}),
            }]),
            Message::user_blocks(vec![
                ContentBlock::ToolResult {
                    tool_use_id: "m2".into(),
                    content: ToolResultContent::Text("Video clip.mp4: video/mp4".into()),
                    is_error: Some(false),
                },
                ContentBlock::Text {
                    text: "[video from tool call m2] clip.mp4, 123 bytes".into(),
                },
                ContentBlock::video_base64("video/mp4", "BBBB"),
            ]),
        ];
        // Push 6 recent messages so m1 & m2 fall inside truncatable_end.
        for i in 0..6 {
            msgs.push(Message::user(format!("recent {i}")));
        }

        let changed =
            apply_tool_result_budget_protected(&mut msgs, 1_000, weights, &[], |id, len| {
                format!("[removed {id} ({len})]")
            });
        assert!(changed);
        assert!(
            matches!(
                &msgs[1].content,
                MessageContent::Blocks(b)
                    if matches!(
                        &b[0],
                        ContentBlock::ToolResult { content: ToolResultContent::Text(t), .. }
                            if t.contains("[media removed from active context") && t.contains("img.png")
                    )
            ),
            "ToolResult media should be evicted with readable path stub: {:?}",
            msgs[1].content
        );
        match &msgs[3].content {
            MessageContent::Blocks(b) => {
                assert_eq!(b.len(), 2, "video block should be removed alongside marker");
                assert!(matches!(
                    &b[1],
                    ContentBlock::Text { text }
                        if text.contains("[media removed from active context") && text.contains("clip.mp4")
                ));
            }
            other => panic!("expected blocks, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod retry_delay_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_local_backoff_is_aggressive() {
        // Without jitter: 250, 500, 1000, 2000 ms, then capped at 4000 ms.
        let nominal: Vec<u128> = (1..=7).map(|n| local_backoff(n, 0).as_millis()).collect();
        assert_eq!(nominal, vec![250, 500, 1000, 2000, 4000, 4000, 4000]);
        // Jitter below a quarter of the base.
        assert_eq!(local_backoff(1, 61).as_millis(), 311);
        assert_eq!(local_backoff(1, 62).as_millis(), 250);
        assert_eq!(local_backoff(3, 249).as_millis(), 1249);
        // Never overflows.
        let far = local_backoff(200, u64::MAX).as_millis();
        assert!((4_000..5_000).contains(&far), "{far}");
    }

    #[test]
    fn the_servers_delay_is_followed_when_present() {
        assert_eq!(retry_delay(1, 50, None), Duration::from_millis(300));
        assert_eq!(
            retry_delay(1, 50, Some(Duration::from_secs(12))),
            Duration::from_secs(12),
            "server longer"
        );
        assert_eq!(
            retry_delay(3, 100, Some(Duration::from_millis(200))),
            Duration::from_millis(200),
            "server shorter: server followed"
        );
        assert_eq!(
            retry_delay(2, 0, Some(Duration::ZERO)),
            Duration::ZERO,
            "server zero: immediate"
        );
        // A long server delay is not capped at the backoff's ceiling.
        assert_eq!(
            retry_delay(3, 0, Some(Duration::from_secs(120))),
            Duration::from_secs(120)
        );
    }

    #[test]
    fn notices_say_what_happened_and_nothing_secret() {
        let d = Duration::from_millis(12000);
        let e = |code| BricksError::from_http_status(code, None, "Authorization: Bearer sk-SECRET");
        assert_eq!(
            retry_notice(&e(429), 1, 5, d),
            "Rate limited (HTTP 429). Retrying in 12000 ms... (retry 1/5)"
        );
        assert_eq!(
            retry_notice(&e(503), 1, 5, d),
            "Service unavailable (HTTP 503). Retrying in 12000 ms... (retry 1/5)"
        );
        assert_eq!(
            retry_notice(&e(502), 2, 5, d),
            "Temporary provider error (HTTP 502). Retrying in 12000 ms... (retry 2/5)"
        );
        // 429 sent as a plain status is still a rate limit; nothing else is.
        let as_status = BricksError::ProviderStatus {
            status: 429,
            message: "x".into(),
            retry_after: None,
        };
        assert!(retry_notice(&as_status, 1, 5, d).starts_with("Rate limited (HTTP 429)"));
        for code in [500, 502, 503, 504, 529] {
            let n = retry_notice(&e(code), 1, 5, d);
            assert!(!n.contains("Rate limited"), "{n}");
            assert!(n.contains(&format!("HTTP {code}")), "{n}");
            assert!(!n.contains("SECRET") && !n.contains("Bearer"), "{n}");
        }
    }
}

#[cfg(test)]
mod compaction_cancel_tests {
    use super::*;

    struct Unreachable;

    #[async_trait::async_trait]
    impl bricks_provider::Provider for Unreachable {
        fn name(&self) -> &str {
            "unreachable"
        }
        fn context_window(&self, _: &str) -> u64 {
            100_000
        }
        async fn complete(
            &self,
            _: CompletionRequest,
        ) -> Result<bricks_provider::CompletionStream> {
            panic!("a cancelled compaction sends nothing");
        }
    }

    /// A cancellation is not an unsuccessful attempt: it never counts
    /// towards disabling compaction, and the next automatic compaction may
    /// try the same history.
    #[tokio::test]
    async fn a_cancelled_compaction_poisons_nothing() {
        let mut history = Vec::new();
        for i in 0..12 {
            history.push(Message::user(format!(
                "step {i}: {}",
                "detail ".repeat(300)
            )));
            history.push(Message::assistant(format!("done {i}")));
        }
        let agent = Agent::builder()
            .provider(Unreachable)
            .with_messages(history)
            .working_dir(std::env::temp_dir())
            .build()
            .unwrap();
        let cancelled = tokio_util::sync::CancellationToken::new();
        cancelled.cancel();
        for _ in 0..5 {
            let outcome = run_compaction(
                &agent,
                CompactReason::ThresholdExceeded,
                false,
                None,
                &cancelled,
            )
            .await;
            assert_eq!(outcome, crate::compact::CompactionOutcome::Cancelled);
        }
        let st = agent.compaction_state.lock();
        assert_eq!(st.failures, 0);
        assert!(!st.disabled);
        assert_eq!(st.last_unsuccessful, None);
        assert_eq!(st.applied, 0);
    }

    #[test]
    fn summarize_tool_outputs_formats_and_bounds_output() {
        assert!(summarize_tool_outputs(&[]).is_none());

        let calls = vec![ToolCallRecord {
            name: "Edit".into(),
            id: "2".into(),
            input: serde_json::json!({"file_path": "src/main.rs"}),
            result: "Updated   src/main.rs\nwith\npooling = 16".into(),
            is_error: false,
            duration: std::time::Duration::from_millis(5),
        }];
        let s = summarize_tool_outputs(&calls).unwrap();
        assert!(s.contains("Edit(file_path=src/main.rs) [ok]:"), "{s}");
        assert!(s.contains("pooling = 16"), "{s}");
    }

    #[tokio::test]
    async fn refresh_memory_after_compaction_updates_recalled_block_from_snapshot() {
        use bricks_memory::{LongTermMemory, MemorySnapshot, RecalledContext};

        struct SpyLtm {
            snapshot_calls: parking_lot::Mutex<Vec<usize>>,
        }
        #[async_trait::async_trait]
        impl LongTermMemory for SpyLtm {
            async fn recall_context(
                &self,
                _query: &str,
                _max_tokens: usize,
            ) -> Result<Option<RecalledContext>> {
                Ok(None)
            }
            async fn snapshot(&self, max_tokens: usize) -> Result<MemorySnapshot> {
                self.snapshot_calls.lock().push(max_tokens);
                Ok(MemorySnapshot {
                    project_hash: Some([9u8; 32]),
                    project_content: Some("Refreshed: failover uses 9443".into()),
                    recalled: Some(RecalledContext {
                        text:
                            "<long_term_memory>\nRefreshed: failover uses 9443\n</long_term_memory>"
                                .into(),
                        tokens: 12,
                        items: 1,
                        omitted: 0,
                        warnings: Vec::new(),
                    }),
                    ..MemorySnapshot::default()
                })
            }
        }

        let spy = Arc::new(SpyLtm {
            snapshot_calls: parking_lot::Mutex::new(Vec::new()),
        });
        let agent = Agent::builder()
            .provider(crate::control::scripted::ScriptedProvider::new(
                "a",
                crate::control::scripted::Script::new(vec![]),
            ))
            .with_messages(vec![
                Message::user("Summary: Acme Gateway uses failover port 9443."),
                Message::assistant("Noted."),
                Message::user("Continue verification"),
            ])
            .long_term_memory(spy.clone())
            .build()
            .unwrap();
        *agent.recalled.lock() = Some("stale recall".into());

        let (tx, mut rx) = mpsc::channel(8);
        refresh_memory_after_compaction(&agent, Some(&tx)).await;

        let calls = spy.snapshot_calls.lock().clone();
        assert_eq!(calls.len(), 1);
        assert!(
            agent
                .recalled
                .lock()
                .as_deref()
                .is_some_and(|s| s.contains("failover uses 9443"))
        );
        assert!(!agent.memory_files.lock().is_dirty());
        match rx.recv().await {
            Some(AgentEvent::MemoryRecalled { items: 1, .. }) => {}
            other => panic!("expected MemoryRecalled(items: 1), got {other:?}"),
        }
    }
}

#[cfg(test)]
mod wave_b_integration_tests {
    use super::*;
    use crate::control::scripted::{Reply, Script, ScriptedProvider};
    use serde_json::json;
    use tempfile::tempdir;

    #[tokio::test]
    async fn read_file_state_memoizes_repeats_and_clears_on_clear_context() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("sample.txt");
        std::fs::write(&file, "hello wave b\n").unwrap();

        let script = Script::new(vec![
            Reply::tool("r1", "Read", json!({"file_path": "sample.txt"})),
            Reply::tool("r2", "Read", json!({"file_path": "sample.txt"})),
            Reply::text("read both"),
            Reply::tool("r3", "Read", json!({"file_path": "sample.txt"})),
            Reply::text("read again"),
        ]);
        let agent = Agent::builder()
            .provider(ScriptedProvider::new("test/a", script.clone()))
            .model("test/a")
            .tools(bricks_tools::filesystem())
            .working_dir(dir.path())
            .build()
            .unwrap();

        agent.run("read twice").await.unwrap();
        let msgs = agent.messages();
        let tool_texts: Vec<String> = msgs
            .iter()
            .flat_map(|m| match &m.content {
                MessageContent::Blocks(bs) => bs
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::ToolResult {
                            content: ToolResultContent::Text(t),
                            ..
                        } => Some(t.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
                _ => vec![],
            })
            .collect();
        assert!(tool_texts[0].contains("hello wave b"), "{tool_texts:?}");
        assert!(tool_texts[1].contains("[file_unchanged]"), "{tool_texts:?}");

        clear_context(&agent).await.unwrap();
        agent.run("read after clear").await.unwrap();
        let after = agent.messages();
        let post_clear_read = after
            .iter()
            .flat_map(|m| match &m.content {
                MessageContent::Blocks(bs) => bs
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::ToolResult {
                            content: ToolResultContent::Text(t),
                            ..
                        } => Some(t.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
                _ => vec![],
            })
            .next()
            .unwrap();
        assert!(
            post_clear_read.contains("hello wave b")
                && !post_clear_read.contains("[file_unchanged]"),
            "{post_clear_read}"
        );
    }

    #[tokio::test]
    async fn tool_result_eviction_invalidates_only_evicted_read_paths() {
        let dir = tempdir().unwrap();
        let big = dir.path().join("big.txt");
        let recent = dir.path().join("recent.txt");
        let big_body = format!("BIG_MARKER {}\n", "a".repeat(500));
        let recent_body = format!("RECENT_MARKER {}\n", "b".repeat(500));
        std::fs::write(&big, &big_body).unwrap();
        std::fs::write(&recent, &recent_body).unwrap();

        let script = Script::new(vec![
            Reply::tool("r_big", "Read", json!({"file_path": "big.txt"})),
            Reply::tool("r_recent", "Read", json!({"file_path": "recent.txt"})),
            Reply::text("read both"),
            Reply::text("pad"),
            Reply::tool("r_recent_again", "Read", json!({"file_path": "recent.txt"})),
            Reply::tool("r_big_again", "Read", json!({"file_path": "big.txt"})),
            Reply::text("done"),
        ]);
        let agent = Agent::builder()
            .provider(ScriptedProvider::new("test/a", script))
            .model("test/a")
            .tools(bricks_tools::filesystem())
            .working_dir(dir.path())
            .tool_result_budget(400)
            .build()
            .unwrap();

        agent.run("step 1").await.unwrap();
        agent.run("step 2").await.unwrap();
        agent.run("step 3").await.unwrap();

        let msgs = agent.messages();
        let mut by_id = std::collections::HashMap::new();
        for m in &msgs {
            if let MessageContent::Blocks(bs) = &m.content {
                for b in bs {
                    if let ContentBlock::ToolResult {
                        tool_use_id,
                        content: ToolResultContent::Text(t),
                        ..
                    } = b
                    {
                        by_id.insert(tool_use_id.clone(), t.clone());
                    }
                }
            }
        }
        assert!(
            by_id["r_big"].starts_with("[tool result removed"),
            "expected r_big to be evicted, got: {}",
            by_id["r_big"]
        );
        assert!(
            by_id["r_recent_again"].contains("[file_unchanged]"),
            "non-evicted recent.txt should stay memoized, got: {}",
            by_id["r_recent_again"]
        );
        assert!(
            by_id["r_big_again"].contains("BIG_MARKER")
                && !by_id["r_big_again"].contains("[file_unchanged]"),
            "evicted big.txt should have been invalidated and re-read in full, got: {}",
            by_id["r_big_again"]
        );
    }

    #[tokio::test]
    async fn agents_md_emits_full_unchanged_delta_and_refreshes_after_clear() {
        let dir = tempdir().unwrap();
        let agents_md = dir.path().join("AGENTS.md");
        std::fs::write(&agents_md, "Rule v1").unwrap();

        let script = Script::new(vec![
            Reply::text("ok 1"),
            Reply::text("ok 2"),
            Reply::text("ok 3"),
            Reply::text("ok 4"),
        ]);
        let agent = Agent::builder()
            .provider(ScriptedProvider::new("test/a", script.clone()))
            .model("test/a")
            .working_dir(dir.path())
            .build()
            .unwrap();

        agent.run("turn 1").await.unwrap();
        agent.run("turn 2").await.unwrap();
        std::fs::write(&agents_md, "Rule v2").unwrap();
        agent.run("turn 3").await.unwrap();
        clear_context(&agent).await.unwrap();
        agent.run("turn 4").await.unwrap();

        let reqs = script.requests();
        assert_eq!(reqs.len(), 4);

        let user_texts = |req_idx: usize| -> Vec<String> {
            reqs[req_idx]
                .1
                .messages
                .iter()
                .filter(|m| m.role == Role::User)
                .map(|m| m.get_all_text())
                .collect()
        };

        let t1 = user_texts(0);
        assert!(t1[0].contains("<project_instructions>") && t1[0].contains("Rule v1"));
        assert!(!t1[0].contains("delta=\"true\""));

        let t2 = user_texts(1);
        assert!(
            !t2[1].contains("<project_instructions>"),
            "unchanged AGENTS.md must not re-inject on turn 2: {:?}",
            t2[1]
        );

        let t3 = user_texts(2);
        assert!(
            t3[2].contains("delta=\"true\"") && t3[2].contains("Rule v2"),
            "modified AGENTS.md must emit delta on turn 3: {:?}",
            t3[2]
        );

        let t4 = user_texts(3);
        assert_eq!(t4.len(), 1);
        assert!(
            t4[0].contains("<project_instructions>")
                && !t4[0].contains("delta=\"true\"")
                && t4[0].contains("Rule v2"),
            "after clear_context, full AGENTS.md must re-inject cleanly: {:?}",
            t4[0]
        );
    }

    #[tokio::test]
    async fn progress_sink_retains_latest_message_when_channel_is_full() {
        let (tx, mut rx) = mpsc::channel(1);
        let sink = make_progress_sink(&tx, |_| {});

        // Fill the single slot before emitting progress events.
        tx.send(AgentEvent::Status("busy".into())).await.unwrap();

        (sink.0)("Bash", "step 1");
        (sink.0)("Bash", "step 2");
        (sink.0)("Bash", "step 3 final");
        (sink.0)("McpTool", "mcp 1");
        (sink.0)("McpTool", "mcp final");

        // Drain the blocking item and let the background flusher deliver the retained updates.
        assert!(matches!(rx.recv().await, Some(AgentEvent::Status(_))));

        let mut received = Vec::new();
        for _ in 0..2 {
            let ev = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
                .await
                .expect("latest progress should flush promptly")
                .expect("channel still open");
            if let AgentEvent::ToolProgress { name, message } = ev {
                received.push((name, message));
            } else {
                panic!("expected ToolProgress, got {ev:?}");
            }
        }
        received.sort();
        assert_eq!(
            received,
            vec![
                ("Bash".to_string(), "step 3 final".to_string()),
                ("McpTool".to_string(), "mcp final".to_string()),
            ]
        );

        // Subsequent progress events after the backlog drained deliver directly in order.
        (sink.0)("Bash", "step 4");
        let ev = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            ev,
            AgentEvent::ToolProgress { name, message } if name == "Bash" && message == "step 4"
        ));
    }
}
