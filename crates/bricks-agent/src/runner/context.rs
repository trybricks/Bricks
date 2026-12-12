//! The context of a request: tool-result budgets, compaction and the request's
//! preparation (tools offered, measurement, pre-flight).

use super::history::save_session;
use super::{record_run_usage, send};
use crate::Agent;
use crate::context::{
    BudgetDecision, ContextPolicy, ContextStatus, Estimator, ModelView, RequestView,
};
use crate::events::{AgentEvent, CompactReason};
use bricks_provider::CompletionRequest;
use bricks_types::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;

/// Equivalent char weights for non-text media inside the active context,
/// derived from [`ContextPolicy`] token estimates (~4 chars per token).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MediaWeights {
    pub image_chars: usize,
    pub video_chars: usize,
    pub document_chars: usize,
}

impl Default for MediaWeights {
    fn default() -> Self {
        Self::from_policy(&ContextPolicy::default())
    }
}

impl MediaWeights {
    pub(crate) fn from_policy(policy: &ContextPolicy) -> Self {
        let chars = |tokens: u64| usize::try_from(tokens.saturating_mul(4)).unwrap_or(usize::MAX);
        Self {
            image_chars: chars(policy.image_tokens),
            video_chars: chars(policy.document_tokens),
            document_chars: chars(policy.document_tokens),
        }
    }
}

fn content_block_len(block: &ContentBlock, weights: MediaWeights) -> usize {
    match block {
        ContentBlock::Text { text } => text.len(),
        ContentBlock::Image { source } => source
            .data
            .as_deref()
            .and_then(bricks_tools::image_prep::estimate_image_tokens_from_base64)
            .map(|tokens| usize::try_from(tokens.saturating_mul(4)).unwrap_or(usize::MAX))
            .unwrap_or(weights.image_chars),
        ContentBlock::Audio { .. } => weights.image_chars,
        ContentBlock::Video { .. } => weights.video_chars,
        ContentBlock::Document { .. } => weights.document_chars,
        _ => 0,
    }
}

fn tool_result_len(content: &ToolResultContent, weights: MediaWeights) -> usize {
    match content {
        ToolResultContent::Text(t) => t.len(),
        ToolResultContent::Blocks(b) => b.iter().map(|bb| content_block_len(bb, weights)).sum(),
    }
}

/// Remove the oldest tool results from the active history when their total
/// size exceeds `budget_chars`, replacing each with a placeholder.
/// Returns whether anything was removed. See
/// [`apply_tool_result_budget_with`] to say where the removed text can be
/// read back.
pub fn apply_tool_result_budget(messages: &mut [Message], budget_chars: usize) -> bool {
    apply_tool_result_budget_with(messages, budget_chars, |_, len| {
        format!(
            "[tool result removed from the active context to save space ({len} chars); it was \
             not saved — run the tool again if you need it]"
        )
    })
}

/// The smallest budget of tool results kept in the active history.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) const MIN_TOOL_RESULT_BUDGET: usize = 50_000;

/// Chars of tool results kept in the active history: the configured budget,
/// or else a quarter of the model's declared input (about four chars a
/// token), never under [`MIN_TOOL_RESULT_BUDGET`]. Beyond, compaction
/// takes over.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn tool_result_budget(configured: Option<usize>, model: &ModelView) -> usize {
    configured.unwrap_or_else(|| {
        usize::try_from(model.limits.max_input_tokens)
            .unwrap_or(usize::MAX)
            .max(MIN_TOOL_RESULT_BUDGET)
    })
}

/// Like [`apply_tool_result_budget`]; `placeholder(tool_use_id, len)` writes
/// the replacement text (normally naming the saved original). The six most
/// recent messages are never touched.
pub fn apply_tool_result_budget_with(
    messages: &mut [Message],
    budget_chars: usize,
    placeholder: impl FnMut(&str, usize) -> String,
) -> bool {
    apply_tool_result_budget_protected(
        messages,
        budget_chars,
        MediaWeights::default(),
        &[],
        placeholder,
    )
}

/// A tool result carrying one of `protected` (the markers of active skill
/// activations) is neither counted nor removed: those instructions stay.
fn is_protected(content: &ToolResultContent, protected: &[String]) -> bool {
    !protected.is_empty()
        && match content {
            ToolResultContent::Text(t) => protected.iter().any(|p| t.contains(p.as_str())),
            ToolResultContent::Blocks(b) => b.iter().any(|bb| {
                matches!(bb, ContentBlock::Text { text } if protected.iter().any(|p| text.contains(p.as_str())))
            }),
        }
}

fn collect_protected_tool_use_ids(messages: &[Message]) -> HashSet<String> {
    let mut ids = HashSet::new();
    for msg in messages {
        if let MessageContent::Blocks(blocks) = &msg.content {
            for b in blocks {
                if let ContentBlock::ToolUse { id, name, .. } = b
                    && name == crate::deferred::LOAD_TOOLS
                {
                    ids.insert(id.clone());
                }
            }
        }
    }
    ids
}

fn is_media_marker(text: &str) -> bool {
    text.starts_with(bricks_tools::TOOL_IMAGE_MARK)
        || text.starts_with(bricks_tools::TOOL_VIDEO_MARK)
}

