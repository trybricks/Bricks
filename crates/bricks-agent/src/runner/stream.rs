//! The answer of a request as it streams, and the calls started from it
//! before it ends.

use super::tools::{FinishedCall, UNPLACED, call_future};
use crate::Agent;
use crate::events::AgentEvent;
use bricks_provider::StreamAccumulator;
use bricks_tools::ToolContext;
use bricks_tools::permissions::PermissionPolicy;
use bricks_types::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const TOOL_INPUT_DELTA_BATCH_BYTES: usize = 512;
const TOOL_INPUT_DELTA_FLUSH_INTERVAL: Duration = Duration::from_millis(100);

struct ToolInputStreamState {
    id: String,
    name: String,
    pending_delta: String,
    bytes: usize,
    last_flush: Instant,
}

async fn emit_tool_input_start(
    agent: &Agent,
    event_tx: &mpsc::Sender<AgentEvent>,
    id: String,
    name: String,
) {
    let ev = AgentEvent::ToolInputStart { id, name };
    let _ = event_tx.send(ev.clone()).await;
    agent.emit(ev);
}

async fn emit_tool_input_delta(
    agent: &Agent,
    event_tx: &mpsc::Sender<AgentEvent>,
    id: String,
    name: String,
    delta: String,
    bytes: usize,
) {
    let ev = AgentEvent::ToolInputDelta {
        id,
        name,
        delta,
        bytes,
    };
    let _ = event_tx.send(ev.clone()).await;
    agent.emit(ev);
}

async fn flush_remaining_tool_inputs(
    agent: &Agent,
    event_tx: &mpsc::Sender<AgentEvent>,
    active: &mut HashMap<String, ToolInputStreamState>,
    order: &mut Vec<String>,
) {
    for id in order.drain(..) {
        if let Some(state) = active.remove(&id)
            && !state.pending_delta.is_empty()
        {
            emit_tool_input_delta(
                agent,
                event_tx,
                state.id,
                state.name,
                state.pending_delta,
                state.bytes,
            )
            .await;
        }
    }
}

/// How the reception of an answer ended.
pub(super) enum Received {
    /// The stream ended (complete or not: the accumulator says).
    Ended,
    /// The run was cancelled.
    Cancelled,
    /// The provider reported an error in the stream.
    Failed(BricksError),
}

/// The calls started while the answer streamed: those still running, those
/// finished, and the ids of all of them.
pub(super) type EarlyCalls<'a> = (
    futures::stream::FuturesUnordered<futures::future::BoxFuture<'a, FinishedCall>>,
    Vec<FinishedCall>,
    std::collections::HashSet<String>,
);

