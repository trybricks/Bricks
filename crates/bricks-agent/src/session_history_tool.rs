//! Read-only tool for searching and paginating pre-compaction session history
//! (`raw_history` and `snapshots`) without making any secondary LLM call.

use std::sync::Arc;

use async_trait::async_trait;
use bricks_tools::{Tool, ToolCategory, ToolContext, ToolResult};
use bricks_types::{ContentBlock, Message, MessageContent, Role, ToolResultContent};
use parking_lot::Mutex;
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::CompactionSnapshot;

pub const READ_SESSION_HISTORY: &str = "ReadSessionHistory";

pub const DEFAULT_PAGE_LIMIT: usize = 20;
pub const DEFAULT_SEARCH_LIMIT: usize = 10;
pub const MAX_LIMIT: usize = 100;
pub const DEFAULT_MAX_TOKENS: u64 = 4_000;
pub const MIN_MAX_TOKENS: u64 = 100;
pub const MAX_MAX_TOKENS: u64 = 16_000;
const REGEX_SIZE_LIMIT: usize = 1 << 20;

/// Which history store `ReadSessionHistory` inspects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum HistorySource {
    #[default]
    RawHistory,
    Snapshots,
    All,
}

/// Optional role filter for queries and pagination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleFilter {
    User,
    Assistant,
    System,
}

impl RoleFilter {
    pub fn matches(self, role: Role) -> bool {
        matches!(
            (self, role),
            (Self::User, Role::User)
                | (Self::Assistant, Role::Assistant)
                | (Self::System, Role::System)
        )
    }
}

/// Searches or paginates the session's unreduced `raw_history` and
/// pre-compaction `snapshots`.
pub struct ReadSessionHistoryTool {
    raw_history: Arc<Mutex<Vec<Message>>>,
    snapshots: Arc<Mutex<Vec<CompactionSnapshot>>>,
}

impl ReadSessionHistoryTool {
    pub fn new(
        raw_history: Arc<Mutex<Vec<Message>>>,
        snapshots: Arc<Mutex<Vec<CompactionSnapshot>>>,
    ) -> Self {
        Self {
            raw_history,
            snapshots,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(default)]
    source: HistorySource,
    snapshot: Option<usize>,
    query: Option<String>,
    #[serde(default)]
    regex: bool,
    #[serde(default)]
    case_sensitive: bool,
    role: Option<RoleFilter>,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
    max_tokens: Option<u64>,
    #[serde(default = "default_true")]
    include_tool_results: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone)]
pub struct Entry {
    pub label: String,
    pub role: Role,
    pub has_tool_use: bool,
    pub order: usize,
    pub text: String,
}

pub enum Matcher {
    Keywords {
        full_query: String,
        terms: Vec<String>,
        case_sensitive: bool,
    },
    Regex(Regex),
}

impl Matcher {
    pub fn build(query: &str, use_regex: bool, case_sensitive: bool) -> Result<Self, String> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err("`query` must not be empty.".into());
        }
        if use_regex {
            let re = RegexBuilder::new(trimmed)
                .case_insensitive(!case_sensitive)
                .size_limit(REGEX_SIZE_LIMIT)
                .build()
                .map_err(|e| format!("Invalid regex in `query`: {e}"))?;
            return Ok(Self::Regex(re));
        }
        let normalized = if case_sensitive {
            trimmed.to_string()
        } else {
            trimmed.to_lowercase()
        };
        let mut terms: Vec<String> = normalized.split_whitespace().map(str::to_string).collect();
        terms.sort();
        terms.dedup();
        Ok(Self::Keywords {
            full_query: normalized,
            terms,
            case_sensitive,
        })
    }

    /// Relevance score (`None` when the entry does not match at all).
    pub fn score(&self, entry: &Entry) -> Option<u64> {
        let mut score: u64 = match self {
            Self::Keywords {
                full_query,
                terms,
                case_sensitive,
            } => {
                let haystack = if *case_sensitive {
                    std::borrow::Cow::Borrowed(entry.text.as_str())
                } else {
                    std::borrow::Cow::Owned(entry.text.to_lowercase())
                };
                let mut distinct = 0u64;
                let mut occurrences = 0u64;
                for term in terms {
                    let count = haystack.match_indices(term.as_str()).count() as u64;
                    if count > 0 {
                        distinct += 1;
                        occurrences += count.min(5);
                    }
                }
                if distinct == 0 {
                    return None;
                }
                let exact_bonus = if terms.len() > 1 && haystack.contains(full_query.as_str()) {
                    150
                } else {
                    0
                };
                distinct * 100 + occurrences * 10 + exact_bonus
            }
            Self::Regex(re) => {
                let match_count = re.find_iter(&entry.text).count().min(10) as u64;
                if match_count == 0 {
                    return None;
                }
                let matching_lines = entry
                    .text
                    .lines()
                    .filter(|line| re.is_match(line))
                    .take(10)
                    .count() as u64;
                match_count * 25 + matching_lines * 15
            }
        };
        if entry.role == Role::User {
            score += 20;
        } else if entry.has_tool_use {
            score += 10;
        }
        Some(score)
    }

    pub fn line_matches(&self, line: &str) -> bool {
        match self {
            Self::Keywords {
                terms,
                case_sensitive,
                ..
            } => {
                if *case_sensitive {
                    terms.iter().any(|t| line.contains(t.as_str()))
                } else {
                    let lower = line.to_lowercase();
                    terms.iter().any(|t| lower.contains(t.as_str()))
                }
            }
            Self::Regex(re) => re.is_match(line),
        }
    }
}

