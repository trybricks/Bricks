//! Auto-compact: context window management for long conversations.
//!
//! When the conversation approaches the context window limit, older messages
//! are summarized to free space while preserving essential context.

use bricks_provider::Provider;
use bricks_types::*;

// ─── Constants ───────────────────────────────────────────────────────────────

/// Number of recent messages to always preserve (never compacted).
pub const KEEP_RECENT_MESSAGES: usize = 10;
/// Max consecutive failures before disabling auto-compact.
pub const MAX_CONSECUTIVE_FAILURES: u32 = 3;
/// Warning threshold (80% of context window).
pub const WARNING_PCT: f64 = 0.80;
/// Critical threshold (95% of context window).
pub const CRITICAL_PCT: f64 = 0.95;

// ─── Types ───────────────────────────────────────────────────────────────────

/// Context window fullness level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenWarningState {
    /// Below 80% — no action needed.
    Ok,
    /// 80-95% — warn user, consider compacting.
    Warning,
    /// Above 95% — critical, must compact or will fail.
    Critical,
}

// ─── Token estimation ────────────────────────────────────────────────────────

/// Local token estimate of a text (see [`bricks_types::tokens`]): an
/// estimate, never a measurement.
pub fn estimate_tokens(text: &str) -> u64 {
    bricks_types::tokens::estimate_text(text).tokens
}

/// Local token estimate of a list of messages, every block included.
pub fn estimate_messages_tokens(messages: &[Message]) -> u64 {
    crate::context::Estimator::new(&crate::context::ContextPolicy::default(), true, 1.0)
        .messages(messages)
        .tokens
}

// ─── Warning state ───────────────────────────────────────────────────────────

/// Calculate the token warning state given current usage.
pub fn calculate_token_warning_state(tokens_used: u64, context_limit: u64) -> TokenWarningState {
    if context_limit == 0 {
        return TokenWarningState::Ok;
    }
    let pct = tokens_used as f64 / context_limit as f64;
    if pct >= CRITICAL_PCT {
        TokenWarningState::Critical
    } else if pct >= WARNING_PCT {
        TokenWarningState::Warning
    } else {
        TokenWarningState::Ok
    }
}

// ─── Tool-pair-aware splitting (F-04) ────────────────────────────────────────

/// `tool_result` ids in `msg` that no earlier `tool_use` in `msgs` answers.
///
/// This is the same check every provider runs server-side. A `tool_result`
/// without its `tool_use` in the *same request* is a 400, and the runner maps a
/// 400 to `BricksError::Provider`, which `is_retryable()` does not match — so
/// the conversation is wedged for good rather than retried.
pub fn find_orphaned_tool_results(msgs: &[Message]) -> Vec<String> {
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut orphaned = Vec::new();
    for m in msgs {
        let MessageContent::Blocks(blocks) = &m.content else {
            continue;
        };
        // Same message first: a tool_use and its result never share a message
        // in practice, but scanning uses before results keeps that from
        // mattering.
        for b in blocks {
            if let ContentBlock::ToolUse { id, .. } = b {
                seen.insert(id);
            }
        }
        for b in blocks {
            if let ContentBlock::ToolResult { tool_use_id, .. } = b
                && !seen.contains(tool_use_id.as_str())
            {
                orphaned.push(tool_use_id.clone());
            }
        }
    }
    orphaned
}

/// The mirror rule (§10.5 #3): `tool_use` ids in `msgs` that no `tool_result`
/// anywhere in `msgs` answers.
///
/// Providers enforce this direction too — an assistant `tool_use` with no
/// `tool_result` in the following user message is the same unretryable 400 as
/// an orphaned result. Every request the runner builds ends with a user
/// message, so at request time there is no legitimately-unanswered call.
pub fn find_unanswered_tool_uses(msgs: &[Message]) -> Vec<String> {
    let mut answered: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for m in msgs {
        let MessageContent::Blocks(blocks) = &m.content else {
            continue;
        };
        for b in blocks {
            if let ContentBlock::ToolResult { tool_use_id, .. } = b {
                answered.insert(tool_use_id);
            }
        }
    }
    let mut unanswered = Vec::new();
    for m in msgs {
        let MessageContent::Blocks(blocks) = &m.content else {
            continue;
        };
        for b in blocks {
            if let ContentBlock::ToolUse { id, .. } = b
                && !answered.contains(id.as_str())
            {
                unanswered.push(id.clone());
            }
        }
    }
    unanswered
}

/// True if `msg` carries any `tool_result` block.
fn carries_tool_result(msg: &Message) -> bool {
    match &msg.content {
        MessageContent::Blocks(b) => b
            .iter()
            .any(|x| matches!(x, ContentBlock::ToolResult { .. })),
        _ => false,
    }
}

/// Where to cut a history so that `msgs[split..]` is a valid request.
///
/// The naive `len - keep_n` is wrong half the time. The runner builds a
/// strictly alternating history (idx 0 `user`, odd `assistant[tool_use]`, even
/// `user[tool_result]`), and `KEEP_RECENT_MESSAGES` is even, so
/// `parity(split) == parity(len)`: for every even-length conversation the cut
/// lands on a `user[tool_result]` and discards the `tool_use` that answers it.
///
/// Backing off one message reaches the `assistant[tool_use]`, which repairs the
/// pair and, for the summary path, also removes the `user(summary)` /
/// `user(tool_result)` adjacency that Gemini and most local chat templates
/// reject. It only ever keeps *more* context than asked, never less.
pub fn pair_aware_split(msgs: &[Message], keep_n: usize) -> usize {
    let mut split = msgs.len().saturating_sub(keep_n);
    while split > 0 && carries_tool_result(&msgs[split]) {
        split -= 1;
    }
    split
}

// ─── Full compaction (requires provider call) ────────────────────────────────

