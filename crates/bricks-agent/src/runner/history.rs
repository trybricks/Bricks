//! The histories of a run: appended, repaired, saved, loaded, revised and cleared.

use super::tools::{interrupted_text, tool_result_block};
use crate::Agent;
use crate::compact;
use bricks_types::*;

/// Append to the active history and to the raw history.
pub(super) fn push_message(agent: &Agent, msg: Message) {
    agent.raw_history.lock().push(msg.clone());
    agent.messages.lock().push(msg);
}

/// Preserve injected input in both histories at a valid conversation boundary.
/// Preserve injected user messages in both histories at a loop exit without
/// consuming background job notifications (left for reactive controller wakeups).
pub(super) async fn inject_pending_controls(
    agent: &Agent,
    controls: Option<&crate::events::StreamControls>,
    event_tx: Option<&tokio::sync::mpsc::Sender<crate::events::AgentEvent>>,
) {
    if let Some(controls) = controls {
        for message in controls.drain_messages() {
            push_message(agent, Message::user(message.text.clone()));
            agent
                .context
                .lock()
                .invalidate("a user message was injected");
            if let Some(id) = message.id {
                let ev = crate::events::AgentEvent::MessageInjected {
                    id,
                    text: message.text,
                };
                if let Some(tx) = event_tx {
                    let _ = tx.send(ev.clone()).await;
                }
                agent.emit(ev);
            }
        }
    }
}

/// Preserve injected input, finished background job updates, and due check-ins before a model turn.
pub(super) async fn inject_pending(
    agent: &Agent,
    controls: Option<&crate::events::StreamControls>,
    event_tx: Option<&tokio::sync::mpsc::Sender<crate::events::AgentEvent>>,
) {
    inject_pending_controls(agent, controls, event_tx).await;
    if let (Some(jobs), Some(identity)) = (
        agent.extensions.get::<bricks_tools::jobs::JobsHandle>(),
        agent.extensions.get::<crate::agents::AgentIdentity>(),
    ) {
        let compression_level = *agent.compression_level.lock();
        if let Some(text) = drain_and_format_job_updates(
            &jobs.0,
            &identity.agent_id,
            std::sync::Arc::clone(&agent.compressor),
            compression_level,
            Some(&agent.raw_refs),
        )
        .await
        {
            push_message(agent, Message::system(text));
            agent.context.lock().invalidate("background job update");
        }
    }
}

fn task_tail_snippet(task: &bricks_tools::shell::background::Task) -> Option<String> {
    use bricks_tools::shell::background::{OutputPosition, Stream};
    const MAX_LINES: usize = 15;
    const MAX_BYTES: usize = 1024;
    let mut sections = Vec::new();
    for stream in [Stream::Stdout, Stream::Stderr] {
        let page = task.read(stream, OutputPosition::Tail, MAX_LINES);
        let mut lines: Vec<String> = page.lines.into_iter().map(|(_, l)| l).collect();
        if let Some(p) = page.partial {
            lines.push(p);
        }
        if lines.is_empty() {
            continue;
        }
        let mut kept = Vec::new();
        let mut used = 0usize;
        for line in lines.into_iter().rev() {
            let cost = line.len() + 1;
            if !kept.is_empty() && used + cost > MAX_BYTES {
                break;
            }
            used += cost;
            kept.push(line);
        }
        kept.reverse();
        let mut text = kept.join("\n");
        if text.len() > MAX_BYTES {
            let mut end = MAX_BYTES;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str("...");
        }
        sections.push(format!("{}:\n{}", stream.name(), text));
    }
    (!sections.is_empty()).then(|| sections.join("\n"))
}

/// Mark finished jobs that should not trigger push notifications (`stopped` or
/// clean-exit persistent jobs) as already notified.
pub(crate) fn mark_ineligible_finished_jobs(
    registry: &bricks_tools::jobs::JobRegistry,
    agent_id: &str,
) {
    use bricks_tools::shell::background::TaskState;
    for v in registry.views(Some(agent_id)) {
        let st = v.task.state();
        if st.is_finished() {
            let is_stopped = matches!(st, TaskState::Stopped);
            let is_clean_persistent = v.persistent && !matches!(st, TaskState::Failed { .. });
            if is_stopped || is_clean_persistent {
                registry.mark_notified(&v.id, Some(agent_id));
            }
        }
    }
}