fn role_label(role: Role) -> &'static str {
    match role {
        Role::User => "User",
        Role::Assistant => "Assistant",
        Role::System => "System",
    }
}

fn estimate_tokens(text: &str) -> u64 {
    bricks_types::tokens::estimate_text(text).tokens
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_none() {
        return text.to_string();
    }
    let omitted = text.chars().count().saturating_sub(max_chars);
    format!("{head}\n… [truncated {omitted} chars]")
}

pub fn render_message_body(msg: &Message, include_tool_results: bool) -> String {
    let mut parts = Vec::new();
    match &msg.content {
        MessageContent::Text(t) => {
            if !t.is_empty() {
                parts.push(t.clone());
            }
        }
        MessageContent::Blocks(blocks) => {
            for block in blocks {
                match block {
                    ContentBlock::Text { text } => {
                        if !text.is_empty() {
                            parts.push(text.clone());
                        }
                    }
                    ContentBlock::ToolUse { id, name, input } => {
                        parts.push(format!("→ ToolUse {name} (id={id}): {input}"));
                    }
                    ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } => {
                        if !include_tool_results {
                            parts.push(format!("← ToolResult (id={tool_use_id}) [omitted]"));
                            continue;
                        }
                        let text = match content {
                            ToolResultContent::Text(t) => t.clone(),
                            ToolResultContent::Blocks(bs) => bs
                                .iter()
                                .filter_map(|b| match b {
                                    ContentBlock::Text { text } => Some(text.as_str()),
                                    _ => None,
                                })
                                .collect::<Vec<_>>()
                                .join("\n"),
                        };
                        let tag = if *is_error == Some(true) {
                            "← ToolError"
                        } else {
                            "← ToolResult"
                        };
                        parts.push(format!("{tag} (id={tool_use_id}): {text}"));
                    }
                    ContentBlock::Image { .. } => parts.push("[image]".into()),
                    ContentBlock::Document { title, .. } => parts.push(match title {
                        Some(t) => format!("[document: {t}]"),
                        None => "[document]".into(),
                    }),
                    ContentBlock::Audio { .. } => parts.push("[audio]".into()),
                    ContentBlock::Video { .. } => parts.push("[video]".into()),
                    ContentBlock::Thinking { .. }
                    | ContentBlock::RedactedThinking { .. }
                    | ContentBlock::ProtocolItem { .. }
                    | ContentBlock::Opaque => {}
                }
            }
        }
    }
    parts.join("\n")
}

pub fn build_entries(
    messages: &[Message],
    prefix: &str,
    order_base: usize,
    role_filter: Option<RoleFilter>,
    include_tool_results: bool,
) -> Vec<Entry> {
    messages
        .iter()
        .enumerate()
        .filter(|(_, m)| role_filter.is_none_or(|f| f.matches(m.role)))
        .filter_map(|(idx, m)| {
            let text = render_message_body(m, include_tool_results);
            if text.trim().is_empty() {
                return None;
            }
            Some(Entry {
                label: format!("[{prefix}#{idx} {}]", role_label(m.role)),
                role: m.role,
                has_tool_use: m.has_tool_use(),
                order: order_base + idx,
                text,
            })
        })
        .collect()
}

