//! bricks-types: Provider-agnostic message types, errors, and content blocks
//! for the Bricks coding agent SDK.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

mod media;
pub use media::{MediaKind, detect_mime};
pub mod duration;
pub mod http;
pub mod process;
pub mod tokens;

// ─── Roles ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
    System,
}

// ─── Modalities ──────────────────────────────────────────────────────────────

/// A kind of media a model can read or produce. Tool calls are not a
/// modality: they are structured control flow, carried by
/// [`ContentBlock::ToolUse`] / [`ContentBlock::ToolResult`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Modality {
    Text,
    Image,
    Audio,
    Video,
    Document,
}

impl Modality {
    pub fn as_str(&self) -> &'static str {
        match self {
            Modality::Text => "text",
            Modality::Image => "image",
            Modality::Audio => "audio",
            Modality::Video => "video",
            Modality::Document => "document",
        }
    }
}

impl std::fmt::Display for Modality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ─── Content blocks ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        source: FilePart,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: ToolResultContent,
        #[serde(skip_serializing_if = "Option::is_none")]
        is_error: Option<bool>,
    },
    Thinking {
        thinking: String,
        // `skip_serializing_if`: a signature Bricks never captured must be
        // *omitted* when history is echoed back, not sent as `"signature": ""`
        // — adaptive-thinking models reject the empty string with a 400
        // (TOOL-CALLING-RELIABILITY.md §10.5 #7). A real signature captured
        // from `signature_delta` round-trips intact.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        signature: String,
    },
    RedactedThinking {
        data: String,
    },
    Document {
        source: FilePart,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        context: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        citations: Option<CitationsConfig>,
    },
    /// Audio input. Kept as audio (never converted to text implicitly).
    Audio {
        source: FilePart,
    },
    /// Video input. Kept as video (never converted to text implicitly).
    Video {
        source: FilePart,
    },
    /// An item a wire protocol requires to be echoed back verbatim when the
    /// history is re-sent (e.g. a Responses-API `reasoning` item carrying
    /// `encrypted_content`). Only the protocol named in `protocol` reads it;
    /// every other adapter skips it.
    ProtocolItem {
        protocol: String,
        item: Value,
    },
    /// Escape hatch for provider-specific block types not covered above.
    #[serde(other)]
    Opaque,
}

impl ContentBlock {
    /// The input modality this block represents, or `None` for blocks that are
    /// not media (tool calls and results, reasoning, opaque protocol items).
    pub fn modality(&self) -> Option<Modality> {
        match self {
            ContentBlock::Text { .. } => Some(Modality::Text),
            ContentBlock::Image { .. } => Some(Modality::Image),
            ContentBlock::Audio { .. } => Some(Modality::Audio),
            ContentBlock::Video { .. } => Some(Modality::Video),
            ContentBlock::Document { .. } => Some(Modality::Document),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolResultContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

/// Canonical multimodal file payload shared across image, document, audio, and
/// video blocks. Using [`FileData`] makes ambiguous multi-source payloads
/// structurally impossible.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FilePart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    pub data: FileData,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
}

/// Exclusive source representation for a [`FilePart`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum FileData {
    /// Inline base64-encoded payload.
    Data(String),
    /// Remote HTTP/HTTPS URL.
    Url(String),
    /// Identifier of a file already uploaded to the provider.
    Reference(String),
}

impl FilePart {
    pub fn from_data(media_type: Option<String>, data: impl Into<String>) -> Self {
        Self {
            media_type,
            data: FileData::Data(data.into()),
            filename: None,
        }
    }

    pub fn from_url(url: impl Into<String>) -> Self {
        Self {
            media_type: None,
            data: FileData::Url(url.into()),
            filename: None,
        }
    }

    pub fn from_reference(file_id: impl Into<String>) -> Self {
        Self {
            media_type: None,
            data: FileData::Reference(file_id.into()),
            filename: None,
        }
    }