fn extract_media_path(text: &str) -> Option<String> {
    for mark in [bricks_tools::TOOL_IMAGE_MARK, bricks_tools::TOOL_VIDEO_MARK] {
        if let Some(rest) = text.strip_prefix(mark)
            && let Some((_, after_id)) = rest.split_once("] ")
            && let Some((path, _)) = after_id.split_once(", ")
        {
            let trimmed = path.trim();
            if !trimmed.is_empty() && trimmed != "(no path)" {
                return Some(trimmed.to_string());
            }
        }
    }
    for line in text.lines() {
        for prefix in ["Image ", "Video "] {
            if let Some(rest) = line.strip_prefix(prefix)
                && let Some((path, _)) = rest.split_once(": ")
            {
                let trimmed = path.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

fn media_eviction_placeholder(path: Option<&str>, size: usize) -> String {
    match path {
        Some(p) => format!(
            "[media removed from active context to save space ({size} chars); re-read {p} if needed]"
        ),
        None => format!(
            "[media removed from active context to save space ({size} chars); re-read the file if needed]"
        ),
    }
}

fn content_has_media(content: &ToolResultContent) -> bool {
    match content {
        ToolResultContent::Text(_) => false,
        ToolResultContent::Blocks(blocks) => blocks.iter().any(|b| {
            matches!(
                b,
                ContentBlock::Image { .. }
                    | ContentBlock::Video { .. }
                    | ContentBlock::Audio { .. }
                    | ContentBlock::Document { .. }
            )
        }),
    }
}

fn path_from_tool_result(content: &ToolResultContent) -> Option<String> {
    let ToolResultContent::Blocks(blocks) = content else {
        return None;
    };
    for b in blocks {
        if let ContentBlock::Text { text } = b
            && let Some(p) = extract_media_path(text)
        {
            return Some(p);
        }
    }
    None
}

/// [`apply_tool_result_budget_with`], keeping the results that carry an
/// active skill activation or `LoadTools` activation, and counting + evicting
/// tool-produced media blocks (`Image`, `Video`, etc.) by weight.
pub(crate) fn apply_tool_result_budget_protected(
    messages: &mut [Message],
    budget_chars: usize,
    weights: MediaWeights,
    protected: &[String],
    mut placeholder: impl FnMut(&str, usize) -> String,
) -> bool {
    let protected_ids = collect_protected_tool_use_ids(messages);

    let total: usize = messages
        .iter()
        .flat_map(|m| match &m.content {
            MessageContent::Blocks(blocks) => blocks
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        ..
                    } if !protected_ids.contains(tool_use_id)
                        && !is_protected(content, protected) =>
                    {
                        Some(tool_result_len(content, weights))
                    }
                    ContentBlock::Image { .. }
                    | ContentBlock::Video { .. }
                    | ContentBlock::Audio { .. }
                    | ContentBlock::Document { .. } => Some(content_block_len(b, weights)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            _ => vec![],
        })
        .sum();
    if total <= budget_chars {
        return false;
    }

    let keep_recent = 6;
    let truncatable_end = messages.len().saturating_sub(keep_recent);
    let mut freed = 0usize;
    let target_free = total - budget_chars;
    let mut changed = false;

    for msg in messages[..truncatable_end].iter_mut() {
        if freed >= target_free {
            break;
        }
        if let MessageContent::Blocks(blocks) = &mut msg.content {
            let mut i = 0usize;
            while i < blocks.len() && freed < target_free {
                let media_pair_info = match (blocks.get(i), blocks.get(i + 1)) {
                    (Some(ContentBlock::Text { text }), Some(next))
                        if is_media_marker(text)
                            && matches!(
                                next,
                                ContentBlock::Image { .. }
                                    | ContentBlock::Video { .. }
                                    | ContentBlock::Audio { .. }
                                    | ContentBlock::Document { .. }
                            ) =>
                    {
                        Some((content_block_len(next, weights), extract_media_path(text)))
                    }
                    _ => None,
                };
                if let Some((size, path)) = media_pair_info {
                    blocks[i] = ContentBlock::Text {
                        text: media_eviction_placeholder(path.as_deref(), size),
                    };
                    blocks.remove(i + 1);
                    freed += size;
                    changed = true;
                    i += 1;
                    continue;
                }
                match &mut blocks[i] {
                    ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        ..
                    } => {
                        let size = tool_result_len(content, weights);
                        let already = matches!(
                            content,
                            ToolResultContent::Text(t)
                                if t.starts_with("[tool result removed")
                                    || t.starts_with("[media removed")
                        );
                        if size > 200
                            && !already
                            && !protected_ids.contains(tool_use_id)
                            && !is_protected(content, protected)
                        {
                            let replacement = if content_has_media(content) {
                                media_eviction_placeholder(
                                    path_from_tool_result(content).as_deref(),
                                    size,
                                )
                            } else {
                                placeholder(tool_use_id, size)
                            };
                            freed += size;
                            *content = ToolResultContent::Text(replacement);
                            changed = true;
                        }
                        i += 1;
                    }
                    ContentBlock::Image { .. }
                    | ContentBlock::Video { .. }
                    | ContentBlock::Audio { .. }
                    | ContentBlock::Document { .. } => {
                        let size = content_block_len(&blocks[i], weights);
                        blocks[i] = ContentBlock::Text {
                            text: media_eviction_placeholder(None, size),
                        };
                        freed += size;
                        changed = true;
                        i += 1;
                    }
                    _ => {
                        i += 1;
                    }
                }
            }
        }
    }
    changed
}

const MICROCOMPACT_MIN_RESULT_CHARS: usize = 500;
const MICROCOMPACT_PLACEHOLDER_OVERHEAD_TOKENS: u64 = 25;

#[derive(Debug, Default)]
pub(crate) struct MicrocompactOutcome {
    pub changed: bool,
    pub evicted_ids: Vec<String>,
    pub tokens_freed: u64,
}

fn is_eviction_placeholder(content: &ToolResultContent) -> bool {
    matches!(
        content,
        ToolResultContent::Text(t)
            if t.starts_with("[tool result removed") || t.starts_with("[media removed")
    )
}

fn is_media_block(block: &ContentBlock) -> bool {
    matches!(
        block,
        ContentBlock::Image { .. }
            | ContentBlock::Video { .. }
            | ContentBlock::Audio { .. }
            | ContentBlock::Document { .. }
    )
}

/// Find the message index where the `keep_recent_groups` most recent assistant
/// tool-call groups start, plus every `tool_use_id` inside that protected tail.
fn find_protected_tail_start(
    messages: &[Message],
    keep_recent_groups: usize,
) -> (usize, HashSet<String>) {
    if keep_recent_groups == 0 {
        return (messages.len(), HashSet::new());
    }
    let group_starts: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(i, m)| (m.role == Role::Assistant && m.has_tool_use()).then_some(i))
        .collect();
    if group_starts.len() <= keep_recent_groups {
        return (0, HashSet::new());
    }
    let cutoff = group_starts[group_starts.len() - keep_recent_groups];
    let mut protected_ids = HashSet::new();
    for m in &messages[cutoff..] {
        if let MessageContent::Blocks(blocks) = &m.content {
            for b in blocks {
                if let ContentBlock::ToolUse { id, .. } = b {
                    protected_ids.insert(id.clone());
                }
            }
        }
    }
    (cutoff, protected_ids)
}

fn block_savings_tokens(block: &ContentBlock, est: &Estimator) -> u64 {
    est.block(block)
        .tokens
        .saturating_sub(MICROCOMPACT_PLACEHOLDER_OVERHEAD_TOKENS)
}

fn scan_microcompact_savings(
    slice: &[Message],
    weights: MediaWeights,
    est: &Estimator,
    protected_ids: &HashSet<String>,
    protected_skills: &[String],
) -> (u64, u64) {
    let mut normal_tokens = 0u64;
    let mut error_tokens = 0u64;

    for msg in slice {
        let MessageContent::Blocks(blocks) = &msg.content else {
            continue;
        };
        let mut i = 0usize;
        while i < blocks.len() {
            if let (Some(ContentBlock::Text { text }), Some(next)) =
                (blocks.get(i), blocks.get(i + 1))
                && is_media_marker(text)
                && is_media_block(next)
            {
                normal_tokens += block_savings_tokens(next, est);
                i += 2;
                continue;
            }
            match &blocks[i] {
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    let size = tool_result_len(content, weights);
                    if size > MICROCOMPACT_MIN_RESULT_CHARS
                        && !is_eviction_placeholder(content)
                        && !protected_ids.contains(tool_use_id)
                        && !is_protected(content, protected_skills)
                    {
                        let saved = block_savings_tokens(&blocks[i], est);
                        if *is_error == Some(true) {
                            error_tokens += saved;
                        } else {
                            normal_tokens += saved;
                        }
                    }
                }
                b if is_media_block(b) => {
                    normal_tokens += block_savings_tokens(b, est);
                }
                _ => {}
            }
            i += 1;
        }
    }
    (normal_tokens, error_tokens)
}

struct MicrocompactPassCtx<'a> {
    weights: MediaWeights,
    est: &'a Estimator,
    protected_ids: &'a HashSet<String>,
    protected_skills: &'a [String],
    evict_errors: bool,
}