/// Parameters of one compaction.
#[derive(Debug, Clone)]
pub struct CompactionPlan {
    /// Messages kept verbatim at the end (a floor that may grow to keep a
    /// tool exchange whole).
    pub keep_recent_messages: usize,
    /// The kept tail may not exceed this many tokens; a larger tail is
    /// shortened down to the last message group.
    pub max_recent_tokens: u64,
    /// Prompt budget of the model.
    pub input_limit: u64,
    /// Output reserved for the summary.
    pub summary_max_tokens: u32,
    /// Required relative gain of the active context.
    pub min_gain: f64,
    /// Tokens of the instructions and tool definitions sent with every request.
    pub frame_tokens: u64,
    /// Extra instructions for the summariser.
    pub instructions: Option<String>,
    /// The conversation the summary call belongs to (see
    /// [`bricks_provider::SESSION_ID_OPTION`]).
    pub session_id: Option<String>,
}

/// What a compaction did. Anything but `Compacted` leaves the history as it
/// was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactionOutcome {
    Compacted {
        messages_before: usize,
        messages_after: usize,
        tokens_before: u64,
        tokens_after: u64,
    },
    /// The summary would not shrink the context enough: history kept.
    InsufficientGain {
        tokens_before: u64,
        tokens_after: u64,
    },
    /// The summary call failed or produced nothing usable: history kept.
    Failed { reason: String },
    /// Nothing to do (history too short, compaction disabled, no progress).
    Skipped { reason: String },
    /// Stopped by a cancellation before a summary was installed: history
    /// kept. Not an unsuccessful attempt (it never disables compaction).
    Cancelled,
}

impl CompactionOutcome {
    pub fn is_compacted(&self) -> bool {
        matches!(self, CompactionOutcome::Compacted { .. })
    }
}

impl std::fmt::Display for CompactionOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompactionOutcome::Compacted {
                messages_before,
                messages_after,
                tokens_before,
                tokens_after,
            } => write!(
                f,
                "compacted: {messages_before} → {messages_after} messages, ~{tokens_before} → ~{tokens_after} tokens"
            ),
            CompactionOutcome::InsufficientGain {
                tokens_before,
                tokens_after,
            } => write!(
                f,
                "not applied: the summary would only bring ~{tokens_before} to ~{tokens_after} tokens"
            ),
            CompactionOutcome::Failed { reason } => write!(f, "failed: {reason}"),
            CompactionOutcome::Skipped { reason } => write!(f, "skipped: {reason}"),
            CompactionOutcome::Cancelled => write!(f, "cancelled: the history is unchanged"),
        }
    }
}

/// Result of [`compact_history`].
#[derive(Debug, Clone)]
pub struct CompactionRun {
    pub outcome: CompactionOutcome,
    /// The new active history, only when compacted.
    pub messages: Option<Vec<Message>>,
    /// Usage of the summary call, when one was made (it counts in the
    /// session totals whatever the outcome).
    pub usage: Option<Usage>,
}

impl CompactionRun {
    fn without_call(outcome: CompactionOutcome) -> Self {
        Self {
            outcome,
            messages: None,
            usage: None,
        }
    }
}

/// System prompt of the summary call.
pub const SUMMARY_SYSTEM_PROMPT: &str = "You compact the history of a coding agent's session so the \
agent can continue the same work with less context. Be factual and complete; never invent.";

/// Opening tag of a compaction summary in the history.
pub const SUMMARY_OPEN: &str = "<context_summary>";

/// Instruction added to `<context_summary>` on automatic compactions so the
/// continuing model resumes directly without acknowledging the compaction.
pub const SUPPRESS_FOLLOWUP_NOTICE: &str = "Resume work directly from the summary and recent \
messages below without acknowledging the compaction, recapping the summary, or asking \
unnecessary follow-up questions.";

/// Behavioral and history-access options for one compaction run.
#[derive(Debug, Clone, Default)]
pub struct CompactionOptions {
    /// Suppress post-compaction acknowledgement/recap on automatic compactions.
    pub suppress_followup_notice: bool,
    /// Whether the `ReadSessionHistory` tool is mounted and available.
    pub has_session_history_tool: bool,
    /// Fallback transcript file saved in `RawStore` (readable via `Read`) when
    /// `ReadSessionHistory` is not mounted.
    pub transcript_path: Option<std::path::PathBuf>,
}

/// Build the compaction prompt for the LLM.
///
/// Structured with a chronological `<analysis>...</analysis>` scratchpad
/// followed by `<summary>...</summary>`, preserving security/scope constraints
/// and file paths verbatim.
pub fn get_compact_prompt(custom_instructions: Option<&str>) -> String {
    let mut prompt = String::from(
        "Your task is to summarize the transcript above for the agent that will continue this \
         coding session. Your response must contain two parts in this exact order:\n\n\
         1. First, think chronologically inside `<analysis>...</analysis>` tags. Walk through \
         the conversation turn by turn to identify the user's primary intent, every security or \
         scope constraint, all files read/created/modified, decisions made, commands run, test or \
         build results, errors encountered, and what remains incomplete. This `<analysis>` block \
         is a working scratchpad and will be stripped before the summary is injected.\n\n\
         2. Second, write the final handoff inside `<summary>...</summary>` tags using these \
         sections, in this order, with concise bullet points:\n\
         - **Primary Request and Intent** — what the user wants, in their own terms.\n\
         - **Active Instructions, Constraints, and Scope** — every rule, security boundary, \
           scope restriction, refusal, preference, and limit set by the user or system that \
           still applies (preserve exact wording verbatim).\n\
         - **Technical Decisions and Concepts** — what was decided, architectural choices, and why.\n\
         - **Files and Code Sections** — every file read, created, or modified, with its exact \
           file path verbatim, relevant symbol names/line ranges, and what changed.\n\
         - **Commands, Tests, and Errors** — commands run, their outcomes (tests \
           passing/failing, builds), exact error messages, and fixes applied.\n\
         - **Open Problems and Next Steps** — what is unresolved, failing, or still to do, \
           along with key identifiers, values, and versions needed later verbatim.\n\n\
         Preserve all security constraints, scope boundaries, and file paths verbatim. \
         Omit nothing actionable, never invent facts, and do not add unrequested advice.",
    );
    if let Some(instructions) = custom_instructions.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str("\n\nAdditional instructions:\n");
        prompt.push_str(instructions);
    }
    prompt
}