    pub fn as_data(&self) -> Option<&str> {
        match &self.data {
            FileData::Data(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_url(&self) -> Option<&str> {
        match &self.data {
            FileData::Url(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_reference(&self) -> Option<&str> {
        match &self.data {
            FileData::Reference(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CitationsConfig {
    pub enabled: bool,
}

// ─── Messages (ModelMessage vs UIMessage) ───────────────────────────────────

/// Model-facing conversation message sent to LLM providers. May include
/// in-place `Role::System` notes such as `<plan>`, `<memory_update>`,
/// `<background_job_update>`, and `<agent_message>` when
/// `allow_system_in_messages` is true.
pub type ModelMessage = Message;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: MessageContent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<MessageMetadata>,
}

/// Display-oriented message derived from transcript history or live stream
/// events. Internal context tags (`<plan>`, `<memory_update>`,
/// `<background_job_update>`, `<agent_message>`) stay strictly in
/// [`ModelMessage`] and never leak into [`UIMessage`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UIMessage {
    pub id: String,
    pub role: Role,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default)]
    pub parts: Vec<UIMessagePart>,
}

/// Typed display part inside a [`UIMessage`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UIMessagePart {
    Text {
        text: String,
    },
    Reasoning {
        text: String,
    },
    Tool {
        tool_name: String,
        tool_call_id: String,
        state: UIToolState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval: Option<String>,
    },
    File {
        file: FilePart,
    },
    Data {
        name: String,
        payload: Value,
    },
}

/// Lifecycle state of a tool invocation part inside a [`UIMessage`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UIToolState {
    InputStreaming,
    InputAvailable,
    OutputAvailable,
    OutputError,
}

/// Returns true when `text` is an internal mid-conversation system note that
/// must remain in [`ModelMessage`] only and be hidden from [`UIMessage`].
pub fn is_internal_context_message(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("<plan>")
        || trimmed.starts_with("<plan ")
        || trimmed.starts_with("<memory_update>")
        || trimmed.starts_with("<memory_update ")
        || trimmed.starts_with("<background_job_update>")
        || trimmed.starts_with("<background_job_update ")
        || trimmed.starts_with("<agent_message>")
        || trimmed.starts_with("<agent_message ")
}

impl UIMessage {
    /// Derive display-facing [`UIMessage`]s from stored [`ModelMessage`] history
    /// without requiring a separate on-disk format. Internal system notes are
    /// filtered out; tool results attach to matching tool parts by `tool_use_id`.
    pub fn from_model_messages(messages: &[ModelMessage]) -> Vec<UIMessage> {
        let mut out: Vec<UIMessage> = Vec::new();
        let mut tool_locs: std::collections::HashMap<String, (usize, usize)> =
            std::collections::HashMap::new();

        for (idx, msg) in messages.iter().enumerate() {
            if msg.role == Role::System {
                let text = match &msg.content {
                    MessageContent::Text(t) => Some(t.as_str()),
                    MessageContent::Blocks(bs) => bs.iter().find_map(|b| match b {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    }),
                };
                if text.is_some_and(is_internal_context_message) {
                    continue;
                }
            }

            let id = msg.id.clone().unwrap_or_else(|| format!("msg_{idx}"));
            let mut parts: Vec<UIMessagePart> = Vec::new();

            match &msg.content {
                MessageContent::Text(text) => {
                    if !text.is_empty() {
                        parts.push(UIMessagePart::Text { text: text.clone() });
                    }
                }
                MessageContent::Blocks(blocks) => {
                    for block in blocks {
                        match block {
                            ContentBlock::Text { text } => {
                                if !text.is_empty() {
                                    parts.push(UIMessagePart::Text { text: text.clone() });
                                }
                            }
                            ContentBlock::Thinking { thinking, .. } => {
                                if !thinking.is_empty() {
                                    parts.push(UIMessagePart::Reasoning {
                                        text: thinking.clone(),
                                    });
                                }
                            }
                            ContentBlock::ToolUse { id, name, input } => {
                                let part_idx = parts.len();
                                tool_locs.insert(id.clone(), (out.len(), part_idx));
                                parts.push(UIMessagePart::Tool {
                                    tool_name: name.clone(),
                                    tool_call_id: id.clone(),
                                    state: UIToolState::InputAvailable,
                                    input: Some(input.clone()),
                                    output: None,
                                    error: None,
                                    approval: None,
                                });
                            }
                            ContentBlock::ToolResult {
                                tool_use_id,
                                content,
                                is_error,
                            } => {
                                let val = match content {
                                    ToolResultContent::Text(t) => Value::String(t.clone()),
                                    ToolResultContent::Blocks(bs) => {
                                        serde_json::to_value(bs).unwrap_or(Value::Null)
                                    }
                                };
                                let failed = is_error.unwrap_or(false);
                                if let Some(&(mi, pi)) = tool_locs.get(tool_use_id)
                                    && let Some(UIMessagePart::Tool {
                                        state,
                                        output,
                                        error,
                                        ..
                                    }) = out.get_mut(mi).and_then(|m| m.parts.get_mut(pi))
                                {
                                    if failed {
                                        *state = UIToolState::OutputError;
                                        *error = Some(match &val {
                                            Value::String(s) => s.clone(),
                                            other => other.to_string(),
                                        });
                                    } else {
                                        *state = UIToolState::OutputAvailable;
                                        *output = Some(val);
                                    }
                                }
                            }
                            ContentBlock::Image { source }
                            | ContentBlock::Document { source, .. }
                            | ContentBlock::Audio { source }
                            | ContentBlock::Video { source } => {
                                parts.push(UIMessagePart::File {
                                    file: source.clone(),
                                });
                            }
                            ContentBlock::RedactedThinking { .. }
                            | ContentBlock::ProtocolItem { .. }
                            | ContentBlock::Opaque => {}
                        }
                    }
                }
            }

            if !parts.is_empty() {
                out.push(UIMessage {
                    id,
                    role: msg.role,
                    metadata: msg
                        .metadata
                        .as_ref()
                        .and_then(|m| serde_json::to_value(m).ok()),
                    parts,
                });
            }
        }

        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MessageMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<StopReason>,
    /// Provider-specific metadata (cache tokens, etc.)
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub provider_data: Value,
    /// True when the response was cut short before completing (error or cancel).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
}

impl Message {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: MessageContent::Text(content.into()),
            id: None,
            metadata: None,
        }
    }

    pub fn user_blocks(blocks: Vec<ContentBlock>) -> Self {
        Self {
            role: Role::User,
            content: MessageContent::Blocks(blocks),
            id: None,
            metadata: None,
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: MessageContent::Text(content.into()),
            id: None,
            metadata: None,
        }
    }

    pub fn assistant_blocks(blocks: Vec<ContentBlock>) -> Self {
        Self {
            role: Role::Assistant,
            content: MessageContent::Blocks(blocks),
            id: None,
            metadata: None,
        }
    }

    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: MessageContent::Text(content.into()),
            id: None,
            metadata: None,
        }
    }

    /// Extract the first text content from this message.
    pub fn get_text(&self) -> Option<&str> {
        match &self.content {
            MessageContent::Text(t) => Some(t.as_str()),
            MessageContent::Blocks(blocks) => blocks.iter().find_map(|b| {
                if let ContentBlock::Text { text } = b {
                    Some(text.as_str())
                } else {
                    None
                }
            }),
        }
    }

    /// Collect all text content blocks into one concatenated string.
    pub fn get_all_text(&self) -> String {
        match &self.content {
            MessageContent::Text(t) => t.clone(),
            MessageContent::Blocks(blocks) => blocks
                .iter()
                .filter_map(|b| {
                    if let ContentBlock::Text { text } = b {
                        Some(text.as_str())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join(""),
        }
    }

    pub fn get_tool_use_blocks(&self) -> Vec<&ContentBlock> {
        match &self.content {
            MessageContent::Blocks(blocks) => blocks
                .iter()
                .filter(|b| matches!(b, ContentBlock::ToolUse { .. }))
                .collect(),
            _ => vec![],
        }
    }

    pub fn has_tool_use(&self) -> bool {
        !self.get_tool_use_blocks().is_empty()
    }

    pub fn content_blocks(&self) -> Vec<ContentBlock> {
        match &self.content {
            MessageContent::Text(t) => vec![ContentBlock::Text { text: t.clone() }],
            MessageContent::Blocks(b) => b.clone(),
        }
    }
}

// ─── System-prompt dynamic boundary ──────────────────────────────────────────

/// Marker an agent may embed in `CompletionRequest.system` to separate the
/// stable (cacheable) prefix from the per-turn dynamic tail (git status,
/// date, memory index). Providers split or strip it before the request goes
/// on the wire: Anthropic places its cache breakpoint on the stable half
/// only, so tail changes stop invalidating the cached prefix; providers with
/// automatic caching just remove the marker. A system string without the
/// marker is sent as a single block, unchanged.
///
/// Defined here (not in `bricks-agent`, which historically owned it and now
/// re-exports it) because the dependency direction is agent -> provider: the
/// providers that must consume the marker cannot import the agent crate.
pub const SYSTEM_PROMPT_DYNAMIC_BOUNDARY: &str = "__SYSTEM_PROMPT_DYNAMIC_BOUNDARY__";

// ─── Usage / Cost ────────────────────────────────────────────────────────────

/// Structured prompt token breakdown aligned with AI SDK 7.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct InputTokenDetails {
    /// Uncached prompt tokens billed at the full input rate.
    #[serde(default)]
    pub no_cache_tokens: u64,
    /// Prompt tokens served from the provider's prompt cache.
    #[serde(default)]
    pub cache_read_tokens: u64,
    /// Prompt tokens written to the provider's prompt cache.
    #[serde(default)]
    pub cache_write_tokens: u64,
    /// Cache writes broken down by TTL variant (for example `5m` and `1h`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cache_write_by_variant: BTreeMap<String, u64>,
}

/// Structured output token breakdown aligned with AI SDK 7.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct OutputTokenDetails {
    /// Output tokens produced as visible text or tool calls.
    #[serde(default)]
    pub text_tokens: u64,
    /// Reasoning ("thinking") tokens. Every supported protocol already counts
    /// them inside `output_tokens`, so this is a subset and must never be added
    /// to `output_tokens`.
    #[serde(default)]
    pub reasoning_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Usage {
    /// Uncached prompt tokens billed at the full input rate. The total prompt
    /// size is `input_tokens + input_token_details.cache_write_tokens + input_token_details.cache_read_tokens`.
    pub input_tokens: u64,
    /// Total generated output tokens (includes reasoning tokens).
    pub output_tokens: u64,
    /// Structured breakdown of prompt tokens.
    #[serde(default)]
    pub input_token_details: InputTokenDetails,
    /// Structured breakdown of output tokens.
    #[serde(default)]
    pub output_token_details: OutputTokenDetails,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// How `cost_usd` was estimated (tariff, partial or complete). `None` when
    /// no price was known — an absent price is "unknown", never "free".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_estimate: Option<CostEstimate>,
    /// Provider-specific usage data not covered by the fields above.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub provider_usage: Value,
    /// What a billing gateway (OpenCode Go or Zen) reported it charged.
    /// When present, it is the cost, rather than an estimate from prices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing: Option<Billing>,
}

/// The cost a gateway reports with its usage (OpenCode's `usage.cost` and
/// `usage.opencode`), in US dollars.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Billing {
    /// Who paid: `free`, `balance`, `go`, `go-plus` or `byok`; several joined
    /// with `+` in a total.
    pub source: String,
    /// Charged to the balance (0 for free models and for Go within its limits).
    pub charged_usd: f64,
    /// The same tokens at the model's list price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_usd: Option<f64>,
    /// Go only: how much the request counted toward the plan's limits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowance_usd: Option<f64>,
    /// `charged_usd` is an estimate (with the user's own provider key).
    #[serde(default)]
    pub estimated: bool,
}

impl Billing {
    /// The billing of a gateway usage object, when it has one: OpenCode adds
    /// `cost` and an `opencode` object next to the token counts.
    pub fn from_usage(u: &Value) -> Option<Billing> {
        let oc = u.get("opencode")?.as_object()?;
        let f = |v: Option<&Value>| v.and_then(Value::as_f64);
        let source = oc
            .get("billing_source")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        // Without `cost`, nothing says what was charged (a free model costs 0):
        // the configured price then stays the estimate.
        let charged_usd = f(u.get("cost")).or_else(|| (source == "free").then_some(0.0))?;
        Some(Billing {
            source,
            charged_usd,
            list_usd: f(oc.get("list_cost")),
            allowance_usd: f(oc.get("allowance")),
            estimated: oc.get("estimated").and_then(Value::as_bool) == Some(true),
        })
    }

    /// The bill of two requests.
    fn add(&mut self, other: &Billing) {
        let add = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
        };
        if !self.source.split('+').any(|s| s == other.source) {
            self.source = format!("{}+{}", self.source, other.source);
        }
        self.charged_usd += other.charged_usd;
        self.list_usd = add(self.list_usd, other.list_usd);
        self.allowance_usd = add(self.allowance_usd, other.allowance_usd);
        self.estimated |= other.estimated;
    }
}

/// A cost estimate in USD, with the information needed to read it honestly.
///
/// This is an estimate from declared per-token prices, not an invoice: it
/// covers only the token categories whose price was known, and media billed
/// per second, per image or per other unit is not included.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct CostEstimate {
    pub amount_usd: f64,
    /// Name of the tariff the estimate was computed with.
    pub tariff: String,
    /// True when some consumed category had no known price (or a billing unit
    /// not expressible as a per-token price), so `amount_usd` is a lower bound.
    pub partial: bool,
    /// Categories that were consumed but could not be priced.
    #[serde(default)]
    pub unpriced: Vec<String>,
}

impl Usage {
    pub fn from_counts(
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        reasoning_tokens: u64,
    ) -> Self {
        Self {
            input_tokens,
            output_tokens,
            input_token_details: InputTokenDetails {
                no_cache_tokens: input_tokens,
                cache_read_tokens,
                cache_write_tokens,
                cache_write_by_variant: BTreeMap::new(),
            },
            output_token_details: OutputTokenDetails {
                text_tokens: output_tokens.saturating_sub(reasoning_tokens),
                reasoning_tokens,
            },
            ..Default::default()
        }
    }

