//! Single-turn request, stream reception, retry decisions, and partial persistence.

use super::context::run_compaction;
use super::stream::{self, EarlyCalls, Received};
use super::tools::keep_interrupted_answer;
use super::{
    rand_jitter, record_breakdown, retry_budget_refusal, retry_delay, retry_label, retry_notice,
    send,
};
use crate::Agent;
use crate::events::{AgentEvent, CompactReason};
use bricks_provider::{CompletionRequest, CompletionResponse, Provider, StreamAccumulator};
use bricks_tools::ToolContext;
use bricks_tools::permissions::PermissionPolicy;
use bricks_types::*;
use std::sync::Arc;
use tokio::sync::mpsc;

pub(super) const MAX_RETRIES: u32 = 3;
pub(super) const MAX_STREAM_RECOVERIES: u32 = 5;

pub(super) enum AttemptOutcome<'a> {
    Response {
        response: Box<CompletionResponse>,
        early: EarlyCalls<'a>,
    },
    CompactRedo,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_turn_attempt<'a>(
    agent: &'a Agent,
    provider: &Arc<dyn Provider>,
    model: &str,
    request: &mut CompletionRequest,
    turn: u32,
    sent_version: &mut u64,
    overflow_recoveries: &mut u32,
    stream_recoveries: &mut u32,
    event_tx: &mpsc::Sender<AgentEvent>,
    tool_ctx: &ToolContext,
    permissions: &Arc<dyn PermissionPolicy>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<AttemptOutcome<'a>> {
    let mut retry_count = 0u32;

    loop {
        let stream = loop {
            let req_clone = request.clone();
            let outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(BricksError::Cancelled),
                result = provider.complete(req_clone) => result,
                _ = tokio::time::sleep(agent.response_timeout) => {
                    Err(BricksError::StreamInterrupted {
                        kind: StreamErrorKind::IdleTimeout,
                        message: format!(
                            "provider did not respond within {} secs",
                            agent.response_timeout.as_secs()
                        ),
                    })
                }
            };
            match outcome {
                Ok(stream) => break stream,
                Err(e)
                    if e.is_context_overflow()
                        && *overflow_recoveries
                            < agent.context.lock().policy().max_overflow_recoveries =>
                {
                    *overflow_recoveries += 1;
                    send(
                        agent,
                        Some(event_tx),
                        AgentEvent::Status(format!(
                            "The server refused the request as too long ({e}); compacting."
                        )),
                    )
                    .await;
                    let outcome = run_compaction(
                        agent,
                        CompactReason::ContextOverflow,
                        true,
                        Some(event_tx),
                        cancel,
                    )
                    .await;
                    if outcome == crate::compact::CompactionOutcome::Cancelled {
                        return Err(BricksError::Cancelled);
                    }
                    if !outcome.is_compacted() {
                        return Err(e);
                    }
                    request.messages = agent.messages.lock().clone();
                    record_breakdown(agent, request, turn);
                    *sent_version = agent.context.lock().version();
                    continue;
                }
                Err(e) if e.is_retryable() && retry_count < MAX_RETRIES => {
                    retry_count += 1;
                    let server = e.retry_after();
                    if let Some(asked) = server
                        && asked > agent.retry_after_max_wait
                    {
                        let refusal = retry_budget_refusal(&e, asked, agent.retry_after_max_wait);
                        tracing::warn!("{refusal}");
                        return Err(refusal);
                    }
                    let delay = retry_delay(retry_count, rand_jitter(), server);
                    let notice = retry_notice(&e, retry_count, MAX_RETRIES, delay);
                    tracing::warn!(
                        "{}: retry {}/{} in {} ms",
                        retry_label(&e),
                        retry_count,
                        MAX_RETRIES,
                        delay.as_millis()
                    );
                    send(agent, Some(event_tx), AgentEvent::Status(notice)).await;
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = cancel.cancelled() => return Err(BricksError::Cancelled),
                    }
                    continue;
                }
                Err(e) => return Err(e),
            }
        };

        let _ = event_tx
            .send(AgentEvent::ModelResponseStart {
                turn,
                model: model.to_string(),
            })
            .await;

        let streaming = stream.is_streaming();
        let tool_choice_none = request.effective_tool_choice() == Some(ToolChoice::None);
        let mut rx = stream.into_receiver();
        let mut accumulator = StreamAccumulator::new();
        let ((early, early_done, early_ids), received) = stream::receive(
            agent,
            event_tx,
            tool_ctx,
            permissions,
            cancel,
            turn,
            provider.async_tool_calls(),
            tool_choice_none,
            streaming,
            &mut rx,
            &mut accumulator,
        )
        .await;
        // Drop the stream receiver immediately so the provider's reader task
        // notices `tx.closed()` and tears down the HTTP socket before any retry
        // wait or error return.
        drop(rx);

        let partial = accumulator.partial_blocks();

        let err = match received {
            Received::Cancelled => {
                keep_interrupted_answer(
                    agent,
                    event_tx,
                    tool_ctx,
                    partial,
                    early,
                    early_done,
                    &early_ids,
                    "cancelled by the user",
                )
                .await;
                crate::agents::spawn::settle_children(
                    &agent.extensions,
                    std::time::Duration::from_secs(10),
                )
                .await;
                return Err(BricksError::Cancelled);
            }
            Received::Failed(e) => {
                let allowed = agent.context.lock().policy().max_overflow_recoveries;
                if e.is_context_overflow() && *overflow_recoveries < allowed && early_ids.is_empty()
                {
                    *overflow_recoveries += 1;
                    let outcome = run_compaction(
                        agent,
                        CompactReason::ContextOverflow,
                        true,
                        Some(event_tx),
                        cancel,
                    )
                    .await;
                    if outcome == crate::compact::CompactionOutcome::Cancelled {
                        return Err(BricksError::Cancelled);
                    }
                    if outcome.is_compacted() {
                        return Ok(AttemptOutcome::CompactRedo);
                    }
                }
                e
            }
            Received::Ended => match accumulator.into_response() {
                Ok(response) => {
                    *overflow_recoveries = 0;
                    *stream_recoveries = 0;
                    return Ok(AttemptOutcome::Response {
                        response: Box::new(response),
                        early: (early, early_done, early_ids),
                    });
                }
                Err(e) => e,
            },
        };

        if err.is_retryable() && early_ids.is_empty() && *stream_recoveries < MAX_STREAM_RECOVERIES
        {
            drop(early);
            *stream_recoveries += 1;
            let delay = retry_delay(*stream_recoveries, rand_jitter(), err.retry_after());
            send(
                agent,
                Some(event_tx),
                AgentEvent::StreamRetry {
                    attempt: *stream_recoveries,
                    max: MAX_STREAM_RECOVERIES,
                    reason: err.to_string(),
                    delay_ms: delay.as_millis() as u64,
                },
            )
            .await;
            retry_count = 0;
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = cancel.cancelled() => return Err(BricksError::Cancelled),
            }
            continue;
        }

        keep_interrupted_answer(
            agent,
            event_tx,
            tool_ctx,
            partial,
            early,
            early_done,
            &early_ids,
            "interrupted by an error",
        )
        .await;
        return Err(err);
    }
}