fn run_microcompact_pass(
    slice: &mut [Message],
    ctx: &MicrocompactPassCtx<'_>,
    placeholder: &mut impl FnMut(&str, usize) -> String,
    outcome: &mut MicrocompactOutcome,
) {
    for msg in slice.iter_mut() {
        let MessageContent::Blocks(blocks) = &mut msg.content else {
            continue;
        };
        let mut i = 0usize;
        while i < blocks.len() {
            let media_pair_info = match (blocks.get(i), blocks.get(i + 1)) {
                (Some(ContentBlock::Text { text }), Some(next))
                    if is_media_marker(text) && is_media_block(next) =>
                {
                    Some((
                        content_block_len(next, ctx.weights),
                        block_savings_tokens(next, ctx.est),
                        extract_media_path(text),
                    ))
                }
                _ => None,
            };
            if let Some((size, saved_tokens, path)) = media_pair_info {
                blocks[i] = ContentBlock::Text {
                    text: media_eviction_placeholder(path.as_deref(), size),
                };
                blocks.remove(i + 1);
                outcome.tokens_freed += saved_tokens;
                outcome.changed = true;
                i += 1;
                continue;
            }
            let saved_tokens = block_savings_tokens(&blocks[i], ctx.est);
            match &mut blocks[i] {
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    let is_err = *is_error == Some(true);
                    let size = tool_result_len(content, ctx.weights);
                    if size > MICROCOMPACT_MIN_RESULT_CHARS
                        && (!is_err || ctx.evict_errors)
                        && !is_eviction_placeholder(content)
                        && !ctx.protected_ids.contains(tool_use_id)
                        && !is_protected(content, ctx.protected_skills)
                    {
                        let replacement = if content_has_media(content) {
                            media_eviction_placeholder(
                                path_from_tool_result(content).as_deref(),
                                size,
                            )
                        } else {
                            placeholder(tool_use_id, size)
                        };
                        outcome.evicted_ids.push(tool_use_id.clone());
                        outcome.tokens_freed += saved_tokens;
                        *content = ToolResultContent::Text(replacement);
                        outcome.changed = true;
                    }
                    i += 1;
                }
                b if is_media_block(b) => {
                    let size = content_block_len(b, ctx.weights);
                    blocks[i] = ContentBlock::Text {
                        text: media_eviction_placeholder(None, size),
                    };
                    outcome.tokens_freed += saved_tokens;
                    outcome.changed = true;
                    i += 1;
                }
                _ => {
                    i += 1;
                }
            }
        }
    }
}

/// KV-cache-friendly late microcompaction with dual triggers:
/// - **TokenPressure**: fires at `effective_microcompact_trigger_ratio` (~75%
///   of `input_limit`), gated by `microcompact_min_savings` hysteresis.
/// - **TimeBased**: fires proactively when `idle_prune_due` is set (the
///   provider's KV cache has likely expired).
///
/// Keeps the `microcompact_keep_recent_groups` most recent assistant tool-call
/// groups intact, ignores small results (`<= 500` chars), protects `LoadTools`
/// and active skill activations, and protects `is_error: Some(true)` results
/// outside an emergency pass when normal pruning cannot relieve extreme
/// pressure (`context_used > compact_threshold * input_limit`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn microcompact_messages(
    messages: &mut [Message],
    status: &ContextStatus,
    policy: &ContextPolicy,
    est: &Estimator,
    weights: MediaWeights,
    protected_skills: &[String],
    idle_prune_due: bool,
    mut placeholder: impl FnMut(&str, usize) -> String,
) -> MicrocompactOutcome {
    let input_limit = status.input_limit;
    let trigger_ratio = policy.effective_microcompact_trigger_ratio();
    let token_pressure = input_limit > 0
        && (status.context_used.tokens as f64) >= trigger_ratio * input_limit as f64;
    let extreme_pressure = input_limit > 0
        && (status.context_used.tokens as f64) > policy.compact_threshold * input_limit as f64;

    if !token_pressure && !idle_prune_due {
        return MicrocompactOutcome::default();
    }

    let (cutoff, tail_ids) =
        find_protected_tail_start(messages, policy.microcompact_keep_recent_groups);
    if cutoff == 0 {
        return MicrocompactOutcome::default();
    }

    let mut protected_ids = collect_protected_tool_use_ids(messages);
    protected_ids.extend(tail_ids);

    let (normal_savings, error_savings) = scan_microcompact_savings(
        &messages[..cutoff],
        weights,
        est,
        &protected_ids,
        protected_skills,
    );
    if normal_savings == 0 && (!extreme_pressure || error_savings == 0) {
        return MicrocompactOutcome::default();
    }

    if !idle_prune_due
        && !extreme_pressure
        && normal_savings < policy.microcompact_min_savings(input_limit)
    {
        return MicrocompactOutcome::default();
    }

    let mut outcome = MicrocompactOutcome::default();
    if normal_savings > 0 {
        let pass_ctx = MicrocompactPassCtx {
            weights,
            est,
            protected_ids: &protected_ids,
            protected_skills,
            evict_errors: false,
        };
        run_microcompact_pass(
            &mut messages[..cutoff],
            &pass_ctx,
            &mut placeholder,
            &mut outcome,
        );
    }

    let remaining_tokens = status
        .context_used
        .tokens
        .saturating_sub(outcome.tokens_freed);
    let still_extreme = input_limit > 0
        && (remaining_tokens as f64) > policy.compact_threshold * input_limit as f64;
    if still_extreme && error_savings > 0 {
        let pass_ctx = MicrocompactPassCtx {
            weights,
            est,
            protected_ids: &protected_ids,
            protected_skills,
            evict_errors: true,
        };
        run_microcompact_pass(
            &mut messages[..cutoff],
            &pass_ctx,
            &mut placeholder,
            &mut outcome,
        );
    }

    outcome
}

/// The unreduced text of a tool result in the raw history.
pub(super) fn raw_tool_result(raw: &[Message], id: &str) -> Option<String> {
    raw.iter().rev().find_map(|m| match &m.content {
        MessageContent::Blocks(bs) => bs.iter().find_map(|b| match b {
            ContentBlock::ToolResult {
                tool_use_id,
                content: ToolResultContent::Text(t),
                ..
            } if tool_use_id == id => Some(t.clone()),
            _ => None,
        }),
        _ => None,
    })
}

/// The definitions of the tools offered to the model now.
pub(crate) fn tool_definitions(agent: &Agent) -> Vec<ToolDefinition> {
    agent
        .tool_list()
        .iter()
        .filter(|t| offered(agent, t.name(), t.permission_level(), t.category()))
        .map(|t| t.to_definition())
        .collect()
}

/// Names of the tools currently offered to the model.
pub(crate) fn offered_tool_names(agent: &Agent) -> Vec<String> {
    agent
        .tool_list()
        .iter()
        .filter(|t| offered(agent, t.name(), t.permission_level(), t.category()))
        .map(|t| t.name().to_string())
        .collect()
}

/// Whether a tool is offered to the model now. `ReadSessionHistory` is only
/// offered once the conversation has compaction snapshots, trimmed history, or
/// a compaction summary, and not when the session's policy denies it.
fn offered(
    agent: &Agent,
    name: &str,
    level: bricks_tools::PermissionLevel,
    category: bricks_tools::ToolCategory,
) -> bool {
    if name == crate::session_history_tool::READ_SESSION_HISTORY {
        let has_snapshots = !agent.snapshots.lock().is_empty();
        let raw_len = agent.raw_history.lock().len();
        let (msgs_len, has_summary) = {
            let msgs = agent.messages.lock();
            (
                msgs.len(),
                msgs.first()
                    .is_some_and(|m| m.get_all_text().contains(crate::compact::SUMMARY_OPEN)),
            )
        };
        if !(has_snapshots || raw_len > msgs_len || has_summary) {
            return false;
        }
        return agent.policy_cell().is_none_or(|cell| {
            cell.verdict(name, level, category).effect != crate::permission::PermissionEffect::Deny
        });
    }
    true
}

pub(super) fn model_view(agent: &Agent) -> ModelView {
    let sel = agent.selection();
    ModelView::of(sel.provider.as_ref(), &sel.model_label())
}