fn format_check_in(ci: &bricks_tools::jobs::JobCheckIn) -> String {
    let elapsed = bricks_types::duration::display_ms(ci.elapsed);
    let idle = bricks_types::duration::display_ms(ci.idle_for);
    let mut entry = format!(
        "- {} still running ({}): elapsed {elapsed}, idle {idle} (logs: {})",
        ci.job_id, ci.label, ci.log_dir
    );
    if let Some(tail) = &ci.tail
        && !tail.trim().is_empty()
    {
        for tline in tail.lines() {
            entry.push_str("\n  ");
            entry.push_str(tline);
        }
    }
    entry
        .push_str("\n  Check with Job if needed, or stop it if stuck; otherwise it keeps running.");
    entry
}

/// Format a finished ephemeral (promoted) job using the same `ToolReport` and
/// output compression pipeline as a direct `Bash` tool result.
async fn format_promoted_finished_job(
    line: String,
    view: &bricks_tools::jobs::JobView,
    compressor: std::sync::Arc<bricks_compression::Compressor>,
    level: bricks_compression::CompressionLevel,
    raw_refs: Option<
        &std::sync::Arc<
            parking_lot::Mutex<std::collections::HashMap<String, bricks_compression::RawRef>>,
        >,
    >,
) -> String {
    let log_paths = view.effective_log_paths();
    let logs_note = bricks_tools::jobs::format_log_summary(&log_paths);
    let status = view.task.status();
    let mut report = bricks_tools::bash::task_result_report(&view.task);
    let duration = report.duration.unwrap_or(status.elapsed);
    let output = report.render_output();
    let call_input = serde_json::json!({ "command": status.command });
    let call_id = view.id.clone();
    let (is_error, exit_code) = (report.status.is_error(), report.exit_code);
    let processed = tokio::task::spawn_blocking(move || {
        compressor.process(
            &bricks_compression::ToolOutput {
                tool: "Bash",
                input: &call_input,
                content: &output,
                is_error,
                call_id: &call_id,
                exit_code,
            },
            level,
        )
    })
    .await
    .expect("output reduction does not panic");
    if let (Some(refs), Some(r)) = (raw_refs, &processed.raw) {
        refs.lock().insert(view.id.clone(), r.clone());
    }
    if processed.transformed
        && let Some(ln) = &logs_note
        && !log_paths
            .iter()
            .all(|lp| processed.text.contains(lp) || report.notes.iter().any(|n| n.contains(lp)))
    {
        report.notes.push(format!("Full logs: {ln}"));
    }
    let rendered = report.render("Bash", duration, Some(&processed.text));
    let header_line = line
        .strip_suffix(": use `Job` `output` if needed")
        .unwrap_or(&line);
    let mut entry = format!("- {header_line}");
    if !processed.transformed
        && let Some(ln) = &logs_note
    {
        entry.push_str(&format!(" (logs: {ln})"));
    }
    entry.push('\n');
    entry.push_str(&rendered);
    entry
}