fn extract_excerpt(text: &str, matcher: &Matcher, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= 1 {
        return clip_chars(text, max_chars);
    }
    let mut keep = vec![false; lines.len()];
    for (idx, line) in lines.iter().enumerate() {
        if matcher.line_matches(line) {
            let start = idx.saturating_sub(2);
            let end = (idx + 3).min(lines.len());
            for flag in &mut keep[start..end] {
                *flag = true;
            }
        }
    }
    if !keep.iter().any(|&k| k) {
        return clip_chars(text, max_chars);
    }
    let mut out = String::new();
    let mut in_gap = false;
    for (idx, line) in lines.iter().enumerate() {
        if !keep[idx] {
            if !in_gap && !out.is_empty() {
                in_gap = true;
            }
            continue;
        }
        if in_gap {
            out.push_str("\n…\n");
            in_gap = false;
        } else if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
        if out.chars().count() >= max_chars {
            return clip_chars(&out, max_chars);
        }
    }
    clip_chars(&out, max_chars)
}

fn list_snapshots(snapshots: &[CompactionSnapshot], max_tokens: u64) -> String {
    if snapshots.is_empty() {
        return "No compaction snapshots have been recorded in this session.".into();
    }
    let mut out = format!(
        "Available compaction snapshots ({}):\n\
         Call ReadSessionHistory with source=\"snapshots\" and snapshot=<number> to read one.\n",
        snapshots.len()
    );
    for snap in snapshots {
        let preview = snap
            .messages
            .first()
            .map(|m| clip_chars(&render_message_body(m, false).replace('\n', " "), 120))
            .unwrap_or_default();
        let line = format!(
            "- Snapshot #{}: {} messages (first: {})\n",
            snap.number,
            snap.messages.len(),
            if preview.is_empty() {
                "(empty)".into()
            } else {
                preview
            }
        );
        if estimate_tokens(&out) + estimate_tokens(&line) > max_tokens {
            out.push_str("… [remaining snapshots omitted due to max_tokens]");
            break;
        }
        out.push_str(&line);
    }
    out.trim_end().to_string()
}

pub fn format_paginated(entries: &[Entry], offset: usize, limit: usize, max_tokens: u64) -> String {
    let total = entries.len();
    if total == 0 {
        return "No session history messages match the requested source/filter.".into();
    }
    if offset >= total {
        return format!("Offset {offset} is past the end of the history ({total} messages).");
    }

    let end = (offset + limit).min(total);
    let mut sections = Vec::new();
    let mut used_tokens = 24u64; // header + footer reserve
    let max_single_chars = (max_tokens as usize).saturating_mul(4).max(400);

    for entry in &entries[offset..end] {
        let mut block = format!("{}\n{}", entry.label, entry.text);
        let tokens = estimate_tokens(&block);
        if used_tokens + tokens > max_tokens {
            if sections.is_empty() {
                let clipped = clip_chars(
                    &entry.text,
                    max_single_chars.saturating_sub(entry.label.len() + 16),
                );
                block = format!("{}\n{clipped}", entry.label);
                sections.push(block);
            }
            break;
        }
        used_tokens += tokens;
        sections.push(block);
    }

    let shown_end = offset + sections.len();
    let mut out = sections.join("\n\n");
    out.push_str(&format!(
        "\n\n[Showing messages {offset}..{shown_end} of {total}"
    ));
    if shown_end < total {
        out.push_str(&format!("; use offset={shown_end} to read more"));
    }
    out.push(']');
    out
}