    pub fn cache_read_tokens(&self) -> u64 {
        self.input_token_details.cache_read_tokens
    }

    pub fn cache_write_tokens(&self) -> u64 {
        self.input_token_details.cache_write_tokens
    }

    pub fn reasoning_tokens(&self) -> u64 {
        self.output_token_details.reasoning_tokens
    }

    pub fn no_cache_tokens(&self) -> u64 {
        self.input_token_details.no_cache_tokens
    }

    pub fn text_tokens(&self) -> u64 {
        self.output_token_details.text_tokens
    }

    /// Non-cache prompt plus output tokens (`input_tokens + output_tokens`).
    pub fn billable_non_cache_tokens(&self) -> u64 {
        self.input_tokens + self.output_tokens
    }

    /// Full prompt (including cache reads and writes) plus output tokens.
    pub fn total_with_cache_tokens(&self) -> u64 {
        self.input_tokens
            + self.input_token_details.cache_read_tokens
            + self.input_token_details.cache_write_tokens
            + self.output_tokens
    }

    fn has_tokens(&self) -> bool {
        self.total_with_cache_tokens() > 0
    }

    /// Accumulate a cost estimate across requests. An estimate that is
    /// missing for a request that consumed tokens makes the sum partial.
    fn merge_cost_across(&mut self, other: &Usage, self_had_tokens: bool) {
        self.cost_estimate = match (self.cost_estimate.take(), other.cost_estimate.as_ref()) {
            (Some(mut a), Some(b)) => {
                a.amount_usd += b.amount_usd;
                a.partial |= b.partial;
                if a.tariff != b.tariff {
                    a.tariff = format!("{}+{}", a.tariff, b.tariff);
                }
                for u in &b.unpriced {
                    if !a.unpriced.contains(u) {
                        a.unpriced.push(u.clone());
                    }
                }
                Some(a)
            }
            (Some(mut a), None) => {
                if other.has_tokens() {
                    a.partial = true;
                }
                Some(a)
            }
            (None, Some(b)) => {
                let mut b = b.clone();
                if self_had_tokens {
                    b.partial = true;
                }
                Some(b)
            }
            (None, None) => None,
        };
    }