/// Status of the next request as it would be built now.
pub(crate) fn context_status(agent: &Agent) -> ContextStatus {
    let messages = agent.messages.lock().clone();
    let tools = tool_definitions(agent);
    let system = agent.effective_system();
    let view = RequestView {
        system: system.as_deref(),
        tools: &tools,
        messages: &messages,
        max_output: agent.output_limit(),
    };
    agent.context.lock().status(&model_view(agent), &view)
}

pub(crate) async fn compact_now(
    agent: &Agent,
    cancel: &tokio_util::sync::CancellationToken,
) -> crate::compact::CompactionOutcome {
    run_compaction(agent, CompactReason::ManualTrigger, true, None, cancel).await
}

const POST_COMPACT_CANDIDATE_FILES: usize = 16;
const POST_COMPACT_MAX_RESTORED_FILES: usize = 5;
const POST_COMPACT_PER_FILE_MAX_TOKENS: u64 = 4_000;
const POST_COMPACT_TOTAL_MAX_TOKENS: u64 = 20_000;
const POST_COMPACT_MAX_LINE_CHARS: usize = 4_000;

struct RestoredFileRecord {
    path: PathBuf,
    offset: usize,
    limit: usize,
    stamp: bricks_tools::read_state::ReadStamp,
}

struct PreparedRestoredFile {
    record: RestoredFileRecord,
    display_path: PathBuf,
    formatted_lines: String,
    total_lines: usize,
    size_bytes: u64,
}

fn canonical_path_for_match(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Collect canonical paths of files whose content is still present in recent
/// `Read` tool calls/results inside the kept post-compaction tail.
fn collect_recent_tail_read_paths(messages: &[Message], working_dir: &Path) -> HashSet<PathBuf> {
    let mut result_present: HashMap<&str, bool> = HashMap::new();
    for msg in messages {
        let MessageContent::Blocks(blocks) = &msg.content else {
            continue;
        };
        for block in blocks {
            if let ContentBlock::ToolResult {
                tool_use_id,
                content,
                ..
            } = block
            {
                let intact = match content {
                    ToolResultContent::Text(t) => {
                        !t.starts_with("[tool result removed")
                            && !t.starts_with("[media removed")
                            && !t.starts_with("[file_unchanged]")
                    }
                    ToolResultContent::Blocks(bs) => !bs.iter().any(|b| {
                        matches!(
                            b,
                            ContentBlock::Text { text }
                                if text.starts_with("[tool result removed")
                                    || text.starts_with("[media removed")
                                    || text.starts_with("[file_unchanged]")
                        )
                    }),
                };
                result_present.insert(tool_use_id.as_str(), intact);
            }
        }
    }

    let mut paths = HashSet::new();
    for msg in messages {
        let MessageContent::Blocks(blocks) = &msg.content else {
            continue;
        };
        for block in blocks {
            if let ContentBlock::ToolUse { id, name, input } = block
                && name == "Read"
                && result_present.get(id.as_str()).copied().unwrap_or(true)
                && let Some(file_path) = input.get("file_path").and_then(|v| v.as_str())
            {
                paths.insert(canonical_path_for_match(&working_dir.join(file_path)));
            }
        }
    }
    paths
}

async fn restore_active_files_after_compaction(
    read_file_state: &std::sync::Arc<bricks_tools::ReadFileState>,
    tail_messages: &[Message],
    working_dir: &Path,
    est: &Estimator,
) -> (Option<String>, Vec<RestoredFileRecord>) {
    let state = std::sync::Arc::clone(read_file_state);
    let tail_paths = collect_recent_tail_read_paths(tail_messages, working_dir);
    let wd = working_dir.to_path_buf();

    let prepared = tokio::task::spawn_blocking(move || -> Vec<PreparedRestoredFile> {
        let canonical_wd = std::fs::canonicalize(&wd).ok();
        let candidates = state.recent_valid(POST_COMPACT_CANDIDATE_FILES);
        let mut out = Vec::new();
        for recent in candidates {
            if tail_paths.contains(&recent.path) {
                continue;
            }
            if out.len() >= POST_COMPACT_MAX_RESTORED_FILES {
                break;
            }
            let Some(pre_stamp) = bricks_tools::read_state::file_fingerprint(&recent.path) else {
                continue;
            };
            let Ok(window) = bricks_tools::tool_primitives::fs::read_window(
                &recent.path,
                recent.offset,
                recent.limit,
                POST_COMPACT_MAX_LINE_CHARS,
            ) else {
                continue;
            };
            if !matches!(
                window.kind,
                bricks_tools::tool_primitives::fs::FileKind::Text { .. }
            ) || window.changed_during_read
            {
                continue;
            }
            let Some(post_stamp) = bricks_tools::read_state::file_fingerprint(&recent.path) else {
                continue;
            };
            if post_stamp != pre_stamp {
                continue;
            }
            let formatted_lines =
                bricks_tools::tool_primitives::fs::number_lines(&window.lines, window.total_lines)
                    .trim_end_matches('\n')
                    .to_string();
            let display_path = canonical_wd
                .as_ref()
                .and_then(|root| recent.path.strip_prefix(root).ok())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| recent.path.clone());
            out.push(PreparedRestoredFile {
                record: RestoredFileRecord {
                    path: recent.path,
                    offset: recent.offset,
                    limit: recent.limit,
                    stamp: post_stamp,
                },
                display_path,
                formatted_lines,
                total_lines: window.total_lines,
                size_bytes: window.size,
            });
        }
        out
    })
    .await
    .unwrap_or_default();

    if prepared.is_empty() {
        return (None, Vec::new());
    }

    let mut total_tokens = 0u64;
    let mut restored_records = Vec::new();
    let mut sections = Vec::with_capacity(prepared.len());

    for file in prepared {
        let file_tokens = est.text(&file.formatted_lines).tokens;
        if file_tokens <= POST_COMPACT_PER_FILE_MAX_TOKENS
            && total_tokens + file_tokens <= POST_COMPACT_TOTAL_MAX_TOKENS
        {
            total_tokens += file_tokens;
            let start_line = file.record.offset + 1;
            let end_line = (file.record.offset + file.record.limit).min(file.total_lines);
            sections.push(format!(
                "<file path=\"{}\" lines=\"{start_line}..{end_line}\" total_lines=\"{}\">\n{}\n</file>",
                file.display_path.display(),
                file.total_lines,
                file.formatted_lines
            ));
            restored_records.push(file.record);
        } else {
            sections.push(format!(
                "- `{}` ({} lines, {} bytes, ~{} tokens; omitted to stay within the post-compaction \
                 file continuity budget — call `Read` if you need its contents)",
                file.display_path.display(),
                file.total_lines,
                file.size_bytes,
                file_tokens
            ));
        }
    }

    let block = format!(
        "<restored_files>\nRecently read files restored for post-compaction continuity:\n\n{}\n</restored_files>",
        sections.join("\n\n")
    );
    (Some(block), restored_records)
}