/// Formats the most recent entries in chronological order, walking backward
/// from the end up to `limit` entries and `max_tokens`.
pub fn format_paginated_tail(entries: &[Entry], limit: usize, max_tokens: u64) -> String {
    let total = entries.len();
    if total == 0 {
        return "No session history messages match the requested source/filter.".into();
    }
    if limit == 0 {
        return format!(
            "[Showing messages {total}..{total} of {total}; {total} earlier message(s), use offset=0 to read earlier]"
        );
    }

    let start_bound = total.saturating_sub(limit);
    let mut sections = Vec::new();
    let mut used_tokens = 24u64; // header + footer reserve
    let max_single_chars = (max_tokens as usize).saturating_mul(4).max(400);

    for entry in entries[start_bound..total].iter().rev() {
        let mut block = format!("{}\n{}", entry.label, entry.text);
        let tokens = estimate_tokens(&block);
        if used_tokens + tokens > max_tokens {
            if sections.is_empty() {
                let clipped = clip_chars(
                    &entry.text,
                    max_single_chars.saturating_sub(entry.label.len() + 16),
                );
                block = format!("{}\n{clipped}", entry.label);
                sections.push(block);
            }
            break;
        }
        used_tokens += tokens;
        sections.push(block);
    }

    sections.reverse();
    let shown_start = total - sections.len();
    let mut out = sections.join("\n\n");
    out.push_str(&format!(
        "\n\n[Showing messages {shown_start}..{total} of {total}"
    ));
    if shown_start > 0 {
        let earlier_offset = shown_start.saturating_sub(limit);
        out.push_str(&format!(
            "; {shown_start} earlier message(s), use offset={earlier_offset} to read earlier"
        ));
    }
    out.push(']');
    out
}

pub fn format_search_results(
    entries: &[Entry],
    matcher: &Matcher,
    offset: usize,
    limit: usize,
    max_tokens: u64,
) -> String {
    let mut scored: Vec<(u64, &Entry)> = entries
        .iter()
        .filter_map(|e| matcher.score(e).map(|s| (s, e)))
        .collect();
    if scored.is_empty() {
        return "No matching messages found in session history.".into();
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.order.cmp(&a.1.order)));

    let total_hits = scored.len();
    if offset >= total_hits {
        return format!("Offset {offset} is past the {total_hits} matching message(s).");
    }

    let end = (offset + limit).min(total_hits);
    let per_hit_chars = ((max_tokens as usize).saturating_mul(2)).clamp(500, 1_800);
    let max_single_chars = (max_tokens as usize).saturating_mul(4).max(400);

    let mut sections = Vec::new();
    let mut used_tokens = 32u64;
    for (score, entry) in &scored[offset..end] {
        let excerpt = extract_excerpt(&entry.text, matcher, per_hit_chars);
        let mut block = format!("{} (score={score})\n{excerpt}", entry.label);
        let tokens = estimate_tokens(&block);
        if used_tokens + tokens > max_tokens {
            if sections.is_empty() {
                let clipped = clip_chars(
                    &excerpt,
                    max_single_chars.saturating_sub(entry.label.len() + 32),
                );
                block = format!("{} (score={score})\n{clipped}", entry.label);
                sections.push(block);
            }
            break;
        }
        used_tokens += tokens;
        sections.push(block);
    }

    let shown_end = offset + sections.len();
    let mut out = format!(
        "Found {total_hits} matching message(s) (showing {offset}..{shown_end}):\n\n{}",
        sections.join("\n\n")
    );
    if shown_end < total_hits {
        out.push_str(&format!("\n\n[Use offset={shown_end} for more matches]"));
    }
    out
}

#[async_trait]
impl Tool for ReadSessionHistoryTool {
    fn name(&self) -> &str {
        READ_SESSION_HISTORY
    }