    /// Non-cache total (`input_tokens + output_tokens`). Use
    /// [`Usage::total_with_cache_tokens`] when cache reads and writes must be
    /// included.
    pub fn total(&self) -> u64 {
        self.billable_non_cache_tokens()
    }

    /// Additive merge for accumulating usage ACROSS requests (session totals,
    /// cost tracking). Do not use this to combine usage events within one
    /// streamed message — see [`Usage::merge_cumulative`].
    pub fn merge(&mut self, other: &Usage) {
        let self_had_tokens = self.has_tokens();
        self.merge_cost_across(other, self_had_tokens);
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.input_token_details.no_cache_tokens += other.input_token_details.no_cache_tokens;
        self.input_token_details.cache_read_tokens += other.input_token_details.cache_read_tokens;
        self.input_token_details.cache_write_tokens += other.input_token_details.cache_write_tokens;
        for (variant, count) in &other.input_token_details.cache_write_by_variant {
            *self
                .input_token_details
                .cache_write_by_variant
                .entry(variant.clone())
                .or_insert(0) += *count;
        }
        self.output_token_details.text_tokens += other.output_token_details.text_tokens;
        self.output_token_details.reasoning_tokens += other.output_token_details.reasoning_tokens;
        if let (Some(a), Some(b)) = (self.cost_usd, other.cost_usd) {
            self.cost_usd = Some(a + b);
        } else if other.cost_usd.is_some() {
            self.cost_usd = other.cost_usd;
        }
        match (&mut self.billing, &other.billing) {
            (Some(a), Some(b)) => a.add(b),
            (None, Some(b)) => self.billing = Some(b.clone()),
            _ => {}
        }
    }

    /// Merge for usage events WITHIN one streamed message, where counters are
    /// cumulative snapshots rather than increments: Anthropic's `message_start`
    /// carries the input/cache side plus a small initial `output_tokens`, and
    /// the final `message_delta` carries the cumulative output total. Adding
    /// them would double-count, so each field takes the larger snapshot.
    pub fn merge_cumulative(&mut self, other: &Usage) {
        if other.cost_estimate.is_some() {
            self.cost_estimate = other.cost_estimate.clone();
        }
        self.input_tokens = self.input_tokens.max(other.input_tokens);
        self.output_tokens = self.output_tokens.max(other.output_tokens);
        self.input_token_details.no_cache_tokens = self
            .input_token_details
            .no_cache_tokens
            .max(other.input_token_details.no_cache_tokens);
        self.input_token_details.cache_read_tokens = self
            .input_token_details
            .cache_read_tokens
            .max(other.input_token_details.cache_read_tokens);
        self.input_token_details.cache_write_tokens = self
            .input_token_details
            .cache_write_tokens
            .max(other.input_token_details.cache_write_tokens);
        for (variant, count) in &other.input_token_details.cache_write_by_variant {
            let entry = self
                .input_token_details
                .cache_write_by_variant
                .entry(variant.clone())
                .or_insert(0);
            *entry = (*entry).max(*count);
        }
        self.output_token_details.text_tokens = self
            .output_token_details
            .text_tokens
            .max(other.output_token_details.text_tokens);
        self.output_token_details.reasoning_tokens = self
            .output_token_details
            .reasoning_tokens
            .max(other.output_token_details.reasoning_tokens);
        if other.cost_usd.is_some() {
            self.cost_usd = other.cost_usd;
        }
        if other.billing.is_some() {
            self.billing = other.billing.clone();
        }
    }
}

// ─── Stop reasons ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    ToolUse,
    StopSequence,
    ContentFilter,
}

// ─── Tool definition (sent to providers) ─────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strict: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_examples: Vec<Value>,
}

/// How the model should choose which tool (if any) to call on a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolChoice {
    Auto,
    Required,
    None,
    Tool(String),
}

/// Structured JSON output schema requested from a model response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputSchema {
    pub name: String,
    pub schema: Value,
    pub strict: bool,
}

// ─── Stream parts (canonical AI SDK 7-aligned stream model) ──────────────────