/// Receive the answer into `accumulator`, forwarding its text and thinking.
///
/// With `async_tool_calls` (`early_start`), each call starts as soon as it is
/// complete in the stream, while the model still writes the rest. Those calls
/// are awaited with the others by the round and stop with the turn. A
/// `Skill` call waits for the answer: its activation is committed in the
/// order of the calls.
#[allow(clippy::too_many_arguments)]
pub(super) async fn receive<'a>(
    agent: &'a Agent,
    event_tx: &mpsc::Sender<AgentEvent>,
    tool_ctx: &ToolContext,
    permissions: &Arc<dyn PermissionPolicy>,
    cancel: &tokio_util::sync::CancellationToken,
    turn: u32,
    early_start: bool,
    tool_choice_none: bool,
    streaming: bool,
    rx: &mut mpsc::Receiver<StreamPart>,
    accumulator: &mut StreamAccumulator,
) -> (EarlyCalls<'a>, Received) {
    let mut early: futures::stream::FuturesUnordered<futures::future::BoxFuture<'_, FinishedCall>> =
        futures::stream::FuturesUnordered::new();
    let mut early_done: Vec<FinishedCall> = Vec::new();
    let mut early_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut active_tool_inputs: HashMap<String, ToolInputStreamState> = HashMap::new();
    let mut tool_input_order: Vec<String> = Vec::new();
    // Stop early-starting further calls once a non-concurrent-safe call arrives
    // in the stream so wave ordering is preserved; `Skill` (deferred) and
    // concurrency-cap skips do not block subsequent concurrent-safe tools.
    let mut early_blocked = false;

    let idle_sleep = tokio::time::sleep(agent.stream_idle_timeout);
    tokio::pin!(idle_sleep);

    // Process stream events (with cancellation and idle timeout support)
    let mut received = Received::Ended;
    loop {
        tokio::select! {
            // A cancellation is seen first: no call starts after it.
            biased;
            _ = cancel.cancelled() => {
                received = Received::Cancelled;
                break;
            }
            Some(call) = futures::StreamExt::next(&mut early), if !early.is_empty() => {
                early_done.push(call);
            }
            _ = &mut idle_sleep, if streaming => {
                received = Received::Failed(BricksError::StreamInterrupted {
                    kind: StreamErrorKind::IdleTimeout,
                    message: format!(
                        "stream idle for {} secs with no events",
                        agent.stream_idle_timeout.as_secs()
                    ),
                });
                break;
            }
            part = rx.recv() => {
                match part {
                    Some(part) => {
                        if streaming {
                            idle_sleep
                                .as_mut()
                                .reset(tokio::time::Instant::now() + agent.stream_idle_timeout);
                        }
                        let closed = match &part {
                            StreamPart::ToolInputEnd { id }
                            | StreamPart::ToolCall { id, .. }
                                if early_start && !tool_choice_none =>
                            {
                                Some(id.clone())
                            }
                            _ => None,
                        };
                        match &part {
                            StreamPart::ToolInputStart {
                                id,
                                tool_name,
                                server_tool: false,
                            } => {
                                if active_tool_inputs
                                    .insert(
                                        id.clone(),
                                        ToolInputStreamState {
                                            id: id.clone(),
                                            name: tool_name.clone(),
                                            pending_delta: String::new(),
                                            bytes: 0,
                                            last_flush: Instant::now(),
                                        },
                                    )
                                    .is_none()
                                {
                                    tool_input_order.push(id.clone());
                                }
                                emit_tool_input_start(
                                    agent,
                                    event_tx,
                                    id.clone(),
                                    tool_name.clone(),
                                )
                                .await;
                            }
                            StreamPart::ToolInputDelta { id, delta } => {
                                if let Some(state) = active_tool_inputs.get_mut(id) {
                                    state.pending_delta.push_str(delta);
                                    state.bytes += delta.len();
                                    if !state.pending_delta.is_empty()
                                        && (state.pending_delta.len()
                                            >= TOOL_INPUT_DELTA_BATCH_BYTES
                                            || state.last_flush.elapsed()
                                                >= TOOL_INPUT_DELTA_FLUSH_INTERVAL)
                                    {
                                        let delta = std::mem::take(&mut state.pending_delta);
                                        let id = state.id.clone();
                                        let name = state.name.clone();
                                        let bytes = state.bytes;
                                        state.last_flush = Instant::now();
                                        emit_tool_input_delta(
                                            agent, event_tx, id, name, delta, bytes,
                                        )
                                        .await;
                                    }
                                }
                            }
                            StreamPart::ToolInputEnd { id } => {
                                if let Some(state) = active_tool_inputs.remove(id)
                                    && !state.pending_delta.is_empty()
                                {
                                    emit_tool_input_delta(
                                        agent,
                                        event_tx,
                                        state.id,
                                        state.name,
                                        state.pending_delta,
                                        state.bytes,
                                    )
                                    .await;
                                }
                            }
                            StreamPart::TextDelta { delta, .. } => {
                                let _ = event_tx.send(AgentEvent::TextDelta(delta.clone())).await;
                                agent.emit(AgentEvent::TextDelta(delta.clone()));
                            }
                            StreamPart::ReasoningDelta { delta, .. } => {
                                let _ = event_tx
                                    .send(AgentEvent::ThinkingDelta(delta.clone()))
                                    .await;
                                agent.emit(AgentEvent::ThinkingDelta(delta.clone()));
                            }
                            StreamPart::Error { message, kind } => {
                                received = Received::Failed(BricksError::StreamInterrupted {
                                    kind: *kind,
                                    message: message.clone(),
                                });
                                break;
                            }
                            _ => {}
                        }
                        accumulator.process_part(part);
                        if !tool_choice_none
                            && let Some((id, name, input)) =
                                closed.as_deref().and_then(|id| accumulator.tool_use(id))
                        {
                            let is_safe = agent
                                .tool_by_name(&name)
                                .is_none_or(|t| t.is_concurrent_safe_ctx(&input, tool_ctx));
                            if !is_safe {
                                early_blocked = true;
                            } else if !early_blocked
                                && name != "Skill"
                                && early.len() < super::MAX_CONCURRENT_TOOL_CALLS
                                && early_ids.insert(id.clone())
                            {
                                let (ev_name, ev_input) =
                                    super::dispatch::display_deferred_call(agent, &name, &input);
                                let start = AgentEvent::ToolStart {
                                    name: ev_name,
                                    id: id.clone(),
                                    input: ev_input,
                                };
                                let _ = event_tx.send(start.clone()).await;
                                agent.emit(start);
                                let names = super::context::offered_tool_names(agent);
                                let cost = agent.cumulative_usage.lock().cost_usd.unwrap_or(0.0);
                                // The answer is not in the history yet: it will be.
                                let message_count = agent.messages.lock().len() + 1;
                                early.push(call_future(
                                    agent,
                                    tool_ctx,
                                    permissions,
                                    &names,
                                    UNPLACED,
                                    (id, name, input),
                                    turn,
                                    cost,
                                    message_count,
                                    false,
                                ));
                            }
                        }
                    }
                    None => {
                        flush_remaining_tool_inputs(
                            agent,
                            event_tx,
                            &mut active_tool_inputs,
                            &mut tool_input_order,
                        )
                        .await;
                        break; // Stream ended
                    }
                }
            }
        }
    }
    ((early, early_done, early_ids), received)
}