/// Atomically drain finished wake-eligible job notifications and due check-ins
/// for `agent_id` and format them inside `<background_job_update>` for internal
/// system injection.
pub(crate) async fn drain_and_format_job_updates(
    registry: &bricks_tools::jobs::JobRegistry,
    agent_id: &str,
    compressor: std::sync::Arc<bricks_compression::Compressor>,
    level: bricks_compression::CompressionLevel,
    raw_refs: Option<
        &std::sync::Arc<
            parking_lot::Mutex<std::collections::HashMap<String, bricks_compression::RawRef>>,
        >,
    >,
) -> Option<String> {
    mark_ineligible_finished_jobs(registry, agent_id);
    let finished = registry.drain_finished_notifications(agent_id);
    let check_ins = registry.take_due_check_ins(agent_id);
    if finished.is_empty() && check_ins.is_empty() {
        return None;
    }
    let mut entries: Vec<String> = Vec::with_capacity(finished.len() + check_ins.len());
    for line in finished {
        let job_id = line.split_whitespace().next();
        let view = job_id.and_then(|id| registry.view(id, Some(agent_id)));
        if let Some(v) = &view
            && !v.persistent
        {
            entries.push(
                format_promoted_finished_job(
                    line,
                    v,
                    std::sync::Arc::clone(&compressor),
                    level,
                    raw_refs,
                )
                .await,
            );
            continue;
        }
        let log_path = view.as_ref().and_then(|v| v.primary_log_path());
        let tail = view.as_ref().and_then(|v| task_tail_snippet(&v.task));
        let mut entry = format!("- {line}");
        if let Some(lp) = log_path {
            entry.push_str(&format!(" (log: {lp})"));
        }
        if let Some(tail) = tail {
            for tline in tail.lines() {
                entry.push_str("\n  ");
                entry.push_str(tline);
            }
        }
        entries.push(entry);
    }
    for ci in &check_ins {
        entries.push(format_check_in(ci));
    }
    Some(format!(
        "<background_job_update>\n{}\n</background_job_update>",
        entries.join("\n")
    ))
}

/// Answer every tool call left without a result (a run stopped while tools
/// were running), so the history stays valid for the next request. Effects
/// the tools already had are not undone; the result says so.
pub(super) fn repair_interrupted(agent: &Agent, why: &str) {
    let unanswered = compact::find_unanswered_tool_uses(&agent.messages.lock());
    if unanswered.is_empty() {
        return;
    }
    let blocks: Vec<ContentBlock> = unanswered
        .into_iter()
        .map(|id| tool_result_block(&id, interrupted_text(why), true))
        .collect();
    push_message(agent, Message::user_blocks(blocks));
}

/// Store the active and raw histories under the session id, as one pair
/// (one checkpoint for backends that publish pairs atomically, see
/// `Memory::histories_are_atomic`). Both are copied together, then the
/// locks are released before any serialization or I/O. Returns once the
/// backend has published the pair (or found it already published).
pub(crate) async fn save_session(agent: &Agent) -> Result<bool> {
    let (Some(memory), Some(session_id)) = (&agent.memory, &agent.session_id) else {
        return Ok(false);
    };
    let (histories, revision) = {
        let active = agent.messages.lock();
        let raw = agent.raw_history.lock();
        (
            bricks_memory::SessionHistories {
                active: active.clone(),
                raw: raw.clone(),
            },
            bricks_memory::SaveRevision {
                owner: agent.save_owner,
                seq: agent
                    .save_revision
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1,
            },
        )
    };
    memory
        .store_histories(session_id, histories, revision)
        .await?;
    Ok(true)
}

/// Empty the active history, keeping it as a snapshot (stored with the
/// session) and in the raw history.
pub(crate) async fn clear_context(agent: &Agent) -> Result<usize> {
    let cleared = std::mem::take(&mut *agent.messages.lock());
    let n = cleared.len();
    if n == 0 {
        return Ok(0);
    }
    let number = agent.snapshots.lock().len() + 1;
    let memory_key = match (&agent.memory, &agent.session_id) {
        (Some(memory), Some(session_id)) => {
            let key = bricks_memory::session_keys::snapshot(session_id, number);
            memory.store(&key, &cleared).await?;
            Some(key)
        }
        _ => None,
    };
    agent.snapshots.lock().push(crate::CompactionSnapshot {
        number,
        messages: cleared,
        memory_key,
    });
    agent.compaction_state.lock().applied = number;
    // The instructions of active skills left with the context.
    agent.clear_skills();
    agent.read_file_state.clear();
    agent.instruction_files.lock().mark_compacted();
    agent.memory_files.lock().mark_compacted();
    agent.mark_plan_needs_reinject();
    agent.request_env.mark_full_git();
    agent
        .context
        .lock()
        .invalidate("the active context was cleared");
    save_session(agent).await?;
    Ok(n)
}