/// Canonical provider-agnostic stream item with explicit per-part `id`s.
#[derive(Debug, Clone)]
pub enum StreamPart {
    StreamStart {
        id: String,
        model: String,
        /// Usage carried on stream open. Anthropic's `message_start` is the
        /// ONLY event that reports `cache_creation_input_tokens` /
        /// `cache_read_input_tokens`, so dropping this loses cache accounting.
        /// None for providers that report usage only at end of stream.
        usage: Option<Usage>,
    },
    TextStart {
        id: String,
    },
    TextDelta {
        id: String,
        delta: String,
    },
    TextEnd {
        id: String,
    },
    ReasoningStart {
        id: String,
        /// Opaque payload for redacted thinking blocks (Anthropic `redacted_thinking`).
        redacted_data: Option<String>,
    },
    ReasoningDelta {
        id: String,
        delta: String,
    },
    /// Cryptographic signature for a thinking block (Anthropic
    /// `signature_delta`). Must be captured and echoed back verbatim in
    /// multi-turn history.
    ReasoningSignatureDelta {
        id: String,
        signature: String,
    },
    ReasoningEnd {
        id: String,
    },
    ToolInputStart {
        id: String,
        tool_name: String,
        /// True for provider-side server tools (`anthropic_server_tool_use`).
        server_tool: bool,
    },
    ToolInputDelta {
        id: String,
        delta: String,
    },
    ToolInputEnd {
        id: String,
    },
    /// A complete tool call emitted directly (or once input streaming closes).
    ToolCall {
        id: String,
        tool_name: String,
        input: Value,
    },
    /// A complete [`ContentBlock::ProtocolItem`] the protocol needs echoed back
    /// verbatim (e.g. a Responses `reasoning` item or `anthropic_web_search`).
    ProtocolItem {
        id: String,
        protocol: String,
        item: Value,
    },
    /// Cumulative step finish metadata (stop reason + usage snapshot).
    StepFinish {
        stop_reason: Option<StopReason>,
        usage: Option<Usage>,
    },
    /// Explicit stream terminal marker.
    Finish,
    Error {
        kind: StreamErrorKind,
        message: String,
    },
    Ping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamErrorKind {
    Network,
    IdleTimeout,
    Server,
    RateLimited,
    Overloaded,
    Protocol,
    ContextOverflow,
    Other,
}

// ─── Errors ──────────────────────────────────────────────────────────────────

/// Every error of the SDK. It was named `CerseiError`; the type is the same
/// (variants, messages, conversions), and no alias keeps the old name.
#[derive(thiserror::Error, Debug)]
pub enum BricksError {
    #[error("Provider error: {0}")]
    Provider(String),

    #[error("Stream interrupted: {message}")]
    StreamInterrupted {
        kind: StreamErrorKind,
        message: String,
    },

    #[error("Provider error {status}: {message}")]
    ProviderStatus {
        status: u16,
        message: String,
        /// The server's `Retry-After`, when it sent a valid one (a 503
        /// often does). It never makes an error retryable by itself.
        retry_after: Option<Duration>,
    },

    #[error("Authentication error: {0}")]
    Auth(String),

    #[error("Tool error: {0}")]
    Tool(String),

    #[error("Permission denied: {0}")]
    Permission(String),

    #[error("Rate limit exceeded: {message}")]
    RateLimit {
        retry_after: Option<Duration>,
        message: String,
    },

    #[error("Context overflow: {used}/{limit} tokens")]
    ContextOverflow { used: u64, limit: u64 },

    #[error("Cancelled")]
    Cancelled,

    #[error("Configuration error: {0}")]
    Config(String),

    /// The request asks for something the selected model or its protocol
    /// adapter cannot carry. Raised before anything is sent.
    #[error("Unsupported request: {0}")]
    Unsupported(String),

    /// The input of a run or of a delegation is unusable (an empty prompt,
    /// an impossible limit). Raised before any provider is built or any
    /// request is sent.
    #[error("Invalid input: {0}")]
    InvalidInput(String),

    #[error("MCP error: {0}")]
    Mcp(String),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("{0}")]
    Other(#[from] anyhow::Error),
}

impl BricksError {
    /// The error for a non-2xx provider response.
    ///
    /// Every provider funnels its HTTP failures through here so that "which
    /// statuses are worth retrying" is decided once, next to
    /// [`BricksError::is_retryable`], rather than four times in four clients.
    pub fn from_http_status(
        status: u16,
        retry_after: Option<Duration>,
        message: impl Into<String>,
    ) -> Self {
        match status {
            429 => BricksError::RateLimit {
                retry_after,
                message: message.into(),
            },
            _ => BricksError::ProviderStatus {
                status,
                message: message.into(),
                retry_after,
            },
        }
    }

    /// The delay the server asked for (`Retry-After`), kept from the HTTP
    /// response. Whether to retry at all is [`Self::is_retryable`]'s call.
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            BricksError::RateLimit { retry_after, .. }
            | BricksError::ProviderStatus { retry_after, .. } => *retry_after,
            _ => None,
        }
    }

    /// The HTTP status of the provider's answer, when there was one (a
    /// transport error that never got a response has none).
    pub fn http_status(&self) -> Option<u16> {
        match self {
            BricksError::RateLimit { .. } => Some(429),
            BricksError::ProviderStatus { status, .. } => Some(*status),
            BricksError::Http(e) => e.status().map(|s| s.as_u16()),
            _ => None,
        }
    }

    /// A transport failure or idle timeout (no HTTP status).
    pub fn is_timeout(&self) -> bool {
        matches!(self, BricksError::Http(e) if e.is_timeout())
            || matches!(
                self,
                BricksError::StreamInterrupted {
                    kind: StreamErrorKind::IdleTimeout,
                    ..
                }
            )
    }

    /// The server refused the request because the prompt does not fit the
    /// model's context. Recognised from the documented error codes and
    /// messages of the supported protocols (HTTP 400/413/422, or an error
    /// event in a stream). Retrying the same request cannot succeed; the
    /// context has to shrink first.
    pub fn is_context_overflow(&self) -> bool {
        let message = match self {
            BricksError::ContextOverflow { .. } => return true,
            BricksError::StreamInterrupted {
                kind: StreamErrorKind::ContextOverflow,
                ..
            } => return true,
            BricksError::ProviderStatus {
                status, message, ..
            } => {
                if !matches!(status, 400 | 413 | 422) {
                    return false;
                }
                message
            }
            BricksError::Provider(message) | BricksError::StreamInterrupted { message, .. } => {
                message
            }
            _ => return false,
        };
        let m = message.to_ascii_lowercase();
        [
            "context_length_exceeded",
            "context length",
            "context window",
            "maximum context",
            "prompt is too long",
            "input is too long",
            "too many tokens",
            "too many input tokens",
            "reduce the length of the messages",
            "exceeds the maximum number of tokens",
            "request_too_large",
        ]
        .iter()
        .any(|p| m.contains(p))
    }

    pub fn is_retryable(&self) -> bool {
        match self {
            // A 429 is transient — unless the body says the account is out of
            // money, in which case every retry buys the same answer and the
            // backoff ladder just delays the inevitable by five sleeps.
            BricksError::RateLimit { message, .. } => !Self::quota_exhausted(message),
            // 529 is Anthropic's "overloaded". 500/502/503/504 are standard
            // upstream/gateway blips — Gemini in particular returns 503
            // UNAVAILABLE under load, which used to be session-fatal.
            BricksError::ProviderStatus { status, .. } => {
                matches!(status, 429 | 500 | 502 | 503 | 504 | 529)
            }
            // Transport-level failures that never produced a status: the
            // connection was refused, reset, or timed out. Scoped to the two
            // reqwest classes that are unambiguously transient; malformed-URL
            // and builder errors stay fatal.
            BricksError::Http(e) => e.is_connect() || e.is_timeout(),
            BricksError::StreamInterrupted { kind, message } => {
                matches!(
                    kind,
                    StreamErrorKind::Network
                        | StreamErrorKind::IdleTimeout
                        | StreamErrorKind::Server
                        | StreamErrorKind::RateLimited
                        | StreamErrorKind::Overloaded
                ) && !Self::quota_exhausted(message)
            }
            _ => false,
        }
    }

    /// A 429 that means "no credit", not "slow down".
    ///
    /// OpenAI: `insufficient_quota` / "You exceeded your current quota".
    /// Anthropic: "credit balance is too low". Matched on the body because
    /// providers reuse HTTP 429 for both meanings; genuine rate limits
    /// (Gemini's RESOURCE_EXHAUSTED included) stay retryable.
    fn quota_exhausted(message: &str) -> bool {
        let m = message.to_ascii_lowercase();
        m.contains("insufficient_quota")
            || m.contains("exceeded your current quota")
            || m.contains("credit balance")
    }

    pub fn is_context_limit(&self) -> bool {
        matches!(self, BricksError::ContextOverflow { .. })
    }
}