/// Run one compaction attempt and apply it if it succeeds. `force` skips the
/// no-progress guard (manual request, or a request that cannot be sent).
pub(super) async fn run_compaction(
    agent: &Agent,
    reason: CompactReason,
    force: bool,
    tx: Option<&mpsc::Sender<AgentEvent>>,
    cancel: &tokio_util::sync::CancellationToken,
) -> crate::compact::CompactionOutcome {
    use crate::compact::{
        COMPACTION_ATTEMPT_TIMEOUT, CompactionOptions, CompactionOutcome, CompactionPlan,
        choose_split, compact_history_configured, render_full_transcript,
    };

    let messages = agent.messages.lock().clone();
    let version = agent.context.lock().version();
    let skip = {
        let state = agent.compaction_state.lock();
        if state.disabled && reason != CompactReason::ManualTrigger {
            Some(format!(
                "automatic compaction is off for this session after {} unsuccessful attempts",
                state.failures
            ))
        } else if !force && state.last_unsuccessful == Some((version, messages.len())) {
            Some("the history has not changed since the last unsuccessful attempt".to_string())
        } else {
            None
        }
    };
    if let Some(reason_text) = skip {
        let outcome = CompactionOutcome::Skipped {
            reason: reason_text,
        };
        send(
            agent,
            tx,
            AgentEvent::CompactionResult {
                reason,
                outcome: outcome.clone(),
            },
        )
        .await;
        return outcome;
    }

    send(
        agent,
        tx,
        AgentEvent::CompactStart {
            reason,
            messages_before: messages.len(),
        },
    )
    .await;

    let model = model_view(agent);
    let (est, policy) = {
        let ctx = agent.context.lock();
        (ctx.estimator(&model), ctx.policy().clone())
    };
    let tools = tool_definitions(agent);
    let frame_tokens = agent
        .effective_system()
        .as_deref()
        .map(|s| est.text(s).tokens)
        .unwrap_or(0)
        + est.tools(&tools).tokens;
    let input_limit = model.limits.max_input_tokens.max(1);
    let summary_max_tokens = bounded_summary_max_tokens(policy.summary_max_tokens, &model);
    let plan = CompactionPlan {
        keep_recent_messages: policy.keep_recent_messages,
        max_recent_tokens: (input_limit as f64 * policy.max_recent_ratio) as u64,
        input_limit,
        summary_max_tokens,
        min_gain: policy.min_compaction_gain,
        frame_tokens,
        instructions: None,
        session_id: super::conversation_id(agent),
    };
    let has_session_history_tool = has_session_history_tool(agent);
    let transcript_path = if !has_session_history_tool
        && choose_split(
            &messages,
            plan.keep_recent_messages,
            plan.max_recent_tokens,
            &est,
        ) > 0
    {
        agent.compressor.raw_store().and_then(|store| {
            let transcript = render_full_transcript(&messages);
            store
                .put("compaction-transcript", &transcript)
                .map(|r| r.path)
                .map_err(|e| {
                    tracing::warn!("could not save fallback compaction transcript: {e}");
                    e
                })
                .ok()
        })
    } else {
        None
    };
    let options = CompactionOptions {
        suppress_followup_notice: reason != CompactReason::ManualTrigger,
        has_session_history_tool,
        transcript_path,
    };
    let run = compact_history_configured(
        agent.provider().as_ref(),
        &messages,
        &est,
        &plan,
        &options,
        cancel,
        tokio::time::Instant::now() + COMPACTION_ATTEMPT_TIMEOUT,
    )
    .await;

    // The summary call counts once in the session totals, whatever its fate.
    if let Some(u) = &run.usage {
        agent.context.lock().record_compaction_usage(u);
        agent.cumulative_usage.lock().merge(u);
        agent.cost_tracker.add(u);
        record_run_usage(agent, u);
    }

    match (&run.outcome, run.messages) {
        (
            CompactionOutcome::Compacted {
                messages_after,
                tokens_before,
                tokens_after,
                ..
            },
            Some(mut new),
        ) => {
            // Active skills whose text was summarised away come back whole,
            // after the summary (never twice: only the missing ones).
            let readd = agent.skills_to_readd(&new);
            let readd_count = readd.len();
            if !readd.is_empty()
                && let Some(first) = new.first_mut()
            {
                let mut blocks = first.content_blocks();
                let at = blocks
                    .iter()
                    .position(|b| !matches!(b, ContentBlock::Text { .. }))
                    .unwrap_or(blocks.len())
                    .min(1);
                for (i, text) in readd.into_iter().enumerate() {
                    blocks.insert(at + i, ContentBlock::Text { text });
                }
                first.content = MessageContent::Blocks(blocks);
            }
            // Restore up to 5 recently read files absent from the kept tail,
            // before clearing `read_file_state`.
            let (restored_block, restored_records) = restore_active_files_after_compaction(
                &agent.read_file_state,
                &new,
                &agent.working_dir,
                &est,
            )
            .await;
            if let Some(restored_text) = restored_block
                && let Some(first) = new.first_mut()
            {
                let mut blocks = first.content_blocks();
                let at = blocks
                    .iter()
                    .position(|b| !matches!(b, ContentBlock::Text { .. }))
                    .unwrap_or(blocks.len())
                    .min(1 + readd_count);
                blocks.insert(
                    at,
                    ContentBlock::Text {
                        text: restored_text,
                    },
                );
                first.content = MessageContent::Blocks(blocks);
            }
            let number = {
                let mut st = agent.compaction_state.lock();
                st.failures = 0;
                st.last_unsuccessful = None;
                st.applied += 1;
                st.applied
            };
            let memory_key = match (&agent.memory, &agent.session_id) {
                (Some(memory), Some(sid)) => {
                    let key = bricks_memory::session_keys::snapshot(sid, number);
                    match memory.store(&key, &messages).await {
                        Ok(()) => Some(key),
                        Err(e) => {
                            tracing::warn!("could not store the pre-compaction snapshot: {e}");
                            None
                        }
                    }
                }
                _ => None,
            };
            agent.snapshots.lock().push(crate::CompactionSnapshot {
                number,
                messages,
                memory_key,
            });
            *agent.messages.lock() = new;
            agent.read_file_state.clear();
            for rec in restored_records {
                agent
                    .read_file_state
                    .record(&rec.path, rec.offset, rec.limit, rec.stamp);
            }
            agent.instruction_files.lock().mark_compacted();
            agent.memory_files.lock().mark_compacted();
            agent.mark_plan_needs_reinject();
            agent.request_env.mark_full_git();
            agent
                .context
                .lock()
                .invalidate(format!("compaction #{number} rewrote the history"));
            // Persist now, so the session, its raw history and the snapshot
            // stay consistent even if the run stops before its end.
            if let Err(e) = save_session(agent).await {
                tracing::warn!("could not store the compacted session: {e}");
            }
            send(
                agent,
                tx,
                AgentEvent::CompactEnd {
                    messages_after: *messages_after,
                    tokens_freed: tokens_before.saturating_sub(*tokens_after),
                },
            )
            .await;
            super::refresh_memory_after_compaction(agent, tx).await;
            super::sync_plan_reinject(agent);
        }
        // A cancellation is not an attempt on this history: the next
        // compaction may try it again, and it never counts as a failure.
        (CompactionOutcome::Cancelled, _) => {}
        (outcome, _) => {
            let mut st = agent.compaction_state.lock();
            st.last_unsuccessful = Some((version, messages.len()));
            if matches!(
                outcome,
                CompactionOutcome::Failed { .. } | CompactionOutcome::InsufficientGain { .. }
            ) {
                st.failures += 1;
                if st.failures >= policy.max_compaction_failures {
                    st.disabled = true;
                }
            }
        }
    }
    tracing::info!(?reason, outcome = %run.outcome, "compaction");
    send(
        agent,
        tx,
        AgentEvent::CompactionResult {
            reason,
            outcome: run.outcome.clone(),
        },
    )
    .await;
    run.outcome
}