fn strip_tag_blocks(input: &str, open: &str, close: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(open) {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + open.len()..];
        if let Some(end) = after_open.find(close) {
            rest = &after_open[end + close.len()..];
        } else {
            // Unclosed tag: keep remainder so fallback can still inspect it.
            out.push_str(after_open);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn extract_tag_body<'a>(input: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = input.find(open)?;
    let after_open = &input[start + open.len()..];
    let end = after_open.find(close)?;
    Some(&after_open[..end])
}

/// Strip `<analysis>...</analysis>` scratchpad blocks and extract only the
/// `<summary>...</summary>` body, falling back gracefully if tags are absent
/// or incomplete.
pub fn extract_compact_summary(raw: &str) -> String {
    let cleaned = strip_tag_blocks(raw, "<analysis>", "</analysis>");
    if let Some(body) = extract_tag_body(&cleaned, "<summary>", "</summary>") {
        return body.trim().to_string();
    }
    if let Some(start) = cleaned.find("<summary>") {
        let rest = &cleaned[start + "<summary>".len()..];
        return rest.replace("</summary>", "").trim().to_string();
    }
    cleaned
        .replace("<analysis>", "")
        .replace("</analysis>", "")
        .replace("</summary>", "")
        .trim()
        .to_string()
}

/// Format raw compact output into a summary message.
pub fn format_compact_summary(raw: &str) -> String {
    let body = extract_compact_summary(raw);
    format!(
        "{SUMMARY_OPEN}\nThe following is a summary of the conversation so far:\n\n{}\n</context_summary>",
        body
    )
}

/// Build the full `<context_summary>` message injected after compaction.
pub fn build_context_summary_message(
    summarized_count: usize,
    summary_body: &str,
    verbatim_user_section: &str,
    options: &CompactionOptions,
) -> String {
    let access_note = if options.has_session_history_tool {
        "The unreduced messages are preserved in the session's raw history and pre-compaction \
         snapshots; use `ReadSessionHistory` (keyword/regex search or pagination) if you need \
         exact earlier details."
            .to_string()
    } else if let Some(path) = &options.transcript_path {
        format!(
            "The earlier transcript was saved to \"{}\" (readable via `Read` with \
             `offset`/`limit`) if you need exact earlier details.",
            path.display()
        )
    } else {
        "They are kept in the session's raw history and in the pre-compaction snapshot.".to_string()
    };

    let mut out = format!(
        "{SUMMARY_OPEN}\nThis session was compacted: the {summarized_count} earlier messages are \
         replaced by the summary below. {access_note}\n\n## Summary\n{}\n",
        summary_body.trim()
    );
    if !verbatim_user_section.trim().is_empty() {
        out.push('\n');
        out.push_str(verbatim_user_section.trim_end());
        out.push('\n');
    }
    if options.suppress_followup_notice {
        out.push('\n');
        out.push_str(SUPPRESS_FOLLOWUP_NOTICE);
        out.push('\n');
    }
    out.push_str("</context_summary>");
    out
}

/// Render messages into a full chronological transcript suitable for saving to
/// `RawStore` when `ReadSessionHistory` is not mounted.
pub fn render_full_transcript(messages: &[Message]) -> String {
    let mut out = String::new();
    for (idx, msg) in messages.iter().enumerate() {
        let role = match msg.role {
            Role::User => "User",
            Role::Assistant => "Assistant",
            Role::System => "System",
        };
        out.push_str(&format!("### [{idx}] {role}\n"));
        for block in msg.content_blocks() {
            match block {
                ContentBlock::Text { text } => {
                    out.push_str(&text);
                    out.push('\n');
                }
                ContentBlock::ToolUse { id, name, input } => {
                    out.push_str(&format!("-> ToolUse {name} (id={id}): {input}\n"));
                }
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    let text = match content {
                        ToolResultContent::Text(t) => t,
                        ToolResultContent::Blocks(bs) => bs
                            .iter()
                            .filter_map(|b| match b {
                                ContentBlock::Text { text } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                    };
                    let tag = if is_error == Some(true) {
                        "<- ToolError"
                    } else {
                        "<- ToolResult"
                    };
                    out.push_str(&format!("{tag} (id={tool_use_id}): {text}\n"));
                }
                ContentBlock::Image { .. } => out.push_str("[image]\n"),
                ContentBlock::Document { title, .. } => out.push_str(&format!(
                    "[document{}]\n",
                    title.map(|t| format!(": {t}")).unwrap_or_default()
                )),
                ContentBlock::Audio { .. } => out.push_str("[audio]\n"),
                ContentBlock::Video { .. } => out.push_str("[video]\n"),
                _ => {}
            }
        }
        out.push('\n');
    }
    out
}

/// Where to cut so that the tail keeps at least `keep_recent` messages, stays
/// within `max_tokens` when possible, and never separates a tool call from
/// its result. `0` means nothing can be summarised.
pub fn choose_split(
    messages: &[Message],
    keep_recent: usize,
    max_tokens: u64,
    est: &crate::context::Estimator,
) -> usize {
    let mut split = pair_aware_split(messages, keep_recent);
    let tail = |from: usize| est.messages(&messages[from..]).tokens;
    while split + 1 < messages.len() && tail(split) > max_tokens {
        // Next boundary that does not open on a tool result.
        let mut next = split + 1;
        while next < messages.len() && carries_tool_result(&messages[next]) {
            next += 1;
        }
        if next >= messages.len() {
            break;
        }
        split = next;
    }
    split
}

fn shorten(text: &str, head: usize, tail: usize) -> String {
    let n = text.chars().count();
    if n <= head + tail + 20 {
        return text.to_string();
    }
    let h: String = text.chars().take(head).collect();
    let t: String = text.chars().skip(n - tail).collect();
    format!("{h} … [{} characters omitted] … {t}", n - head - tail)
}

pub(crate) fn is_plan_block_message(m: &Message) -> bool {
    m.role == Role::System
        && m.get_text()
            .is_some_and(|t| t.trim_start().starts_with("<plan "))
}

fn is_engine_nudge(m: &Message) -> bool {
    (m.role == Role::User
        && m.get_text().is_some_and(|t| {
            t.starts_with("[system]") || t.starts_with("Continue from exactly where you stopped")
        }))
        || crate::memory_files::is_memory_update_message(m)
        || is_plan_block_message(m)
}

/// Text of one message for the summary transcript, at a detail `level`
/// (0 = most detailed).
fn render_message(m: &Message, level: u8) -> String {
    let (result_head, result_tail, text_cap) = match level {
        0 => (1_200, 400, 20_000),
        1 => (300, 150, 4_000),
        _ => (120, 60, 1_200),
    };
    let role = match m.role {
        Role::User => "User",
        Role::Assistant => "Assistant",
        Role::System => "System",
    };
    let mut out = format!("### {role}\n");
    for b in m.content_blocks() {
        match b {
            ContentBlock::Text { text } => {
                // User words are kept whole at every level (they carry the
                // instructions); long assistant prose is shortened.
                if m.role == Role::User {
                    out.push_str(&shorten(&text, text_cap * 2, text_cap / 2));
                } else {
                    out.push_str(&shorten(&text, text_cap, text_cap / 4));
                }
                out.push('\n');
            }
            ContentBlock::ToolUse { name, input, .. } => {
                out.push_str(&format!(
                    "→ {name}({})\n",
                    shorten(&input.to_string(), 400, 100)
                ));
            }
            ContentBlock::ToolResult {
                content, is_error, ..
            } => {
                let text = match content {
                    ToolResultContent::Text(t) => t,
                    ToolResultContent::Blocks(bs) => bs
                        .iter()
                        .filter_map(|b| {
                            if let ContentBlock::Text { text } = b {
                                Some(text.as_str())
                            } else {
                                None
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                };
                let tag = if is_error == Some(true) {
                    "← error"
                } else {
                    "← result"
                };
                out.push_str(&format!(
                    "{tag}: {}\n",
                    shorten(&text, result_head, result_tail)
                ));
            }
            ContentBlock::Image { .. } => out.push_str("[image]\n"),
            ContentBlock::Document { title, .. } => out.push_str(&format!(
                "[document{}]\n",
                title.map(|t| format!(": {t}")).unwrap_or_default()
            )),
            ContentBlock::Audio { .. } => out.push_str("[audio]\n"),
            ContentBlock::Video { .. } => out.push_str("[video]\n"),
            // Reasoning and opaque protocol data are not part of the record.
            _ => {}
        }
    }
    out
}

/// The transcript sent to the summariser, shrunk until it fits `budget`.
pub fn render_for_summary(old: &[Message], budget: u64, est: &crate::context::Estimator) -> String {
    for level in 0..3u8 {
        let text: String = old
            .iter()
            .filter(|m| !is_engine_nudge(m))
            .map(|m| render_message(m, level))
            .collect::<Vec<_>>()
            .join("\n");
        if est.text(&text).upper <= budget {
            return text;
        }
    }
    // Still too large: keep the beginning (the objective) and the most
    // recent part, and say what was left out.
    let rendered: Vec<String> = old
        .iter()
        .filter(|m| !is_engine_nudge(m))
        .map(|m| render_message(m, 2))
        .collect();
    let mut head = Vec::new();
    let mut tail = Vec::new();
    let mut used = 0u64;
    let (mut i, mut j) = (0usize, rendered.len());
    let mut take_head = true;
    while i < j {
        let candidate = if take_head {
            &rendered[i]
        } else {
            &rendered[j - 1]
        };
        let cost = est.text(candidate).upper;
        if used + cost > budget.saturating_sub(64) {
            break;
        }
        used += cost;
        if take_head {
            head.push(candidate.clone());
            i += 1;
        } else {
            tail.push(candidate.clone());
            j -= 1;
        }
        // One part from the start for every three from the end.
        take_head = head.len() * 3 < tail.len() + 1;
    }
    tail.reverse();
    let omitted = j - i;
    let mut out = head.join("\n");
    if omitted > 0 {
        out.push_str(&format!(
            "\n[… {omitted} messages omitted from this transcript to fit the summariser's budget …]\n"
        ));
    }
    out.push_str(&tail.join("\n"));
    out
}

/// The user's own messages, verbatim (long ones shortened), so instructions
/// and constraints survive even if the summary misses them.
fn user_messages_section(old: &[Message], budget: u64, est: &crate::context::Estimator) -> String {
    let texts: Vec<String> = old
        .iter()
        .filter(|m| m.role == Role::User && !is_engine_nudge(m))
        .filter_map(|m| {
            let t: String = m
                .content_blocks()
                .into_iter()
                .filter_map(|b| {
                    if let ContentBlock::Text { text } = b {
                        Some(text)
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            let t = t.trim().to_string();
            (!t.is_empty() && !t.starts_with(SUMMARY_OPEN)).then_some(t)
        })
        .collect();
    if texts.is_empty() {
        return String::new();
    }
    let mut items: Vec<String> = texts.iter().map(|t| shorten(t, 800, 200)).collect();
    // Over budget: keep the first message (the objective) and the latest
    // ones, and say how many were left out.
    let mut dropped = 0;
    while items.len() > 1 && est.text(&items.join("\n")).upper > budget {
        items.remove(1);
        dropped += 1;
    }
    let mut out =
        String::from("## User messages before this point (verbatim, long ones shortened)\n");
    for (k, it) in items.iter().enumerate() {
        if k == 1 && dropped > 0 {
            out.push_str(&format!(
                "- [… {dropped} more user messages are in the session's raw history]\n"
            ));
        }
        out.push_str(&format!("- {}\n", it.replace('\n', "\n  ")));
    }
    out
}

/// Summarise the older part of `messages`, keeping a recent tail verbatim.
///
/// The summary call is budgeted from the model's prompt budget, so it can run
/// before the context saturates. The result is checked: unless the new
/// history is smaller by `plan.min_gain`, nothing is replaced. The kept tail
/// is never altered — tool calls stay paired and reasoning blocks, signatures
/// and opaque protocol items are copied as they are.
/// Absolute limit of one compaction attempt: the summary request, from
/// sending it to the end of its stream. It is not pushed back by the
/// fragments received; a stricter limit of the provider still applies.
pub const COMPACTION_ATTEMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// [`compact_history_with`] without cancellation, bounded by
/// [`COMPACTION_ATTEMPT_TIMEOUT`].
pub async fn compact_history(
    provider: &dyn Provider,
    messages: &[Message],
    est: &crate::context::Estimator,
    plan: &CompactionPlan,
) -> CompactionRun {
    compact_history_configured(
        provider,
        messages,
        est,
        plan,
        &CompactionOptions::default(),
        &tokio_util::sync::CancellationToken::new(),
        tokio::time::Instant::now() + COMPACTION_ATTEMPT_TIMEOUT,
    )
    .await
}

/// One compaction attempt. `cancel` is watched while waiting for the
/// response and while its stream is read: once cancelled, nothing more is
/// sent or read (the stream is dropped, which closes it) and the outcome is
/// [`CompactionOutcome::Cancelled`]. Past `deadline` the attempt fails.
/// Either way no partial summary is installed.
pub async fn compact_history_with(
    provider: &dyn Provider,
    messages: &[Message],
    est: &crate::context::Estimator,
    plan: &CompactionPlan,
    cancel: &tokio_util::sync::CancellationToken,
    deadline: tokio::time::Instant,
) -> CompactionRun {
    compact_history_configured(
        provider,
        messages,
        est,
        plan,
        &CompactionOptions::default(),
        cancel,
        deadline,
    )
    .await
}

/// [`compact_history_with`] with explicit [`CompactionOptions`] controlling
/// followup suppression and raw history/transcript access hints.
pub async fn compact_history_configured(
    provider: &dyn Provider,
    messages: &[Message],
    est: &crate::context::Estimator,
    plan: &CompactionPlan,
    options: &CompactionOptions,
    cancel: &tokio_util::sync::CancellationToken,
    deadline: tokio::time::Instant,
) -> CompactionRun {
    if cancel.is_cancelled() {
        return CompactionRun::without_call(CompactionOutcome::Cancelled);
    }
    let split = choose_split(
        messages,
        plan.keep_recent_messages,
        plan.max_recent_tokens,
        est,
    );
    if split == 0 {
        return CompactionRun::without_call(CompactionOutcome::Skipped {
            reason: "no older messages to summarise".into(),
        });
    }
    let (old, recent) = messages.split_at(split);
    let tokens_before = est.messages(messages).tokens + plan.frame_tokens;

    // Budget of the summary call: the prompt budget minus its reserved
    // output, its own instructions and a margin.
    let overhead = est
        .text(&get_compact_prompt(plan.instructions.as_deref()))
        .upper
        + est.text(SUMMARY_SYSTEM_PROMPT).upper
        + 256;
    let call_budget = plan
        .input_limit
        .saturating_sub(plan.summary_max_tokens as u64)
        .saturating_sub(overhead)
        .saturating_mul(9)
        / 10;
    if call_budget < 512 {
        return CompactionRun::without_call(CompactionOutcome::Skipped {
            reason: format!(
                "the model's prompt budget ({}) leaves no room for a summary call",
                plan.input_limit
            ),
        });
    }
    let transcript = render_for_summary(old, call_budget, est);
    let mut provider_options = bricks_provider::ProviderOptions::default();
    if let Some(id) = &plan.session_id {
        provider_options.set(bricks_provider::SESSION_ID_OPTION, id);
    }
    let request = bricks_provider::CompletionRequest {
        model: String::new(),
        messages: vec![Message::user(format!(
            "Transcript of the session so far:\n\n{transcript}\n\n{}",
            get_compact_prompt(plan.instructions.as_deref())
        ))],
        system: Some(SUMMARY_SYSTEM_PROMPT.into()),
        tools: Vec::new(),
        max_tokens: plan.summary_max_tokens,
        temperature: None,
        stop_sequences: Vec::new(),
        tool_choice: None,
        output_schema: None,
        trace: None,
        options: provider_options,
        output_modalities: Vec::new(),
    }
    .with_skip_cache_write(true);

    let call = async {
        match provider.complete(request).await {
            Ok(stream) => {
                let mut rx = stream.into_receiver();
                let mut acc = bricks_provider::StreamAccumulator::new();
                let mut stream_error = None;
                while let Some(event) = rx.recv().await {
                    if let StreamEvent::Error { message, .. } = &event {
                        stream_error = Some(message.clone());
                    }
                    acc.process_event(event);
                }
                match (stream_error, acc.into_response()) {
                    (Some(e), _) => Err(e),
                    (None, Ok(r)) => Ok(r),
                    (None, Err(e)) => Err(e.to_string()),
                }
            }
            Err(e) => Err(e.to_string()),
        }
    };
    // Leaving this `select!` drops the request and its stream (the
    // provider's reader stops when its channel closes).
    let response = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            return CompactionRun::without_call(CompactionOutcome::Cancelled);
        }
        r = tokio::time::timeout_at(deadline, call) => match r {
            Ok(r) => r,
            Err(_) => Err(format!(
                "no complete answer within the {} s limit of a compaction attempt",
                COMPACTION_ATTEMPT_TIMEOUT.as_secs()
            )),
        },
    };
    let response = match response {
        Ok(r) => r,
        Err(reason) => {
            return CompactionRun::without_call(CompactionOutcome::Failed {
                reason: format!("summary call failed: {reason}"),
            });
        }
    };
    let usage = Some(response.usage.clone());
    let fail = |reason: String| CompactionRun {
        outcome: CompactionOutcome::Failed { reason },
        messages: None,
        usage: usage.clone(),
    };
    if response.stop_reason == StopReason::MaxTokens {
        return fail(format!(
            "the summary hit its {}-token output limit and would be incomplete",
            plan.summary_max_tokens
        ));
    }
    let raw_summary_text = response.message.get_all_text();
    let summary_text = extract_compact_summary(&raw_summary_text);
    if summary_text.trim().is_empty() {
        return fail("the summary call returned no text".into());
    }

    // Bounded by the prompt budget and by a quarter of what is summarised, so
    // it can never cancel the gain of the compaction.
    let verbatim_budget =
        ((plan.input_limit as f64 * 0.10) as u64).min(est.messages(old).tokens / 4);
    let verbatim = user_messages_section(old, verbatim_budget, est);
    let summary = build_context_summary_message(old.len(), &summary_text, &verbatim, options);

    let kept_recent: Vec<Message> = recent
        .iter()
        .filter(|m| !crate::memory_files::is_memory_update_message(m) && !is_plan_block_message(m))
        .cloned()
        .collect();
    let mut new_messages = Vec::with_capacity(kept_recent.len() + 1);
    match kept_recent.first() {
        // A tail that opens with the user's own message: one user turn
        // carrying the summary first, so roles still alternate.
        Some(first) if first.role == Role::User => {
            let mut blocks = vec![ContentBlock::Text { text: summary }];
            blocks.extend(first.content_blocks());
            let mut merged = first.clone();
            merged.content = MessageContent::Blocks(blocks);
            new_messages.push(merged);
            new_messages.extend_from_slice(&kept_recent[1..]);
        }
        _ => {
            new_messages.push(Message::user(summary));
            new_messages.extend_from_slice(&kept_recent);
        }
    }

    let tokens_after = est.messages(&new_messages).tokens + plan.frame_tokens;
    let enough = (tokens_after as f64) <= tokens_before as f64 * (1.0 - plan.min_gain);
    if !enough || tokens_after >= plan.input_limit {
        return CompactionRun {
            outcome: CompactionOutcome::InsufficientGain {
                tokens_before,
                tokens_after,
            },
            messages: None,
            usage,
        };
    }
    CompactionRun {
        outcome: CompactionOutcome::Compacted {
            messages_before: messages.len(),
            messages_after: new_messages.len(),
            tokens_before,
            tokens_after,
        },
        messages: Some(new_messages),
        usage,
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_token_warning_ok() {
        assert_eq!(
            calculate_token_warning_state(50_000, 200_000),
            TokenWarningState::Ok
        );
    }

    #[test]
    fn test_token_warning_warning() {
        assert_eq!(
            calculate_token_warning_state(170_000, 200_000),
            TokenWarningState::Warning
        );
    }

    #[test]
    fn test_token_warning_critical() {
        assert_eq!(
            calculate_token_warning_state(196_000, 200_000),
            TokenWarningState::Critical
        );
    }

    #[test]
    fn test_estimate_tokens() {
        assert!((2..=4).contains(&estimate_tokens("hello world")));
        assert_eq!(estimate_tokens(""), 0);
        assert!(estimate_tokens(&"x".repeat(1000)) > 200);
    }

    /// §10.5 #3, the mirror rule: a tool_use with no answering tool_result
    /// anywhere in the request is the provider 400 from the other direction.
    #[test]
    fn unanswered_tool_uses_are_found_and_answered_ones_are_not() {
        let msgs = vec![
            Message::user("go"),
            Message::assistant_blocks(vec![
                ContentBlock::ToolUse {
                    id: "answered".into(),
                    name: "Read".into(),
                    input: serde_json::json!({}),
                },
                ContentBlock::ToolUse {
                    id: "ghost".into(),
                    name: "Bash".into(),
                    input: serde_json::json!({}),
                },
            ]),
            Message::user_blocks(vec![ContentBlock::ToolResult {
                tool_use_id: "answered".into(),
                content: ToolResultContent::Text("ok".into()),
                is_error: Some(false),
            }]),
        ];
        assert_eq!(find_unanswered_tool_uses(&msgs), vec!["ghost".to_string()]);

        // Fully-paired history is clean in both directions.
        let paired = vec![
            Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: "a".into(),
                name: "Read".into(),
                input: serde_json::json!({}),
            }]),
            Message::user_blocks(vec![ContentBlock::ToolResult {
                tool_use_id: "a".into(),
                content: ToolResultContent::Text("ok".into()),
                is_error: Some(false),
            }]),
        ];
        assert!(find_unanswered_tool_uses(&paired).is_empty());
        assert!(find_orphaned_tool_results(&paired).is_empty());
    }

    #[test]
    fn test_compact_prompt_with_instructions() {
        let prompt = get_compact_prompt(Some("Focus on API changes"));
        assert!(prompt.contains("<analysis>"));
        assert!(prompt.contains("<summary>"));
        assert!(prompt.contains("Focus on API changes"));
        assert!(prompt.contains("Active Instructions, Constraints, and Scope"));
        assert!(prompt.contains("verbatim"));
    }

    #[test]
    fn extract_compact_summary_strips_analysis_and_handles_fallbacks() {
        let structured = "<analysis>Turn 1: check <summary>draft</summary></analysis>\n\
                          <summary>\n- Did X\n- Kept src/lib.rs\n</summary>";
        assert_eq!(
            extract_compact_summary(structured),
            "- Did X\n- Kept src/lib.rs"
        );

        let no_tags = "- Plain summary without XML tags";
        assert_eq!(
            extract_compact_summary(no_tags),
            "- Plain summary without XML tags"
        );

        let analysis_only_prefix =
            "<analysis>internal reflection</analysis>\nFallback summary body";
        assert_eq!(
            extract_compact_summary(analysis_only_prefix),
            "Fallback summary body"
        );

        let unclosed_summary = "<analysis>ok</analysis><summary>\n- Partial tags";
        assert_eq!(extract_compact_summary(unclosed_summary), "- Partial tags");

        let empty_summary = "<analysis>thoughts</analysis><summary>   </summary>";
        assert_eq!(extract_compact_summary(empty_summary), "");
    }

    #[test]
    fn test_format_compact_summary() {
        let summary = format_compact_summary(
            "<analysis>scratch</analysis><summary>- Did X\n- Did Y</summary>",
        );
        assert!(summary.contains("<context_summary>"));
        assert!(summary.contains("- Did X"));
        assert!(!summary.contains("scratch"));
        assert!(!summary.contains("<analysis>"));
    }

    // ── compact_history ──

    use crate::context::{ContextPolicy, Estimator};
    use bricks_provider::{CompletionRequest, CompletionStream};
    use std::sync::{Arc, Mutex};

    /// Answers every request with a fixed text (or an error) and records it.
    struct Scripted {
        reply: std::result::Result<String, String>,
        stop: StopReason,
        seen: Arc<Mutex<Vec<CompletionRequest>>>,
    }

    #[async_trait::async_trait]
    impl Provider for Scripted {
        fn name(&self) -> &str {
            "scripted"
        }
        fn context_window(&self, _: &str) -> u64 {
            50_000
        }
        async fn complete(&self, request: CompletionRequest) -> Result<CompletionStream> {
            self.seen.lock().unwrap().push(request);
            let text = self.reply.clone().map_err(BricksError::Provider)?;
            let (tx, rx) = tokio::sync::mpsc::channel(8);
            let stop = self.stop.clone();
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
                let _ = tx.send(StreamEvent::TextDelta { index: 0, text }).await;
                let _ = tx.send(StreamEvent::ContentBlockStop { index: 0 }).await;
                let usage = Usage {
                    input_tokens: 900,
                    output_tokens: 120,
                    ..Default::default()
                };
                let _ = tx
                    .send(StreamEvent::MessageDelta {
                        stop_reason: Some(stop),
                        usage: Some(usage),
                    })
                    .await;
                let _ = tx.send(StreamEvent::MessageStop).await;
            });
            Ok(CompletionStream::new(rx))
        }
    }

    fn scripted(
        reply: std::result::Result<&str, &str>,
    ) -> (Scripted, Arc<Mutex<Vec<CompletionRequest>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        (
            Scripted {
                reply: reply.map(str::to_string).map_err(str::to_string),
                stop: StopReason::EndTurn,
                seen: seen.clone(),
            },
            seen,
        )
    }

    fn est() -> Estimator {
        Estimator::new(&ContextPolicy::default(), true, 1.0)
    }

    fn plan() -> CompactionPlan {
        CompactionPlan {
            keep_recent_messages: 4,
            max_recent_tokens: 20_000,
            input_limit: 50_000,
            summary_max_tokens: 1_000,
            min_gain: 0.2,
            frame_tokens: 300,
            instructions: None,
            session_id: None,
        }
    }

    /// A long session: a constraint up front, then tool rounds with big results.
    fn session() -> Vec<Message> {
        let mut v = vec![Message::user(
            "Refactor the parser. Constraint: never touch src/legacy/, and keep the public API stable.",
        )];
        for i in 0..12 {
            let id = format!("t{i}");
            v.push(Message::assistant_blocks(vec![
                ContentBlock::Thinking {
                    thinking: format!("plan {i}"),
                    signature: format!("sig-{i}"),
                },
                ContentBlock::ToolUse {
                    id: id.clone(),
                    name: "Read".into(),
                    input: serde_json::json!({"file_path": format!("src/p{i}.rs")}),
                },
            ]));
            v.push(Message::user_blocks(vec![ContentBlock::ToolResult {
                tool_use_id: id,
                content: ToolResultContent::Text(format!("fn f{i}() {{}}\n").repeat(300)),
                is_error: Some(false),
            }]));
        }
        v
    }

    #[tokio::test]
    async fn successful_compaction_keeps_constraints_pairs_and_signatures() {
        let (p, seen) = scripted(Ok(
            "- Objective: refactor the parser\n- Files: src/p0.rs … src/p11.rs",
        ));
        let msgs = session();
        let run = compact_history(&p, &msgs, &est(), &plan()).await;
        let CompactionOutcome::Compacted {
            tokens_before,
            tokens_after,
            ..
        } = run.outcome
        else {
            panic!("{:?}", run.outcome)
        };
        assert!(tokens_after < tokens_before / 2);
        let new = run.messages.unwrap();
        let summary = new[0].get_all_text();
        // The user's constraint survives verbatim, independently of the LLM.
        assert!(summary.contains("never touch src/legacy/"), "{summary}");
        assert!(summary.contains("refactor the parser"));
        // No orphan in either direction, and the kept tail is untouched.
        assert!(find_orphaned_tool_results(&new).is_empty());
        assert!(find_unanswered_tool_uses(&new).is_empty());
        let tail_sig = new.iter().flat_map(|m| m.content_blocks()).any(
            |b| matches!(b, ContentBlock::Thinking { signature, .. } if signature == "sig-11"),
        );
        assert!(
            tail_sig,
            "the kept assistant turn keeps its signed reasoning"
        );
        // The summary call itself was budgeted and carried no tools.
        let req = &seen.lock().unwrap()[0];
        assert!(req.tools.is_empty());
        assert_eq!(req.max_tokens, 1_000);
        assert!(est().messages(&req.messages).upper < 50_000);
        assert!(run.usage.is_some());
    }

    #[tokio::test]
    async fn a_failed_summary_call_keeps_the_history() {
        let (p, _) = scripted(Err("503 overloaded"));
        let run = compact_history(&p, &session(), &est(), &plan()).await;
        assert!(
            matches!(run.outcome, CompactionOutcome::Failed { ref reason } if reason.contains("503"))
        );
        assert!(run.messages.is_none());
    }

    #[tokio::test]
    async fn a_truncated_or_empty_summary_is_a_failure() {
        let (mut p, _) = scripted(Ok("partial"));
        p.stop = StopReason::MaxTokens;
        let run = compact_history(&p, &session(), &est(), &plan()).await;
        assert!(matches!(run.outcome, CompactionOutcome::Failed { .. }));
        assert!(
            run.usage.is_some(),
            "the call happened and must be accounted"
        );
        let (p, _) = scripted(Ok("   "));
        assert!(matches!(
            compact_history(&p, &session(), &est(), &plan())
                .await
                .outcome,
            CompactionOutcome::Failed { .. }
        ));
    }

    #[tokio::test]
    async fn insufficient_gain_keeps_the_history() {
        // A tiny old part and a huge summary: no real gain.
        let mut msgs = vec![Message::user("short task"), Message::assistant("ok")];
        msgs.extend((0..4).map(|i| {
            if i % 2 == 0 {
                Message::user("go on")
            } else {
                Message::assistant("done")
            }
        }));
        let (p, _) = scripted(Ok(&"verbose summary ".repeat(400)));
        let run = compact_history(
            &p,
            &msgs,
            &est(),
            &CompactionPlan {
                keep_recent_messages: 2,
                ..plan()
            },
        )
        .await;
        assert!(
            matches!(run.outcome, CompactionOutcome::InsufficientGain { .. }),
            "{:?}",
            run.outcome
        );
        assert!(run.messages.is_none());
    }

    #[tokio::test]
    async fn nothing_old_enough_is_skipped_without_a_call() {
        let (p, seen) = scripted(Ok("x"));
        let msgs = vec![Message::user("a"), Message::assistant("b")];
        let run = compact_history(&p, &msgs, &est(), &plan()).await;
        assert!(matches!(run.outcome, CompactionOutcome::Skipped { .. }));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn the_summary_transcript_fits_its_budget() {
        let mut msgs = session();
        for _ in 0..5 {
            msgs.extend(session());
        }
        let text = render_for_summary(&msgs, 3_000, &est());
        assert!(
            est().text(&text).upper <= 3_000,
            "{}",
            est().text(&text).upper
        );
        assert!(
            text.contains("never touch src/legacy/"),
            "the objective is kept first"
        );
        assert!(text.contains("messages omitted"));
    }

    #[test]
    fn a_huge_recent_tail_is_shortened_but_never_split_from_its_call() {
        let msgs = session();
        let split = choose_split(&msgs, 10, 2_000, &est());
        assert!(split > msgs.len() - 10);
        assert!(!carries_tool_result(&msgs[split]));
    }

    #[tokio::test]
    async fn compaction_strips_analysis_and_honors_options() {
        let (p, _) = scripted(Ok(
            "<analysis>Private reasoning about src/p0.rs</analysis>\n\
             <summary>- Objective: refactor the parser\n- Files: src/p0.rs</summary>",
        ));
        let msgs = session();
        let opts = CompactionOptions {
            suppress_followup_notice: true,
            has_session_history_tool: true,
            transcript_path: None,
        };
        let run = compact_history_configured(
            &p,
            &msgs,
            &est(),
            &plan(),
            &opts,
            &tokio_util::sync::CancellationToken::new(),
            tokio::time::Instant::now() + COMPACTION_ATTEMPT_TIMEOUT,
        )
        .await;
        assert!(run.outcome.is_compacted(), "{:?}", run.outcome);
        let summary = run.messages.unwrap()[0].get_all_text();
        assert!(!summary.contains("Private reasoning"));
        assert!(!summary.contains("<analysis>"));
        assert!(summary.contains("- Objective: refactor the parser"));
        assert!(summary.contains("ReadSessionHistory"));
        assert!(summary.contains(SUPPRESS_FOLLOWUP_NOTICE));

        let (p2, _) = scripted(Ok("<summary>- Objective: fallback</summary>"));
        let opts_fallback = CompactionOptions {
            suppress_followup_notice: false,
            has_session_history_tool: false,
            transcript_path: Some(std::path::PathBuf::from("/tmp/raw/00001-transcript.txt")),
        };
        let run2 = compact_history_configured(
            &p2,
            &msgs,
            &est(),
            &plan(),
            &opts_fallback,
            &tokio_util::sync::CancellationToken::new(),
            tokio::time::Instant::now() + COMPACTION_ATTEMPT_TIMEOUT,
        )
        .await;
        let summary2 = run2.messages.unwrap()[0].get_all_text();
        assert!(summary2.contains("/tmp/raw/00001-transcript.txt"));
        assert!(summary2.contains("`Read`"));
        assert!(!summary2.contains(SUPPRESS_FOLLOWUP_NOTICE));
    }

    #[tokio::test]
    async fn memory_update_system_messages_are_excluded_from_summary_and_post_compaction_tail() {
        let mut msgs = session();
        // Put a <memory_update> inside the old part and one inside the kept recent tail.
        msgs.insert(
            2,
            Message::system("<memory_update scope=\"project\">\nOLD_MEM_MARKER\n</memory_update>"),
        );
        let tail_pos = msgs.len() - 1;
        msgs.insert(
            tail_pos,
            Message::system(
                "<memory_update scope=\"global\">\nRECENT_MEM_MARKER\n</memory_update>",
            ),
        );

        let summary_input = render_for_summary(&msgs, 50_000, &est());
        assert!(!summary_input.contains("OLD_MEM_MARKER"));
        assert!(!summary_input.contains("RECENT_MEM_MARKER"));
        assert!(!summary_input.contains("<memory_update"));

        let verbatim = user_messages_section(&msgs, 50_000, &est());
        assert!(!verbatim.contains("OLD_MEM_MARKER"));
        assert!(!verbatim.contains("<memory_update"));

        let (p, seen) = scripted(Ok("<summary>- Compacted ok</summary>"));
        let run = compact_history(&p, &msgs, &est(), &plan()).await;
        assert!(run.outcome.is_compacted(), "{:?}", run.outcome);

        // The summary call sent to the model never received <memory_update>.
        let prompt_sent = seen.lock().unwrap()[0].messages[0].get_all_text();
        assert!(!prompt_sent.contains("OLD_MEM_MARKER"));

        // Post-compaction history drops stale <memory_update> from the recent tail too.
        let new_msgs = run.messages.unwrap();
        assert!(
            !new_msgs
                .iter()
                .any(crate::memory_files::is_memory_update_message),
            "stale <memory_update> should not remain after compaction"
        );
    }

    #[tokio::test]
    async fn plan_system_messages_are_excluded_from_summary_and_post_compaction_tail() {
        let mut msgs = session();
        msgs.insert(
            2,
            Message::system("<plan revision=\"1\" completed=\"0\" total=\"1\">\n1. [>] OLD_PLAN_MARKER\n</plan>"),
        );
        let tail_pos = msgs.len() - 1;
        msgs.insert(
            tail_pos,
            Message::system("<plan revision=\"2\" completed=\"1\" total=\"1\">\n1. [x] RECENT_PLAN_MARKER\n</plan>"),
        );

        let summary_input = render_for_summary(&msgs, 50_000, &est());
        assert!(!summary_input.contains("OLD_PLAN_MARKER"));
        assert!(!summary_input.contains("RECENT_PLAN_MARKER"));
        assert!(!summary_input.contains("<plan "));

        let verbatim = user_messages_section(&msgs, 50_000, &est());
        assert!(!verbatim.contains("OLD_PLAN_MARKER"));
        assert!(!verbatim.contains("<plan "));

        let (p, seen) = scripted(Ok("<summary>- Compacted ok</summary>"));
        let run = compact_history(&p, &msgs, &est(), &plan()).await;
        assert!(run.outcome.is_compacted(), "{:?}", run.outcome);

        let prompt_sent = seen.lock().unwrap()[0].messages[0].get_all_text();
        assert!(!prompt_sent.contains("OLD_PLAN_MARKER"));

        let new_msgs = run.messages.unwrap();
        assert!(
            !new_msgs.iter().any(is_plan_block_message),
            "stale <plan> blocks should not remain after compaction"
        );
    }
}