    fn description(&self) -> &str {
        "Search or paginate through the session's unreduced raw history and pre-compaction \
         snapshots without re-running tools. Use `query` (keywords by default, or `regex: true`) \
         to find relevant earlier messages, or omit `query` to paginate chronologically with \
         `offset` and `limit`."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "source": {
                    "type": "string",
                    "enum": ["raw_history", "snapshots", "all"],
                    "description": "Which store to read: raw_history (default), snapshots, or all (search across both)"
                },
                "snapshot": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "1-based compaction snapshot number to inspect"
                },
                "query": {
                    "type": "string",
                    "description": "Keywords (or regex when `regex: true`) to search for; omit to paginate chronologically"
                },
                "regex": {
                    "type": "boolean",
                    "default": false,
                    "description": "Treat `query` as a regular expression instead of space-separated keywords"
                },
                "case_sensitive": {
                    "type": "boolean",
                    "default": false,
                    "description": "Use case-sensitive matching for `query`"
                },
                "role": {
                    "type": "string",
                    "enum": ["user", "assistant", "system"],
                    "description": "Filter messages by role"
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "default": 0,
                    "description": "0-based message or match offset for pagination"
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_LIMIT,
                    "description": "Maximum messages (default 20) or search hits (default 10) to return"
                },
                "max_tokens": {
                    "type": "integer",
                    "minimum": MIN_MAX_TOKENS,
                    "maximum": MAX_MAX_TOKENS,
                    "description": "Approximate token budget for the output (default 4000)"
                },
                "include_tool_results": {
                    "type": "boolean",
                    "default": true,
                    "description": "Include tool result bodies in output (set false for compact turn scanning)"
                }
            }
        })
    }

    fn is_read_only(&self, _input: &Value, _ctx: &ToolContext) -> bool {
        true
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Memory
    }

    async fn execute(&self, input: Value, _ctx: &ToolContext) -> ToolResult {
        let input: Input = match bricks_tools::tool_feedback::parse_input(self, &input) {
            Ok(i) => i,
            Err(e) => return e,
        };

        let max_tokens = input
            .max_tokens
            .unwrap_or(DEFAULT_MAX_TOKENS)
            .clamp(MIN_MAX_TOKENS, MAX_MAX_TOKENS);
        let default_limit = if input.query.is_some() {
            DEFAULT_SEARCH_LIMIT
        } else {
            DEFAULT_PAGE_LIMIT
        };
        let limit = input.limit.unwrap_or(default_limit).clamp(1, MAX_LIMIT);

        let matcher = match &input.query {
            Some(q) => match Matcher::build(q, input.regex, input.case_sensitive) {
                Ok(m) => Some(m),
                Err(err) => return ToolResult::error(err),
            },
            None => None,
        };

        // Snapshot state synchronously and drop locks before building output.
        let (raw_msgs, snapshots) = {
            let raw = self.raw_history.lock().clone();
            let snaps = self.snapshots.lock().clone();
            (raw, snaps)
        };

        if let Some(snap_num) = input.snapshot {
            if snap_num == 0 {
                return ToolResult::error("`snapshot` is 1-based and must be >= 1.");
            }
            let Some(snap) = snapshots.iter().find(|s| s.number == snap_num) else {
                return ToolResult::error(format!(
                    "Snapshot #{snap_num} not found ({} snapshot(s) available).",
                    snapshots.len()
                ));
            };
            let entries = build_entries(
                &snap.messages,
                &format!("snapshot#{snap_num} "),
                0,
                input.role,
                input.include_tool_results,
            );
            return ToolResult::success(match &matcher {
                Some(m) => format_search_results(&entries, m, input.offset, limit, max_tokens),
                None => format_paginated(&entries, input.offset, limit, max_tokens),
            });
        }

        if input.source == HistorySource::Snapshots && matcher.is_none() {
            return ToolResult::success(list_snapshots(&snapshots, max_tokens));
        }

        let entries = match input.source {
            HistorySource::RawHistory => {
                build_entries(&raw_msgs, "raw ", 0, input.role, input.include_tool_results)
            }
            HistorySource::Snapshots => {
                let mut all = Vec::new();
                let mut base = 0usize;
                for snap in &snapshots {
                    let prefix = format!("snapshot#{} ", snap.number);
                    let mut part = build_entries(
                        &snap.messages,
                        &prefix,
                        base,
                        input.role,
                        input.include_tool_results,
                    );
                    base += snap.messages.len();
                    all.append(&mut part);
                }
                all
            }
            HistorySource::All => {
                let mut all =
                    build_entries(&raw_msgs, "raw ", 0, input.role, input.include_tool_results);
                let mut base = raw_msgs.len();
                for snap in &snapshots {
                    let prefix = format!("snapshot#{} ", snap.number);
                    let mut part = build_entries(
                        &snap.messages,
                        &prefix,
                        base,
                        input.role,
                        input.include_tool_results,
                    );
                    base += snap.messages.len();
                    all.append(&mut part);
                }
                all
            }
        };

        ToolResult::success(match &matcher {
            Some(m) => format_search_results(&entries, m, input.offset, limit, max_tokens),
            None => format_paginated(&entries, input.offset, limit, max_tokens),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bricks_types::ToolResultContent;

    fn ctx() -> ToolContext {
        ToolContext {
            working_dir: std::env::temp_dir(),
            session_id: "test".into(),
            permissions: Arc::new(bricks_tools::permissions::AllowAll),
            cost_tracker: Arc::new(bricks_tools::CostTracker::new()),
            mcp_manager: None,
            extensions: Default::default(),
        }
    }

    fn make_tool(raw: Vec<Message>, snaps: Vec<CompactionSnapshot>) -> ReadSessionHistoryTool {
        ReadSessionHistoryTool::new(Arc::new(Mutex::new(raw)), Arc::new(Mutex::new(snaps)))
    }

    #[test]
    fn tool_metadata_is_read_only() {
        let t = make_tool(vec![], vec![]);
        assert_eq!(t.name(), READ_SESSION_HISTORY);
        assert!(t.is_read_only(&Value::Null, &ctx()));
        assert_eq!(t.category(), ToolCategory::Memory);
    }

    #[tokio::test]
    async fn pagination_returns_ordered_slices_and_footer() {
        let raw = vec![
            Message::user("first task: inspect Cargo.toml"),
            Message::assistant("Reading Cargo.toml now."),
            Message::user("second task: fix parser bug"),
            Message::assistant("Fixed parser bug in src/parser.rs."),
        ];
        let tool = make_tool(raw, vec![]);

        let page1 = tool
            .execute(json!({ "offset": 0, "limit": 2 }), &ctx())
            .await;
        assert!(!page1.is_error, "{}", page1.content);
        assert!(page1.content.contains("[raw #0 User]"));
        assert!(page1.content.contains("first task"));
        assert!(page1.content.contains("[raw #1 Assistant]"));
        assert!(!page1.content.contains("second task"));
        assert!(
            page1
                .content
                .contains("Showing messages 0..2 of 4; use offset=2")
        );

        let page2 = tool
            .execute(json!({ "offset": 2, "limit": 2 }), &ctx())
            .await;
        assert!(!page2.is_error);
        assert!(page2.content.contains("second task"));
        assert!(page2.content.contains("Showing messages 2..4 of 4]"));
    }

    #[tokio::test]
    async fn keyword_search_ranks_coverage_above_repetition() {
        let noisy = format!("{} ", "alpha".repeat(20)).repeat(5);
        let raw = vec![
            Message::assistant(noisy),
            Message::user("Constraint: keep alpha beta gamma intact in config.rs"),
            Message::assistant("Unrelated message about widgets."),
        ];
        let tool = make_tool(raw, vec![]);

        let res = tool
            .execute(json!({ "query": "alpha beta gamma" }), &ctx())
            .await;
        assert!(!res.is_error, "{}", res.content);
        let pos_best = res.content.find("[raw #1 User]").expect("best hit present");
        let pos_noisy = res
            .content
            .find("[raw #0 Assistant]")
            .expect("partial hit present");
        assert!(pos_best < pos_noisy, "{}", res.content);
        assert!(!res.content.contains("widgets"));
    }

    #[tokio::test]
    async fn regex_search_and_invalid_regex_handling() {
        let raw = vec![
            Message::user("Check error E0425 in main.rs"),
            Message::assistant_blocks(vec![ContentBlock::ToolResult {
                tool_use_id: "t1".into(),
                content: ToolResultContent::Text("error[E0308]: mismatched types".into()),
                is_error: Some(true),
            }]),
        ];
        let tool = make_tool(raw, vec![]);

        let res = tool
            .execute(json!({ "query": r"E0\d{3}", "regex": true }), &ctx())
            .await;
        assert!(!res.is_error, "{}", res.content);
        assert!(res.content.contains("Found 2 matching message(s)"));
        assert!(res.content.contains("E0425"));
        assert!(res.content.contains("E0308"));

        let bad = tool
            .execute(json!({ "query": "[unclosed", "regex": true }), &ctx())
            .await;
        assert!(bad.is_error);
        assert!(bad.content.contains("Invalid regex"));
    }

    #[tokio::test]
    async fn snapshots_can_be_listed_and_inspected() {
        let snaps = vec![CompactionSnapshot {
            number: 1,
            messages: vec![
                Message::user("earlier constraint: never delete migrations"),
                Message::assistant("Understood, preserving migrations."),
            ],
            memory_key: None,
        }];
        let tool = make_tool(vec![], snaps);

        let list = tool.execute(json!({ "source": "snapshots" }), &ctx()).await;
        assert!(!list.is_error, "{}", list.content);
        assert!(list.content.contains("Snapshot #1: 2 messages"));

        let snap = tool
            .execute(
                json!({ "source": "snapshots", "snapshot": 1, "query": "migrations" }),
                &ctx(),
            )
            .await;
        assert!(!snap.is_error, "{}", snap.content);
        assert!(snap.content.contains("[snapshot#1 #0 User]"));
        assert!(snap.content.contains("never delete migrations"));

        let missing = tool.execute(json!({ "snapshot": 99 }), &ctx()).await;
        assert!(missing.is_error);
    }

    #[tokio::test]
    async fn output_is_bounded_by_max_tokens_and_rejects_unknown_fields() {
        let big = "line of output with needle token\n".repeat(400);
        let raw = vec![Message::user(big.clone()), Message::assistant(big)];
        let tool = make_tool(raw, vec![]);

        let res = tool.execute(json!({ "max_tokens": 200 }), &ctx()).await;
        assert!(!res.is_error, "{}", res.content);
        assert!(
            estimate_tokens(&res.content) <= 260,
            "{}",
            estimate_tokens(&res.content)
        );

        let rejected = tool.execute(json!({ "unknown_param": 123 }), &ctx()).await;
        assert!(rejected.is_error);
        assert!(rejected.content.contains(READ_SESSION_HISTORY));
    }

    #[test]
    fn format_paginated_tail_covers_full_limit_and_token_truncation() {
        let empty = format_paginated_tail(&[], 10, DEFAULT_MAX_TOKENS);
        assert!(empty.contains("No session history messages"));

        let msgs = vec![
            Message::user("msg 0 alpha"),
            Message::assistant("msg 1 beta"),
            Message::user("msg 2 gamma"),
            Message::assistant("msg 3 delta"),
        ];
        let entries = build_entries(&msgs, "session ", 0, None, true);

        // Fits completely.
        let full = format_paginated_tail(&entries, 10, DEFAULT_MAX_TOKENS);
        let p0 = full.find("msg 0 alpha").expect("msg 0 present");
        let p3 = full.find("msg 3 delta").expect("msg 3 present");
        assert!(p0 < p3, "entries must remain chronological:\n{full}");
        assert!(full.contains("[Showing messages 0..4 of 4]"), "{full}");

        // Truncated by limit.
        let by_limit = format_paginated_tail(&entries, 2, DEFAULT_MAX_TOKENS);
        assert!(!by_limit.contains("msg 0 alpha"), "{by_limit}");
        assert!(!by_limit.contains("msg 1 beta"), "{by_limit}");
        let p2 = by_limit.find("msg 2 gamma").expect("msg 2 present");
        let p3 = by_limit.find("msg 3 delta").expect("msg 3 present");
        assert!(p2 < p3, "entries must remain chronological:\n{by_limit}");
        assert!(
            by_limit.contains(
                "[Showing messages 2..4 of 4; 2 earlier message(s), use offset=0 to read earlier]"
            ),
            "{by_limit}"
        );

        // Truncated by max_tokens.
        let big_msgs = vec![
            Message::user("old ".repeat(200)),
            Message::assistant("mid ".repeat(200)),
            Message::user("recent entry"),
        ];
        let big_entries = build_entries(&big_msgs, "session ", 0, None, true);
        let by_tokens = format_paginated_tail(&big_entries, 10, 120);
        assert!(by_tokens.contains("recent entry"), "{by_tokens}");
        assert!(!by_tokens.contains("old old"), "{by_tokens}");
        assert!(
            by_tokens.contains(
                "[Showing messages 2..3 of 3; 2 earlier message(s), use offset=0 to read earlier]"
            ),
            "{by_tokens}"
        );

        // Single trailing message exceeding max_tokens is clipped rather than omitted.
        let huge_tail = vec![
            Message::user("earlier"),
            Message::assistant("z".repeat(4_000)),
        ];
        let huge_entries = build_entries(&huge_tail, "session ", 0, None, true);
        let clipped = format_paginated_tail(&huge_entries, 10, 150);
        assert!(clipped.contains("[session #1 Assistant]"), "{clipped}");
        assert!(clipped.contains("[truncated"), "{clipped}");
        assert!(
            clipped.contains(
                "[Showing messages 1..2 of 2; 1 earlier message(s), use offset=0 to read earlier]"
            ),
            "{clipped}"
        );
    }
}