pub type Result<T> = std::result::Result<T, BricksError>;

// ─── Session info ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub message_count: usize,
    pub model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub content: String,
    pub relevance: f32,
    pub source: String,
}

#[cfg(test)]
mod usage_tests {
    use super::*;
    use serde_json::json;

    /// P3 #2: the cache accounting fields are first-class and must survive
    /// cross-request accumulation (session totals, CostTracker).
    #[test]
    fn merge_sums_cache_fields_across_requests() {
        let mut total = Usage::from_counts(100, 10, 0, 3815, 0);
        total
            .input_token_details
            .cache_write_by_variant
            .insert("5m".into(), 3815);
        let mut second = Usage::from_counts(50, 20, 3815, 0, 0);
        second
            .input_token_details
            .cache_write_by_variant
            .insert("5m".into(), 100);
        total.merge(&second);
        assert_eq!(total.input_tokens, 150);
        assert_eq!(total.output_tokens, 30);
        assert_eq!(total.cache_write_tokens(), 3815);
        assert_eq!(total.cache_read_tokens(), 3815);
        assert_eq!(
            total
                .input_token_details
                .cache_write_by_variant
                .get("5m")
                .copied(),
            Some(3915)
        );
        assert_eq!(total.billable_non_cache_tokens(), 180);
        assert_eq!(total.total_with_cache_tokens(), 7810);
    }

    /// Within one streamed message the usage events are cumulative snapshots
    /// (Anthropic: message_start carries input/cache + a small initial output;
    /// the final message_delta repeats output as a total). Each field takes
    /// the larger snapshot — adding would double-count.
    #[test]
    fn merge_cumulative_takes_snapshots_not_sums() {
        let mut msg = Usage::from_counts(3571, 2, 6656, 120, 0);
        msg.input_token_details
            .cache_write_by_variant
            .insert("5m".into(), 120);
        msg.merge_cumulative(&Usage::from_counts(0, 727, 0, 0, 0));
        assert_eq!(msg.input_tokens, 3571, "input snapshot must be kept");
        assert_eq!(msg.output_tokens, 727, "727, not 2 + 727");
        assert_eq!(msg.cache_read_tokens(), 6656);
        assert_eq!(
            msg.input_token_details
                .cache_write_by_variant
                .get("5m")
                .copied(),
            Some(120),
            "variant snapshot must survive message_delta"
        );

        // Applying the same snapshot twice must not grow anything.
        let before = (msg.input_tokens, msg.output_tokens);
        msg.merge_cumulative(&Usage::from_counts(0, 727, 0, 0, 0));
        assert_eq!((msg.input_tokens, msg.output_tokens), before);
    }