/// Check the budget of `request` before it is sent, compacting once if it
/// manifestly does not fit. A request that still does not fit is not sent.
pub(super) async fn ensure_budget(
    agent: &Agent,
    request: &mut CompletionRequest,
    tx: &mpsc::Sender<AgentEvent>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<ContextStatus> {
    for attempt in 0..2 {
        let model = model_view(agent);
        let (status, decision) = {
            let ctx = agent.context.lock();
            let status = ctx.status(&model, &RequestView::of(request));
            let decision = ctx.decide(&status);
            (status, decision)
        };
        let fits = match decision {
            BudgetDecision::Fits => return Ok(status),
            BudgetDecision::Preflight(why) => {
                match preflight(agent, &model, request, &status, &why, cancel).await? {
                    Some(st) => return Ok(st),
                    None => false,
                }
            }
            BudgetDecision::Exceeded => false,
        };
        debug_assert!(!fits);
        if attempt == 0 && agent.auto_compact {
            let outcome =
                run_compaction(agent, CompactReason::BudgetExceeded, true, Some(tx), cancel).await;
            if outcome == crate::compact::CompactionOutcome::Cancelled {
                return Err(BricksError::Cancelled);
            }
            if outcome.is_compacted() {
                request.messages = agent.messages.lock().clone();
                continue;
            }
        }
        let used = status.context_used.tokens;
        let limit = status.input_limit.saturating_sub(status.margin);
        send(
            agent,
            Some(tx),
            AgentEvent::Status(format!(
                "Request not sent: the context (~{used} tokens, {:?}) exceeds the budget of {limit} \
                 tokens ({} input limit − {} margin, {} reserved for output) and compaction could \
                 not reduce it.",
                status.context_used.provenance, status.input_limit, status.margin, status.reserved_output
            )),
        )
        .await;
        return Err(BricksError::ContextOverflow { used, limit });
    }
    unreachable!("the second attempt always returns")
}

/// Absolute limit of one call to a configured token-counting endpoint.
/// Past it the local estimate is used, as for any counting failure.
pub(crate) const TOKEN_COUNT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// A precise check of the complete request: the configured counting endpoint
/// when there is one, else a full local estimate. `Some(status)` when the
/// request fits. A cancellation during the count stops here, without the
/// fallback.
async fn preflight(
    agent: &Agent,
    model: &ModelView,
    request: &CompletionRequest,
    status: &ContextStatus,
    why: &str,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Option<ContextStatus>> {
    let limit = status.input_limit.saturating_sub(status.margin);
    let mut note = None;
    if model.token_counting {
        let provider = agent.provider();
        let counted = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(BricksError::Cancelled),
            r = tokio::time::timeout(TOKEN_COUNT_TIMEOUT, provider.count_request_tokens(request)) => r,
        };
        let counted = counted.unwrap_or_else(|_| {
            Err(BricksError::Provider(format!(
                "no answer within {} s",
                TOKEN_COUNT_TIMEOUT.as_secs()
            )))
        });
        match counted {
            Ok(Some(n)) => {
                let st = {
                    let mut ctx = agent.context.lock();
                    ctx.record_count(model, &RequestView::of(request), n);
                    ctx.status(model, &RequestView::of(request))
                };
                tracing::debug!("Pre-flight ({why}): counted {n} input tokens, budget {limit}.");
                return Ok((n <= limit).then_some(st));
            }
            Ok(None) => {}
            Err(e) => {
                note = Some(format!(
                    "counting endpoint unavailable ({e}); local estimate used"
                ))
            }
        }
    }
    // Local fallback: a full, conservative estimate of the request.
    let est = agent.context.lock().estimator(model);
    let full = est.request(request.system.as_deref(), &request.tools, &request.messages);
    let central = full.tokens.max(status.context_used.tokens);
    tracing::debug!(
        "Pre-flight ({why}): estimated ~{central} input tokens (up to ~{}), budget {limit}{}.",
        full.upper.max(status.context_used.upper_bound),
        note.map(|n| format!("; {n}")).unwrap_or_default()
    );
    Ok((central <= limit).then(|| status.clone()))
}

fn bounded_summary_max_tokens(policy_max: u32, model: &ModelView) -> u32 {
    let mut cap = policy_max;
    if model.limits.max_output_tokens > 0 {
        cap = cap.min(u32::try_from(model.limits.max_output_tokens).unwrap_or(u32::MAX));
    }
    if model.limits.max_input_tokens > 0 {
        let half_input = u32::try_from(model.limits.max_input_tokens / 2).unwrap_or(u32::MAX);
        cap = cap.min(half_input);
    }
    cap.max(1)
}

fn has_session_history_tool(agent: &Agent) -> bool {
    agent
        .tool_list()
        .iter()
        .any(|t| t.name() == crate::session_history_tool::READ_SESSION_HISTORY)
        && agent.policy_cell().is_none_or(|cell| {
            cell.verdict(
                crate::session_history_tool::READ_SESSION_HISTORY,
                bricks_tools::PermissionLevel::ReadOnly,
                bricks_tools::ToolCategory::Memory,
            )
            .effect
                != crate::permission::PermissionEffect::Deny
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission::{CustomRules, PermissionEffect, PermissionProfile, SessionPolicy};
    use bricks_provider::{CompletionStream, ModelInfo, ModelLimits, Provider};
    use std::sync::{Arc, Mutex};

    struct CapturingProvider {
        max_output: u64,
        seen: Arc<Mutex<Vec<CompletionRequest>>>,
    }

    #[async_trait::async_trait]
    impl Provider for CapturingProvider {
        fn name(&self) -> &str {
            "capturing"
        }
        fn context_window(&self, _: &str) -> u64 {
            100_000
        }
        fn model_info(&self) -> Option<ModelInfo> {
            Some(ModelInfo {
                selection: "cap/m".into(),
                protocol: "anthropic_messages",
                limits: ModelLimits {
                    max_input_tokens: 100_000,
                    max_output_tokens: self.max_output,
                },
                reasoning_resent: false,
                token_counting: false,
            })
        }
        async fn complete(&self, request: CompletionRequest) -> Result<CompletionStream> {
            self.seen.lock().unwrap().push(request);
            let (tx, rx) = tokio::sync::mpsc::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(StreamEvent::MessageStart {
                        id: "m".into(),
                        model: "x".into(),
                        usage: None,
                    })
                    .await;
                let _ = tx
                    .send(StreamEvent::ContentBlockStart {
                        index: 0,
                        block_type: "text".into(),
                        id: None,
                        name: None,
                    })
                    .await;
                let _ = tx
                    .send(StreamEvent::TextDelta {
                        index: 0,
                        text: "<analysis>thinking</analysis><summary>- Compacted</summary>".into(),
                    })
                    .await;
                let _ = tx.send(StreamEvent::ContentBlockStop { index: 0 }).await;
                let _ = tx
                    .send(StreamEvent::MessageDelta {
                        stop_reason: Some(StopReason::EndTurn),
                        usage: Some(Usage {
                            input_tokens: 500,
                            output_tokens: 50,
                            ..Default::default()
                        }),
                    })
                    .await;
                let _ = tx.send(StreamEvent::MessageStop).await;
            });
            Ok(CompletionStream::new(rx))
        }
    }

    fn long_msgs() -> Vec<Message> {
        let mut msgs = Vec::new();
        for i in 0..12 {
            msgs.push(Message::user(format!("step {i}: {}", "word ".repeat(200))));
            msgs.push(Message::assistant(format!(
                "done {i}: {}",
                "reply ".repeat(200)
            )));
        }
        msgs
    }

    #[test]
    fn summary_max_tokens_is_bounded_by_model_output_limit() {
        let m_small = ModelView {
            selection: "p/small".into(),
            limits: ModelLimits {
                max_input_tokens: 100_000,
                max_output_tokens: 4_096,
            },
            reasoning_resent: false,
            token_counting: false,
            limits_reported: true,
        };
        assert_eq!(bounded_summary_max_tokens(12_000, &m_small), 4_096);

        let m_large = ModelView {
            limits: ModelLimits {
                max_input_tokens: 200_000,
                max_output_tokens: 64_000,
            },
            ..m_small.clone()
        };
        assert_eq!(bounded_summary_max_tokens(12_000, &m_large), 12_000);

        let m_unknown = ModelView {
            limits: ModelLimits {
                max_input_tokens: 100_000,
                max_output_tokens: 0,
            },
            ..m_small.clone()
        };
        assert_eq!(bounded_summary_max_tokens(12_000, &m_unknown), 12_000);

        let m_narrow_input = ModelView {
            limits: ModelLimits {
                max_input_tokens: 8_192,
                max_output_tokens: 0,
            },
            ..m_small
        };
        assert_eq!(bounded_summary_max_tokens(12_000, &m_narrow_input), 4_096);
    }

    #[tokio::test]
    async fn run_compaction_gates_tool_and_sets_followup_suppression() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let dir = tempfile::tempdir().unwrap();
        let agent = Agent::builder()
            .provider(CapturingProvider {
                max_output: 8_192,
                seen: Arc::clone(&seen),
            })
            .with_messages(long_msgs())
            .raw_output_dir(dir.path())
            .build()
            .unwrap();

        // Not offered before compaction.
        assert!(
            !tool_definitions(&agent)
                .iter()
                .any(|d| d.name == crate::session_history_tool::READ_SESSION_HISTORY)
        );

        let cancel = tokio_util::sync::CancellationToken::new();
        let outcome = run_compaction(
            &agent,
            CompactReason::ThresholdExceeded,
            false,
            None,
            &cancel,
        )
        .await;
        assert!(outcome.is_compacted(), "{outcome:?}");

        // Summary call respected model's max_output_tokens bound.
        assert_eq!(seen.lock().unwrap()[0].max_tokens, 8_192);

        // Offered after compaction.
        assert!(
            tool_definitions(&agent)
                .iter()
                .any(|d| d.name == crate::session_history_tool::READ_SESSION_HISTORY)
        );

        let summary = agent.messages()[0].get_all_text();
        assert!(summary.contains("ReadSessionHistory"));
        assert!(summary.contains(crate::compact::SUPPRESS_FOLLOWUP_NOTICE));
        assert!(!summary.contains("<analysis>"));
    }

    #[tokio::test]
    async fn denied_session_history_tool_writes_raw_store_transcript_fallback() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let dir = tempfile::tempdir().unwrap();
        let mut custom = CustomRules::default();
        custom.tools.insert(
            crate::session_history_tool::READ_SESSION_HISTORY.into(),
            PermissionEffect::Deny,
        );
        let mut policy = SessionPolicy::chosen(PermissionProfile::Custom);
        policy.custom = custom;
        let agent = Agent::builder()
            .provider(CapturingProvider {
                max_output: 16_384,
                seen: Arc::clone(&seen),
            })
            .permission_profile(policy)
            .with_messages(long_msgs())
            .raw_output_dir(dir.path())
            .build()
            .unwrap();

        let cancel = tokio_util::sync::CancellationToken::new();
        let outcome =
            run_compaction(&agent, CompactReason::ManualTrigger, true, None, &cancel).await;
        assert!(outcome.is_compacted(), "{outcome:?}");
        assert_eq!(seen.lock().unwrap()[0].max_tokens, 12_000);

        let summary = agent.messages()[0].get_all_text();
        assert!(!summary.contains("ReadSessionHistory"));
        assert!(summary.contains("`Read`"));
        assert!(summary.contains("compaction-transcript.txt"));
        assert!(!summary.contains(crate::compact::SUPPRESS_FOLLOWUP_NOTICE));
    }

    fn make_status(used_tokens: u64, input_limit: u64) -> ContextStatus {
        ContextStatus {
            context_used: crate::context::ContextUsed {
                tokens: used_tokens,
                upper_bound: used_tokens,
                measured_tokens: used_tokens,
                estimated_tokens: 0,
                provenance: crate::context::Provenance::Measured,
                method: "test".into(),
            },
            context_window: crate::context::ContextWindow {
                model: "test/m".into(),
                max_input_tokens: input_limit,
                max_output_tokens: Some(4_000),
            },
            input_limit,
            reserved_output: 4_000,
            margin: 1_024,
            total_tokens: used_tokens,
            totals: crate::context::SessionTotals::default(),
            notes: Vec::new(),
            breakdown: None,
        }
    }

    fn push_tool_group(
        msgs: &mut Vec<Message>,
        id: &str,
        tool_name: &str,
        file_path: Option<&str>,
        output: &str,
        is_error: bool,
    ) {
        let input = match file_path {
            Some(p) => serde_json::json!({ "file_path": p }),
            None => serde_json::json!({}),
        };
        msgs.push(Message::assistant_blocks(vec![ContentBlock::ToolUse {
            id: id.into(),
            name: tool_name.into(),
            input,
        }]));
        msgs.push(Message::user_blocks(vec![ContentBlock::ToolResult {
            tool_use_id: id.into(),
            content: ToolResultContent::Text(output.into()),
            is_error: Some(is_error),
        }]));
    }

    fn tool_result_text(msg: &Message) -> String {
        match &msg.content {
            MessageContent::Blocks(blocks) => blocks
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::ToolResult {
                        content: ToolResultContent::Text(t),
                        ..
                    } => Some(t.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(""),
            _ => String::new(),
        }
    }

    #[test]
    fn microcompact_respects_trigger_ratio_hysteresis_groups_and_small_results() {
        let policy = ContextPolicy::default();
        let est = Estimator::new(&policy, true, 1.0);
        let weights = MediaWeights::from_policy(&policy);

        // 7 tool groups: 2 older (g0, g1) + 5 recent (g2..g6).
        // g0 is small (<= 500 chars) so ignored; g1 is large (~10_000 tokens).
        let mut msgs = vec![Message::user("start")];
        push_tool_group(
            &mut msgs,
            "g0",
            "Read",
            Some("small.rs"),
            &"a".repeat(450),
            false,
        );
        push_tool_group(
            &mut msgs,
            "g1",
            "Read",
            Some("large.rs"),
            &"x".repeat(40_000),
            false,
        );
        for i in 2..7 {
            push_tool_group(
                &mut msgs,
                &format!("g{i}"),
                "Read",
                Some(&format!("f{i}.rs")),
                &"y".repeat(2_000),
                false,
            );
        }

        // Below 75% trigger (70k / 100k): nothing evicted.
        let out_low = microcompact_messages(
            &mut msgs,
            &make_status(70_000, 100_000),
            &policy,
            &est,
            weights,
            &[],
            false,
            |id, len| format!("[tool result removed {id} ({len})]"),
        );
        assert!(!out_low.changed);

        // Above 75% trigger, but savings (~10k) below min_savings (15k here): hysteresis skips.
        let strict_policy = ContextPolicy {
            microcompact_min_savings_tokens: 15_000,
            ..Default::default()
        };
        let out_hyst = microcompact_messages(
            &mut msgs,
            &make_status(76_000, 100_000),
            &strict_policy,
            &est,
            weights,
            &[],
            false,
            |id, len| format!("[tool result removed {id} ({len})]"),
        );
        assert!(!out_hyst.changed);

        // Above 75% trigger with default min_savings (8k): g1 evicted, g0 (<= 500) and g2..g6 kept.
        let out = microcompact_messages(
            &mut msgs,
            &make_status(76_000, 100_000),
            &policy,
            &est,
            weights,
            &[],
            false,
            |id, len| format!("[tool result removed {id} ({len})]"),
        );
        assert!(out.changed);
        assert_eq!(out.evicted_ids, vec!["g1".to_string()]);
        assert!(!tool_result_text(&msgs[2]).contains("[tool result removed"));
        assert!(tool_result_text(&msgs[4]).contains("[tool result removed g1"));
        for idx in (6..msgs.len()).step_by(2) {
            assert!(!tool_result_text(&msgs[idx]).contains("[tool result removed"));
        }
    }

    #[test]
    fn microcompact_protects_errors_normally_and_evicts_in_emergency_pass() {
        let policy = ContextPolicy {
            microcompact_min_savings_tokens: 1_000,
            microcompact_min_savings_ratio: 0.0,
            ..Default::default()
        };
        let est = Estimator::new(&policy, true, 1.0);
        let weights = MediaWeights::from_policy(&policy);

        let mut msgs = vec![Message::user("start")];
        push_tool_group(&mut msgs, "err0", "Bash", None, &"e".repeat(8_000), true);
        push_tool_group(
            &mut msgs,
            "ok1",
            "Read",
            Some("a.rs"),
            &"a".repeat(8_000),
            false,
        );
        for i in 2..7 {
            push_tool_group(
                &mut msgs,
                &format!("g{i}"),
                "Read",
                Some(&format!("f{i}.rs")),
                &"y".repeat(600),
                false,
            );
        }

        // Normal pressure (76k / 100k): only ok1 evicted; err0 stays protected.
        let mut normal_msgs = msgs.clone();
        let out_normal = microcompact_messages(
            &mut normal_msgs,
            &make_status(76_000, 100_000),
            &policy,
            &est,
            weights,
            &[],
            false,
            |id, len| format!("[tool result removed {id} ({len})]"),
        );
        assert_eq!(out_normal.evicted_ids, vec!["ok1".to_string()]);
        assert!(
            !normal_msgs[2]
                .get_all_text()
                .contains("[tool result removed")
        );

        // Extreme pressure (92k / 100k > 85k compact_threshold): normal pass frees ~2k (still > 85k),
        // so emergency pass also evicts err0.
        let out_emerg = microcompact_messages(
            &mut msgs,
            &make_status(92_000, 100_000),
            &policy,
            &est,
            weights,
            &[],
            false,
            |id, len| format!("[tool result removed {id} ({len})]"),
        );
        assert!(out_emerg.changed);
        assert_eq!(
            out_emerg.evicted_ids,
            vec!["ok1".to_string(), "err0".to_string()]
        );
    }

    #[test]
    fn microcompact_triggers_proactively_when_idle_prune_due() {
        let policy = ContextPolicy::default();
        let est = Estimator::new(&policy, true, 1.0);
        let weights = MediaWeights::from_policy(&policy);

        let mut msgs = vec![Message::user("start")];
        push_tool_group(
            &mut msgs,
            "old0",
            "Read",
            Some("old.rs"),
            &"z".repeat(1_200),
            false,
        );
        for i in 1..6 {
            push_tool_group(
                &mut msgs,
                &format!("g{i}"),
                "Read",
                Some(&format!("f{i}.rs")),
                &"y".repeat(800),
                false,
            );
        }

        // Low token usage (10k / 100k), but idle_prune_due = true -> evicts old0 proactively.
        let out = microcompact_messages(
            &mut msgs,
            &make_status(10_000, 100_000),
            &policy,
            &est,
            weights,
            &[],
            true,
            |id, len| format!("[tool result removed {id} ({len})]"),
        );
        assert!(out.changed);
        assert_eq!(out.evicted_ids, vec!["old0".to_string()]);
    }

    #[tokio::test]
    async fn run_compaction_restores_top_5_files_absent_from_tail_and_respects_budgets() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for i in 1..=7 {
            let p = dir.path().join(format!("file_{i}.txt"));
            std::fs::write(&p, format!("content of file {i}\n")).unwrap();
            paths.push(p);
        }
        // Make file_3 exceed the 4,000-token per-file cap even under 0.5x calibration.
        let big_body: String = (0..900)
            .map(|line| format!("line_{line:03}_{}\n", "a".repeat(40)))
            .collect();
        std::fs::write(&paths[2], big_body).unwrap();

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut msgs = long_msgs();
        // Put file_6 and file_7 in the kept recent tail so they are skipped from restoration.
        msgs.push(Message::assistant_blocks(vec![
            ContentBlock::ToolUse {
                id: "tail_6".into(),
                name: "Read".into(),
                input: serde_json::json!({ "file_path": "file_6.txt" }),
            },
            ContentBlock::ToolUse {
                id: "tail_7".into(),
                name: "Read".into(),
                input: serde_json::json!({ "file_path": "file_7.txt" }),
            },
        ]));
        msgs.push(Message::user_blocks(vec![
            ContentBlock::ToolResult {
                tool_use_id: "tail_6".into(),
                content: ToolResultContent::Text("1 | content of file 6".into()),
                is_error: Some(false),
            },
            ContentBlock::ToolResult {
                tool_use_id: "tail_7".into(),
                content: ToolResultContent::Text("1 | content of file 7".into()),
                is_error: Some(false),
            },
        ]));

        let raw_dir = tempfile::tempdir().unwrap();
        let agent = Agent::builder()
            .provider(CapturingProvider {
                max_output: 8_192,
                seen: Arc::clone(&seen),
            })
            .with_messages(msgs)
            .working_dir(dir.path())
            .raw_output_dir(raw_dir.path())
            .build()
            .unwrap();

        // Record reads in recency order: file_1 oldest .. file_7 newest.
        for p in &paths {
            let stamp = bricks_tools::read_state::file_fingerprint(p).unwrap();
            agent.read_file_state.record(p, 0, 2000, stamp);
        }

        let cancel = tokio_util::sync::CancellationToken::new();
        let outcome =
            run_compaction(&agent, CompactReason::ManualTrigger, true, None, &cancel).await;
        assert!(outcome.is_compacted(), "{outcome:?}");

        let msg0 = agent.messages()[0].get_all_text();
        assert!(msg0.contains("<restored_files>"), "{msg0}");
        // Top 5 absent from tail are file_5, file_4, file_3, file_2, file_1.
        assert!(msg0.contains("file_5.txt"), "{msg0}");
        assert!(msg0.contains("file_4.txt"), "{msg0}");
        assert!(msg0.contains("file_3.txt"), "{msg0}");
        assert!(msg0.contains("file_2.txt"), "{msg0}");
        assert!(msg0.contains("file_1.txt"), "{msg0}");
        // Tail files file_6 & file_7 must NOT be re-injected.
        assert!(!msg0.contains("file_6.txt"), "{msg0}");
        assert!(!msg0.contains("file_7.txt"), "{msg0}");
        // file_3 exceeded 4k tokens -> reference note instead of full content.
        assert!(
            msg0.contains("omitted to stay within the post-compaction"),
            "{msg0}"
        );
        assert!(!msg0.contains(&"a".repeat(200)), "{msg0}");

        // Selective ReadFileState restoration: only fully injected files (1, 2, 4, 5) are marked fresh.
        for idx in [0usize, 1, 3, 4] {
            let stamp = bricks_tools::read_state::file_fingerprint(&paths[idx]).unwrap();
            assert!(
                agent
                    .read_file_state
                    .check_unchanged(&paths[idx], 0, 2000, &stamp),
                "file_{} should remain fresh in ReadFileState",
                idx + 1
            );
        }
        for idx in [2usize, 5, 6] {
            let stamp = bricks_tools::read_state::file_fingerprint(&paths[idx]).unwrap();
            assert!(
                !agent
                    .read_file_state
                    .check_unchanged(&paths[idx], 0, 2000, &stamp),
                "file_{} should NOT be fresh in ReadFileState",
                idx + 1
            );
        }
    }
}