/// Cut the active history before `position` (a past user message is being
/// revised). The history as it was is kept as a snapshot (stored with the
/// session) and stays in the raw history. Returns the messages removed.
pub(crate) async fn revise_context(agent: &Agent, position: usize) -> Result<usize> {
    let before = agent.messages.lock().clone();
    if position > before.len() {
        return Err(BricksError::InvalidInput(format!(
            "the revised message is not in the active context ({position} of {})",
            before.len()
        )));
    }
    let removed = before.len() - position;
    let number = agent.snapshots.lock().len() + 1;
    let memory_key = match (&agent.memory, &agent.session_id) {
        (Some(memory), Some(session_id)) => {
            let key = bricks_memory::session_keys::snapshot(session_id, number);
            memory.store(&key, &before).await?;
            Some(key)
        }
        _ => None,
    };
    let dropped_memory_update = before[position..]
        .iter()
        .any(crate::memory_files::is_memory_update_message);
    let dropped_plan_block = before[position..]
        .iter()
        .any(crate::compact::is_plan_block_message);
    agent.snapshots.lock().push(crate::CompactionSnapshot {
        number,
        messages: before,
        memory_key,
    });
    agent.compaction_state.lock().applied = number;
    let kept = {
        let mut messages = agent.messages.lock();
        messages.truncate(position);
        messages.clone()
    };
    agent.forget_skills_absent_from(&kept);
    agent.read_file_state.clear();
    if position == 0 {
        agent.instruction_files.lock().mark_compacted();
        agent.memory_files.lock().mark_compacted();
        agent.mark_plan_needs_reinject();
        agent.request_env.mark_full_git();
    } else {
        if dropped_memory_update {
            agent.memory_files.lock().restore_initial_hashes();
        }
        if dropped_plan_block {
            agent.mark_plan_needs_reinject();
        }
    }
    agent
        .context
        .lock()
        .invalidate("a past message was revised");
    save_session(agent).await?;
    Ok(removed)
}

/// Load the stored history of the agent's session into it, when it has none
/// yet: the active and raw histories (one stored pair) and the
/// pre-compaction snapshots. The context is then an estimate of the whole
/// history until the next measurement. Returns the number of messages
/// loaded, `None` when there was nothing to load.
pub(crate) async fn load_session_history(agent: &Agent) -> Result<Option<usize>> {
    let (Some(memory), Some(session_id)) = (&agent.memory, &agent.session_id) else {
        return Ok(None);
    };
    if !agent.messages.lock().is_empty() {
        return Ok(None);
    }
    // Both histories from one stored pair (one generation).
    let stored = memory.load_histories(session_id).await?;
    let history = stored.active;
    if history.is_empty() {
        return Ok(None);
    }
    let count = history.len();
    // An older session without a raw history starts from the active one.
    let raw = if stored.raw.is_empty() {
        history.clone()
    } else {
        stored.raw
    };
    // Pre-compaction snapshots, numbered from 1 without gaps; later
    // compactions continue the numbering instead of overwriting.
    let mut snapshots = Vec::new();
    loop {
        let number = snapshots.len() + 1;
        let key = bricks_memory::session_keys::snapshot(session_id, number);
        match memory.load(&key).await {
            Ok(messages) if !messages.is_empty() => snapshots.push(crate::CompactionSnapshot {
                number,
                messages,
                memory_key: Some(key),
            }),
            _ => break,
        }
    }
    *agent.raw_history.lock() = raw;
    agent.compaction_state.lock().applied = snapshots.len();
    *agent.snapshots.lock() = snapshots;
    agent.messages.lock().extend(history);
    agent.mark_plan_needs_reinject();
    agent
        .context
        .lock()
        .invalidate("the session was restored from storage");
    Ok(Some(count))
}