    /// The bill of one gateway request, paid from `source`.
    fn bill(source: &str, charged: f64) -> Usage {
        Usage {
            billing: Some(Billing {
                source: source.into(),
                charged_usd: charged,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn billing_reads_the_opencode_usage_object() {
        let u = json!({
            "prompt_tokens": 1000,
            "completion_tokens": 300,
            "cost": 0.0042,
            "opencode": {
                "billing_source": "go",
                "list_cost": 0.0061,
                "allowance": 0.0042,
                "estimated": true
            }
        });
        assert_eq!(
            Billing::from_usage(&u),
            Some(Billing {
                source: "go".into(),
                charged_usd: 0.0042,
                list_usd: Some(0.0061),
                allowance_usd: Some(0.0042),
                estimated: true,
            })
        );
        // Without the `opencode` object there is no billing, whatever `cost` says.
        assert_eq!(Billing::from_usage(&json!({"cost": 0.5})), None);
    }

    #[test]
    fn missing_cost_is_zero_only_for_a_free_model() {
        assert!(Billing::from_usage(&json!({"opencode": {"billing_source": "go"}})).is_none());
        let b = Billing::from_usage(&json!({"opencode": {"billing_source": "free"}})).unwrap();
        assert_eq!(b.source, "free");
        assert_eq!(
            (b.charged_usd, b.list_usd, b.allowance_usd),
            (0.0, None, None)
        );
        assert!(!b.estimated);
    }

    #[test]
    fn billing_merge_sums_and_joins_sources() {
        let mut total = Usage::default();
        total.merge(&bill("go", 0.5));
        total.merge(&bill("go", 0.25));
        let b = total.billing.clone().unwrap();
        assert_eq!(b.source, "go", "the same source is not repeated");
        assert_eq!(b.charged_usd, 0.75);

        total.merge(&bill("balance", 0.1));
        let b = total.billing.clone().unwrap();
        assert_eq!(b.source, "go+balance");
        assert!((b.charged_usd - 0.85).abs() < 1e-9, "{b:?}");

        // A request without billing leaves the total unchanged.
        total.merge(&Usage::default());
        assert_eq!(
            total.billing.as_ref().map(|b| b.source.as_str()),
            Some("go+balance")
        );
    }

    #[test]
    fn billing_merge_ors_estimated_and_keeps_none_only_when_both_are_none() {
        let mut total = Usage::default();
        total.merge(&bill("go", 0.1));
        assert_eq!(total.billing.as_ref().unwrap().list_usd, None);

        total.merge(&Usage {
            billing: Some(Billing {
                source: "go".into(),
                list_usd: Some(0.2),
                estimated: true,
                ..Default::default()
            }),
            ..Default::default()
        });
        let b = total.billing.unwrap();
        assert_eq!(b.list_usd, Some(0.2), "a missing side counts as zero");
        assert_eq!(
            b.allowance_usd, None,
            "None stays None when both sides lack it"
        );
        assert!(b.estimated);
    }

    /// Within one message a billing snapshot replaces the earlier one, since
    /// the gateway reports a running total; a snapshot without billing keeps it.
    #[test]
    fn merge_cumulative_replaces_billing() {
        let mut msg = bill("go", 0.1);
        msg.merge_cumulative(&Usage {
            output_tokens: 5,
            ..Default::default()
        });
        assert_eq!(msg.billing.as_ref().map(|b| b.charged_usd), Some(0.1));

        msg.merge_cumulative(&bill("balance", 0.3));
        let b = msg.billing.unwrap();
        assert_eq!(
            (b.source.as_str(), b.charged_usd),
            ("balance", 0.3),
            "replaced, not summed or joined"
        );
    }
}

#[cfg(test)]
mod retry_tests {
    #[test]
    fn context_overflow_refusals_are_recognised() {
        use super::BricksError;
        let overflow = [
            BricksError::ProviderStatus {
                status: 400,
                message: r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#.into(),
                retry_after: None,
            },
            BricksError::ProviderStatus {
                status: 400,
                message: r#"{"error":{"code":"context_length_exceeded","message":"This model's maximum context length is 128000 tokens."}}"#.into(),
                retry_after: None,
            },
            BricksError::ProviderStatus {
                status: 413,
                message: "request_too_large".into(),
                retry_after: None,
            },
            BricksError::Provider("stream error: context_length_exceeded".into()),
            BricksError::ContextOverflow { used: 10, limit: 5 },
        ];
        for e in overflow {
            assert!(e.is_context_overflow(), "{e}");
            assert!(!e.is_retryable() || matches!(e, BricksError::Provider(_)));
        }
        let other = [
            BricksError::ProviderStatus {
                status: 400,
                message: "invalid tool schema".into(),
                retry_after: None,
            },
            BricksError::ProviderStatus {
                status: 500,
                message: "context length".into(),
                retry_after: None,
            },
            BricksError::Auth("bad key".into()),
        ];
        for e in other {
            assert!(!e.is_context_overflow(), "{e}");
        }
    }

    use super::*;

    fn status(code: u16) -> BricksError {
        BricksError::from_http_status(code, None, "upstream said no")
    }

    #[test]
    fn transient_5xx_statuses_are_retryable() {
        // 503 is the Gemini gap from TOOL-CALLING-RELIABILITY.md §10.5 #1:
        // it used to be session-fatal.
        for code in [429, 500, 502, 503, 504, 529] {
            assert!(status(code).is_retryable(), "{code} must be retryable");
        }
    }

    #[test]
    fn client_errors_are_fatal() {
        for code in [400, 401, 403, 404, 413, 422] {
            assert!(!status(code).is_retryable(), "{code} must not be retried");
        }
    }

    #[test]
    fn the_servers_delay_is_kept_and_decides_nothing() {
        let d = Some(Duration::from_secs(12));
        let e429 = BricksError::from_http_status(429, d, "slow down");
        let e503 = BricksError::from_http_status(503, d, "unavailable");
        for e in [&e429, &e503] {
            assert_eq!(e.retry_after(), d, "{e}");
            assert!(e.is_retryable(), "{e}");
        }
        assert_eq!(
            (e429.http_status(), e503.http_status()),
            (Some(429), Some(503))
        );
        // The display is unchanged by the delay.
        assert_eq!(e503.to_string(), "Provider error 503: unavailable");
        // A definitive error stays definitive whatever the header says.
        for code in [400, 401, 403, 404, 422] {
            let e = BricksError::from_http_status(code, d, "no");
            assert_eq!(e.retry_after(), d);
            assert!(!e.is_retryable(), "{code}");
        }
        let quota = BricksError::from_http_status(429, d, "insufficient_quota");
        assert!(!quota.is_retryable());
        assert_eq!(BricksError::Auth("x".into()).retry_after(), None);
        assert_eq!(BricksError::Auth("x".into()).http_status(), None);
    }

    #[test]
    fn a_genuine_rate_limit_is_retryable() {
        let err = BricksError::from_http_status(
            429,
            Some(Duration::from_secs(2)),
            r#"{"error":{"type":"rate_limit_error","message":"Too many requests"}}"#,
        );
        assert!(err.is_retryable());
    }

    /// §10.5 #2: a 429 whose body says the account is out of credit is not
    /// transient. Retrying it five times used to stall the session through the
    /// whole backoff ladder to receive the same refusal.
    #[test]
    fn quota_exhaustion_is_not_retried() {
        for body in [
            // OpenAI's shape, verbatim fields.
            r#"{"error":{"type":"insufficient_quota","message":"You exceeded your current quota, please check your plan and billing details."}}"#,
            // Anthropic's shape.
            r#"{"error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API."}}"#,
        ] {
            let err = BricksError::from_http_status(429, None, body);
            assert!(
                !err.is_retryable(),
                "quota exhaustion must fail fast, retried anyway: {body}"
            );
        }
    }

    #[test]
    fn quota_matching_is_case_insensitive() {
        let err = BricksError::from_http_status(429, None, "INSUFFICIENT_QUOTA");
        assert!(!err.is_retryable());
    }

    #[test]
    fn non_http_errors_stay_fatal() {
        assert!(!BricksError::Provider("anything".into()).is_retryable());
        assert!(!BricksError::Auth("bad key".into()).is_retryable());
        assert!(!BricksError::Cancelled.is_retryable());
    }
}

#[cfg(test)]
mod modality_tests {
    use super::*;

    #[test]
    fn blocks_report_their_modality() {
        assert_eq!(
            ContentBlock::Text { text: "x".into() }.modality(),
            Some(Modality::Text)
        );
        assert_eq!(
            ContentBlock::image_url("u").modality(),
            Some(Modality::Image)
        );
        assert_eq!(
            ContentBlock::audio_url("u").modality(),
            Some(Modality::Audio)
        );
        assert_eq!(
            ContentBlock::video_url("u").modality(),
            Some(Modality::Video)
        );
        assert_eq!(
            ContentBlock::document_url("u").modality(),
            Some(Modality::Document)
        );
        // Tool calls and reasoning are not media.
        let call = ContentBlock::ToolUse {
            id: "i".into(),
            name: "n".into(),
            input: Value::Null,
        };
        assert_eq!(call.modality(), None);
        assert_eq!(
            ContentBlock::Thinking {
                thinking: "t".into(),
                signature: String::new()
            }
            .modality(),
            None
        );
    }

    #[test]
    fn new_blocks_roundtrip_through_json() {
        for block in [
            ContentBlock::audio_base64("audio/wav", "UklG"),
            ContentBlock::video_url("https://x/v.mp4"),
            ContentBlock::image_file_id("file-1"),
            ContentBlock::document_file_id("file-2"),
            ContentBlock::ProtocolItem {
                protocol: "responses".into(),
                item: serde_json::json!({"type": "reasoning", "encrypted_content": "E"}),
            },
        ] {
            let json = serde_json::to_value(&block).unwrap();
            let back: ContentBlock = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(serde_json::to_value(&back).unwrap(), json);
        }
        let v = serde_json::to_value(ContentBlock::video_url("u")).unwrap();
        assert_eq!(v["type"], "video");
        assert_eq!(v["source"]["data"]["type"], "url");
        assert_eq!(v["source"]["data"]["value"], "u");
    }

    #[test]
    fn canonical_file_part_and_usage_roundtrip() {
        let img: ContentBlock = serde_json::from_str(
            r#"{"type":"image","source":{"media_type":"image/png","data":{"type":"data","value":"QQ=="}}}"#,
        )
        .unwrap();
        assert!(matches!(
            img,
            ContentBlock::Image { source }
                if source.media_type.as_deref() == Some("image/png")
                    && matches!(source.data, FileData::Data(ref d) if d == "QQ==")
        ));
        let usage: Usage = serde_json::from_str(r#"{"input_tokens":5,"output_tokens":2}"#).unwrap();
        assert_eq!(
            (usage.reasoning_tokens(), usage.cost_estimate.is_none()),
            (0, true)
        );
    }

    #[test]
    fn reasoning_tokens_are_a_subset_of_output_not_an_addend() {
        let mut total = Usage::from_counts(0, 100, 0, 0, 60);
        total.merge(&Usage::from_counts(0, 50, 0, 0, 10));
        assert_eq!(total.output_tokens, 150);
        assert_eq!(total.reasoning_tokens(), 70);
        assert_eq!(
            total.total(),
            150,
            "reasoning is already inside the output count"
        );
        let mut snap = Usage::from_counts(0, 0, 0, 0, 3);
        snap.merge_cumulative(&Usage::from_counts(0, 0, 0, 0, 9));
        snap.merge_cumulative(&Usage::from_counts(0, 0, 0, 0, 9));
        assert_eq!(snap.reasoning_tokens(), 9);
    }
}

#[cfg(test)]
mod tool_and_schema_types_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tool_definition_skips_empty_examples_and_deserializes_legacy_json() {
        let legacy: ToolDefinition = serde_json::from_value(json!({
            "name": "Read",
            "description": "Reads a file",
            "input_schema": {"type": "object"}
        }))
        .unwrap();
        assert!(!legacy.strict);
        assert!(legacy.input_examples.is_empty());
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(serialized.get("input_examples").is_none());

        let with_examples = ToolDefinition {
            name: "Read".into(),
            description: "Reads a file".into(),
            input_schema: json!({"type": "object"}),
            strict: true,
            input_examples: vec![json!({"file_path": "src/main.rs"})],
        };
        let encoded = serde_json::to_value(&with_examples).unwrap();
        assert_eq!(
            encoded["input_examples"],
            json!([{"file_path": "src/main.rs"}])
        );
        let roundtrip: ToolDefinition = serde_json::from_value(encoded).unwrap();
        assert_eq!(roundtrip.input_examples, with_examples.input_examples);
    }

    #[test]
    fn tool_choice_roundtrips_through_serde() {
        for (choice, expected) in [
            (ToolChoice::Auto, json!("auto")),
            (ToolChoice::Required, json!("required")),
            (ToolChoice::None, json!("none")),
            (ToolChoice::Tool("Read".into()), json!({"tool": "Read"})),
        ] {
            let encoded = serde_json::to_value(&choice).unwrap();
            assert_eq!(encoded, expected);
            let decoded: ToolChoice = serde_json::from_value(encoded).unwrap();
            assert_eq!(decoded, choice);
        }
    }

    #[test]
    fn output_schema_roundtrips_through_serde() {
        let schema = OutputSchema {
            name: "review_summary".into(),
            schema: json!({"type": "object", "properties": {"ok": {"type": "boolean"}}}),
            strict: true,
        };
        let encoded = serde_json::to_value(&schema).unwrap();
        let decoded: OutputSchema = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, schema);
    }

    #[test]
    fn ui_message_filters_internal_context_tags_with_or_without_attributes() {
        assert!(is_internal_context_message("<plan>\n1. a\n</plan>"));
        assert!(is_internal_context_message(
            "\n<plan revision=\"3\" completed=\"1\" total=\"2\">\n1. a\n</plan>"
        ));
        assert!(is_internal_context_message(
            "<memory_update scope=\"project\">\n- fact\n</memory_update>"
        ));
        assert!(is_internal_context_message(
            "<background_job_update>\njob done\n</background_job_update>"
        ));
        assert!(is_internal_context_message(
            "<agent_message from=\"general-1\" to=\"main\" report=\"true\">\ndone\n</agent_message>"
        ));
        assert!(!is_internal_context_message("normal system prompt"));

        let msgs = vec![
            Message::user("hello"),
            Message::system("<plan revision=\"1\">\n1. step\n</plan>"),
            Message::system("<memory_update scope=\"global\">\n- mem\n</memory_update>"),
            Message::system("<background_job_update>\ndone\n</background_job_update>"),
            Message::assistant("world"),
        ];
        let ui = UIMessage::from_model_messages(&msgs);
        assert_eq!(ui.len(), 2);
        assert_eq!(ui[0].role, Role::User);
        assert_eq!(ui[1].role, Role::Assistant);
    }
}
